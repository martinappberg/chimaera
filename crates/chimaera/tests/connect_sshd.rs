//! `chimaera connect` end to end against a real `sshd` on the loopback, over
//! each ssh transport: the binary reaches the host, the daemon starts, and an
//! authenticated request comes back through the tunnel.
//!
//! Unix only: it needs an OpenSSH server that can run as the current user,
//! and the remote side of `connect` is POSIX `sh`. The server listens on
//! `127.0.0.1` with a key made for the test, and is gone when the test ends.
//!
//! The "remote" account is the current user with a home inside the test's
//! folder: every session goes through a small forced command that sets
//! `$HOME` and starts there, so nothing is read from or written to the real
//! home, and a session with no command (what `ssh -N` over a ControlMaster
//! opens) ends the same way on every machine instead of with whatever the
//! account's login shell returns.
//!
//! Without a usable `sshd` the tests skip. `CHIMAERA_SSHD_E2E=1` (CI) makes
//! that a failure.
#![cfg(unix)]
#![allow(
    clippy::disallowed_methods,
    reason = "integration tests spawn under the test runner's console"
)]

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;

/// CI sets this: a missing or unusable sshd fails instead of skipping.
const REQUIRE_ENV: &str = "CHIMAERA_SSHD_E2E";

fn required() -> bool {
    std::env::var_os(REQUIRE_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// The sftp server `scp` talks to. It has to be the program, not sshd's
/// built-in one: a forced command cannot start that.
fn find_sftp_server() -> Option<PathBuf> {
    [
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/libexec/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/lib/misc/sftp-server",
        "/opt/homebrew/libexec/sftp-server",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

/// sshd insists on being started by its absolute path, and is rarely on a
/// user's PATH.
fn find_sshd() -> Option<PathBuf> {
    [
        "/usr/sbin/sshd",
        "/usr/bin/sshd",
        "/sbin/sshd",
        "/usr/local/sbin/sshd",
        "/opt/homebrew/sbin/sshd",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
    .or_else(|| on_path("sshd"))
}

fn run(cmd: &mut std::process::Command) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null()).output().ok()
}

/// A local sshd, the client config that reaches it as `relayhost`, and a
/// `PATH` whose `ssh` and `scp` use that config.
struct Sshd {
    dir: PathBuf,
    child: std::process::Child,
    /// `PATH` for a chimaera that should reach this server.
    path: std::ffi::OsString,
    /// Where the "remote" side's `$HOME` is.
    remote_home: PathBuf,
}

impl Sshd {
    /// `None` = no usable sshd here (the reason is printed). `sftp`: the
    /// case copies with `scp`, so the server must offer sftp. `greeting`:
    /// every session prints before its command runs, as an account whose
    /// profile echoes does (a banner, a quota line with no newline). Never
    /// with `sftp`, whose protocol shares that stdout.
    fn start(name: &str, sftp: bool, greeting: bool) -> Option<Sshd> {
        let unusable = |why: &str| -> Option<Sshd> {
            assert!(
                !required(),
                "{REQUIRE_ENV} is set but the sshd test cannot run: {why}"
            );
            eprintln!("skipping: {why}");
            None
        };
        let (Some(sshd), Some(ssh), Some(scp), Some(keygen)) = (
            find_sshd(),
            on_path("ssh"),
            on_path("scp"),
            on_path("ssh-keygen"),
        ) else {
            return unusable("sshd, ssh, scp or ssh-keygen is not installed");
        };
        // Short: an ssh ControlMaster socket lives under it, and a unix
        // socket path has ~100 bytes.
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-sshd-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = |name: &str| dir.join(name);
        let keygen = keygen.as_path();
        for key in ["host_key", "id"] {
            let made = run(std::process::Command::new(keygen)
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(file(key)));
            if !made.is_some_and(|out| out.status.success()) {
                return unusable("ssh-keygen could not make a key");
            }
        }
        std::fs::copy(file("id.pub"), file("authorized_keys")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let remote_home = file("home");
        std::fs::create_dir_all(&remote_home).unwrap();
        // Every session, whatever it asked for. A command runs as sshd would
        // run it, only with the test's home; no command at all reads its
        // input to the end and succeeds.
        let session = file("session.sh");
        let greet = if greeting {
            "echo 'Welcome to login.example.edu'; echo 'motd: maintenance on Tuesday' >&2; \
             printf 'quota: 3 of 9 GB used'\n"
        } else {
            ""
        };
        std::fs::write(
            &session,
            format!(
                "#!/bin/sh\nHOME='{home}'; export HOME; cd \"$HOME\" || exit 1\n{greet}\
                 if [ -z \"${{SSH_ORIGINAL_COMMAND+x}}\" ]; then exec cat >/dev/null; fi\n\
                 exec /bin/sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
                home = remote_home.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&session, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_key}\nPidFile {pid}\n\
             AuthorizedKeysFile {keys}\nPubkeyAuthentication yes\nPasswordAuthentication no\n\
             KbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nLogLevel VERBOSE\n\
             ForceCommand {session}\n",
            host_key = file("host_key").display(),
            pid = file("sshd.pid").display(),
            keys = file("authorized_keys").display(),
            session = session.display(),
        );
        match find_sftp_server() {
            // `-d`: relative paths start in the test's home, as they start in
            // the account's home on a real host.
            Some(server) => config.push_str(&format!(
                "Subsystem sftp {} -d {}\n",
                server.display(),
                remote_home.display()
            )),
            None if sftp => return unusable("no sftp-server program is installed"),
            None => {}
        }
        std::fs::write(file("sshd_config"), config).unwrap();
        let user = run(std::process::Command::new("id").arg("-un"))
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .filter(|user| !user.is_empty())
            .expect("the current user's name");
        std::fs::write(
            file("ssh_config"),
            format!(
                "Host relayhost\n  HostName 127.0.0.1\n  Port {port}\n  User {user}\n  \
                 IdentityFile {id}\n  IdentitiesOnly yes\n  IdentityAgent none\n  \
                 UserKnownHostsFile {known}\n  GlobalKnownHostsFile /dev/null\n",
                id = file("id").display(),
                known = file("known_hosts").display(),
            ),
        )
        .unwrap();
        // ssh reads its config from the account's real home whatever $HOME
        // says, so the test's config is handed over by a wrapper first on
        // PATH — chimaera runs plain `ssh` and `scp`, as it does for a user.
        let bin = file("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, real) in [("ssh", &ssh), ("scp", &scp)] {
            let wrapper = bin.join(name);
            std::fs::write(
                &wrapper,
                format!(
                    "#!/bin/sh\nexec '{}' -F '{}' \"$@\"\n",
                    real.display(),
                    file("ssh_config").display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut path = bin.into_os_string();
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());

        let log = std::fs::File::create(file("sshd.log")).unwrap();
        let child = std::process::Command::new(sshd)
            .args(["-D", "-e", "-f"])
            .arg(file("sshd_config"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            // Its own group: the listener and the processes it forks per
            // connection are ended together.
            .process_group(0)
            .spawn();
        let Ok(child) = child else {
            return unusable("sshd could not be started");
        };
        let server = Sshd {
            dir,
            child,
            path,
            remote_home,
        };
        // Usable means a command runs through it, not that it listens: an
        // sshd that cannot sign this user in as non-root fails here.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let trial = run(std::process::Command::new("ssh")
                .env("PATH", &server.path)
                .args([
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "StrictHostKeyChecking=accept-new",
                    "-o",
                    "ConnectTimeout=5",
                    "relayhost",
                    "echo chimaera-sshd-ok",
                ]));
            if trial.is_some_and(|out| {
                String::from_utf8_lossy(&out.stdout).contains("chimaera-sshd-ok")
            }) {
                return Some(server);
            }
            if Instant::now() > deadline {
                let log = server.log();
                drop(server);
                return unusable(&format!(
                    "a local sshd does not accept this user's key:\n{log}"
                ));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("sshd.log")).unwrap_or_default()
    }

    /// How many times a client signed in so far.
    fn logins(&self) -> usize {
        self.log()
            .lines()
            .filter(|l| l.contains("Accepted publickey"))
            .count()
    }

    /// The pid in the daemon's manifest on the "remote" side, once written.
    fn daemon_pid(&self) -> Option<i32> {
        let manifest = self.remote_home.join(".chimaera-dev/data/manifest.json");
        let text = std::fs::read_to_string(manifest).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        i32::try_from(value.get("pid")?.as_i64()?).ok()
    }

    /// Stop the daemon a connect started, and wait for it to go.
    fn stop_daemon(&self) {
        let Some(pid) = self.daemon_pid() else {
            return;
        };
        let pid = Pid::from_raw(pid);
        let _ = kill(pid, Signal::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(15);
        while kill(pid, None).is_ok() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Sshd {
    fn drop(&mut self) {
        self.stop_daemon();
        if let Ok(pid) = i32::try_from(self.child.id()) {
            let _ = killpg(Pid::from_raw(pid), Signal::SIGTERM);
        }
        let _ = self.child.wait();
    }
}

/// One `chimaera connect relayhost`, held open like a user's terminal.
struct Connect {
    child: std::process::Child,
    log: PathBuf,
    port: u16,
    token: String,
}

impl Connect {
    fn run(server: &Sshd, transport: &str, tag: &str, binary: Option<&Path>) -> Connect {
        let log = server.dir.join(format!("connect-{tag}.log"));
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_chimaera"));
        cmd.args(["connect", "relayhost", "--no-open", "--login-node"]);
        if let Some(binary) = binary {
            cmd.arg("--binary").arg(binary);
        }
        let mut child = cmd
            .env("PATH", &server.path)
            // The client's own state (host list, ControlMaster sockets).
            .env("CHIMAERA_HOME", server.dir.join("l"))
            .env("CHIMAERA_SSH_TRANSPORT", transport)
            .env_remove("SSH_ASKPASS")
            .env_remove("SSH_AUTH_SOCK")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .expect("chimaera connect did not start");
        // The url is the one line `connect` prints on stdout, once the
        // tunnel has answered an authenticated request.
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                let _ = tx.send(line);
            }
        });
        let url = loop {
            match rx.recv_timeout(Duration::from_secs(300)) {
                Ok(line) if line.starts_with("http://127.0.0.1:") => break line,
                Ok(_) => {}
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "connect over {transport} printed no url:\n{}\n--- sshd ---\n{}",
                        std::fs::read_to_string(&log).unwrap_or_default(),
                        server.log()
                    );
                }
            }
        };
        let rest = url.trim_start_matches("http://127.0.0.1:");
        let (port, hash) = rest.split_once("/#token=").expect("a token in the url");
        let token = hash.split('&').next().unwrap().to_string();
        Connect {
            child,
            log,
            port: port.parse().expect("a port in the url"),
            token,
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Ctrl-C, as the user ends it.
    fn interrupt(mut self) {
        if let Ok(pid) = i32::try_from(self.child.id()) {
            let _ = kill(Pid::from_raw(pid), Signal::SIGINT);
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        panic!("connect did not end on Ctrl-C:\n{}", self.log());
    }
}

impl Drop for Connect {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn answers(connect: &Connect) -> bool {
    for _ in 0..20 {
        if chimaera_remote::http_alive_authed(connect.port, &connect.token).await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}

/// The whole flow over the relay: one sign-in carries the binary, the probe,
/// the daemon start and the tunnel; a second connect finds everything there.
/// The account greets every session on stdout first, where the relay's
/// frames will follow: the bootstrap's marked lines are found behind it.
#[tokio::test]
async fn connect_over_the_relay_signs_in_once_and_reaches_the_daemon() {
    let Some(server) = Sshd::start("r", false, true) else {
        return;
    };
    let before = server.logins();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_chimaera"));
    let first = Connect::run(&server, "relay", "first", Some(&binary));
    assert!(
        answers(&first).await,
        "no authenticated answer through the relay tunnel:\n{}",
        first.log()
    );
    assert_eq!(
        server.logins() - before,
        1,
        "a connect over the relay is one ssh connection:\n{}\n--- connect ---\n{}",
        server.log(),
        first.log()
    );
    // The host had no chimaera: the relay's own bootstrap put it there.
    assert!(server
        .remote_home
        .join(".chimaera-dev/bin/chimaera")
        .is_file());
    let daemon = server.daemon_pid().expect("a daemon manifest");

    first.interrupt();
    // The window is gone; the work is not.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        kill(Pid::from_raw(daemon), None).is_ok(),
        "the daemon ended with the connection that started it"
    );

    // Again, with nothing to install: the same daemon, one more sign-in.
    let second = Connect::run(&server, "relay", "second", None);
    assert!(answers(&second).await, "{}", second.log());
    assert_eq!(server.daemon_pid(), Some(daemon));
    assert_eq!(server.logins() - before, 2, "{}", server.log());
    assert_eq!(second.token, first_token(&server));
    second.interrupt();
}

/// A host that already holds a chimaera too old to relay. The bootstrap
/// leaves it where it is and runs a copy of this build beside it; the connect
/// must still put this build in the daemon's place before it starts one from
/// there, or the old one is what runs.
#[tokio::test]
async fn connect_over_the_relay_replaces_an_older_binary_before_starting_from_it() {
    let Some(server) = Sshd::start("o", false, false) else {
        return;
    };
    let bin = server.remote_home.join(".chimaera-dev/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let old = bin.join("chimaera");
    std::fs::write(
        &old,
        "#!/bin/sh\necho 'error: unrecognized subcommand' >&2\nexit 2\n",
    )
    .unwrap();
    std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_chimaera"));
    let connect = Connect::run(&server, "relay", "old", Some(&binary));
    assert!(
        answers(&connect).await,
        "no daemon answered past the older binary:\n{}",
        connect.log()
    );
    assert_eq!(
        std::fs::metadata(&old).unwrap().len(),
        std::fs::metadata(&binary).unwrap().len(),
        "the older binary is still where the daemon starts from"
    );
    // The relay itself runs from the copy beside it.
    assert!(bin.join("chimaera-relay").is_file());
    connect.interrupt();
}

/// The token in the manifest the "remote" daemon wrote.
fn first_token(server: &Sshd) -> String {
    let manifest = server.remote_home.join(".chimaera-dev/data/manifest.json");
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(manifest).unwrap()).unwrap();
    value["token"].as_str().unwrap().to_string()
}

/// The same flow over the ControlMaster, which the relay must not have
/// disturbed: `scp` for the binary, an `ssh -N -L` handed to the master for
/// the tunnel.
#[tokio::test]
async fn connect_over_the_controlmaster_still_reaches_the_daemon() {
    let Some(server) = Sshd::start("c", true, false) else {
        return;
    };
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_chimaera"));
    let connect = Connect::run(&server, "controlmaster", "cm", Some(&binary));
    assert!(
        answers(&connect).await,
        "no authenticated answer through the ssh tunnel:\n{}",
        connect.log()
    );
    connect.interrupt();
}
