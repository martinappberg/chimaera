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

use chimaera_core::proc::{ProcessTree, TreePolicy};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::mpsc;

use super::frame::{agree, Close, Hello, Kind, Open, PTY_VERSION};
use super::mux::{Event, Mux, Role, Stream, CLOSED, UNSUPPORTED};
use super::{bridge, drain, handshake, pump_watched, Output, Pumps};

/// How long an outgoing connection may take (ssh's `ConnectTimeout`, which
/// bounded the same connect when sshd made it for `-L`).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// After a command exits, how long in all its output pipes may stay open
/// before the stream is closed anyway, quiet or not. A background process
/// that inherited them (an agent started by a login profile) would otherwise
/// hold the stream until the client's deadline, though the command itself is
/// long done. Time spent sending the first [`EXIT_TAIL`] bytes (on a slow
/// link, waiting for credit) does not count: see [`Output::drained`].
pub(crate) const EXIT_DRAIN: Duration = Duration::from_secs(2);

/// How much output read after a command exits may take as long as the link
/// needs: more than a pipe or a pty holds, so the command's own last output
/// is never cut off, and anything past it is a background process's.
pub(crate) const EXIT_TAIL: u64 = 1024 * 1024;

/// After the connection ends, how long the copies it cut off get to remove
/// their staged files before the relay exits anyway. (No such bound in this
/// crate's tests, where it would only make a stalled machine a failure.)
const PUT_CLEANUP: Duration = Duration::from_secs(if cfg!(test) { 600 } else { 5 });

/// A staged file nothing has written to for this long has no copy behind
/// it: a client gives up a copy that moved no byte for two minutes.
const STAGED_ABANDONED: Duration = Duration::from_secs(60 * 60);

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
    cluster_dirs: Arc<Vec<PathBuf>>,
    /// The least time between two reads of the job folders.
    reread: Duration,
    nodes: Mutex<Nodes>,
    /// Held by the one stream that is waiting to read the job folders, or
    /// reading them; the others asking for an unknown node queue behind it.
    reading: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Nodes {
    known: HashSet<String>,
    /// Reads of the job folders begun so far.
    reads: u64,
    read: Option<Instant>,
}

/// How soon the job folders (a network filesystem) may be read again. A
/// stream to a node not seen in them is never refused from an older read: it
/// waits out what is left of this and is answered from a read made after it
/// was asked for, so a job that started a moment ago is found.
const NODES_REREAD: Duration = Duration::from_secs(2);

/// Why a `tcp` stream is not connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Not a port the relay connects to on that machine.
    Port,
    /// An unprivileged port on a machine that is none of this account's
    /// job nodes, by a read of the job folders made for this very stream.
    Node,
}

impl Refusal {
    fn text(self, host: &str, port: u16) -> String {
        const WHERE: &str = "only to this host's own ports, a node's sshd, and the nodes this \
                             account's jobs run on";
        match self {
            Refusal::Port => format!("the relay does not connect to {host}:{port}: {WHERE}"),
            Refusal::Node => format!(
                "the relay does not connect to {host}:{port}: {WHERE}, and {host} is not one of \
                 them. The records of this account's {} newest chimaera jobs, read just now, \
                 name no job on it; if its job has only just started, try again",
                chimaera_core::cluster::BROWSE_MAX_JOBS
            ),
        }
    }
}

impl Targets {
    /// For the relay installed at `exe` (`<home>/bin/chimaera`, or the
    /// relay copy beside it).
    pub(crate) fn of_install(exe: Option<&Path>) -> Self {
        let home = exe.and_then(Path::parent).and_then(Path::parent);
        Targets {
            cluster_dirs: Arc::new(
                home.map(|home| vec![home.join("cluster"), home.join("data").join("cluster")])
                    .unwrap_or_default(),
            ),
            reread: NODES_REREAD,
            nodes: Mutex::default(),
            reading: tokio::sync::Mutex::default(),
        }
    }

    fn here() -> Self {
        Self::of_install(std::env::current_exe().ok().as_deref())
    }

    /// [`Targets::of_install`] with another least time between reads, so a
    /// test of the waiting does not take seconds.
    #[cfg(test)]
    pub(crate) fn rereading_every(mut self, reread: Duration) -> Self {
        self.reread = reread;
        self
    }

    /// Reads of the job folders begun so far.
    #[cfg(test)]
    pub(crate) fn reads(&self) -> u64 {
        lock(&self.nodes).reads
    }

    /// Whether `host:port` is one of the places above. The stream counts
    /// as asked for when this is called, not when the answer is first
    /// awaited.
    pub(crate) fn allows<'a>(
        &'a self,
        host: &str,
        port: u16,
    ) -> impl std::future::Future<Output = Result<(), Refusal>> + 'a {
        let known = self.known(host, port);
        async move {
            match known {
                Ok(answer) => answer,
                Err((node, seen)) => self.read_for(node, seen).await,
            }
        }
    }

    /// The answer when no read is needed for it; else the node to look for
    /// and how many reads had begun.
    fn known(&self, host: &str, port: u16) -> Result<Result<(), Refusal>, (String, u64)> {
        if port == 22 {
            return Ok(Ok(()));
        }
        if port < 1024 {
            return Ok(Err(Refusal::Port));
        }
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if loopback {
            return Ok(Ok(()));
        }
        let node = host.to_ascii_lowercase();
        let nodes = lock(&self.nodes);
        if nodes.known.contains(&node) {
            return Ok(Ok(()));
        }
        Err((node, nodes.reads))
    }

    /// Answer for `node`, unknown when `seen` reads had begun, from a read
    /// that began later. A count, not a clock: whether a read began after
    /// the stream was asked for must not turn on telling two instants apart.
    async fn read_for(&self, node: String, seen: u64) -> Result<(), Refusal> {
        let _reading = self.reading.lock().await;
        let wait = {
            let nodes = lock(&self.nodes);
            if nodes.known.contains(&node) {
                return Ok(());
            }
            // Another stream's read began after this one was asked for and
            // did not find the node: it has the last word.
            if nodes.reads > seen {
                return Err(Refusal::Node);
            }
            nodes
                .read
                .map(|at| self.reread.saturating_sub(at.elapsed()))
        };
        if let Some(wait) = wait.filter(|wait| !wait.is_zero()) {
            tokio::time::sleep(wait).await;
        }
        {
            let mut nodes = lock(&self.nodes);
            nodes.reads += 1;
            nodes.read = Some(Instant::now());
        }
        let dirs = Arc::clone(&self.cluster_dirs);
        let read = tokio::task::spawn_blocking(move || {
            let nodes = dirs
                .iter()
                .map(|dir| chimaera_core::cluster::job_host_nodes(dir));
            nodes.flatten().collect::<Vec<_>>()
        });
        let found = read.await.unwrap_or_default();
        let mut nodes = lock(&self.nodes);
        nodes.known.extend(found);
        if nodes.known.contains(&node) {
            Ok(())
        } else {
            Err(Refusal::Node)
        }
    }
}

/// The process trees of running execs and terminals, so all of them can be
/// hung up when the connection ends, before the handler tasks get to run.
pub(crate) type Trees = Arc<Mutex<HashMap<u64, Arc<ProcessTree>>>>;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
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
    let version = agree(&ours, &theirs)?;
    let (mux, mut opened) = Mux::start(Role::Relay, reader, writer, &ours, &theirs);
    let trees: Trees = Arc::default();
    let targets = Arc::new(targets);
    let mut next_tree = 0u64;
    // The copies under way. Kept, unlike the other streams' tasks: each owns
    // a file that has to be gone before this process is.
    let mut puts = tokio::task::JoinSet::new();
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
                        puts.spawn(put(stream, path));
                    }
                    // Answered as a relay of the agreed version would: one
                    // that predates terminals does not know the kind.
                    Open::Pty { .. } if version < PTY_VERSION => stream.tx().reset(UNSUPPORTED),
                    Open::Pty { cols, rows, term, command } => {
                        tokio::spawn(super::pty::serve(
                            stream,
                            super::frame::Resize { cols, rows },
                            term,
                            command,
                            Arc::clone(&trees),
                            next_tree,
                        ));
                    }
                }
            }
            // Finished copies are let go as they end, so the set holds only
            // the ones still writing.
            Some(_) = puts.join_next() => {}
        }
    };
    // The connection is gone: hang up everything still running, as sshd's
    // closed session would. A daemon started through the relay has left its
    // group (`serve --daemonize` makes its own session) and is not reached.
    for (_, tree) in lock(&trees).drain() {
        tree.hangup();
    }
    // A copy the connection cut off removes what it had written, and the
    // caller ends the runtime as soon as this returns: wait for that here.
    // Bounded, because the file is on a network filesystem and the client is
    // gone; what a wait cut short leaves, the next relay's sweep removes.
    let cleaned = async { while puts.join_next().await.is_some() {} };
    let _ = tokio::time::timeout(PUT_CLEANUP, cleaned).await;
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
        let mut cmd = Command::from(chimaera_core::proc::command(shell));
        cmd.arg("-c").arg(command);
        cmd
    }
    #[cfg(windows)]
    {
        // Not a supported remote (the connect scripts are POSIX sh), but the
        // relay still runs commands faithfully where it is started: through
        // cmd.exe, in a job that ends with the stream.
        let mut cmd = Command::from(chimaera_core::proc::command("cmd.exe"));
        cmd.raw_arg("/D /S /C").raw_arg(format!("\"{command}\""));
        cmd
    }
}

pub(crate) fn close_of(status: std::io::Result<std::process::ExitStatus>) -> Close {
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
    // Its own tree: the handle a hangup needs.
    TreePolicy::default().prepare(cmd.as_std_mut());
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            tx.reset(&format!("could not run the command: {e}"));
            return;
        }
    };
    let tree = child
        .id()
        .and_then(|pid| TreePolicy::default().take(pid).ok())
        .map(Arc::new);
    if let Some(tree) = &tree {
        lock(&trees).insert(key, Arc::clone(tree));
    }
    tx.opened();

    let output = Output::default();
    let mut pumps = Pumps::default();
    if let Some(out) = child.stdout.take() {
        let (tx, output) = (tx.clone(), output.clone());
        pumps.push(tokio::spawn(async move {
            pump_watched(out, tx, Kind::Data, &output).await
        }));
    }
    if let Some(err) = child.stderr.take() {
        let (tx, output) = (tx.clone(), output.clone());
        pumps.push(tokio::spawn(async move {
            pump_watched(err, tx, Kind::DataErr, &output).await
        }));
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
                    pumps.stop();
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
    if !drain_after_exit(&mut stream, &output, &mut pumps).await {
        return;
    }
    tx.close(&close_of(status)).await;
}

/// After the command (or a terminal's shell) has exited: let its output
/// pumps finish, see [`Output::drained`], while the client may still reset
/// the stream. `false` when the stream or the connection ended first: the
/// pumps are stopped and there is nobody to close the stream for.
pub(crate) async fn drain_after_exit(
    stream: &mut Stream,
    output: &Output,
    pumps: &mut Pumps,
) -> bool {
    let tx = stream.tx();
    let drained = output.drained(pumps, EXIT_DRAIN, EXIT_TAIL);
    tokio::pin!(drained);
    loop {
        tokio::select! {
            _ = &mut drained => return true,
            event = stream.recv() => match event {
                // Nothing reads stdin any more: taken and credited, so the
                // client's sender is never left waiting.
                Some(Event::Data(bytes)) => tx.grant(bytes.len()),
                Some(Event::Reset(_) | Event::Close(_)) | None => return false,
                Some(_) => {}
            },
        }
    }
}

async fn tcp(stream: Stream, host: String, port: u16, targets: Arc<Targets>) {
    let tx = stream.tx();
    if let Err(refusal) = targets.allows(&host, port).await {
        tx.reset(&refusal.text(&host, port));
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

/// What marks a staged file's name: `<target>.part-<node>-<pid>-<n>`.
const STAGED: &str = ".part-";

/// This machine's node name as a staged file's name carries it. A home is
/// often shared by several login nodes, and a pid says which process only on
/// the node it runs on.
pub(crate) fn staged_node() -> String {
    chimaera_core::this_node()
        .unwrap_or_default()
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') => c,
            _ => '_',
        })
        .collect()
}

/// The file a `put` to `path` is written to before it has all arrived:
/// beside the target, so the rename that finishes it stays on one
/// filesystem, and named for this node, this relay and this copy alone. The
/// last number counts on from when this process started, not from zero: two
/// relays can share a node name and a pid (containers on one home), and
/// then it is what keeps their names apart.
fn staged_path(path: &Path) -> PathBuf {
    static NEXT: std::sync::OnceLock<AtomicU64> = std::sync::OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        AtomicU64::new(since.map_or(0, |since| since.as_nanos() as u64 >> 8))
    });
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        "{STAGED}{}-{}-{}",
        staged_node(),
        std::process::id(),
        next.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

/// What a staged file's name says: the target's name, and the node and pid
/// of the relay that wrote it. `None` for any other file.
fn staged_by(name: &str) -> Option<(&str, &str, u32)> {
    let (target, by) = name.rsplit_once(STAGED)?;
    let mut by = by.rsplitn(3, '-');
    by.next()?.parse::<u64>().ok()?;
    let pid = by.next()?.parse().ok()?;
    Some((target, by.next()?, pid))
}

/// Remove the staged files in `dir` that no relay is writing any more. A
/// copy cut short removes its own (see [`put`]), but a relay that was killed
/// outright, or one whose filesystem hung past [`PUT_CLEANUP`], removes
/// nothing, and each such file is a whole build on a home that may have a
/// quota. Dead is: written by a process of this node that is gone, or not
/// written to for [`STAGED_ABANDONED`] (the only test for another node's,
/// whose pids mean nothing here).
///
/// `of` keeps it to one target's files. Without it, every target's are
/// looked at, and so is what the bootstrap script stages a build in
/// (`<target>.new.<node>.<its shell's pid>`, or `<target>.new.<pid>` from an
/// older script, see [`super::bootstrap`]), which the script removes itself
/// unless a signal ends it mid-copy; its node is spelled unlike
/// [`staged_node`]'s (and an older one has none), so only its age counts. `own` says this process's own count as
/// dead too: true only before it has staged anything (its pid was a dead
/// relay's once). Reads a directory on a network filesystem: off the
/// reactor.
pub(crate) fn sweep_staged(dir: &Path, of: Option<&str>, own: bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let here = staged_node();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        // `gone`: its relay, on this node, is. `mine`: this process is
        // writing it, so its age is not asked (the file's time is the file
        // server's clock, and this node's may run ahead of it).
        let (gone, mine) = match (staged_by(name), of) {
            (Some((target, _, _)), Some(of)) if of != target => continue,
            (Some((_, node, pid)), _) if !here.is_empty() && node == here => {
                if pid == std::process::id() {
                    (own, !own)
                } else {
                    (!chimaera_core::proc::pid_alive(pid), false)
                }
            }
            (Some(_), _) => (false, false),
            (None, None) if bootstrap_staged(name) => (false, false),
            (None, _) => continue,
        };
        let abandoned = || {
            let written = entry.metadata().and_then(|meta| meta.modified()).ok();
            written
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|idle| idle > STAGED_ABANDONED)
        };
        if (gone || (!mine && abandoned())) && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Whether `name` is a file the bootstrap script stages a build in:
/// `<target>.new.<node>.<pid>`, or `<target>.new.<pid>` from a script that
/// predates the node in the name.
fn bootstrap_staged(name: &str) -> bool {
    let pid = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let node = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    name.rsplit_once(".new.")
        .is_some_and(|(_, by)| match by.rsplit_once('.') {
            Some((by_node, by_pid)) => node(by_node) && pid(by_pid),
            None => pid(by),
        })
}

/// [`sweep_staged`] over the folder this relay is installed in, where the
/// builds it is sent are staged. For the start of the process, before it has
/// staged anything.
pub(crate) fn sweep_staged_at_start() {
    let exe = std::env::current_exe().ok();
    if let Some(dir) = exe.as_deref().and_then(Path::parent) {
        sweep_staged(dir, None, true);
    }
}

/// Open the file a `put` to `target` is staged in. Older staged files of the
/// same target that nothing is writing are removed first, wherever the
/// target is.
async fn stage(target: &Path) -> std::io::Result<(tokio::fs::File, PathBuf)> {
    let swept = tokio::task::spawn_blocking({
        let target = target.to_path_buf();
        move || {
            if let (Some(dir), Some(name)) = (target.parent(), target.file_name()) {
                sweep_staged(dir, name.to_str(), false);
            }
        }
    });
    let _ = swept.await;
    let mut new = tokio::fs::OpenOptions::new();
    new.write(true).create_new(true);
    let mut tries = 0;
    loop {
        let path = staged_path(target);
        match new.open(&path).await {
            // A name that is taken is never taken over: whoever holds it
            // may be writing it, and would rename this copy into place half
            // done. The next name is tried instead.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 8 => tries += 1,
            opened => return Ok((opened?, path)),
        }
    }
}

/// A copy lands in a file of its own and takes the target's name only once
/// every byte is written: a copy cut short leaves the target as it was, and
/// a file something is reading or running is replaced, never truncated.
async fn put(mut stream: Stream, path: String) {
    let tx = stream.tx();
    let target = put_path(&path);
    let (file, path) = match stage(&target).await {
        Ok(staged) => staged,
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
                // An abandoned copy leaves no partial file behind. `None`
                // is the connection itself ending: `serve_with` waits for
                // this before it returns.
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
