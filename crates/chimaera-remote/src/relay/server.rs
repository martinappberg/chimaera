//! `chimaera relay`: the remote end of the one ssh connection.
//!
//! It serves exactly the client on its stdin/stdout and nothing else. What it
//! must never become is a service: it has no listening socket, no second
//! client, no timers and no work of its own. Idle, it sleeps in `read`. When
//! its stdin closes it hangs up what it started and exits.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chimaera_core::proc::ProcessTree;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::mpsc;

use super::frame::{agree, Close, Hello, Kind, Open};
use super::mux::{Event, Mux, Role, Stream, CLOSED};
use super::{bridge, drain, handshake, pump};

/// How long an outgoing connection may take (ssh's `ConnectTimeout`, which
/// bounded the same connect when sshd made it for `-L`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// After a command exits, how long its output pipes may stay open before the
/// stream is closed anyway. A background process that inherited them (an
/// agent started by a login profile) would otherwise hold the stream until
/// the client's deadline, though the command itself is long done.
const EXIT_DRAIN: Duration = Duration::from_secs(2);

/// Where a `tcp` stream may connect. sshd connects where a `-L` asks unless
/// the site's `sshd_config` says otherwise (`AllowTcpForwarding`,
/// `PermitOpen`); the relay is a process of the user's and those settings do
/// not reach it. So it is not a forwarder to anywhere. It connects to what
/// chimaera opens and refuses the rest:
///
/// - this machine's own loopback, an unprivileged port: the user's daemon;
/// - port 22 of any machine: the sshd of a login or compute node, the first
///   leg of the ssh that goes there;
/// - an unprivileged port on a node one of this account's job-hosts runs on,
///   as the cluster folder's `j/<job>/host.json` records it: a job's
///   job-host and the workspaces' daemons it starts.
pub(crate) struct Targets {
    /// The cluster folders this relay's install may hold (the release
    /// home's, and a dev home's one level down).
    cluster_dirs: Vec<PathBuf>,
    nodes: Mutex<Nodes>,
}

#[derive(Default)]
struct Nodes {
    known: HashSet<String>,
    read: Option<Instant>,
}

/// How soon the job folders may be read again for a node not seen in them.
/// A stream to a node whose job just started is asked for right after the
/// client read that same record, so one fresh read finds it.
const NODES_REREAD: Duration = Duration::from_secs(2);

impl Targets {
    /// For the relay installed at `exe` (`<home>/bin/chimaera`, or the
    /// relay copy beside it).
    pub(crate) fn of_install(exe: Option<&Path>) -> Self {
        let home = exe.and_then(Path::parent).and_then(Path::parent);
        Targets {
            cluster_dirs: home
                .map(|home| vec![home.join("cluster"), home.join("data").join("cluster")])
                .unwrap_or_default(),
            nodes: Mutex::default(),
        }
    }

    fn here() -> Self {
        Self::of_install(std::env::current_exe().ok().as_deref())
    }

    /// Whether `host:port` is one of the places above. Reads the job
    /// folders (a network filesystem) for a node it has not seen: call it
    /// off the reactor.
    pub(crate) fn allows(&self, host: &str, port: u16) -> bool {
        if port == 22 {
            return true;
        }
        if port < 1024 {
            return false;
        }
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if loopback {
            return true;
        }
        let node = host.to_ascii_lowercase();
        let mut nodes = lock(&self.nodes);
        if nodes.known.contains(&node) {
            return true;
        }
        if nodes.read.is_some_and(|at| at.elapsed() < NODES_REREAD) {
            return false;
        }
        nodes.read = Some(Instant::now());
        for dir in &self.cluster_dirs {
            nodes
                .known
                .extend(chimaera_core::cluster::job_host_nodes(dir));
        }
        nodes.known.contains(&node)
    }
}

/// The process trees of running execs, so all of them can be hung up when
/// the connection ends, before the handler tasks get to run.
type Trees = Arc<Mutex<HashMap<u64, Arc<ProcessTree>>>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Serve one client over `reader`/`writer` until the connection ends.
/// `Ok` is a clean end (the client closed it); `Err` says what went wrong.
pub async fn serve<R, W>(reader: R, writer: W) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    serve_with(reader, writer, Hello::ours(), Targets::here()).await
}

/// [`serve`] announcing `ours` (tests use it to stand in for another
/// version).
pub(crate) async fn serve_with<R, W>(
    mut reader: R,
    mut writer: W,
    ours: Hello,
    targets: Targets,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let theirs = handshake(&mut reader, &mut writer, &ours).await?;
    agree(&ours, &theirs)?;
    let (mux, mut opened) = Mux::start(Role::Relay, reader, writer, &ours, &theirs);
    let trees: Trees = Arc::default();
    let targets = Arc::new(targets);
    let mut next_tree = 0u64;
    let why = loop {
        tokio::select! {
            why = mux.closed() => break why,
            Some((stream, open)) = opened.recv() => {
                next_tree += 1;
                match open {
                    Open::Exec { command, stdin } => {
                        tokio::spawn(exec(stream, command, stdin, Arc::clone(&trees), next_tree));
                    }
                    Open::Tcp { host, port } => {
                        tokio::spawn(tcp(stream, host, port, Arc::clone(&targets)));
                    }
                    Open::Put { path } => {
                        tokio::spawn(put(stream, path));
                    }
                }
            }
        }
    };
    // The connection is gone: hang up everything still running, as sshd's
    // closed session would. A daemon started through the relay has left its
    // group (`serve --daemonize` makes its own session) and is not reached.
    for (_, tree) in lock(&trees).drain() {
        tree.hangup();
    }
    if why == CLOSED {
        Ok(())
    } else {
        Err(why)
    }
}

/// The command line, run the way sshd runs `ssh host <command>`: through the
/// user's login shell. Callers already wrap their scripts for that
/// (`sh -c '…'`), so a command means the same over either transport.
fn shell(command: &str) -> Command {
    #[cfg(unix)]
    {
        let shell = std::env::var_os("SHELL")
            .filter(|s| std::path::Path::new(s).is_absolute())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut cmd = Command::new(shell);
        cmd.arg("-c").arg(command);
        // Its own process group: the handle a hangup needs.
        cmd.process_group(0);
        cmd
    }
    #[cfg(windows)]
    {
        // Not a supported remote (the connect scripts are POSIX sh), but the
        // relay still runs commands faithfully where it is started: through
        // cmd.exe, in a job that ends with the stream.
        let mut cmd = Command::new("cmd.exe");
        cmd.raw_arg("/D /S /C").raw_arg(format!("\"{command}\""));
        cmd.creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS);
        cmd
    }
}

fn close_of(status: std::io::Result<std::process::ExitStatus>) -> Close {
    let Ok(status) = status else {
        return Close {
            code: Some(255),
            ..Close::default()
        };
    };
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status);
    #[cfg(not(unix))]
    let signal = None;
    Close {
        code: status.code(),
        signal,
        bytes: None,
    }
}

async fn exec(mut stream: Stream, command: String, stdin: bool, trees: Trees, key: u64) {
    let tx = stream.tx();
    let mut cmd = shell(&command);
    cmd.stdin(if stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            tx.reset(&format!("could not run the command: {e}"));
            return;
        }
    };
    let tree = child
        .id()
        .and_then(|pid| ProcessTree::adopt(pid).ok())
        .map(Arc::new);
    if let Some(tree) = &tree {
        lock(&trees).insert(key, Arc::clone(tree));
    }
    tx.opened();

    let mut pumps = Vec::new();
    if let Some(out) = child.stdout.take() {
        pumps.push(tokio::spawn(pump(out, tx.clone(), Kind::Data)));
    }
    if let Some(err) = child.stderr.take() {
        pumps.push(tokio::spawn(pump(err, tx.clone(), Kind::DataErr)));
    }
    // Stdin is fed by its own task, so a command that never reads it cannot
    // keep this loop from seeing a RESET.
    let mut feed = child.stdin.take().map(|pipe| {
        let (queue, queued) = mpsc::unbounded_channel::<Vec<u8>>();
        (queue, tokio::spawn(feed_stdin(queued, pipe, tx.clone())))
    });

    let status = loop {
        tokio::select! {
            status = child.wait() => break status,
            event = stream.recv() => match event {
                Some(Event::Data(bytes)) => match &feed {
                    Some((queue, _)) => { let _ = queue.send(bytes); }
                    None => tx.grant(bytes.len()),
                },
                Some(Event::Eof) => feed = None,
                // The client gave up on the command, or went away: hang up,
                // which is what a closed ssh session does to its command.
                Some(Event::Reset(_) | Event::Close(_)) | None => {
                    if let Some(tree) = &tree {
                        tree.hangup();
                    }
                    lock(&trees).remove(&key);
                    for pump in &pumps {
                        pump.abort();
                    }
                    if let Some((_, task)) = feed {
                        task.abort();
                    }
                    // Reaped in the background so no zombie outlives it.
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                    });
                    return;
                }
                Some(_) => {}
            },
        }
    };
    lock(&trees).remove(&key);
    if let Some((_, task)) = feed.take() {
        task.abort();
    }
    let aborts: Vec<_> = pumps.iter().map(|p| p.abort_handle()).collect();
    let drained = async {
        for pump in pumps {
            let _ = pump.await;
        }
    };
    if tokio::time::timeout(EXIT_DRAIN, drained).await.is_err() {
        for abort in aborts {
            abort.abort();
        }
    }
    tx.close(&close_of(status)).await;
}

async fn tcp(stream: Stream, host: String, port: u16, targets: Arc<Targets>) {
    let tx = stream.tx();
    let allowed = tokio::task::spawn_blocking({
        let host = host.clone();
        move || targets.allows(&host, port)
    });
    if !allowed.await.unwrap_or(false) {
        tx.reset(&format!(
            "the relay does not connect to {host}:{port}: only to this host's own ports, \
             a node's sshd, and the nodes this account's jobs run on"
        ));
        return;
    }
    let connect = TcpStream::connect((host.as_str(), port));
    let sock = match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok(sock)) => sock,
        Ok(Err(e)) => {
            tx.reset(&format!("could not connect to {host}:{port}: {e}"));
            return;
        }
        Err(_) => {
            tx.reset(&format!("connecting to {host}:{port} timed out"));
            return;
        }
    };
    tx.opened();
    bridge(stream, sock, Role::Relay).await;
}

/// Where a `put` writes: an absolute path as given, a relative one under the
/// home directory (what `scp host:path` means).
fn put_path(path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        return path;
    }
    chimaera_core::paths::home_dir()
        .unwrap_or_default()
        .join(path)
}

/// The file a `put` to `path` is written to before it has all arrived:
/// beside the target, so the rename that finishes it stays on one
/// filesystem, and named for this relay and this copy alone.
fn staged_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".part-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

/// A copy lands in a file of its own and takes the target's name only once
/// every byte is written: a copy cut short leaves the target as it was, and
/// a file something is reading or running is replaced, never truncated.
async fn put(mut stream: Stream, path: String) {
    let tx = stream.tx();
    let target = put_path(&path);
    let path = staged_path(&target);
    let file = match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
    {
        Ok(file) => file,
        Err(e) => {
            tx.reset(&format!("could not write {}: {e}", target.display()));
            return;
        }
    };
    tx.opened();
    let (queue, queued) = mpsc::unbounded_channel();
    let mut writer = tokio::spawn(drain(queued, file, tx.clone()));
    let mut queue = Some(queue);
    loop {
        tokio::select! {
            event = stream.recv() => match event {
                Some(Event::Data(bytes)) => match &queue {
                    Some(queue) => { let _ = queue.send(bytes); }
                    None => tx.grant(bytes.len()),
                },
                Some(Event::Eof) => queue = None,
                // An abandoned copy leaves no partial file behind.
                Some(Event::Reset(_) | Event::Close(_)) | None => {
                    writer.abort();
                    let _ = writer.await;
                    let _ = tokio::fs::remove_file(&path).await;
                    return;
                }
                Some(_) => {}
            },
            written = &mut writer => {
                match written {
                    Ok(Ok(bytes)) => match tokio::fs::rename(&path, &target).await {
                        Ok(()) => {
                            tx.close(&Close { code: Some(0), signal: None, bytes: Some(bytes) }).await;
                        }
                        Err(e) => {
                            tx.reset(&format!("could not put {} in place: {e}", target.display()));
                            let _ = tokio::fs::remove_file(&path).await;
                        }
                    },
                    Ok(Err(e)) => {
                        tx.reset(&format!("writing {} failed: {e}", target.display()));
                        let _ = tokio::fs::remove_file(&path).await;
                    }
                    Err(_) => {}
                }
                return;
            }
        }
    }
}

/// Write the client's stdin data to the command; its stdin closes when the
/// queue ends. A command may close its stdin early: what the client still
/// sends is taken and credited all the same, or its writer would stall.
async fn feed_stdin(
    mut queued: mpsc::UnboundedReceiver<Vec<u8>>,
    mut pipe: tokio::process::ChildStdin,
    tx: super::mux::StreamTx,
) {
    use tokio::io::AsyncWriteExt;
    let mut open = true;
    while let Some(chunk) = queued.recv().await {
        if open && pipe.write_all(&chunk).await.is_err() {
            open = false;
        }
        tx.grant(chunk.len());
    }
}
