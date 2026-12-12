//! The relay protocol end to end, in one process: a real [`serve`] and a real
//! [`Client`] joined by an in-memory pipe, on every platform. No ssh is
//! involved; what ssh adds (the login, the bootstrap) is tested apart.

use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream};

use super::client::{Client, StreamError};
use super::frame::{read_frame, Frame, Hello, Kind, Open, Reset, MAX_DATA, WINDOW};
use super::mux::{Mux, Role, MAX_BUFFERED, MAX_STREAMS};
use super::server::{serve, serve_with, staged_node, sweep_staged, Refusal, Targets};

type Half = (ReadHalf<DuplexStream>, WriteHalf<DuplexStream>);

fn pipe() -> (Half, Half) {
    let (a, b) = tokio::io::duplex(16 * 1024);
    (tokio::io::split(a), tokio::io::split(b))
}

type Served = tokio::task::JoinHandle<Result<(), String>>;

async fn connected() -> (Client, Served) {
    let ((cr, cw), (sr, sw)) = pipe();
    let served = tokio::spawn(serve(sr, sw));
    (Client::connect(cr, cw).await.unwrap(), served)
}

fn hello(min: u16, max: u16) -> Hello {
    Hello {
        min,
        max,
        ..Hello::ours()
    }
}

/// A command line for the relay's shell: POSIX `sh` wrapped as every real
/// caller wraps it (the login shell here may be anything), `cmd.exe` on
/// Windows.
fn command(sh: &str, cmd: &str) -> String {
    if cfg!(windows) {
        cmd.to_string()
    } else {
        crate::sh_wrap(sh)
    }
}

const CAP: usize = 8 * 1024 * 1024;

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace('\r', "")
}

/// A command that prints its own pid and then sleeps for a minute.
fn sleeper() -> String {
    command(
        "echo $$; exec sleep 60",
        r#"powershell -NoProfile -Command "$PID; Start-Sleep 60""#,
    )
}

async fn gone(pid: u32) -> bool {
    for _ in 0..100 {
        if !chimaera_core::proc::pid_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

async fn first_line(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while reader.read(&mut byte).await.unwrap_or(0) == 1 {
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
    }
    text(&line).trim().to_string()
}

#[tokio::test]
async fn exec_returns_stdout_stderr_and_the_exit_code() {
    let (client, _served) = connected().await;
    let out = client
        .exec(
            &command(
                "echo out; echo err >&2; exit 3",
                "echo out& echo err 1>&2& exit 3",
            ),
            None,
            CAP,
            CAP,
        )
        .await
        .unwrap();
    assert_eq!(text(&out.stdout).trim(), "out");
    assert_eq!(text(&out.stderr).trim(), "err");
    assert_eq!(out.close.code, Some(3));
    assert_eq!(
        client.mux().stream_count(),
        0,
        "a finished stream is forgotten"
    );

    let ok = client
        .exec(&command("true", "ver >NUL"), None, CAP, CAP)
        .await
        .unwrap();
    assert_eq!(ok.close.code, Some(0));
    assert!(ok.stdout.is_empty() && ok.stderr.is_empty());
}

#[tokio::test]
async fn exec_carries_stdin_larger_than_the_window_and_all_of_the_output_back() {
    let (client, _served) = connected().await;
    // Several windows each way, so both directions must wait for credit and
    // get it back.
    let mut input = Vec::new();
    for i in 0..60_000u32 {
        input.extend_from_slice(format!("line {:08}\n", 99_999_999 - i).as_bytes());
    }
    assert!(input.len() > 3 * WINDOW as usize);
    let out = client
        .exec(&command("sort", "sort"), Some(&input), CAP, CAP)
        .await
        .unwrap();
    assert_eq!(out.close.code, Some(0), "{}", text(&out.stderr));
    let sorted = text(&out.stdout);
    let lines: Vec<&str> = sorted.lines().collect();
    assert_eq!(lines.len(), 60_000);
    assert_eq!(lines[0], "line 99940000");
    assert_eq!(lines[59_999], "line 99999999");
}

#[tokio::test]
async fn a_command_that_ignores_its_stdin_still_finishes() {
    let (client, _served) = connected().await;
    let input = vec![b'x'; 2 * WINDOW as usize];
    let out = client
        .exec(&command("echo done", "echo done"), Some(&input), CAP, CAP)
        .await
        .unwrap();
    assert_eq!(text(&out.stdout).trim(), "done");
}

#[tokio::test]
async fn output_past_the_callers_limit_is_an_error_and_the_stream_is_dropped() {
    let (client, _served) = connected().await;
    let err = client
        .exec(&command("echo 0123456789", "echo 0123456789"), None, 4, CAP)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StreamError::Limit(why) if why.contains("4-byte limit")),
        "{err}"
    );
    assert_eq!(client.mux().stream_count(), 0);
    // The connection is still good.
    assert!(client
        .exec(&command("true", "ver >NUL"), None, CAP, CAP)
        .await
        .is_ok());
}

#[tokio::test]
async fn a_command_the_client_abandons_is_hung_up() {
    let (client, _served) = connected().await;
    let mut child = client.spawn(&sleeper()).await.unwrap();
    let pid: u32 = first_line(child.stdout.as_mut().unwrap())
        .await
        .parse()
        .unwrap();
    assert!(chimaera_core::proc::pid_alive(pid));
    drop(child);
    assert!(gone(pid).await, "pid {pid} outlived its stream");
}

#[tokio::test]
async fn the_relay_ends_when_its_input_closes_and_hangs_up_what_it_started() {
    let (client, served) = connected().await;
    let mut child = client.spawn(&sleeper()).await.unwrap();
    let pid: u32 = first_line(child.stdout.as_mut().unwrap())
        .await
        .parse()
        .unwrap();
    // The client goes away: the relay reads end-of-file.
    client.shutdown("test");
    let ended = tokio::time::timeout(Duration::from_secs(10), served)
        .await
        .expect("the relay kept running after its input closed")
        .unwrap();
    assert_eq!(ended, Ok(()), "a closed input is a clean end");
    assert!(gone(pid).await, "pid {pid} outlived the relay");
    assert!(child.wait().await.is_err());
}

#[tokio::test]
async fn a_spawned_command_reports_how_it_ended() {
    let (client, _served) = connected().await;
    let mut child = client
        .spawn(&command("echo up; exit 7", "echo up& exit 7"))
        .await
        .unwrap();
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .await
        .unwrap();
    assert_eq!(out.trim(), "up");
    assert_eq!(child.wait().await.unwrap().code, Some(7));
}

/// A listener that echoes whatever each connection sends.
async fn echo_server() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = sock.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    port
}

/// A connected local socket pair: (the application's end, the end a forward
/// accepted).
async fn socket_pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (app, accepted) = tokio::join!(TcpStream::connect(("127.0.0.1", port)), listener.accept());
    (app.unwrap(), accepted.unwrap().0)
}

#[tokio::test]
async fn a_tcp_stream_carries_bytes_both_ways_and_ends_when_the_application_does() {
    let (client, _served) = connected().await;
    let port = echo_server().await;
    let (mut app, accepted) = socket_pair().await;
    let client = std::sync::Arc::new(client);
    let tunnel = tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        async move { client.tunnel(accepted, "127.0.0.1", port).await }
    });
    // More than a window, written while reading, so credit flows both ways.
    let payload: Vec<u8> = (0..3 * WINDOW).map(|i| (i % 251) as u8).collect();
    let (mut r, mut w) = app.split();
    let sent = payload.clone();
    let write = async move {
        w.write_all(&sent).await.unwrap();
        w.shutdown().await.unwrap();
    };
    let read = async {
        let mut back = Vec::new();
        r.read_to_end(&mut back).await.unwrap();
        back
    };
    let ((), back) = tokio::join!(write, read);
    assert_eq!(back.len(), payload.len());
    assert!(back == payload, "the echo came back changed");
    assert!(tunnel.await.unwrap().is_ok());
    assert_eq!(client.mux().stream_count(), 0);
}

#[tokio::test]
async fn a_tcp_stream_to_a_port_nobody_listens_on_is_refused_with_the_reason() {
    let (client, _served) = connected().await;
    let closed = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let (_app, accepted) = socket_pair().await;
    let err = client
        .tunnel(accepted, "127.0.0.1", closed)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StreamError::Refused(why) if why.contains(&format!("127.0.0.1:{closed}"))),
        "{err}"
    );
}

/// A relay's home with a cluster folder in it: the folder, and a way to
/// record a job's node there as job-host does.
fn job_records(name: &str) -> (std::path::PathBuf, impl Fn(&str, &str)) {
    let home = chimaera_core::test_support::temp_path(name);
    let record = {
        let home = home.clone();
        move |job: &str, node: &str| {
            let dir = home.join("cluster").join("j").join(job);
            std::fs::create_dir_all(&dir).unwrap();
            let host = chimaera_core::cluster::HostRecord {
                job: job.into(),
                node: node.into(),
                port: 4100,
                ..Default::default()
            };
            std::fs::write(dir.join("host.json"), serde_json::to_string(&host).unwrap()).unwrap();
        }
    };
    (home, record)
}

#[tokio::test]
async fn the_relay_connects_only_where_chimaera_itself_goes() {
    let (home, record) = job_records("chimaera-relay-targets");
    record("j-0000aaaa", "Node7.Example");
    // The relay copy beside the binary serves the same home. No wait
    // between reads here: what is asked is where, not how often.
    let targets = Targets::of_install(Some(&home.join("bin").join("chimaera-relay")))
        .rereading_every(Duration::ZERO);

    // This machine's own unprivileged ports: the user's daemon.
    for host in ["127.0.0.1", "localhost", "LocalHost", "::1", "127.0.0.9"] {
        assert_eq!(targets.allows(host, 4100).await, Ok(()), "{host}");
        assert_eq!(targets.allows(host, 80).await, Err(Refusal::Port), "{host}");
        assert_eq!(
            targets.allows(host, 631).await,
            Err(Refusal::Port),
            "{host}"
        );
    }
    // Any machine's sshd: a login or compute node's, the first leg of an ssh.
    for host in ["127.0.0.1", "node9.example", "192.0.2.10"] {
        assert_eq!(targets.allows(host, 22).await, Ok(()), "{host}");
    }
    assert_eq!(targets.reads(), 0, "none of that needs the job folders");
    // A node one of this account's jobs runs on: unprivileged ports only.
    assert_eq!(targets.allows("node7.example", 4100).await, Ok(()));
    assert_eq!(targets.allows("NODE7.example", 51_234).await, Ok(()));
    assert_eq!(
        targets.allows("node7.example", 80).await,
        Err(Refusal::Port)
    );
    assert_eq!(
        targets.allows("node7.example", 443).await,
        Err(Refusal::Port)
    );
    assert_eq!(targets.reads(), 1, "a node once read is not read for again");
    // Nowhere else: not another node, not an address, not a service a
    // forward could have been pointed at.
    for (host, port, why) in [
        ("node8.example", 4100, Refusal::Node),
        ("192.0.2.10", 8080, Refusal::Node),
        ("169.254.169.254", 80, Refusal::Port),
        ("db.internal.example", 5432, Refusal::Node),
        ("node7.example.evil.example", 4100, Refusal::Node),
    ] {
        assert_eq!(targets.allows(host, port).await, Err(why), "{host}:{port}");
    }

    // A relay that cannot tell where it is installed knows no nodes.
    let nowhere = Targets::of_install(None).rereading_every(Duration::ZERO);
    assert_eq!(nowhere.allows("127.0.0.1", 4100).await, Ok(()));
    assert_eq!(nowhere.allows("node7.example", 22).await, Ok(()));
    assert_eq!(
        nowhere.allows("node7.example", 4100).await,
        Err(Refusal::Node)
    );
}

/// Every assertion on time here is a least time, which a slow machine can
/// only add to, or a count of reads, which no clock enters.
#[tokio::test]
async fn a_node_not_seen_yet_is_answered_from_a_read_made_for_it_and_the_reads_are_spaced() {
    const SPACE: Duration = Duration::from_millis(300);
    let (home, record) = job_records("chimaera-relay-targets-reread");
    record("j-0000aaaa", "node7.example");
    let targets =
        Targets::of_install(Some(&home.join("bin").join("chimaera"))).rereading_every(SPACE);
    let before = Instant::now();
    assert_eq!(targets.allows("node7.example", 4100).await, Ok(()));
    assert_eq!(targets.reads(), 1);

    // A job that starts right after a read is not refused from that read:
    // the stream waits out the space between reads and is found by the next.
    record("j-0000bbbb", "node8.example");
    assert_eq!(targets.allows("node8.example", 4100).await, Ok(()));
    assert!(
        before.elapsed() >= SPACE,
        "the folder was read twice in a row"
    );
    assert_eq!(targets.reads(), 2);

    // Streams to unknown nodes asked for together share one read, however
    // many they are, and each is refused from that read, not an older one.
    // (Asked for is when `allows` is called: all three before any read.)
    let before = Instant::now();
    let asked = (
        targets.allows("node20.example", 4100),
        targets.allows("node21.example", 4100),
        targets.allows("node22.example", 4100),
    );
    let answers = tokio::join!(asked.0, asked.1, asked.2);
    assert_eq!(
        answers,
        (Err(Refusal::Node), Err(Refusal::Node), Err(Refusal::Node))
    );
    assert_eq!(targets.reads(), 3, "one read for the three of them");

    // The next unknown node is read for again, and no sooner than the space.
    assert_eq!(
        targets.allows("node23.example", 4100).await,
        Err(Refusal::Node)
    );
    assert_eq!(targets.reads(), 4);
    assert!(before.elapsed() >= SPACE);

    // A node known from any read costs no wait and no read.
    assert_eq!(targets.allows("node8.example", 9000).await, Ok(()));
    assert_eq!(targets.reads(), 4);
}

#[tokio::test]
async fn a_tcp_stream_to_anywhere_else_is_refused_and_says_what_is_allowed() {
    let (client, _served) = connected().await;
    for (host, port) in [("192.0.2.10", 8080), ("127.0.0.1", 80)] {
        let (_app, accepted) = socket_pair().await;
        let started = Instant::now();
        let err = client.tunnel(accepted, host, port).await.unwrap_err();
        assert!(
            matches!(&err, StreamError::Refused(why)
                if why.contains(&format!("the relay does not connect to {host}:{port}"))
                    && why.contains("the nodes this account's jobs run on")),
            "{err}"
        );
        // A node that is none of the account's job nodes is told so, and
        // what to do if its job is new: a refused port is not.
        let says_retry = matches!(&err, StreamError::Refused(why)
            if why.contains(&format!("{host} is not one of them"))
                && why.contains("if its job has only just started, try again"));
        assert_eq!(says_retry, port >= 1024, "{err}");
        // Refused before any connection was tried: 192.0.2.0/24 answers
        // nobody, and a try would have sat in its timeout.
        assert!(started.elapsed() < Duration::from_secs(5), "{host}");
    }
    // The connection is none the worse for it.
    assert_eq!(client.mux().stream_count(), 0);
    client.ping().await.unwrap();
}

fn staged_files(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".part-"))
        .count()
}

#[tokio::test]
async fn a_copy_takes_its_name_only_when_whole_and_one_cut_short_leaves_what_was_there() {
    let (client, _served) = connected().await;
    let client = std::sync::Arc::new(client);
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-put-staged");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("chimaera");
    std::fs::write(&dest, b"the build in use").unwrap();

    // A copy that stops half way: its source stays open and sends no more.
    let (mut feed, body) = tokio::io::duplex(64 * 1024);
    feed.write_all(&[7u8; 40_000]).await.unwrap();
    let put = tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        let dest = dest.to_str().unwrap().to_string();
        async move { client.put(body, &dest).await }
    });
    for _ in 0..200 {
        if staged_files(&dir) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        staged_files(&dir),
        1,
        "the copy is written beside its target"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"the build in use");
    put.abort();
    let _ = put.await;
    for _ in 0..200 {
        if staged_files(&dir) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(staged_files(&dir), 0, "an abandoned copy left its file");
    assert_eq!(std::fs::read(&dest).unwrap(), b"the build in use");

    // A whole copy replaces it.
    let wrote = client
        .put(&b"the new build"[..], dest.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(wrote, 13);
    assert_eq!(std::fs::read(&dest).unwrap(), b"the new build");
    assert_eq!(staged_files(&dir), 0);
    assert_eq!(client.mux().stream_count(), 0);
}

#[tokio::test]
async fn a_copy_the_connection_cut_off_is_gone_when_the_relay_returns() {
    let ((cr, cw), (sr, sw)) = pipe();
    let served = tokio::spawn(serve(sr, sw));
    let client = std::sync::Arc::new(Client::connect(cr, cw).await.unwrap());
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-put-cut");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("chimaera");
    std::fs::write(&dest, b"the build in use").unwrap();

    // Two copies half way, their sources open and sending no more.
    let mut feeds = Vec::new();
    for _ in 0..2 {
        let (mut feed, body) = tokio::io::duplex(64 * 1024);
        feed.write_all(&[7u8; 40_000]).await.unwrap();
        feeds.push(feed);
        tokio::spawn({
            let client = std::sync::Arc::clone(&client);
            let dest = dest.to_str().unwrap().to_string();
            async move { client.put(body, &dest).await }
        });
    }
    // (A minute: a slow machine is not a failure.)
    for _ in 0..2400 {
        if staged_files(&dir) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(staged_files(&dir), 2);

    // The link drops. `serve` returning is the relay process about to end
    // (`run_stdio` ends its runtime next), so the files are gone by then,
    // not some time after.
    client.shutdown("the link dropped");
    served.await.unwrap().unwrap();
    assert_eq!(staged_files(&dir), 0, "a cut-off copy left its file");
    assert_eq!(std::fs::read(&dest).unwrap(), b"the build in use");
}

#[test]
fn staged_files_nothing_is_writing_are_swept_and_the_rest_are_left() {
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-sweep");
    std::fs::create_dir_all(&dir).unwrap();
    let here = staged_node();
    assert!(!here.is_empty(), "this machine has a name");
    let me = std::process::id();
    // A process of this node that is gone.
    let mut ended = if cfg!(windows) {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "exit"]);
        cmd
    } else {
        std::process::Command::new("true")
    };
    let mut ended = ended.spawn().unwrap();
    let dead = ended.id();
    ended.wait().unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60);
    let file = |name: &str, old: bool| {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        if old {
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(long_ago).unwrap();
        }
    };
    let names = || {
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let fill = || {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            std::fs::remove_file(entry.path()).unwrap();
        }
        // What stays whoever asks: the target, the copies this process is
        // writing (however old the file server says they are), another
        // node's copy written to a moment ago, the bootstrap's copy still
        // arriving, and files that only look alike.
        file("chimaera", true);
        file(&format!("chimaera.part-{here}-{me}-0"), false);
        file(&format!("other.part-{here}-{me}-9"), true);
        file("chimaera.part-another-node-77-0", false);
        file("chimaera.new.4242", false);
        file("chimaera.new.login-2.4244", false);
        file("notes.part-two", true);
        file("chimaera.part-", true);
        file("chimaera.new.old", true);
        file("chimaera.new.a.b.12", true);
        // What goes: a dead relay's copy on this node, another node's that
        // nothing has written to for hours, and the bootstrap's when it is
        // that old (named by an older script, or with its node).
        file(&format!("chimaera.part-{here}-{dead}-3"), false);
        file("chimaera.part-another-node-77-1", true);
        file("chimaera-relay.new.4243", true);
        file("chimaera-relay.new.login-1.4245", true);
    };
    let kept = |extra: &[&str]| {
        let mut kept = vec![
            "chimaera".to_string(),
            "chimaera.new.4242".to_string(),
            "chimaera.new.a.b.12".to_string(),
            "chimaera.new.login-2.4244".to_string(),
            "chimaera.new.old".to_string(),
            "chimaera.part-".to_string(),
            "chimaera.part-another-node-77-0".to_string(),
            format!("chimaera.part-{here}-{me}-0"),
            "notes.part-two".to_string(),
            format!("other.part-{here}-{me}-9"),
        ];
        kept.extend(extra.iter().map(|name| name.to_string()));
        kept.sort();
        kept
    };

    // Every target, as a relay sweeps where it is installed when it starts.
    fill();
    assert_eq!(sweep_staged(&dir, None, false), 4);
    assert_eq!(names(), kept(&[]));

    // One target's only, as a copy sweeps before it stages its own: other
    // targets' files and the bootstrap's are not its to judge.
    fill();
    assert_eq!(sweep_staged(&dir, Some("chimaera"), false), 2);
    assert_eq!(
        names(),
        kept(&["chimaera-relay.new.4243", "chimaera-relay.new.login-1.4245"])
    );

    // A relay that has staged nothing yet: a file under its own pid is a
    // dead relay's, whose pid it was.
    fill();
    assert_eq!(sweep_staged(&dir, None, true), 6);
    assert!(!names().iter().any(|name| name.contains(&format!("-{me}-"))));

    // A folder that is not there is nothing to sweep.
    assert_eq!(sweep_staged(&dir.join("absent"), None, true), 0);
}

#[tokio::test]
async fn put_writes_the_file_and_an_unwritable_path_is_refused() {
    let (client, _served) = connected().await;
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-put");
    std::fs::create_dir_all(&dir).unwrap();
    let body: Vec<u8> = (0..(2 * WINDOW + 12_345))
        .map(|i| (i % 253) as u8)
        .collect();
    let dest = dir.join("copied.bin");
    let wrote = client.put(&body[..], dest.to_str().unwrap()).await.unwrap();
    assert_eq!(wrote, body.len() as u64);
    assert!(std::fs::read(&dest).unwrap() == body);

    let missing = dir.join("no-such-dir").join("x");
    let err = client
        .put(&body[..], missing.to_str().unwrap())
        .await
        .unwrap_err();
    assert!(matches!(err, StreamError::Refused(_)), "{err}");
    assert_eq!(client.mux().stream_count(), 0);
}

/// Carry bytes from `from` to `to` at `rate` bytes per second: a slow uplink.
async fn throttle(mut from: DuplexStream, mut to: DuplexStream, rate: usize) {
    let slice = 8 * 1024;
    let mut buf = vec![0u8; slice];
    let started = Instant::now();
    let mut sent = 0usize;
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if to.write_all(&buf[..n]).await.is_err() {
            break;
        }
        sent += n;
        let due = Duration::from_secs_f64(sent as f64 / rate as f64);
        if let Some(wait) = due.checked_sub(started.elapsed()) {
            tokio::time::sleep(wait).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_copy_does_not_hold_up_interactive_traffic() {
    // The client's uplink is 1 MiB/s. A 4 MiB copy takes four seconds on it.
    // Without per-stream credit and the interactive-first writer, a byte
    // typed during the copy would wait behind all of the copy still queued.
    const RATE: usize = 1024 * 1024;
    const COPY: usize = 4 * 1024 * 1024;
    // Each pipe is used one way: client -> throttle -> relay, relay -> client.
    let (client_out, throttle_in) = tokio::io::duplex(16 * 1024);
    let (throttle_out, relay_in) = tokio::io::duplex(16 * 1024);
    let (relay_out, client_in) = tokio::io::duplex(16 * 1024);
    tokio::spawn(throttle(throttle_in, throttle_out, RATE));
    let _served = tokio::spawn(serve(relay_in, relay_out));
    let client = std::sync::Arc::new(Client::connect(client_in, client_out).await.unwrap());

    let dir = chimaera_core::test_support::temp_path("chimaera-relay-hol");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("big.bin");
    let body = vec![0xA5u8; COPY];
    let copy_started = Instant::now();
    let copy = tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        let dest = dest.to_str().unwrap().to_string();
        async move { client.put(&body[..], &dest).await }
    });

    // An echo connection through the relay: what a terminal's socket is.
    let port = echo_server().await;
    let (mut app, accepted) = socket_pair().await;
    tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        async move { client.tunnel(accepted, "127.0.0.1", port).await }
    });
    // Let the copy fill everything it can fill first.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut worst = Duration::ZERO;
    let mut during_copy = 0;
    for i in 0..12u8 {
        let sent = Instant::now();
        app.write_all(&[i]).await.unwrap();
        let mut back = [0u8; 1];
        tokio::time::timeout(Duration::from_secs(10), app.read_exact(&mut back))
            .await
            .expect("a keystroke got no echo in 10 s")
            .unwrap();
        assert_eq!(back[0], i);
        if !copy.is_finished() {
            during_copy += 1;
            worst = worst.max(sent.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(during_copy >= 5, "the copy ended too soon to test against");
    assert_eq!(copy.await.unwrap().unwrap(), COPY as u64);
    let copy_took = copy_started.elapsed();
    assert!(
        copy_took > Duration::from_secs(3),
        "the link was not throttled; the test proved nothing"
    );
    // One window (256 KiB) can be ahead of a keystroke: a sixteenth of this
    // copy, plus the pipes' own buffers. Held up behind the copy itself, the
    // first echoes would take most of it. Measured against the copy and not
    // the clock: a loaded machine slows both.
    assert!(
        worst < copy_took / 3,
        "an echo took {worst:?} behind a copy of {copy_took:?}"
    );
    assert_eq!(std::fs::metadata(&dest).unwrap().len(), COPY as u64);
}

#[tokio::test]
async fn both_ends_settle_on_the_newest_version_they_share() {
    // A newer app against an older remote binary, then the reverse.
    for (client_hello, relay_hello) in [(hello(1, 3), hello(1, 1)), (hello(1, 1), hello(1, 3))] {
        let ((cr, cw), (sr, sw)) = pipe();
        let _served = tokio::spawn(serve_with(sr, sw, relay_hello, Targets::of_install(None)));
        let client = Client::connect_with(cr, cw, client_hello).await.unwrap();
        assert_eq!(client.version, 1);
        let out = client
            .exec(&command("echo hi", "echo hi"), None, CAP, CAP)
            .await
            .unwrap();
        assert_eq!(text(&out.stdout).trim(), "hi");
    }
}

#[tokio::test]
async fn versions_that_do_not_meet_fail_on_both_ends_with_a_plain_message() {
    for (client_hello, relay_hello) in [(hello(2, 3), hello(1, 1)), (hello(1, 1), hello(2, 3))] {
        let ((cr, cw), (sr, sw)) = pipe();
        let served = tokio::spawn(serve_with(sr, sw, relay_hello, Targets::of_install(None)));
        let err = Client::connect_with(cr, cw, client_hello)
            .await
            .err()
            .expect("mismatched versions connected");
        assert!(err.contains("relay protocol mismatch"), "{err}");
        let relay = served.await.unwrap().unwrap_err();
        assert!(relay.contains("relay protocol mismatch"), "{relay}");
    }
}

/// A hand-driven peer: exchanges hellos with whatever is on the other end
/// and then speaks raw frames.
struct Raw {
    reader: ReadHalf<DuplexStream>,
    writer: WriteHalf<DuplexStream>,
}

impl Raw {
    async fn hello(half: Half) -> Raw {
        Raw::hello_as(half, Hello::ours()).await
    }

    /// [`Raw::hello`] announcing `ours`.
    async fn hello_as((mut reader, mut writer): Half, ours: Hello) -> Raw {
        writer.write_all(&ours.to_frame().encode()).await.unwrap();
        let frame = read_frame(&mut reader, MAX_DATA).await.unwrap().unwrap();
        assert_eq!(frame.kind, Kind::Hello);
        Raw { reader, writer }
    }

    async fn send(&mut self, frame: Frame) {
        self.writer.write_all(&frame.encode()).await.unwrap();
    }

    async fn next(&mut self) -> Option<Frame> {
        tokio::time::timeout(
            Duration::from_secs(10),
            read_frame(&mut self.reader, MAX_DATA),
        )
        .await
        .expect("no frame in 10 s")
        .ok()
        .flatten()
    }
}

#[tokio::test]
async fn the_relay_refuses_any_stream_that_would_listen_and_keeps_serving() {
    let (client_side, (sr, sw)) = pipe();
    let _served = tokio::spawn(serve(sr, sw));
    let mut raw = Raw::hello(client_side).await;
    let mut id = 0;
    for kind in ["listen", "bind", "accept", "forward-remote"] {
        id += 1;
        let open = format!(r#"{{"kind":"{kind}","host":"0.0.0.0","port":2222}}"#);
        raw.send(Frame::new(Kind::Open, id, open.into_bytes()))
            .await;
        let answer = raw.next().await.unwrap();
        assert_eq!((answer.kind, answer.stream), (Kind::Reset, id), "{kind}");
        let reset: Reset = serde_json::from_slice(&answer.payload).unwrap();
        assert!(
            reset.reason.contains("does not support"),
            "{}",
            reset.reason
        );
    }
    // Still alive, and still answering.
    raw.send(Frame::new(Kind::Ping, 0, 7u64.to_be_bytes().to_vec()))
        .await;
    let pong = raw.next().await.unwrap();
    assert_eq!(
        (pong.kind, pong.payload),
        (Kind::Pong, 7u64.to_be_bytes().to_vec())
    );
}

#[tokio::test]
async fn a_second_hello_ends_the_relay() {
    // One connection is one client. Something introducing itself again on
    // an established connection is not served.
    let (client_side, (sr, sw)) = pipe();
    let served = tokio::spawn(serve(sr, sw));
    let mut raw = Raw::hello(client_side).await;
    raw.send(Hello::ours().to_frame()).await;
    let err = tokio::time::timeout(Duration::from_secs(10), served)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.contains("second hello"), "{err}");
    assert!(raw.next().await.is_none(), "the relay closed its output");
}

#[tokio::test]
async fn a_client_that_sends_past_its_window_is_cut_off() {
    let (client_side, (sr, sw)) = pipe();
    let served = tokio::spawn(serve(sr, sw));
    let mut raw = Raw::hello(client_side).await;
    // A command that never reads its stdin. Credit still comes back for what
    // the OS pipe to it holds (64 KiB on Linux, a page or so on Windows), so
    // the flood goes far past the window plus any pipe.
    let open = serde_json::json!({"kind": "exec", "command": sleeper(), "stdin": true});
    raw.send(Frame::new(Kind::Open, 1, open.to_string().into_bytes()))
        .await;
    let chunk = vec![0u8; MAX_DATA as usize];
    let frames = (WINDOW + (4 << 20)) / MAX_DATA;
    let flood = async {
        for _ in 0..frames {
            if raw
                .writer
                .write_all(&Frame::new(Kind::Data, 1, chunk.clone()).encode())
                .await
                .is_err()
            {
                break;
            }
        }
    };
    let (_, ended) = tokio::join!(flood, async {
        tokio::time::timeout(Duration::from_secs(20), served)
            .await
            .unwrap()
            .unwrap()
    });
    let err = ended.unwrap_err();
    assert!(err.contains("past its window"), "{err}");
}

#[tokio::test]
async fn a_sender_stops_at_the_window_until_credit_comes_back() {
    // The other end takes an upload and never grants credit.
    let ((cr, cw), relay_side) = pipe();
    let (client, mut raw) = tokio::join!(
        async { Client::connect(cr, cw).await.unwrap() },
        Raw::hello(relay_side)
    );
    let body = vec![1u8; 2 * WINDOW as usize];
    let put = tokio::spawn(async move { client.put(&body[..], "anywhere").await });
    let open = raw.next().await.unwrap();
    assert_eq!(open.kind, Kind::Open);
    raw.send(Frame::new(Kind::Opened, open.stream, Vec::new()))
        .await;
    let mut received = 0u32;
    while received < WINDOW {
        let frame = raw.next().await.unwrap();
        assert_eq!(frame.kind, Kind::Data);
        assert!(frame.payload.len() <= MAX_DATA as usize);
        received += frame.payload.len() as u32;
    }
    assert_eq!(received, WINDOW, "exactly one window was sent");
    // A quiet stretch, not a deadline: a slow machine can only make it pass.
    // What fails it is a frame, and the frame counts below are exact.
    let more = tokio::time::timeout(
        Duration::from_millis(400),
        read_frame(&mut raw.reader, MAX_DATA),
    )
    .await;
    assert!(more.is_err(), "data arrived without credit");
    // One frame's worth of credit buys exactly one more frame.
    raw.send(Frame::new(
        Kind::Window,
        open.stream,
        MAX_DATA.to_be_bytes().to_vec(),
    ))
    .await;
    assert_eq!(raw.next().await.unwrap().payload.len(), MAX_DATA as usize);
    put.abort();
}

#[tokio::test]
async fn data_past_the_receive_ceiling_resets_its_stream_and_the_connection_reads_on() {
    // A relay end whose consumers never take a byte.
    let ((reader, writer), (sr, sw)) = pipe();
    let ours = Hello::ours();
    let (mux, mut accepted) = Mux::start(Role::Relay, sr, sw, &ours, &ours);
    let held = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Some(stream) = accepted.recv().await {
            held.push(stream);
        }
    });
    let mut raw = Raw { reader, writer };
    let open = br#"{"kind":"put","path":"x"}"#.to_vec();
    let chunk = vec![0u8; MAX_DATA as usize];
    // As many full windows as the ceiling holds, each on a stream of its own.
    let full = (MAX_BUFFERED / WINDOW as usize) as u32;
    for id in 1..=full {
        raw.send(Frame::new(Kind::Open, id, open.clone())).await;
        for _ in 0..WINDOW / MAX_DATA {
            raw.send(Frame::new(Kind::Data, id, chunk.clone())).await;
        }
    }
    // One more stream, well inside its own window, is over the ceiling.
    let over = full + 1;
    raw.send(Frame::new(Kind::Open, over, open.clone())).await;
    raw.send(Frame::new(Kind::Data, over, chunk.clone())).await;
    let answer = raw.next().await.unwrap();
    assert_eq!((answer.kind, answer.stream), (Kind::Reset, over));
    let reset: Reset = serde_json::from_slice(&answer.payload).unwrap();
    assert!(
        reset.reason.contains("too much undelivered data"),
        "{}",
        reset.reason
    );
    // Nothing was taken in the meantime, and the connection still reads:
    // the frames every other stream waits for keep arriving.
    raw.send(Frame::new(Kind::Ping, 0, 9u64.to_be_bytes().to_vec()))
        .await;
    let pong = raw.next().await.unwrap();
    assert_eq!(
        (pong.kind, pong.payload),
        (Kind::Pong, 9u64.to_be_bytes().to_vec())
    );
    assert!(mux.closed_reason().is_none());
    assert_eq!(mux.stream_count(), full as usize);
    held.abort();
}

#[tokio::test]
async fn a_peer_that_asks_for_answers_and_reads_none_is_cut_off() {
    let (client_side, (sr, sw)) = pipe();
    let mut served = tokio::spawn(serve(sr, sw));
    let mut raw = Raw::hello(client_side).await;
    // Every PING is owed a PONG. The peer never reads one: they fill the
    // pipe, then the relay's queue, and the queue has an end.
    let ping = Frame::new(Kind::Ping, 0, 1u64.to_be_bytes().to_vec()).encode();
    let flood = async {
        for _ in 0..1_000_000 {
            if raw.writer.write_all(&ping).await.is_err() {
                break;
            }
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            biased;
            ended = &mut served => ended,
            () = flood => (&mut served).await,
        }
    })
    .await
    .expect("the relay kept queueing answers")
    .unwrap();
    let err = ended.unwrap_err();
    assert!(err.contains("stopped reading"), "{err}");
}

#[tokio::test]
async fn a_relay_that_tries_to_open_a_stream_ends_the_connection() {
    // Streams start at the client only: nothing on the remote can reach
    // back into the machine that connected.
    let ((cr, cw), relay_side) = pipe();
    let (client, mut raw) = tokio::join!(
        async { Client::connect(cr, cw).await.unwrap() },
        Raw::hello(relay_side)
    );
    let open = br#"{"kind":"tcp","host":"127.0.0.1","port":22}"#;
    raw.send(Frame::new(Kind::Open, 2, open.to_vec())).await;
    let why = tokio::time::timeout(Duration::from_secs(10), client.closed())
        .await
        .unwrap();
    assert!(why.contains("tried to open a stream"), "{why}");
}

/// The relay ends a connection whose stream ids go backwards ("stream id N is
/// not new"). Streams opened at the same instant from different threads (a
/// page load through a forward, a poll beside a click) must therefore reach
/// it in id order: taking an id and queueing its OPEN is one step.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn streams_opened_at_once_from_several_threads_arrive_in_id_order() {
    const THREADS: usize = 8;
    const EACH: usize = 500;
    let ((cr, cw), relay_side) = pipe();
    let (client, mut raw) = tokio::join!(
        async { Client::connect(cr, cw).await.unwrap() },
        Raw::hello(relay_side)
    );
    let client = std::sync::Arc::new(client);
    let start = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
    let openers: Vec<_> = (0..THREADS)
        .map(|_| {
            let client = std::sync::Arc::clone(&client);
            let start = std::sync::Arc::clone(&start);
            tokio::task::spawn_blocking(move || {
                start.wait();
                for _ in 0..EACH {
                    // Dropped at once; its RESET follows its OPEN.
                    let _ = client.mux().open(&Open::Tcp {
                        host: "127.0.0.1".into(),
                        port: 9,
                    });
                }
            })
        })
        .collect();
    let (mut last, mut opens) = (0, 0);
    while opens < THREADS * EACH {
        let frame = raw.next().await.expect("the client hung up");
        if frame.kind == Kind::Open {
            assert!(
                frame.stream > last,
                "stream {} reached the relay after stream {last}",
                frame.stream
            );
            last = frame.stream;
            opens += 1;
        }
    }
    for opener in openers {
        opener.await.unwrap();
    }
}

#[tokio::test]
async fn streams_past_the_limit_are_refused_one_by_one() {
    let (client, _served) = connected().await;
    let client = std::sync::Arc::new(client);
    // A listener that accepts and holds every connection open.
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        // Each connection is held open until its client closes it.
        while let Ok((mut sock, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut sink = Vec::new();
                let _ = sock.read_to_end(&mut sink).await;
            });
        }
    });
    let mut apps = Vec::new();
    for _ in 0..MAX_STREAMS {
        let (app, accepted) = socket_pair().await;
        apps.push(app);
        tokio::spawn({
            let client = std::sync::Arc::clone(&client);
            async move { client.tunnel(accepted, "127.0.0.1", port).await }
        });
    }
    // Wait until the relay holds them all.
    for _ in 0..200 {
        if client.mux().stream_count() == MAX_STREAMS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_app, accepted) = socket_pair().await;
    let err = client
        .tunnel(accepted, "127.0.0.1", port)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StreamError::Refused(why) if why.contains("too many streams")),
        "{err}"
    );
    // Closing one makes room again.
    apps.pop();
    for _ in 0..200 {
        if client.mux().stream_count() < MAX_STREAMS {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let out = client
        .exec(&command("echo room", "echo room"), None, CAP, CAP)
        .await
        .unwrap();
    assert_eq!(text(&out.stdout).trim(), "room");
}

#[tokio::test]
async fn ping_answers_on_a_live_connection_and_fails_on_a_dead_one() {
    let (client, served) = connected().await;
    client.ping().await.unwrap();
    served.abort();
    let _ = served.await;
    // The relay's tasks keep the pipe open until its side is torn down;
    // shutting our end is what a killed ssh looks like.
    client.shutdown("the link dropped");
    let err = client.ping().await.unwrap_err();
    assert!(err.contains("the link dropped"), "{err}");
    let err = client
        .exec(&command("true", "ver >NUL"), None, CAP, CAP)
        .await
        .unwrap_err();
    assert!(matches!(err, StreamError::Lost(_)), "{err}");
}

// --- Terminals ------------------------------------------------------------------

#[tokio::test]
async fn a_client_never_asks_an_older_relay_for_a_terminal() {
    // The relay end is driven by hand and announces version 1 only, as a
    // chimaera from before terminals does.
    let (client_side, relay_side) = pipe();
    let raw = tokio::spawn(Raw::hello_as(relay_side, hello(1, 1)));
    let client = Client::connect(client_side.0, client_side.1).await.unwrap();
    let mut raw = raw.await.unwrap();
    assert_eq!(client.version, 1);
    assert!(!client.has_terminals());
    let err = client.pty(80, 24, "xterm-256color").await.err().unwrap();
    assert!(
        matches!(&err, StreamError::Refused(why) if why.contains("no terminals")),
        "{err}"
    );
    // Nothing went out for it: the next frame the relay sees is the ping.
    let ping = tokio::spawn(async move { client.ping().await });
    let frame = raw.next().await.unwrap();
    assert_eq!(frame.kind, Kind::Ping, "{frame:?}");
    raw.send(Frame::new(Kind::Pong, 0, frame.payload)).await;
    assert!(ping.await.unwrap().is_ok());
}

#[tokio::test]
async fn an_older_client_still_gets_every_other_stream_and_no_terminal() {
    // A client from before terminals agrees on version 1 with this relay
    // and is served as before.
    let ((cr, cw), (sr, sw)) = pipe();
    let _served = tokio::spawn(serve(sr, sw));
    let client = Client::connect_with(cr, cw, hello(1, 1)).await.unwrap();
    assert_eq!(client.version, 1);
    let out = client
        .exec(&command("echo hi", "echo hi"), None, CAP, CAP)
        .await
        .unwrap();
    assert_eq!(text(&out.stdout).trim(), "hi");

    // And a terminal asked for on a version-1 connection anyway is answered
    // as a relay of that version answers a kind it does not know.
    let (client_side, (sr, sw)) = pipe();
    let _served = tokio::spawn(serve(sr, sw));
    let mut raw = Raw::hello_as(client_side, hello(1, 1)).await;
    let open = br#"{"kind":"pty","cols":80,"rows":24,"term":"xterm"}"#;
    raw.send(Frame::new(Kind::Open, 1, open.to_vec())).await;
    let answer = raw.next().await.unwrap();
    assert_eq!((answer.kind, answer.stream), (Kind::Reset, 1));
    let reset: Reset = serde_json::from_slice(&answer.payload).unwrap();
    assert!(
        reset.reason.contains("does not support"),
        "{}",
        reset.reason
    );
    raw.send(Frame::new(Kind::Ping, 0, 9u64.to_be_bytes().to_vec()))
        .await;
    assert_eq!(raw.next().await.unwrap().kind, Kind::Pong);
}

#[cfg(windows)]
#[tokio::test]
async fn a_relay_on_windows_refuses_a_terminal_and_keeps_serving() {
    let (client, _served) = connected().await;
    assert!(client.has_terminals());
    let err = client.pty(80, 24, "xterm").await.err().unwrap();
    assert!(
        matches!(&err, StreamError::Refused(why) if why.contains("no terminals")),
        "{err}"
    );
    assert!(client.ping().await.is_ok());
}

/// What a terminal has printed so far, collected as it arrives.
#[cfg(unix)]
struct Screen {
    text: std::sync::Arc<std::sync::Mutex<String>>,
    _reader: tokio::task::JoinHandle<()>,
}

#[cfg(unix)]
impl Screen {
    fn of(child: &mut super::client::PtyChild) -> Screen {
        let mut output = child.output.take().unwrap();
        let text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let reader = tokio::spawn({
            let text = std::sync::Arc::clone(&text);
            async move {
                let mut buf = vec![0u8; 16 * 1024];
                while let Ok(n) = output.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    text.lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        });
        Screen {
            text,
            _reader: reader,
        }
    }

    /// Wait until `found` finds something in what was printed.
    async fn until<T>(&self, what: &str, found: impl Fn(&str) -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(it) = found(&self.text.lock().unwrap()) {
                return it;
            }
            if started.elapsed() > Duration::from_secs(20) {
                panic!(
                    "no {what} in 20 s; the terminal printed: {:?}",
                    self.text.lock().unwrap()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait for `needle` to be printed.
    async fn shows(&self, needle: &str) {
        self.until(needle, |t| t.contains(needle).then_some(()))
            .await
    }
}

/// The first `<prefix><digits>` printed: what `echo <prefix>$$` prints, and
/// not the typed line's own echo (`<prefix>$$`).
#[cfg(unix)]
fn number_after(text: &str, prefix: &str) -> Option<u32> {
    text.match_indices(prefix).find_map(|(at, _)| {
        let digits: String = text[at + prefix.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    })
}

#[cfg(unix)]
#[tokio::test]
async fn a_terminal_carries_bytes_both_ways_at_its_size_and_reports_the_exit() {
    let (client, _served) = connected().await;
    let mut child = client.pty(91, 27, "xterm-256color").await.unwrap();
    let screen = Screen::of(&mut child);
    child
        .write(b"stty size; echo \"t=$TERM\"; tty; echo m$((6*7))m\n")
        .await
        .unwrap();
    screen.shows("m42m").await;
    let shown = screen.text.lock().unwrap().clone();
    assert!(shown.contains("27 91"), "{shown}");
    assert!(shown.contains("t=xterm-256color"), "{shown}");
    // A real terminal, not a pipe.
    assert!(!shown.contains("not a tty"), "{shown}");
    // The shell leads its own session (`ps -o sid` is procps's).
    if cfg!(target_os = "linux") {
        child
            .write(b"[ \"$(ps -o sid= -p $$ | tr -d ' ')\" = \"$$\" ] && echo lead$((1+1))er\n")
            .await
            .unwrap();
        screen.shows("lead2er").await;
    }
    child.write(b"exit 3\n").await.unwrap();
    let close = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("the shell did not end")
        .unwrap();
    assert_eq!(close.code, Some(3));
    assert_eq!(client.mux().stream_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_terminal_takes_a_new_size() {
    let (client, _served) = connected().await;
    let mut child = client.pty(80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    child.write(b"echo r$((1))eady\n").await.unwrap();
    screen.shows("r1eady").await;
    // The size is the pty's own (the kernel tells the foreground job with
    // SIGWINCH), so what `stty` reads is what the client sent.
    child.resize(132, 43);
    child.write(b"stty size; echo d$((2))one\n").await.unwrap();
    screen.shows("d2one").await;
    let shown = screen.text.lock().unwrap().clone();
    assert!(shown.contains("43 132"), "{shown}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_terminal_the_client_drops_is_hung_up() {
    let (client, _served) = connected().await;
    let mut child = client.pty(80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    child.write(b"echo pid-$$\n").await.unwrap();
    let shell = screen
        .until("the shell's pid", |t| number_after(t, "pid-"))
        .await;
    assert!(chimaera_core::proc::pid_alive(shell));
    drop(child);
    assert!(gone(shell).await, "the shell {shell} outlived its stream");
    assert_eq!(client.mux().stream_count(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn the_relay_hangs_its_terminals_up_when_its_input_closes() {
    let (client, served) = connected().await;
    let mut child = client.pty(80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    child.write(b"echo pid-$$\n").await.unwrap();
    let shell = screen
        .until("the shell's pid", |t| number_after(t, "pid-"))
        .await;
    client.shutdown("test");
    let ended = tokio::time::timeout(Duration::from_secs(10), served)
        .await
        .expect("the relay kept running after its input closed")
        .unwrap();
    assert_eq!(ended, Ok(()));
    assert!(gone(shell).await, "the shell {shell} outlived the relay");
    assert!(child.wait().await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn a_terminal_moves_more_than_a_window_each_way() {
    let (client, _served) = connected().await;
    let mut child = client.pty(80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-pty-bulk");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("typed.txt");
    // In: 40 000 short lines typed into `cat`, several windows' worth, with
    // the terminal's echo of each coming back at the same time. They go in
    // once the shell is running the command line: typed while it is still
    // starting up, macOS's login `/bin/sh` and its line editor lose a few.
    child
        .write(format!("stty -echo; echo r$((1))eady; cat > '{}'\n", file.display()).as_bytes())
        .await
        .unwrap();
    screen.shows("r1eady").await;
    let lines: Vec<u8> = (0..40_000u32)
        .flat_map(|i| format!("{i:08}\n").into_bytes())
        .collect();
    assert!(lines.len() > WINDOW as usize);
    child.write(&lines).await.unwrap();
    // ^D ends `cat`'s input.
    child.write(&[4]).await.unwrap();
    child
        .write(format!("wc -l < '{}' | tr -d ' ' | sed 's/^/n=/'\n", file.display()).as_bytes())
        .await
        .unwrap();
    screen.shows("n=40000").await;
    // Out: more than a window printed at once arrives whole. macOS PTYs
    // can expand LF to CR CR LF under load. Disable output processing and
    // write the exact CR LF payload so the test measures the relay alone.
    child
        .write(b"stty echo; yes | head -n 150000 | tr -d '\\n' | wc -c | tr -d ' ' | sed 's/^/c=/'; stty -opost; awk 'BEGIN { for (i=0; i<120000; i++) printf \"y\\r\\n\" }'; stty opost; echo e$((9))nd\n")
        .await
        .unwrap();
    screen.shows("e9nd").await;
    let shown = screen.text.lock().unwrap().clone();
    assert!(
        shown.contains("c=150000"),
        "{}",
        &shown[..shown.len().min(400)]
    );
    let payload = "y\r\n".repeat(120_000);
    assert!(payload.len() > WINDOW as usize);
    assert!(shown.contains(&payload), "the relay changed the payload");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_copy_does_not_hold_up_a_terminal() {
    // As `a_large_copy_does_not_hold_up_interactive_traffic`, with a
    // keystroke the pty itself echoes.
    const RATE: usize = 1024 * 1024;
    const COPY: usize = 4 * 1024 * 1024;
    let (client_out, throttle_in) = tokio::io::duplex(16 * 1024);
    let (throttle_out, relay_in) = tokio::io::duplex(16 * 1024);
    let (relay_out, client_in) = tokio::io::duplex(16 * 1024);
    tokio::spawn(throttle(throttle_in, throttle_out, RATE));
    let _served = tokio::spawn(serve(relay_in, relay_out));
    let client = std::sync::Arc::new(Client::connect(client_in, client_out).await.unwrap());

    let mut child = client.pty(80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    // `cat` echoes nothing itself; what comes back is the line
    // discipline's echo of each key, the moment it is typed.
    child
        .write(b"stty raw echo; echo r$((1))eady; exec cat >/dev/null\n")
        .await
        .unwrap();
    screen.shows("r1eady").await;

    let dir = chimaera_core::test_support::temp_path("chimaera-relay-pty-hol");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("big.bin");
    let body = vec![0x5Au8; COPY];
    let copy_started = Instant::now();
    let copy = tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        let dest = dest.to_str().unwrap().to_string();
        async move { client.put(&body[..], &dest).await }
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut worst = Duration::ZERO;
    let mut during_copy = 0;
    for i in 0..12u8 {
        let key = format!("<k{i:02}>");
        let sent = Instant::now();
        child.write(key.as_bytes()).await.unwrap();
        screen.shows(&key).await;
        if !copy.is_finished() {
            during_copy += 1;
            worst = worst.max(sent.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(during_copy >= 5, "the copy ended too soon to test against");
    assert_eq!(copy.await.unwrap().unwrap(), COPY as u64);
    let copy_took = copy_started.elapsed();
    assert!(
        copy_took > Duration::from_secs(3),
        "the link was not throttled; the test proved nothing"
    );
    assert!(
        worst < copy_took / 3,
        "a keystroke's echo took {worst:?} behind a copy of {copy_took:?}"
    );
}

// --- Output after exit, bulk share, local failures --------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn output_still_on_a_slow_link_when_the_command_exits_arrives_whole() {
    // The relay's downlink carries 96 KiB/s. The command prints two windows
    // and exits once its pipe has taken the last of it, with more than a
    // window still to cross the link: seconds of output that is still
    // moving, which must arrive before the stream closes.
    const RATE: usize = 96 * 1024;
    const PRINTED: usize = 512 * 1024;
    let (client_out, relay_in) = tokio::io::duplex(16 * 1024);
    let (relay_out, throttle_in) = tokio::io::duplex(16 * 1024);
    let (throttle_out, client_in) = tokio::io::duplex(16 * 1024);
    tokio::spawn(throttle(throttle_in, throttle_out, RATE));
    let _served = tokio::spawn(serve(relay_in, relay_out));
    let client = Client::connect(client_in, client_out).await.unwrap();
    let started = Instant::now();
    let out = client
        .exec(
            &command(
                // 16 bytes a line.
                "yes 0123456789abcde | head -n 32768",
                r#"powershell -NoProfile -Command "[Console]::Out.Write('x' * 524288)""#,
            ),
            None,
            CAP,
            CAP,
        )
        .await
        .unwrap();
    assert!(
        started.elapsed() > Duration::from_secs(3),
        "the link was not throttled; the test proved nothing"
    );
    assert_eq!(out.close.code, Some(0), "{}", text(&out.stderr));
    assert_eq!(out.stdout.len(), PRINTED);
}

#[cfg(unix)]
#[tokio::test]
async fn a_background_process_holding_the_pipes_does_not_hold_the_command() {
    let (client, _served) = connected().await;
    // The background `sleep` keeps the command's stdout open long after
    // the command has exited, with nothing more to say.
    let started = Instant::now();
    let out = tokio::time::timeout(
        Duration::from_secs(20),
        client.exec(&command("sleep 30 & echo $!; exit 5", ""), None, CAP, CAP),
    )
    .await
    .expect("the stream waited for the background process")
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(out.close.code, Some(5));
    let pid: i32 = text(&out.stdout).trim().parse().unwrap();
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    );
}

/// A pump that reads `chunk` bytes every `every` and spends `sending` on
/// each, forever: a background process that never stops printing.
fn chatty(
    output: &super::Output,
    chunk: usize,
    sending: Duration,
    every: Duration,
) -> tokio::task::JoinHandle<()> {
    let output = output.clone();
    tokio::spawn(async move {
        loop {
            {
                let _sending = output.sending(chunk);
                tokio::time::sleep(sending).await;
            }
            tokio::time::sleep(every).await;
        }
    })
}

#[tokio::test]
async fn a_writer_that_never_goes_quiet_is_cut_at_the_exit_budget() {
    // Prints more often than the budget: a timer restarted on each chunk
    // would never fire.
    let output = super::Output::default();
    let mut pumps = super::Pumps::default();
    pumps.push(chatty(
        &output,
        16,
        Duration::from_millis(5),
        Duration::from_millis(50),
    ));
    let started = Instant::now();
    let drained = tokio::time::timeout(
        Duration::from_secs(10),
        output.drained(&mut pumps, Duration::from_millis(500), 1024 * 1024),
    )
    .await
    .expect("a writer that never went quiet held the stream open");
    assert!(!drained);
    assert!(started.elapsed() >= Duration::from_millis(500));

    // One that keeps the link full (always waiting for credit) is cut once
    // it is past the tail.
    let output = super::Output::default();
    let mut pumps = super::Pumps::default();
    pumps.push(chatty(
        &output,
        1024,
        Duration::from_millis(50),
        Duration::ZERO,
    ));
    let drained = tokio::time::timeout(
        Duration::from_secs(10),
        output.drained(&mut pumps, Duration::from_millis(500), 4 * 1024),
    )
    .await
    .expect("a writer that kept the link full held the stream open");
    assert!(!drained);
}

#[tokio::test]
async fn the_last_output_waiting_for_credit_outlasts_the_exit_budget() {
    // The command's own tail, held up by a slow link for longer than the
    // budget, then sent: the pump ends by itself and nothing is cut.
    let output = super::Output::default();
    let mut pumps = super::Pumps::default();
    let slow = output.clone();
    pumps.push(tokio::spawn(async move {
        let _sending = slow.sending(64 * 1024);
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }));
    // Let the pump take its bytes before the exit is seen.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let drained = tokio::time::timeout(
        Duration::from_secs(10),
        output.drained(&mut pumps, Duration::from_millis(500), 1024 * 1024),
    )
    .await
    .expect("drained");
    assert!(drained, "the tail was cut while it waited for credit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_interactive_streams_do_not_starve_a_copy() {
    // A tunnel stream keeps the client's 1 MiB/s uplink full of interactive
    // frames for four seconds (an upload through the UI). A copy started
    // meanwhile still gets its turns: it ends long before the flood does.
    const RATE: usize = 1024 * 1024;
    const FLOOD: usize = 4 * 1024 * 1024;
    const COPY: usize = 64 * 1024;
    let (client_out, throttle_in) = tokio::io::duplex(16 * 1024);
    let (throttle_out, relay_in) = tokio::io::duplex(16 * 1024);
    let (relay_out, client_in) = tokio::io::duplex(16 * 1024);
    tokio::spawn(throttle(throttle_in, throttle_out, RATE));
    let _served = tokio::spawn(serve(relay_in, relay_out));
    let client = std::sync::Arc::new(Client::connect(client_in, client_out).await.unwrap());

    // Where the flood lands, counting what has arrived.
    let sink = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = sink.local_addr().unwrap().port();
    let landed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    tokio::spawn({
        let landed = std::sync::Arc::clone(&landed);
        async move {
            while let Ok((mut sock, _)) = sink.accept().await {
                let landed = std::sync::Arc::clone(&landed);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    while let Ok(n) = sock.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        landed.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            }
        }
    });
    let (mut app, accepted) = socket_pair().await;
    tokio::spawn({
        let client = std::sync::Arc::clone(&client);
        async move { client.tunnel(accepted, "127.0.0.1", port).await }
    });
    tokio::spawn(async move {
        let _ = app.write_all(&vec![0x33u8; FLOOD]).await;
        // Held open until the flood has landed.
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(app);
    });
    // The flood has the uplink before the copy starts.
    tokio::time::sleep(Duration::from_millis(300)).await;

    let dir = chimaera_core::test_support::temp_path("chimaera-relay-bulk-share");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("small.bin");
    let copied = tokio::time::timeout(
        Duration::from_secs(30),
        client.put(&vec![0x5Au8; COPY][..], dest.to_str().unwrap()),
    )
    .await
    .expect("the copy never finished")
    .unwrap();
    assert_eq!(copied, COPY as u64);
    let at_copy = landed.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        at_copy < FLOOD / 2,
        "the copy waited for the flood: {at_copy} of {FLOOD} bytes had landed"
    );
    // And the flood was really on the link (it ends, all of it).
    let started = Instant::now();
    while landed.load(std::sync::atomic::Ordering::SeqCst) < FLOOD {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the flood never landed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_local_read_failure_in_a_copy_is_not_the_relays_refusal() {
    struct Failing;
    impl tokio::io::AsyncRead for Failing {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("the disk went away")))
        }
    }
    let (client, _served) = connected().await;
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-put-local");
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("never.bin");
    let err = client
        .put(Failing, dest.to_str().unwrap())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StreamError::Local(why) if why.contains("the disk went away")),
        "{err:?}"
    );
    // The relay took the reset: nothing was put in place.
    assert!(client.ping().await.is_ok());
    assert!(!dest.exists());
}

// --- A command on a terminal -------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn a_command_on_a_terminal_reports_its_output_and_exit() {
    let (client, _served) = connected().await;
    let line = crate::sh_wrap("[ -t 1 ] && echo on-a-tty; echo err >&2; exit 6");
    let mut child = client.pty_running(&line, 200, 40, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    let close = tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .expect("the command did not end")
        .unwrap();
    assert_eq!(close.code, Some(6));
    // Its stderr too, as `ssh -tt` merges it.
    screen.shows("on-a-tty").await;
    screen.shows("err").await;
    assert_eq!(client.mux().stream_count(), 0);
}

/// The relay process that
/// `a_command_on_a_terminal_is_hung_up_when_the_relay_is_killed` starts and
/// kills: this test binary, serving one client over the socket the test
/// names (its stdout is the test harness's). Without one it does nothing.
#[cfg(unix)]
const RELAY_SOCKET_ENV: &str = "CHIMAERA_TEST_RELAY_SOCKET";

#[cfg(unix)]
#[test]
#[ignore = "a fixture: another test runs it as a process of its own"]
fn relay_process_fixture() {
    let Some(socket) = std::env::var_os(RELAY_SOCKET_ENV) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let sock = tokio::net::UnixStream::connect(&socket).await.unwrap();
        let (read, write) = sock.into_split();
        let _ = serve(read, write).await;
    });
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_on_a_terminal_is_hung_up_when_the_relay_is_killed() {
    let dir = chimaera_core::test_support::temp_path("chimaera-relay-killed");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("r.sock");
    let marker = dir.join("hung-up");
    let job = dir.join("job.sh");
    // What `srun` does with a hangup: takes it as the end of the job.
    std::fs::write(
        &job,
        "trap 'echo hup > \"$1\"; exit 0' HUP\necho ready\nwhile :; do sleep 1; done\n",
    )
    .unwrap();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let mut relay = chimaera_core::proc::command(std::env::current_exe().unwrap());
    relay
        .args([
            "relay::tests::relay_process_fixture",
            "--exact",
            "--ignored",
            "--test-threads=1",
        ])
        .env(RELAY_SOCKET_ENV, &socket)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut relay = relay.spawn().unwrap();
    let (sock, _) = tokio::time::timeout(Duration::from_secs(60), listener.accept())
        .await
        .expect("the relay process never connected")
        .unwrap();
    let (read, write) = sock.into_split();
    let client = Client::connect(read, write).await.unwrap();
    // Run as an attached job is: wrapped, through the account's shell, on a
    // terminal of its own.
    let line = crate::sh_wrap(&format!("sh '{}' '{}'", job.display(), marker.display()));
    let mut child = client.pty_running(&line, 80, 24, "xterm").await.unwrap();
    let screen = Screen::of(&mut child);
    screen.shows("ready").await;
    // Killed outright: none of the relay's own cleanup runs. What hangs the
    // job up is the kernel, closing the dead relay's side of the terminal.
    relay.kill().unwrap();
    let _ = relay.wait();
    let started = Instant::now();
    while !marker.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the job was not hung up when its relay was killed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let said = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let said = std::fs::read_to_string(&marker).unwrap_or_default();
            if !said.trim().is_empty() {
                return said;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(said.trim(), "hup");
    assert!(child.wait().await.is_err());
}
