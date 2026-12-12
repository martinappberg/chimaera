//! The one seam between "what a caller needs from a host" and "how the bytes
//! get there". Callers ask for a command's output ([`exec`]), a file copy
//! ([`upload`]), a local port forward ([`forward`], [`node_forward`]) or a
//! long-lived command ([`spawn`]); they never build an ssh command line.
//!
//! Three transports sit behind it, chosen per host alias ([`transport_kind`]):
//!
//! - **ControlMaster**: every call is its own `ssh`/`scp` process riding one
//!   OpenSSH master per host. The default on macOS and Linux.
//! - **Relay**: one long-lived `ssh` per host runs `chimaera relay`, and
//!   every call is a stream on it ([`crate::relay`]). The default on Windows,
//!   whose OpenSSH has no ControlMaster.
//! - **Direct**: every call is its own `ssh` login. The fallback when the
//!   relay cannot be used, and what asking for a ControlMaster gets on
//!   Windows, whose OpenSSH has none.
//!
//! A relay connection that cannot be raised, or that drops under a command,
//! is reported the way a failed `ssh` is: exit status 255 with ssh's own
//! stderr. The callers' checks for a refused sign-in, a cancelled prompt and
//! a dropped channel therefore read the same over every transport.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::relay::bootstrap::{self, Step};
use crate::relay::client::{Client, ExecChild, PtyChild, StreamError};
use crate::relay::frame::Close;
use crate::ssh_stdin::SshStdin;
use crate::{
    collect_child_bounded, ephemeral_port, fatal_ssh_failure, mux_prologue, node_leg,
    node_ssh_base, output_bounded, route_of, scp_cmd, sh_wrap, spawn_forward, ssh_base_via,
    ssh_opts, transport_command, Forward, Phase, RemoteHome, Route, StderrTail, TunnelPhaseError,
    ASKPASS_ALIAS_ENV, ASKPASS_CANCELLED, CHILD_STDERR_MAX_BYTES, CHILD_STDOUT_MAX_BYTES,
    SSH_ONESHOT_SECS,
};

/// How chimaera's ssh traffic to a host is carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    /// One OpenSSH ControlMaster per host; each call is an ssh process.
    ControlMaster,
    /// One ssh per host running `chimaera relay`; each call is a stream.
    Relay,
    /// One ssh login per call.
    Direct,
}

/// Overrides the transport for every host in this process:
/// `relay`, `controlmaster` or `direct`.
pub const TRANSPORT_ENV: &str = "CHIMAERA_SSH_TRANSPORT";

impl TransportKind {
    /// Parse a setting's value; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "relay" => Some(TransportKind::Relay),
            "controlmaster" => Some(TransportKind::ControlMaster),
            "direct" => Some(TransportKind::Direct),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TransportKind::ControlMaster => "controlmaster",
            TransportKind::Relay => "relay",
            TransportKind::Direct => "direct",
        }
    }

    /// What this platform runs when nothing says otherwise.
    pub fn platform_default() -> Self {
        if cfg!(windows) {
            TransportKind::Relay
        } else {
            TransportKind::ControlMaster
        }
    }

    /// The transport actually used for a request for `self`: Windows' OpenSSH
    /// has no ControlMaster, so asking for it there gets one login per call.
    fn usable(self) -> Self {
        if cfg!(windows) && self == TransportKind::ControlMaster {
            TransportKind::Direct
        } else {
            self
        }
    }
}

/// Per alias: the transport [`set_host_transport`] was told of since this
/// process started (`None` = no preference), ahead of the saved ones.
static HOST_KINDS: LazyLock<Mutex<HashMap<String, Option<TransportKind>>>> =
    LazyLock::new(Default::default);

/// Per alias: the transport its `hosts.json` entry asks for. The whole file
/// is read once per process, never under [`HOST_KINDS`]'s lock.
#[cfg(not(test))]
static SAVED_KINDS: std::sync::OnceLock<HashMap<String, TransportKind>> =
    std::sync::OnceLock::new();

#[cfg(not(test))]
fn saved_kinds() -> &'static HashMap<String, TransportKind> {
    if let Some(kinds) = SAVED_KINDS.get() {
        return kinds;
    }
    // Cold, and maybe on an async worker (a caller that did not go through
    // `learn_ssh_config` first): read the file where the runtime allows it.
    blocking(|| {
        SAVED_KINDS.get_or_init(|| {
            crate::hosts::HostsStore::load_default()
                .list()
                .into_iter()
                .filter_map(|entry| Some((entry.alias, entry.transport?)))
                .collect()
        })
    })
}

/// Run `f`, which blocks on the disk or the OS, from synchronous code that
/// an async task may be running: on a multi-threaded runtime's worker the
/// worker hands its other tasks off first (`block_in_place`), so the
/// reactor is not held up. Anywhere else (a blocking thread, a
/// current-thread runtime, no runtime) it simply runs.
pub(crate) fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Read the saved transports on a blocking thread, so the synchronous
/// [`transport_kind`] finds them in memory instead of reading the disk on an
/// async worker. [`learn_ssh_config`](crate::learn_ssh_config), which every
/// entry that dials awaits first, calls it.
pub(crate) async fn warm_saved_kinds() {
    #[cfg(not(test))]
    if SAVED_KINDS.get().is_none() {
        let _ = tokio::task::spawn_blocking(|| {
            saved_kinds();
        })
        .await;
    }
}

#[cfg(test)]
thread_local! {
    /// Test seam: the transport for every host on this thread.
    pub(crate) static TEST_KIND: std::cell::Cell<Option<TransportKind>> =
        const { std::cell::Cell::new(None) };
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// The transport chimaera's ssh traffic to `host` uses: the process-wide
/// [`TRANSPORT_ENV`], else the host's own `transport` setting in
/// `hosts.json`, else the platform's default.
pub fn transport_kind(host: &str) -> TransportKind {
    #[cfg(test)]
    {
        // Tests never read the developer's environment or host list. Without
        // an explicit choice they get what each platform did before the
        // relay existed, which is what the argv tests pin.
        let _ = host;
        TEST_KIND
            .with(|k| k.get())
            .unwrap_or(TransportKind::ControlMaster)
            .usable()
    }
    #[cfg(not(test))]
    {
        let env = std::env::var(TRANSPORT_ENV).ok();
        choose(env.as_deref(), || {
            let told = lock(&HOST_KINDS).get(host).copied();
            told.unwrap_or_else(|| saved_kinds().get(host).copied())
        })
    }
}

/// The transport for a host: the process-wide `env` value when it names
/// one, else the host's `saved` choice, else the platform's default —
/// always as this platform can run it.
fn choose(env: Option<&str>, saved: impl FnOnce() -> Option<TransportKind>) -> TransportKind {
    if let Some(value) = env.filter(|v| !v.trim().is_empty()) {
        match TransportKind::parse(value) {
            Some(kind) => return kind.usable(),
            None => tracing::warn!(
                "{TRANSPORT_ENV}={value:?} is not relay, controlmaster or direct; ignoring it"
            ),
        }
    }
    saved()
        .unwrap_or_else(TransportKind::platform_default)
        .usable()
}

/// Tell this process what `host`'s `transport` setting now is (the CLI and
/// the app call it after changing `hosts.json`). A relay connection already
/// up is left alone; it ends with its streams or when idle.
pub fn set_host_transport(host: &str, kind: Option<TransportKind>) {
    lock(&HOST_KINDS).insert(host.to_string(), kind);
}

/// An exit status with this code, as a finished process would report it.
pub(crate) fn exit_status(code: i32) -> ExitStatus {
    #[cfg(unix)]
    {
        std::os::unix::process::ExitStatusExt::from_raw((code & 0xff) << 8)
    }
    #[cfg(windows)]
    {
        std::os::windows::process::ExitStatusExt::from_raw(code as u32)
    }
}

/// How a relay stream's end reads as a process exit.
fn close_status(close: &Close) -> ExitStatus {
    match (close.code, close.signal) {
        (Some(code), _) => exit_status(code),
        #[cfg(unix)]
        (None, Some(signal)) => std::os::unix::process::ExitStatusExt::from_raw(signal & 0x7f),
        // The shell's convention where a status cannot carry a signal.
        #[cfg(not(unix))]
        (None, Some(signal)) => exit_status(128 + signal),
        (None, None) => exit_status(255),
    }
}

/// The exit status of a command the relay refused to start: the shell's own
/// "found but could not be run". Never 255, which means the connection.
pub(crate) const REFUSED_STATUS: i32 = 126;

/// What a failed `ssh` looks like to a caller: exit 255 and its stderr.
fn ssh_failed(stderr: String) -> Output {
    Output {
        status: exit_status(255),
        stdout: Vec::new(),
        stderr: stderr.into_bytes(),
    }
}

// --- Exec ---------------------------------------------------------------------

/// One remote command.
pub(crate) struct ExecSpec<'a> {
    /// The command line, as `ssh host <command>` takes it: the remote login
    /// shell runs it, so scripts come wrapped ([`sh_wrap`]).
    pub command: &'a str,
    /// Sent to the command's stdin, then closed. `None` = `/dev/null`.
    pub stdin: Option<&'a [u8]>,
    /// Never prompt: fail instead of asking for a password or code.
    pub batch: bool,
    /// Wall-clock bound on the command.
    pub secs: u64,
    /// What to call it in an error.
    pub what: &'a str,
}

impl<'a> ExecSpec<'a> {
    /// A plain command under the usual one-shot deadline.
    pub(crate) fn new(command: &'a str) -> Self {
        ExecSpec {
            command,
            stdin: None,
            batch: false,
            secs: SSH_ONESHOT_SECS,
            what: "ssh",
        }
    }

    pub(crate) fn stdin(mut self, stdin: &'a [u8]) -> Self {
        self.stdin = Some(stdin);
        self
    }

    pub(crate) fn secs(mut self, secs: u64) -> Self {
        self.secs = secs;
        self
    }

    pub(crate) fn what(mut self, what: &'a str) -> Self {
        self.what = what;
        self
    }

    /// Never prompt (see [`ExecSpec::batch`]).
    pub(crate) fn batch(mut self) -> Self {
        self.batch = true;
        self
    }
}

/// Run a command on `host` and collect its bounded output. `Err` means the
/// command could not be run or collected at all; a command that ran and
/// failed, and an ssh that could not connect, are an `Output` with a
/// non-zero status.
pub(crate) async fn exec(host: &str, spec: ExecSpec<'_>) -> anyhow::Result<Output> {
    let route = route_of(host);
    if transport_kind(host) == TransportKind::Relay {
        return relay_exec(host, &route, spec).await;
    }
    let mut cmd = if spec.batch {
        mux_prologue(host, &route)
    } else {
        ssh_base_via(host, &route)
    };
    cmd.arg(host).arg(spec.command);
    let Some(stdin) = spec.stdin else {
        return output_bounded(&mut cmd, spec.secs, spec.what).await;
    };
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().context("failed to run ssh")?;
    let mut pipe = child.stdin.take().context("ssh stdin was not piped")?;
    let body = stdin.to_vec();
    // Written while the output is read: a script that fills its stdout
    // before reading all of its stdin would otherwise deadlock against us.
    let writer = tokio::spawn(async move {
        let _ = pipe.write_all(&body).await;
        let _ = pipe.shutdown().await;
    });
    let out = collect_child_bounded(child, spec.secs, spec.what).await;
    writer.abort();
    out
}

async fn relay_exec(host: &str, route: &Route, spec: ExecSpec<'_>) -> anyhow::Result<Output> {
    let deadline = Duration::from_secs(spec.secs);
    let waited = || {
        anyhow!(
            "{} timed out after {}s waiting for the connection to {host}",
            spec.what,
            spec.secs
        )
    };
    let conn = if spec.batch {
        // A call that never prompts gets its connection inside its own
        // deadline, as a BatchMode ssh would: the wait behind another
        // caller's dial and a dial of its own both count.
        match tokio::time::timeout(deadline, relay_conn(host, route, true)).await {
            Ok(conn) => conn,
            Err(_) => return Err(waited()),
        }
    } else {
        // A call that may prompt waits its deadline for another caller's
        // dial (a first connect can sit in a sign-in or send a build for
        // minutes), then fails as a timed-out ssh does. A dial of its own
        // is outside the deadline: it has bounds of its own (the login, a
        // copy that still moves, the relay's start).
        let asked = Instant::now();
        match tokio::time::timeout(deadline, slot(host, route).lock_owned()).await {
            Ok(slot) => raise_in(slot, asked, host, route, false, None, &|_| {}).await,
            Err(_) => return Err(waited()),
        }
    };
    let conn = match conn {
        Ok(conn) => conn,
        Err(DialError::Ssh(stderr)) => return Ok(ssh_failed(stderr)),
        Err(DialError::Other(e)) => return Err(e),
    };
    let run = conn.client.exec(
        spec.command,
        spec.stdin,
        CHILD_STDOUT_MAX_BYTES,
        CHILD_STDERR_MAX_BYTES,
    );
    match tokio::time::timeout(Duration::from_secs(spec.secs), run).await {
        Ok(Ok(out)) => Ok(Output {
            status: close_status(&out.close),
            stdout: out.stdout,
            stderr: out.stderr,
        }),
        Ok(Err(StreamError::Limit(why) | StreamError::Local(why))) => {
            Err(anyhow!(why)).with_context(|| format!("failed to collect {}", spec.what))
        }
        // The connection is fine and the relay said no to this one command
        // (too many streams, a shell that could not be started). Not 255:
        // that is a dropped link, which callers retry and report as one.
        Ok(Err(StreamError::Refused(why))) => Ok(Output {
            status: exit_status(REFUSED_STATUS),
            stdout: Vec::new(),
            stderr: format!("the relay on {host} refused the command: {why}").into_bytes(),
        }),
        Ok(Err(StreamError::Lost(why))) => Ok(ssh_failed(conn.lost(&why))),
        // Dropping the exec resets its stream; the relay hangs the command up.
        Err(_) => bail!("{} timed out after {}s", spec.what, spec.secs),
    }
}

/// Copy a local file to `remote` on `host` (a path under the remote home, as
/// `scp host:path` reads it). A copy that failed is an `Output` with a
/// non-zero status and the reason on stderr. `secs` bounds an scp as a
/// whole; a copy over the relay is bounded by [`STALL_SECS`] instead.
pub(crate) async fn upload(
    host: &str,
    local: &Path,
    remote: &str,
    secs: u64,
) -> anyhow::Result<Output> {
    if transport_kind(host) != TransportKind::Relay {
        return output_bounded(
            scp_cmd(host).arg(local).arg(format!("{host}:{remote}")),
            secs,
            "scp",
        )
        .await;
    }
    let conn = match relay_conn(host, &route_of(host), false).await {
        Ok(conn) => conn,
        Err(DialError::Ssh(stderr)) => return Ok(ssh_failed(stderr)),
        Err(DialError::Other(e)) => return Err(e),
    };
    let file = tokio::fs::File::open(local)
        .await
        .with_context(|| format!("failed to read {}", local.display()))?;
    let size = file.metadata().await.map(|m| m.len()).unwrap_or_default();
    let moved = Arc::new(AtomicU64::new(0));
    let file = Counted {
        inner: file,
        moved: moved.clone(),
    };
    let what = format!("copying {} to {host}", local.display());
    let copy = conn.client.put(file, remote);
    match while_moving(&what, size, &moved, Duration::from_secs(STALL_SECS), copy).await {
        Some(Ok(_)) => Ok(Output {
            status: exit_status(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
        }),
        Some(Err(StreamError::Lost(why))) => Ok(ssh_failed(conn.lost(&why))),
        // This machine's disk, not the host: reported as the open above is.
        Some(Err(StreamError::Local(why))) => {
            Err(anyhow!(why)).with_context(|| format!("failed to read {}", local.display()))
        }
        Some(Err(e)) => Ok(Output {
            status: exit_status(1),
            stdout: Vec::new(),
            stderr: e.to_string().into_bytes(),
        }),
        None => bail!("the copy to {host} stalled: nothing moved for {STALL_SECS}s"),
    }
}

// --- Long-lived commands --------------------------------------------------------

/// A long-lived remote command with piped output (an attached job's `srun`).
/// Dropping it ends the command: the ssh child is killed, or the relay
/// stream is reset and the relay hangs the command up.
pub enum RemoteChild {
    Ssh(Child),
    Relay(RelayChild),
    /// The relay, on a live connection, would not start the command: a
    /// command that ended at once with [`REFUSED_STATUS`] and the reason on
    /// its stderr, as [`exec`] reports one. Never 255, which is the
    /// connection.
    Refused(Option<Vec<u8>>),
}

/// A relay stream standing in for a child process.
pub struct RelayChild {
    child: RelayStream,
    /// Keeps the connection from being closed as idle while this runs.
    _conn: Arc<Conn>,
}

/// How a relay runs a long-lived command: on pipes, or on a terminal of its
/// own (stdout and stderr merged, as `ssh -tt` gives them).
enum RelayStream {
    Pipes(ExecChild),
    Terminal(PtyChild),
}

/// One of a [`RemoteChild`]'s output pipes.
pub type RemotePipe = Box<dyn AsyncRead + Unpin + Send>;

impl RemoteChild {
    /// The local ssh process's pid; `None` over the relay, where there is no
    /// process per command.
    pub fn id(&self) -> Option<u32> {
        match self {
            RemoteChild::Ssh(child) => child.id(),
            RemoteChild::Relay(_) | RemoteChild::Refused(_) => None,
        }
    }

    /// Whether the command is a stream on the host's relay connection, so
    /// closing that connection ([`disconnect`]) ends it, where an ssh child
    /// ends with its own process. `false` for a command the relay refused:
    /// nothing is running.
    pub fn rides_relay_connection(&self) -> bool {
        matches!(self, RemoteChild::Relay(_))
    }

    pub fn take_stdout(&mut self) -> Option<RemotePipe> {
        match self {
            RemoteChild::Ssh(child) => child.stdout.take().map(|p| Box::new(p) as RemotePipe),
            RemoteChild::Relay(relay) => match &mut relay.child {
                RelayStream::Pipes(child) => child.stdout.take().map(|p| Box::new(p) as RemotePipe),
                RelayStream::Terminal(child) => {
                    child.output.take().map(|p| Box::new(p) as RemotePipe)
                }
            },
            RemoteChild::Refused(_) => None,
        }
    }

    /// `None` for a command on a terminal: its errors are in its stdout.
    pub fn take_stderr(&mut self) -> Option<RemotePipe> {
        match self {
            RemoteChild::Ssh(child) => child.stderr.take().map(|p| Box::new(p) as RemotePipe),
            RemoteChild::Relay(relay) => match &mut relay.child {
                RelayStream::Pipes(child) => child.stderr.take().map(|p| Box::new(p) as RemotePipe),
                RelayStream::Terminal(_) => None,
            },
            RemoteChild::Refused(why) => why
                .take()
                .map(|why| Box::new(std::io::Cursor::new(why)) as RemotePipe),
        }
    }

    /// Wait for the command to end. Over the relay a lost connection is an
    /// error, as a failed wait on a child would be.
    pub async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        match self {
            RemoteChild::Ssh(child) => child.wait().await,
            RemoteChild::Relay(relay) => {
                let ended = match &mut relay.child {
                    RelayStream::Pipes(child) => child.wait().await,
                    RelayStream::Terminal(child) => child.wait().await,
                };
                match ended {
                    Ok(close) => Ok(close_status(&close)),
                    Err(why) => Err(std::io::Error::other(why)),
                }
            }
            RemoteChild::Refused(_) => Ok(exit_status(REFUSED_STATUS)),
        }
    }

    /// End the command now.
    pub fn start_kill(&mut self) -> std::io::Result<()> {
        match self {
            RemoteChild::Ssh(child) => child.start_kill(),
            RemoteChild::Relay(relay) => {
                match &mut relay.child {
                    RelayStream::Pipes(child) => child.kill(),
                    RelayStream::Terminal(child) => child.kill(),
                }
                Ok(())
            }
            RemoteChild::Refused(_) => Ok(()),
        }
    }
}

/// The relay connection to `host` for a long-lived stream, dialing (and
/// asking the user to sign in) when there is none. A failed dial reads as
/// what ssh would have said.
async fn relay_for(host: &str) -> anyhow::Result<Arc<Conn>> {
    // A login-node terminal or an attached job may be the first thing this
    // process dials: the host's own ssh settings apply to it too.
    crate::learn_ssh_config(host).await;
    match relay_conn(host, &route_of(host), false).await {
        Ok(conn) => Ok(conn),
        Err(DialError::Ssh(stderr)) => bail!(
            "{}",
            fatal_ssh_failure(host, &stderr)
                .unwrap_or_else(|| format!("could not reach {host}: {}", last_line(&stderr)))
        ),
        Err(DialError::Other(e)) => Err(e),
    }
}

/// Start `command` on `host` and keep it attached to this process. `tty`
/// gives it a terminal, whose hangup is what ends the command when the
/// connection goes however it goes: ssh's (`-tt`), or over the relay a pty
/// stream's, which the kernel hangs up even when the relay is killed
/// outright. Without one, the relay hangs the command's process group up
/// itself, which a relay that dies without its cleanup never does. A relay
/// whose protocol predates terminals runs it on pipes.
pub(crate) async fn spawn(host: &str, command: &str, tty: bool) -> anyhow::Result<RemoteChild> {
    if transport_kind(host) == TransportKind::Relay {
        let conn = relay_for(host).await?;
        let started = if tty && conn.client.has_terminals() {
            let (cols, rows) = SPAWN_TERMINAL;
            conn.client
                .pty_running(command, cols, rows, TERMINAL_TERM)
                .await
                .map(RelayStream::Terminal)
        } else {
            conn.client.spawn(command).await.map(RelayStream::Pipes)
        };
        let child = match started {
            Ok(child) => child,
            Err(StreamError::Refused(why)) => {
                let why = format!("the relay on {host} refused the command: {why}\n");
                return Ok(RemoteChild::Refused(Some(why.into_bytes())));
            }
            Err(e) => bail!("{}", conn.lost(&e.to_string())),
        };
        return Ok(RemoteChild::Relay(RelayChild { child, _conn: conn }));
    }
    let mut cmd = crate::ssh_base(host);
    if tty {
        cmd.arg("-tt");
    }
    cmd.arg(host)
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(RemoteChild::Ssh(cmd.spawn().context("failed to run ssh")?))
}

fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("the connection failed")
        .to_string()
}

// --- Forwards -------------------------------------------------------------------

/// What holds a local port forward open: an `ssh -N -L` child, or a listener
/// in this process whose connections ride the relay.
pub(crate) enum ForwardChild {
    Ssh {
        /// Boxed: a Windows `Child` is some 300 bytes, the relay arm a few
        /// pointers.
        child: Box<Child>,
        _owned: Owned,
        /// The relay-carried first leg this ssh dials through, when it has
        /// one. Dropped with the child.
        _hop: Option<RelayForward>,
    },
    Relay(RelayForward),
}

impl std::fmt::Debug for ForwardChild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ForwardChild::Ssh { child, .. } => write!(f, "ssh forward (pid {:?})", child.id()),
            ForwardChild::Relay(_) => f.write_str("relay forward"),
        }
    }
}

impl From<Child> for ForwardChild {
    fn from(child: Child) -> Self {
        ForwardChild::Ssh {
            _owned: Owned::of(&child),
            child: Box::new(child),
            _hop: None,
        }
    }
}

impl ForwardChild {
    /// `Some(status)` once the forward is gone. An ssh mux client that
    /// handed its forward to a ControlMaster exits 0; a relay forward never
    /// reports success, because nothing else holds it.
    pub(crate) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self {
            ForwardChild::Ssh { child, .. } => child.try_wait(),
            ForwardChild::Relay(forward) => Ok(forward.ended().then(|| exit_status(255))),
        }
    }

    pub(crate) async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        match self {
            ForwardChild::Ssh { child, .. } => child.wait().await,
            ForwardChild::Relay(forward) => {
                forward.wait().await;
                Ok(exit_status(255))
            }
        }
    }

    pub(crate) fn start_kill(&mut self) -> std::io::Result<()> {
        match self {
            ForwardChild::Ssh { child, .. } => child.start_kill(),
            ForwardChild::Relay(forward) => {
                forward.stop();
                Ok(())
            }
        }
    }

    pub(crate) async fn kill(&mut self) -> std::io::Result<()> {
        match self {
            ForwardChild::Ssh { child, .. } => child.kill().await,
            ForwardChild::Relay(forward) => {
                forward.stop();
                Ok(())
            }
        }
    }
}

/// A listener on both loopbacks whose every connection becomes a `tcp`
/// stream to `host:port` as seen from the relay's machine. It ends when
/// stopped, dropped, or when the relay connection does.
///
/// [`RelayForward::hop`] is the other shape: the first leg of one ssh. It
/// listens on `127.0.0.1` only and stops listening at its first connection,
/// so the port is not a way to the node for anything else on this machine
/// for longer than that ssh takes to dial it.
pub(crate) struct RelayForward {
    done: watch::Receiver<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RelayForward {
    fn listen(conn: Arc<Conn>, local: u16, host: String, port: u16) -> std::io::Result<Self> {
        Self::start(conn, local, host, port, false)
    }

    /// The single-use listener an ssh dials as its first leg.
    fn hop(conn: Arc<Conn>, local: u16, host: String, port: u16) -> std::io::Result<Self> {
        Self::start(conn, local, host, port, true)
    }

    fn start(
        conn: Arc<Conn>,
        local: u16,
        host: String,
        port: u16,
        once: bool,
    ) -> std::io::Result<Self> {
        let bind = |addr: std::net::SocketAddr| -> std::io::Result<TcpListener> {
            let listener = std::net::TcpListener::bind(addr)?;
            listener.set_nonblocking(true)?;
            TcpListener::from_std(listener)
        };
        let v4 = bind((std::net::Ipv4Addr::LOCALHOST, local).into())?;
        // `ssh -L` listens on both loopbacks, and a browser tries `[::1]`
        // first for a `*.localhost` name. Like ssh, a failed IPv6 bind is a
        // warning: the host may have no IPv6 loopback at all.
        let v6 = if once {
            None
        } else {
            bind((std::net::Ipv6Addr::LOCALHOST, local).into())
                .map_err(|e| tracing::debug!("no [::1]:{local} listener for the forward: {e}"))
                .ok()
        };
        let mut v4 = Some(v4);
        let (done_tx, done) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut carried = JoinSet::new();
            loop {
                let accepted = tokio::select! {
                    _ = conn.client.closed() => break,
                    accepted = accept_on(v4.as_ref()) => accepted,
                    accepted = accept_on(v6.as_ref()) => accepted,
                    Some(_) = carried.join_next() => {
                        // A used hop whose one connection ended is over.
                        if v4.is_none() {
                            break;
                        }
                        continue;
                    }
                };
                match accepted {
                    Ok((sock, _)) => {
                        if once {
                            // Closed, not just unpolled: a second dial is
                            // refused by the OS.
                            v4 = None;
                        }
                        let conn = Arc::clone(&conn);
                        let host = host.clone();
                        carried.spawn(async move {
                            if let Err(e) = conn.client.tunnel(sock, &host, port).await {
                                tracing::debug!("forward to {host}:{port} failed: {e}");
                            }
                        });
                    }
                    // Out of descriptors, or a connection reset before it
                    // was accepted: not the listener's end.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
            // Dropping `carried` ends the connections it holds.
            drop(carried);
            let _ = done_tx.send(true);
        });
        Ok(RelayForward { done, task })
    }

    fn ended(&self) -> bool {
        *self.done.borrow() || self.task.is_finished()
    }

    async fn wait(&mut self) {
        // An error is the task gone without a word (aborted): ended too.
        let _ = self.done.wait_for(|done| *done).await;
    }

    fn stop(&self) {
        self.task.abort();
    }
}

impl Drop for RelayForward {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn accept_on(
    listener: Option<&TcpListener>,
) -> std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}

/// Forward `127.0.0.1:local` to `target_host:target_port` as seen from the
/// login host, along `route`. `batch` never prompts.
///
/// A local port that cannot be bound is a [`TunnelPhaseError`] (another port
/// may work); a host that cannot be reached is a plain error (no port will).
pub(crate) async fn forward(
    host: &str,
    route: &Route,
    local: u16,
    target_host: &str,
    target_port: u16,
    batch: bool,
    what: &str,
) -> anyhow::Result<Forward> {
    if transport_kind(host) != TransportKind::Relay {
        let mut cmd = ssh_base_via(host, route);
        if batch {
            cmd.args(["-o", "BatchMode=yes"]);
        }
        // Exit non-zero the instant the local bind fails instead of sitting
        // idle: a reconnect that reuses a not-quite-released port then fails
        // in <1s (caught by wait_for_port's early-exit branch) rather than
        // eating the full 15s timeout before the fresh-port retry.
        cmd.args(["-o", "ExitOnForwardFailure=yes"])
            .arg("-N")
            .arg("-L")
            .arg(format!("{local}:{target_host}:{target_port}"))
            .arg(host);
        return spawn_forward(cmd, what);
    }
    let conn = dialed(host, relay_conn(host, route, batch).await)?;
    let listener = RelayForward::listen(conn, local, target_host.to_string(), target_port)
        .map_err(|e| TunnelPhaseError(format!("could not listen on 127.0.0.1:{local}: {e}")))?;
    Ok(Forward {
        child: ForwardChild::Relay(listener),
        stderr: StderrTail::none(),
    })
}

/// A dial's result for a caller that reports failures in words.
fn dialed(host: &str, conn: Result<Arc<Conn>, DialError>) -> anyhow::Result<Arc<Conn>> {
    match conn {
        Ok(conn) => Ok(conn),
        // A cancelled sign-in is the user's answer, not an unreachable host.
        Err(DialError::Ssh(stderr)) if stderr.lines().any(|l| l.trim() == ASKPASS_CANCELLED) => {
            Err(anyhow!(ASKPASS_CANCELLED))
        }
        Err(DialError::Ssh(stderr)) => Err(anyhow!(fatal_ssh_failure(host, &stderr)
            .unwrap_or_else(|| format!("could not reach {host}: {}", last_line(&stderr))))),
        Err(DialError::Other(e)) => Err(e),
    }
}

/// The options that make an ssh dial a local port (a relay-carried pipe to
/// `node`'s sshd) while still checking `node`'s host key under its own name.
/// What `ProxyCommand ssh -W node:22` does over a ControlMaster, without a
/// second process and without a command line for cmd.exe to mangle.
fn hop_opts(port: u16, node: &str) -> Vec<String> {
    vec![
        "-o".into(),
        "HostName=127.0.0.1".into(),
        "-o".into(),
        format!("Port={port}"),
        "-o".into(),
        format!("HostKeyAlias={node}"),
        "-o".into(),
        "CheckHostIP=no".into(),
        // The alias's own ProxyJump/ProxyCommand already carried the login
        // connection; this leg starts from the loopback.
        "-o".into(),
        "ProxyCommand=none".into(),
    ]
}

/// The ssh-adopt rung: ssh into a job's compute node (`node_target` is
/// `user@node`) and forward `local` to the job's port there. Its first leg
/// is the login connection: a `-W` ProxyCommand over the ControlMaster, or a
/// relay-carried pipe to the node's sshd.
pub(crate) async fn node_forward(
    host: &str,
    route: &Route,
    node: &str,
    node_target: &str,
    local: u16,
    remote: u16,
) -> anyhow::Result<Forward> {
    let spec = format!("{local}:127.0.0.1:{remote}");
    if transport_kind(host) != TransportKind::Relay {
        let mut cmd = node_ssh_base(host, route);
        cmd.args(["-o", "ExitOnForwardFailure=yes"])
            .arg("-N")
            .arg("-L")
            .arg(spec)
            .arg(node_target);
        return spawn_forward(cmd, "node ssh tunnel");
    }
    // The login connection that can reach the node: a routed login node's
    // own, or the alias's (which a via-alias route rides anyway).
    let login = match route {
        Route::Node(_) => route.clone(),
        Route::Alias | Route::NodeViaAlias(_) => Route::Alias,
    };
    let conn = dialed(host, relay_conn(host, &login, false).await)?;
    let hop_port = ephemeral_port()?;
    let hop = RelayForward::hop(conn, hop_port, node.to_string(), 22)
        .map_err(|e| TunnelPhaseError(format!("could not open the hop to {node}: {e}")))?;
    let cmd = relay_node_ssh(host, hop_port, node, &spec, node_target);
    let mut forward = spawn_forward(cmd, "node ssh tunnel")?;
    if let ForwardChild::Ssh { _hop, .. } = &mut forward.child {
        *_hop = Some(hop);
    }
    Ok(forward)
}

/// The relay rung's node ssh: `-L spec` to `node_target`, its first leg the
/// hop listener on `hop_port`. The node leg's options are the ControlMaster
/// rung's ([`node_leg`]); only the first leg differs.
pub(crate) fn relay_node_ssh(
    host: &str,
    hop_port: u16,
    node: &str,
    spec: &str,
    node_target: &str,
) -> tokio::process::Command {
    let mut cmd = node_leg(host);
    cmd.args(hop_opts(hop_port, node));
    cmd.args(["-o", "ExitOnForwardFailure=yes", "-N", "-L"])
        .arg(spec)
        .arg(node_target);
    cmd
}

// --- Relay connections ------------------------------------------------------------

/// A long-lived ssh's processes, tied to this process's life on Windows.
///
/// `kill_on_drop` ends ssh itself, and only when the drop runs: an app that
/// is killed or crashes runs none. Windows then leaves `ssh.exe` running
/// (and what it started: a `ProxyCommand`, a `ProxyJump`'s own ssh) for as
/// long as its connection attempt or its session lasts, a forward's local
/// port with it. A job that ends when its last handle closes makes the
/// system end the whole tree with us, however we go. Elsewhere this holds
/// nothing.
#[derive(Default)]
pub(crate) struct Owned {
    /// Held, never used: closing it is the event.
    #[cfg(windows)]
    _tree: Option<chimaera_core::proc::ProcessTree>,
}

impl Owned {
    /// Take `child`, spawned a moment ago. A child that cannot be taken is
    /// left as it was: it still ends with its `Child`.
    pub(crate) fn of(child: &Child) -> Self {
        #[cfg(windows)]
        {
            let policy = chimaera_core::proc::TreePolicy {
                end_with_owner: true,
                ..chimaera_core::proc::TreePolicy::default()
            };
            let tree = child.id().and_then(|pid| {
                policy
                    .take(pid)
                    .map_err(|e| tracing::debug!("ssh {pid} is not tied to this process: {e}"))
                    .ok()
            });
            Owned { _tree: tree }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Owned {}
        }
    }
}

// --- Terminals ------------------------------------------------------------------

/// `TERM` for a terminal over the relay: what the local daemon's terminals
/// set, and what the window's terminal emulates.
const TERMINAL_TERM: &str = "xterm-256color";

/// The size of the terminal a [`spawn`] with `tty` runs on. Nothing draws
/// it: wide, so the command's lines are not wrapped into the output.
const SPAWN_TERMINAL: (u16, u16) = (500, 50);

/// Whether `host`'s relay connection carries terminals (both ends speak a
/// protocol with the `pty` stream). Raises the connection when there is
/// none, which may ask the user to sign in: once, and then every terminal
/// rides it. `false` means the host's chimaera predates terminals; the
/// caller falls back to an ssh login of the terminal's own.
pub async fn relay_has_terminals(host: &str) -> anyhow::Result<bool> {
    Ok(relay_for(host).await?.client.has_terminals())
}

/// The remote login shell on a terminal of `size`, a stream on `host`'s
/// relay connection, for [`crate::terminal_bridge::serve`]. The connection
/// stays up while the terminal is open; dropping the terminal's `hold`
/// hangs the shell up.
pub async fn terminal(
    host: &str,
    size: crate::terminal_bridge::Size,
) -> anyhow::Result<crate::terminal_bridge::RemotePty> {
    let conn = relay_for(host).await?;
    let mut child = match conn.client.pty(size.cols, size.rows, TERMINAL_TERM).await {
        Ok(child) => child,
        Err(StreamError::Lost(why)) => bail!("{}", last_line(&conn.lost(&why))),
        Err(e) => bail!("the relay on {host} refused the terminal: {e}"),
    };
    let output = child
        .output
        .take()
        .ok_or_else(|| anyhow!("the terminal has no output"))?;
    let input = child.input();
    let ended = child.ended();
    Ok(crate::terminal_bridge::RemotePty {
        output: Box::new(output),
        input: Box::new(input),
        ended: Box::pin(async move {
            // A shell ended by a signal reads as a shell does: 128 + signal.
            ended
                .await
                .map(|close| close.code.unwrap_or(128 + close.signal.unwrap_or(127)))
        }),
        hold: Box::new((child, conn)),
    })
}

/// Why a relay connection could not be raised.
#[derive(Debug)]
pub(crate) enum DialError {
    /// ssh itself failed (unreachable, refused, cancelled): its stderr.
    Ssh(String),
    /// Anything else: no binary to send, a bootstrap that gave up, a
    /// protocol mismatch.
    Other(anyhow::Error),
}

/// One relay connection: the ssh child and the client speaking over it.
pub(crate) struct Conn {
    client: Client,
    /// The ssh process. `None` for a test's in-process relay.
    child: Mutex<Option<Child>>,
    _owned: Owned,
    stderr: StderrTail,
    /// A via-alias route's first leg, held for the connection's life.
    _hop: Option<RelayForward>,
    /// When a caller last took this connection, or was last seen holding it.
    last_used: Mutex<Instant>,
    /// Where ssh's stderr stood when the connection came up: all before it
    /// is the login's own noise (a banner, a known_hosts note).
    greeted: u64,
    /// The file the bootstrap put on the host when this connection came up.
    sent: Option<Sent>,
}

/// A local file a connection's bootstrap installed on its host, and where.
struct Sent {
    local: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    remote: String,
}

impl Sent {
    fn of(local: &Path, meta: &std::fs::Metadata, remote: String) -> Self {
        Self {
            local: local.to_path_buf(),
            len: meta.len(),
            modified: meta.modified().ok(),
            remote,
        }
    }

    /// Whether `local` is still that file and `remote` that place.
    fn is(&self, local: &Path, remote: &str) -> bool {
        if self.remote != remote || self.local != local {
            return false;
        }
        let Ok(meta) = blocking(|| std::fs::metadata(local)) else {
            return false;
        };
        self.len == meta.len() && self.modified == meta.modified().ok()
    }
}

/// Where the bootstrap puts a build it is sent: the binary's own place when
/// nothing was there, or beside a build that cannot relay for us. Only the
/// first is the connect's binary in place; the second leaves the old build
/// where a daemon would be started from, so the connect still deploys.
fn installed_at(home: RemoteHome, beside: bool) -> String {
    if beside {
        bootstrap::side_path(&home.bin_path())
    } else {
        home.bin_path()
    }
}

/// Whether a live connection to `host` installed exactly `local` at `remote`
/// when it came up: copying it there again would change nothing. Any route
/// of the alias counts, not only the current one: `locate` moves the route
/// to the node a manifest names after the first dial put the binary in the
/// home those nodes share.
pub(crate) fn bootstrap_installed(host: &str, local: &Path, remote: &str) -> bool {
    let slots: Vec<_> = lock(&CONNS)
        .iter()
        .filter(|((alias, _), _)| alias == host)
        .map(|(_, slot)| Arc::clone(slot))
        .collect();
    slots.iter().any(|slot| {
        let Ok(slot) = slot.try_lock() else {
            return false;
        };
        slot.conn
            .as_ref()
            .filter(|conn| conn.client.closed_reason().is_none())
            .and_then(|conn| conn.sent.as_ref())
            .is_some_and(|sent| sent.is(local, remote))
    })
}

impl Conn {
    fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    /// How long since anything used the connection.
    fn idle(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    /// The stderr a caller sees when the connection dropped under it: our
    /// reason, then whatever ssh itself said since the connection came up
    /// (its own line reads last, where the failure parsers look). The
    /// login's banner is not part of it: it would read as the reason.
    fn lost(&self, why: &str) -> String {
        reason_then_ssh(why, &self.stderr.since(self.greeted))
    }

    /// End the connection now: every stream fails, and the ssh is killed and
    /// collected (no zombie, no open process handle, however long the
    /// connection itself stays referenced).
    fn close(&self, why: &str) {
        self.client.shutdown(why);
        let Some(mut child) = lock(&self.child).take() else {
            return;
        };
        let _ = child.start_kill();
        // Off a runtime (an app quitting) the ssh is only killed: the
        // process is ending, and `kill_on_drop` covers what is left.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = child.wait().await;
            });
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.client.shutdown("the relay connection was dropped");
    }
}

#[derive(Default)]
struct Slot {
    conn: Option<Arc<Conn>>,
    /// The last dial's failure, for callers that were already waiting on it:
    /// they get the same answer instead of dialing (and prompting) again.
    failed: Option<FailedDial>,
}

/// A dial that ended in an ssh failure.
struct FailedDial {
    at: Instant,
    /// The dial could not prompt (`BatchMode`).
    batch: bool,
    /// ssh's stderr, or (`other`) the words of any other failure.
    text: String,
    other: bool,
}

impl FailedDial {
    /// Whether this failure is also the answer for a caller that asked at
    /// `asked`. Only for one that was already waiting when it happened, and
    /// never a no-prompt dial's refusal for a caller that may prompt: on a
    /// password host that dial is refused where this caller's would ask.
    fn answers(&self, asked: Instant, batch: bool) -> bool {
        asked < self.at && (batch || !self.batch)
    }

    fn of(error: &DialError, batch: bool) -> Self {
        let (text, other) = match error {
            DialError::Ssh(stderr) => (stderr.clone(), false),
            DialError::Other(e) => (format!("{e:#}"), true),
        };
        FailedDial {
            at: Instant::now(),
            batch,
            text,
            other,
        }
    }

    fn error(&self) -> DialError {
        if self.other {
            DialError::Other(anyhow!("{}", self.text))
        } else {
            DialError::Ssh(self.text.clone())
        }
    }
}

/// Marks a slot when its dial is dropped half way (a cancelled connect is a
/// dropped future): the callers queued behind it are told the sign-in was
/// cancelled instead of each dialing, and prompting, in its place.
struct Abandoned<'a> {
    slot: &'a mut Slot,
    batch: bool,
    armed: bool,
}

impl Drop for Abandoned<'_> {
    fn drop(&mut self) {
        if self.armed {
            // A dial that could prompt was dropped by its caller: a
            // cancelled sign-in. One that could not was dropped by its
            // caller's deadline, and there was no sign-in to cancel.
            let stderr = if self.batch {
                "gave up connecting: the caller's time ran out".to_string()
            } else {
                format!("the sign-in was abandoned\n{ASKPASS_CANCELLED}")
            };
            self.slot.failed = Some(FailedDial::of(&DialError::Ssh(stderr), self.batch));
        }
    }
}

type Key = (String, Route);

/// The live relay connection per `(alias, route)`, process-wide, the way one
/// ControlMaster per destination is. The slot's lock is held across a dial,
/// so concurrent first calls share one login.
static CONNS: LazyLock<Mutex<HashMap<Key, Arc<tokio::sync::Mutex<Slot>>>>> =
    LazyLock::new(Default::default);

fn slot(host: &str, route: &Route) -> Arc<tokio::sync::Mutex<Slot>> {
    Arc::clone(
        lock(&CONNS)
            .entry((host.to_string(), route.clone()))
            .or_default(),
    )
}

/// How long a connection with nothing on it is kept: ControlPersist's window.
const IDLE_CLOSE: Duration = Duration::from_secs(600);
/// How long the login may take up to the bootstrap's first word. As long as
/// a one-shot ssh gets: it may sit in a password or Duo prompt.
const LOGIN_SECS: u64 = SSH_ONESHOT_SECS;
/// How long a copy may go without a byte moving before it is given up on.
/// The copy as a whole has no bound: a build has gone over at 130 KB/s,
/// and a slow copy that still moves is not a failed one.
const STALL_SECS: u64 = 120;
/// How long the installed binary may take to check itself and say hello.
const START_SECS: u64 = 60;

/// The relay connection for `host` along `route`, dialing when there is none.
pub(crate) async fn relay_conn(
    host: &str,
    route: &Route,
    batch: bool,
) -> Result<Arc<Conn>, DialError> {
    relay_conn_with(host, route, batch, None, &|_| {}).await
}

/// [`relay_conn`] with what only a `connect` knows: an explicit binary to
/// send when the host needs one, and where to report progress.
pub(crate) async fn relay_conn_with(
    host: &str,
    route: &Route,
    batch: bool,
    binary: Option<&Path>,
    progress: &impl Fn(Phase),
) -> Result<Arc<Conn>, DialError> {
    let asked = Instant::now();
    let slot = slot(host, route).lock_owned().await;
    raise_in(slot, asked, host, route, batch, binary, progress).await
}

/// The connection for a caller that holds `host`'s slot and asked for it at
/// `asked`: the live one, the answer of the dial it waited behind, or a dial
/// of its own. Holding the slot is what a dial in flight is: whoever has it
/// is signing in, sending a build or starting the relay, so how long a
/// caller waits for the slot is how long it waits for somebody else's dial.
async fn raise_in(
    mut slot: tokio::sync::OwnedMutexGuard<Slot>,
    asked: Instant,
    host: &str,
    route: &Route,
    batch: bool,
    binary: Option<&Path>,
    progress: &impl Fn(Phase),
) -> Result<Arc<Conn>, DialError> {
    if let Some(conn) = &slot.conn {
        if conn.client.closed_reason().is_none() {
            conn.touch();
            return Ok(Arc::clone(conn));
        }
        // With what ssh or the relay said as it went: a relay that ended
        // itself says why on its stderr, and nowhere else.
        let reason = conn.lost(&conn.client.closed_reason().unwrap_or_default());
        tracing::info!(
            "the relay connection to {host} ended ({}); connecting again",
            reason.lines().collect::<Vec<_>>().join("; ")
        );
    }
    slot.conn = None;
    if let Some(failed) = &slot.failed {
        if failed.answers(asked, batch) {
            return Err(failed.error());
        }
    }
    slot.failed = None;
    let dialed = {
        let mut abandoned = Abandoned {
            slot: &mut slot,
            batch,
            armed: true,
        };
        let dialed = dial(host, route, batch, binary, progress).await;
        abandoned.armed = false;
        dialed
    };
    match dialed {
        Ok(conn) => {
            let conn = Arc::new(conn);
            tokio::spawn(close_when_idle(
                Arc::downgrade(&conn),
                host.to_string(),
                route.clone(),
            ));
            slot.conn = Some(Arc::clone(&conn));
            Ok(conn)
        }
        Err(error) => {
            slot.failed = Some(FailedDial::of(&error, batch));
            Err(error)
        }
    }
}

/// Close a connection nothing has used for [`IDLE_CLOSE`]: a login node
/// should not carry a process for a window the user closed an hour ago.
/// "In use" is any handle beyond the registry's own (a running command, a
/// forward, an attached job), and the clock starts at the last use, not at
/// the last tick that happened to see one: a host polled with a one-second
/// command every few minutes is in use, as it is to ControlPersist.
async fn close_when_idle(conn: Weak<Conn>, host: String, route: Route) {
    const TICK: Duration = Duration::from_secs(30);
    loop {
        tokio::time::sleep(TICK).await;
        let Some(conn) = conn.upgrade() else {
            return;
        };
        if conn.client.closed_reason().is_some() {
            // The link is gone and nothing will use this connection again:
            // end its ssh (it may be the half that is still up) and collect
            // it now, not whenever the host is next called. It stays in its
            // slot: the next caller logs why it ended and dials again.
            conn.close("the relay connection ended");
            return;
        }
        // The registry's handle and this one.
        if Arc::strong_count(&conn) > 2 {
            conn.touch();
            continue;
        }
        if conn.idle() >= IDLE_CLOSE {
            tracing::info!("closing the idle relay connection to {host}");
            conn.close("the relay connection was idle");
            forget(&host, &route, &conn);
            return;
        }
    }
}

/// Take `conn` out of its slot, if it is still the one there and no dial
/// holds the slot: what is left of it goes with the last handle, not when
/// the host is next called.
fn forget(host: &str, route: &Route, conn: &Arc<Conn>) {
    let Some(entry) = lock(&CONNS)
        .get(&(host.to_string(), route.clone()))
        .cloned()
    else {
        return;
    };
    let Ok(mut slot) = entry.try_lock() else {
        return;
    };
    if slot
        .conn
        .as_ref()
        .is_some_and(|held| Arc::ptr_eq(held, conn))
    {
        slot.conn = None;
    }
}

#[cfg(test)]
thread_local! {
    /// Test seam: dial an in-process relay instead of running ssh.
    pub(crate) static TEST_RELAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Test seam: how this thread's in-process dials behave.
    static TEST_DIAL: std::cell::RefCell<TestDial> = std::cell::RefCell::default();
}

/// What a test makes of its in-process dials.
#[cfg(test)]
#[derive(Clone, Default)]
struct TestDial {
    /// Each dial waits here for a permit: a sign-in the test holds open.
    gate: Option<Arc<tokio::sync::Semaphore>>,
    /// What a dial that cannot prompt is refused with.
    refuse_batch: Option<String>,
    /// How many dials started.
    dials: Arc<std::sync::atomic::AtomicUsize>,
    /// A file the bootstrap is taken to have been sent, and whether it went
    /// beside a build already on the host.
    sent: Option<(PathBuf, bool)>,
}

/// Raise one relay connection: run the one ssh, follow the bootstrap (send
/// a binary when asked), exchange hellos.
async fn dial(
    host: &str,
    route: &Route,
    batch: bool,
    binary: Option<&Path>,
    progress: &impl Fn(Phase),
) -> Result<Conn, DialError> {
    #[cfg(test)]
    if TEST_RELAY.with(|t| t.get()) {
        let plan = TEST_DIAL.with(|d| d.borrow().clone());
        plan.dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = &plan.gate {
            gate.acquire().await.expect("an open gate").forget();
        }
        if let (true, Some(stderr)) = (batch, plan.refuse_batch) {
            return Err(DialError::Ssh(stderr));
        }
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (their_read, their_write) = tokio::io::split(theirs);
        tokio::spawn(crate::relay::serve(their_read, their_write));
        let (read, write) = tokio::io::split(ours);
        let client = Client::connect(read, write)
            .await
            .map_err(|e| DialError::Other(anyhow!(e)))?;
        let sent = plan.sent.as_ref().and_then(|(path, beside)| {
            let meta = std::fs::metadata(path).ok()?;
            let remote = installed_at(RemoteHome::current(), *beside);
            Some(Sent::of(path, &meta, remote))
        });
        return Ok(Conn {
            client,
            child: Mutex::new(None),
            _owned: Owned::default(),
            stderr: StderrTail::none(),
            _hop: None,
            last_used: Mutex::new(Instant::now()),
            greeted: 0,
            sent,
        });
    }

    let home = RemoteHome::current();
    let mut cmd = transport_command("ssh");
    cmd.env(ASKPASS_ALIAS_ENV, host);
    if batch {
        cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"]);
    }
    let mut hop = None;
    match route {
        Route::Alias => {}
        Route::Node(node) => {
            cmd.args(["-o", &format!("HostName={node}")]);
        }
        Route::NodeViaAlias(node) => {
            // The node is dialed from inside the cluster: through the
            // alias's own relay connection.
            let alias = alias_conn(host, batch).await?;
            let port = ephemeral_port().map_err(DialError::Other)?;
            let listener = RelayForward::hop(alias, port, node.clone(), 22)
                .map_err(|e| DialError::Other(anyhow!("could not open the hop to {node}: {e}")))?;
            cmd.args(hop_opts(port, node));
            hop = Some(listener);
        }
    }
    cmd.args(ssh_opts(host))
        // No terminal: the connection carries frames, not a session.
        .arg("-T")
        .arg(host)
        .arg(sh_wrap(&bootstrap::script(&home.bin_path())))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Everything sent to the host goes through this ssh's stdin: it gets
    // the pipe ssh reads quickly (`ssh_stdin`).
    let (mut child, stdin) = crate::ssh_stdin::spawn(cmd)
        .await
        .map_err(|e| DialError::Other(anyhow!("failed to run ssh: {e}")))?;
    let owned = Owned::of(&child);
    let mut stderr = StderrTail::drain(&mut child);
    let (Some(mut stdin), Some(stdout)) = (stdin, child.stdout.take()) else {
        return Err(DialError::Other(anyhow!("ssh's pipes were not opened")));
    };
    let mut reader = BufReader::new(stdout);

    let started = async {
        let mut sent = None;
        let mut step = bounded(LOGIN_SECS, bootstrap::next_step(&mut reader)).await?;
        if let Step::Need { os, arch, beside } = &step {
            let installed_at = installed_at(home, *beside);
            let path = crate::resolve_binary_for(host, os, arch, binary, home, progress)
                .await
                .map_err(Unraised::Other)?;
            progress(Phase::Installing {
                binary: path.clone(),
            });
            tracing::info!(
                "{host} has no chimaera that can relay for this build; sending {}",
                path.display()
            );
            match send_binary(host, &mut stdin, &path).await {
                Ok(meta) => sent = Some(Sent::of(&path, &meta, installed_at)),
                Err(unsent) => {
                    // The far end stopped reading. It usually said why first
                    // (a full disk, a quota): that line is the reason, not
                    // the pipe.
                    let said = tokio::time::timeout(
                        Duration::from_secs(5),
                        bootstrap::next_step(&mut reader),
                    );
                    return Err(match said.await {
                        Ok(Ok(Step::Fail(why))) => {
                            Unraised::Other(anyhow!("could not start the relay on {host}: {why}"))
                        }
                        _ => unsent,
                    });
                }
            }
            step = bounded(START_SECS, bootstrap::next_step(&mut reader)).await?;
        }
        match step {
            Step::Ready => {}
            Step::Need { .. } => {
                return Err(Unraised::Other(anyhow!(
                    "the relay bootstrap on {host} asked for a binary twice"
                )))
            }
            Step::Fail(why) => {
                return Err(Unraised::Other(anyhow!(
                    "could not start the relay on {host}: {why}"
                )))
            }
        }
        match tokio::time::timeout(
            Duration::from_secs(START_SECS),
            Client::connect(reader, stdin),
        )
        .await
        {
            Ok(Ok(client)) => Ok((client, sent)),
            Ok(Err(why)) => Err(Unraised::Other(anyhow!(
                "could not start the relay on {host}: {why}"
            ))),
            Err(_) => Err(Unraised::Stalled(format!(
                "the relay on {host} did not answer for {START_SECS}s"
            ))),
        }
    };
    match started.await {
        Ok((client, sent)) => {
            tracing::info!(
                "relay connection to {host} up (protocol {}, remote chimaera {})",
                client.version,
                client.theirs.version
            );
            Ok(Conn {
                client,
                child: Mutex::new(Some(child)),
                _owned: owned,
                greeted: stderr.mark(),
                stderr,
                _hop: hop,
                last_used: Mutex::new(Instant::now()),
                sent,
            })
        }
        Err(unraised) => {
            // An ssh that failed by itself exits 255 with its reason as its
            // last line. Anything else it printed is the login's noise.
            let ssh_failed = match &unraised {
                Unraised::Ended(_) => {
                    let exit = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    matches!(exit, Ok(Ok(status)) if status.code() == Some(255))
                }
                Unraised::Stalled(_) | Unraised::Other(_) => false,
            };
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            match unraised {
                Unraised::Other(e) => Err(DialError::Other(e)),
                Unraised::Ended(why) | Unraised::Stalled(why) => {
                    let ssh = stderr.text().await;
                    Err(DialError::Ssh(if ssh_failed {
                        reason_then_ssh(&why, &ssh)
                    } else {
                        ssh_then_reason(&ssh, &why)
                    }))
                }
            }
        }
    }
}

/// The alias's own relay connection, for a dial that rides it. Boxed with a
/// named type: a dial that awaits another dial is a recursive future.
fn alias_conn(
    host: &str,
    batch: bool,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Arc<Conn>, DialError>> + Send + '_>>
{
    Box::pin(async move { relay_conn(host, &Route::Alias, batch).await })
}

/// How a dial ended short of a connection, before it is known whose fault
/// it was.
enum Unraised {
    /// The stream ended under the bootstrap. ssh's exit status says whether
    /// that was ssh failing.
    Ended(String),
    /// We stopped waiting.
    Stalled(String),
    Other(anyhow::Error),
}

/// A failed connection's stderr when ssh's own complaint is the reason: the
/// callers read the last line as why (`ProbeFailure`, `last_line`).
fn reason_then_ssh(why: &str, ssh: &str) -> String {
    match ssh.trim() {
        "" => why.to_string(),
        ssh => format!("{why}\n{ssh}"),
    }
}

/// The same when ssh did not fail by itself: what it printed is a banner
/// or a note, kept for the parsers that search it but not as the last word.
fn ssh_then_reason(ssh: &str, why: &str) -> String {
    match ssh.trim() {
        "" => why.to_string(),
        ssh => format!("{ssh}\n{why}"),
    }
}

/// `future` under a deadline, with a timeout reading as one more failure.
async fn bounded<T>(
    secs: u64,
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, Unraised> {
    match tokio::time::timeout(Duration::from_secs(secs), future).await {
        Ok(result) => result.map_err(Unraised::Ended),
        Err(_) => Err(Unraised::Stalled(format!(
            "the connection stalled for {secs}s"
        ))),
    }
}

/// Answer the bootstrap's `need`: a size line, then the file. Returns what
/// the file was when it was sent.
async fn send_binary(
    host: &str,
    stdin: &mut SshStdin,
    path: &Path,
) -> Result<std::fs::Metadata, Unraised> {
    let failed =
        |e: std::io::Error| Unraised::Ended(format!("sending {} failed: {e}", path.display()));
    let file = tokio::fs::File::open(path).await.map_err(failed)?;
    let meta = file.metadata().await.map_err(failed)?;
    let moved = Arc::new(AtomicU64::new(0));
    let file = Counted {
        inner: file,
        moved: moved.clone(),
    };
    let mut file = BufReader::with_capacity(64 * 1024, file);
    let copy = async {
        stdin
            .write_all(format!("{}\n", meta.len()).as_bytes())
            .await?;
        tokio::io::copy_buf(&mut file, stdin).await?;
        stdin.flush().await
    };
    let what = format!("sending {} to {host}", path.display());
    let stall = Duration::from_secs(STALL_SECS);
    match while_moving(&what, meta.len(), &moved, stall, copy).await {
        Some(Ok(())) => Ok(meta),
        Some(Err(e)) => Err(failed(e)),
        None => Err(Unraised::Stalled(format!(
            "sending {} stalled: nothing moved for {STALL_SECS}s",
            path.display()
        ))),
    }
}

/// A reader that counts what it hands out: a copy's watcher tells a slow
/// link from a dead one by it.
struct Counted<R> {
    inner: R,
    moved: Arc<AtomicU64>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Counted<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let read = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        let n = buf.filled().len() - before;
        self.moved.fetch_add(n as u64, Ordering::Relaxed);
        read
    }
}

/// `copy` to its end, or `None` once `moved` has stood still for `stall`.
/// A long copy says how far it has come every half minute.
async fn while_moving<T>(
    what: &str,
    total: u64,
    moved: &AtomicU64,
    stall: Duration,
    copy: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::pin!(copy);
    let mut seen = moved.load(Ordering::Relaxed);
    let mut seen_at = tokio::time::Instant::now();
    let mut said_at = seen_at;
    let mut tick = tokio::time::interval(Duration::from_secs(1).min(stall / 4));
    loop {
        tokio::select! {
            done = &mut copy => return Some(done),
            now = tick.tick() => {
                let at = moved.load(Ordering::Relaxed);
                if at != seen {
                    (seen, seen_at) = (at, now);
                } else if now.duration_since(seen_at) >= stall {
                    return None;
                }
                if now.duration_since(said_at) >= Duration::from_secs(30) {
                    said_at = now;
                    tracing::info!("{what}: {} of {} MB", at >> 20, total >> 20);
                }
            }
        }
    }
}

/// The live relay connection for `(host, route)`, if one is up and no dial
/// is in flight. Never dials.
fn existing(host: &str, route: &Route) -> Option<Arc<Conn>> {
    let slot = lock(&CONNS)
        .get(&(host.to_string(), route.clone()))
        .cloned()?;
    let slot = slot.try_lock().ok()?;
    slot.conn
        .clone()
        .filter(|conn| conn.client.closed_reason().is_none())
}

/// The relay's wedge check: ping the connection to `host` along `route`
/// under `bound_secs`, and drop it when no answer comes. `true` when a
/// connection was dropped (the caller then dials fresh). The ControlMaster's
/// `-O check`, `ssh host true` and `-O exit` in one step: a relay that
/// answers a ping can also run a command, since both ride the same link.
pub(crate) async fn clear_wedged_relay(host: &str, route: &Route, bound_secs: u64) -> bool {
    let Some(conn) = existing(host, route) else {
        return false;
    };
    let ping = tokio::time::timeout(Duration::from_secs(bound_secs), conn.client.ping()).await;
    if matches!(ping, Ok(Ok(()))) {
        return false;
    }
    tracing::info!(
        "the relay connection to {host} did not answer within {bound_secs}s after a link loss; \
         dropped so the reconnect dials fresh"
    );
    conn.close("the relay connection stopped answering");
    true
}

/// Raise `host`'s relay connection before its first command, where a
/// `connect` can show progress and name the binary to send. A no-op for the
/// other transports.
pub(crate) async fn raise(
    host: &str,
    binary: Option<&Path>,
    progress: &impl Fn(Phase),
) -> Result<(), DialError> {
    if transport_kind(host) != TransportKind::Relay {
        return Ok(());
    }
    relay_conn_with(host, &route_of(host), false, binary, progress)
        .await
        .map(|_| ())
}

/// Close every relay connection to `host` (all routes). The next call dials
/// again. For the other transports there is nothing to close here.
pub fn disconnect(host: &str) {
    close_where(|alias| alias == host, "disconnected");
}

/// Close every relay connection this process holds, for a process about to
/// exit. Its ssh children are not ended with it on every platform, and the
/// relay on the far side lives exactly as long as its ssh: without this a
/// quit would leave both to notice the closed pipe in their own time.
pub fn disconnect_all() {
    close_where(|_| true, "this chimaera is exiting");
}

fn close_where(matches: impl Fn(&str) -> bool, why: &str) {
    let slots: Vec<_> = lock(&CONNS)
        .iter()
        .filter(|((alias, _), _)| matches(alias))
        .map(|(_, slot)| Arc::clone(slot))
        .collect();
    for slot in slots {
        // A slot mid-dial is skipped: its ssh ends with the dial's future.
        if let Ok(mut slot) = slot.try_lock() {
            if let Some(conn) = slot.conn.take() {
                conn.close(why);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt;

    /// Every call on this thread goes to an in-process relay.
    fn relay_on() {
        TEST_KIND.with(|k| k.set(Some(TransportKind::Relay)));
        TEST_RELAY.with(|t| t.set(true));
    }

    /// A command line for the shell the in-process relay runs here.
    fn line(sh: &str, cmd: &str) -> String {
        if cfg!(unix) {
            sh_wrap(sh)
        } else {
            cmd.to_string()
        }
    }

    #[test]
    fn the_platform_default_is_the_relay_on_windows_and_the_controlmaster_elsewhere() {
        let default = choose(None, || None);
        if cfg!(windows) {
            assert_eq!(default, TransportKind::Relay);
        } else {
            assert_eq!(default, TransportKind::ControlMaster);
        }
        // A blank variable is no choice.
        assert_eq!(choose(Some("  "), || None), default);
    }

    #[test]
    fn the_environment_beats_the_hosts_setting_which_beats_the_default() {
        assert_eq!(
            choose(Some("relay"), || Some(TransportKind::Direct)),
            TransportKind::Relay
        );
        assert_eq!(
            choose(Some(" Direct "), || Some(TransportKind::Relay)),
            TransportKind::Direct
        );
        assert_eq!(
            choose(None, || Some(TransportKind::Relay)),
            TransportKind::Relay
        );
        // A value nobody knows is ignored, never an error at dial time.
        assert_eq!(
            choose(Some("telnet"), || Some(TransportKind::Direct)),
            TransportKind::Direct
        );
    }

    #[test]
    fn a_controlmaster_is_never_chosen_where_ssh_has_none() {
        let asked = choose(Some("controlmaster"), || None);
        if cfg!(windows) {
            assert_eq!(asked, TransportKind::Direct);
        } else {
            assert_eq!(asked, TransportKind::ControlMaster);
        }
    }

    #[test]
    fn transport_names_round_trip_and_an_unknown_one_in_hosts_json_reads_as_unset() {
        for kind in [
            TransportKind::ControlMaster,
            TransportKind::Relay,
            TransportKind::Direct,
        ] {
            assert_eq!(TransportKind::parse(kind.as_str()), Some(kind));
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{}\"", kind.as_str())
            );
        }
        let entry: crate::hosts::HostEntry = serde_json::from_str(
            r#"{"alias":"cluster","added_at":1,"transport":"carrier-pigeon"}"#,
        )
        .unwrap();
        assert_eq!(entry.transport, None);
        let entry: crate::hosts::HostEntry =
            serde_json::from_str(r#"{"alias":"cluster","added_at":1,"transport":"relay"}"#)
                .unwrap();
        assert_eq!(entry.transport, Some(TransportKind::Relay));
        // Nor does a value that is no string at all.
        for later in [
            r#"{"kind":"relay","via":"x"}"#,
            "[1,2]",
            "7",
            "true",
            "null",
        ] {
            let text = format!(r#"{{"alias":"cluster","added_at":1,"transport":{later}}}"#);
            let entry: crate::hosts::HostEntry = serde_json::from_str(&text).unwrap();
            assert_eq!(entry.transport, None, "{later}");
        }
        // Unset stays off the wire: an older build reads the entry as before.
        let entry: crate::hosts::HostEntry =
            serde_json::from_str(r#"{"alias":"cluster","added_at":1}"#).unwrap();
        assert!(!serde_json::to_string(&entry).unwrap().contains("transport"));
    }

    #[test]
    fn a_relay_streams_end_reads_as_the_process_exit_it_stands_for() {
        let code = |code| Close {
            code: Some(code),
            ..Close::default()
        };
        assert!(close_status(&code(0)).success());
        assert_eq!(close_status(&code(3)).code(), Some(3));
        assert_eq!(close_status(&code(255)).code(), Some(255));
        let signalled = close_status(&Close {
            signal: Some(15),
            ..Close::default()
        });
        assert!(!signalled.success());
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&signalled),
            Some(15)
        );
        // Neither a code nor a signal: unknown, which is never success.
        assert_eq!(close_status(&Close::default()).code(), Some(255));
        assert_eq!(ssh_failed("x".into()).status.code(), Some(255));
    }

    #[tokio::test]
    async fn exec_over_the_relay_returns_output_and_the_exit_code() {
        relay_on();
        let command = line(
            "echo out; echo err >&2; exit 3",
            "echo out& echo err 1>&2& exit /b 3",
        );
        let out = exec("exec-host", ExecSpec::new(&command)).await.unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&out.stderr).trim(), "err");
    }

    #[tokio::test]
    async fn exec_over_the_relay_feeds_stdin_and_closes_it() {
        relay_on();
        let command = line("cat", "findstr x*");
        let out = exec("stdin-host", ExecSpec::new(&command).stdin(b"one\ntwo\n"))
            .await
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout).replace('\r', "");
        assert_eq!(text, "one\ntwo\n");
    }

    #[tokio::test]
    async fn a_command_past_its_deadline_is_an_error_naming_it() {
        relay_on();
        let command = line("sleep 30", "ping -n 30 127.0.0.1");
        let started = Instant::now();
        let err = exec(
            "slow-host",
            ExecSpec::new(&command).secs(1).what("ssh probe"),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "ssh probe timed out after 1s");
        assert!(started.elapsed() < Duration::from_secs(10));
        // The connection outlives the command it gave up on.
        let again = exec("slow-host", ExecSpec::new(&line("true", "ver>nul")))
            .await
            .unwrap();
        assert!(again.status.success(), "{again:?}");
    }

    #[tokio::test]
    async fn calls_to_one_host_share_one_connection_and_another_host_gets_its_own() {
        relay_on();
        let command = line("true", "ver>nul");
        let (a, b, c) = tokio::join!(
            exec("shared-host", ExecSpec::new(&command)),
            exec("shared-host", ExecSpec::new(&command)),
            exec("shared-host", ExecSpec::new(&command)),
        );
        assert!(a.unwrap().status.success());
        assert!(b.unwrap().status.success());
        assert!(c.unwrap().status.success());
        let first = existing("shared-host", &Route::Alias).expect("a connection");
        exec("shared-host", ExecSpec::new(&command)).await.unwrap();
        let second = existing("shared-host", &Route::Alias).expect("a connection");
        assert!(Arc::ptr_eq(&first, &second), "a second call dialed again");
        exec("other-host", ExecSpec::new(&command)).await.unwrap();
        let other = existing("other-host", &Route::Alias).expect("a connection");
        assert!(!Arc::ptr_eq(&first, &other));
        // A pinned node is its own destination, as it has its own master.
        assert!(existing("shared-host", &Route::Node("ln02".into())).is_none());
    }

    #[tokio::test]
    async fn a_dropped_connection_fails_the_command_like_a_dropped_ssh_and_the_next_call_dials_again(
    ) {
        relay_on();
        let command = line("sleep 30", "ping -n 30 127.0.0.1");
        let running = tokio::spawn({
            let command = command.clone();
            async move {
                TEST_KIND.with(|k| k.set(Some(TransportKind::Relay)));
                exec("drop-host", ExecSpec::new(&command)).await
            }
        });
        // Let the command start, then lose the link under it.
        let conn = loop {
            if let Some(conn) = existing("drop-host", &Route::Alias) {
                break conn;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        disconnect("drop-host");
        let out = running.await.unwrap().unwrap();
        assert_eq!(out.status.code(), Some(255), "{out:?}");
        assert!(conn.client.closed_reason().is_some());
        drop(conn);
        let again = exec("drop-host", ExecSpec::new(&line("true", "ver>nul")))
            .await
            .unwrap();
        assert!(again.status.success(), "{again:?}");
    }

    #[tokio::test]
    async fn upload_over_the_relay_writes_the_file_and_reports_a_refusal() {
        relay_on();
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-transport-upload-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let local = dir.join("local.bin");
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&local, &body).unwrap();
        let remote = dir.join("remote.bin");
        let out = upload("upload-host", &local, &remote.to_string_lossy(), 30)
            .await
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(std::fs::read(&remote).unwrap(), body);

        let nowhere = dir.join("no-such-dir").join("x");
        let out = upload("upload-host", &local, &nowhere.to_string_lossy(), 30)
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(!out.stderr.is_empty());
    }

    #[tokio::test]
    async fn a_forward_carries_connections_and_ends_with_its_connection() {
        relay_on();
        // The far end: a server that answers each connection with one line.
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let remote = server.local_addr().unwrap().port();
        let served = Arc::new(AtomicUsize::new(0));
        tokio::spawn({
            let served = Arc::clone(&served);
            async move {
                while let Ok((mut sock, _)) = server.accept().await {
                    served.fetch_add(1, Ordering::SeqCst);
                    let mut asked = [0u8; 5];
                    if sock.read_exact(&mut asked).await.is_ok() {
                        let _ = sock.write_all(b"pong\n").await;
                    }
                }
            }
        });
        let local = ephemeral_port().unwrap();
        let mut forward = forward(
            "forward-host",
            &Route::Alias,
            local,
            "127.0.0.1",
            remote,
            true,
            "ssh tunnel",
        )
        .await
        .unwrap();
        for _ in 0..3 {
            let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", local))
                .await
                .unwrap();
            sock.write_all(b"ping\n").await.unwrap();
            let mut answer = String::new();
            sock.read_to_string(&mut answer).await.unwrap();
            assert_eq!(answer, "pong\n");
        }
        assert_eq!(served.load(Ordering::SeqCst), 3);
        // Nothing else holds a relay forward: it is never "delegated".
        assert!(forward.child.try_wait().unwrap().is_none());

        // A second forward on the same local port cannot bind: the caller
        // retries that on a fresh port.
        let Err(clash) = super::forward(
            "forward-host",
            &Route::Alias,
            local,
            "127.0.0.1",
            remote,
            true,
            "ssh tunnel",
        )
        .await
        else {
            panic!("a second listener bound the same port");
        };
        assert!(
            clash.downcast_ref::<TunnelPhaseError>().is_some(),
            "{clash:#}"
        );

        disconnect("forward-host");
        let status = tokio::time::timeout(Duration::from_secs(5), forward.child.wait())
            .await
            .expect("the forward did not end with its connection")
            .unwrap();
        assert!(!status.success());
        // The listener is gone with it: a health check cannot be fooled by a
        // port that still accepts.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_forward_to_a_port_nobody_serves_closes_the_local_connection() {
        relay_on();
        let dead = ephemeral_port().unwrap();
        let local = ephemeral_port().unwrap();
        let _forward = forward(
            "dead-forward-host",
            &Route::Alias,
            local,
            "127.0.0.1",
            dead,
            true,
            "ssh tunnel",
        )
        .await
        .unwrap();
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .unwrap();
        let mut answer = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(20), sock.read_to_end(&mut answer))
            .await
            .expect("the local connection was left open");
        // Closed or reset, never data.
        assert!(read.is_err() || answer.is_empty());
    }

    #[tokio::test]
    async fn an_idle_closed_connection_leaves_its_slot() {
        relay_on();
        let host = "idle-host";
        let conn = relay_conn(host, &Route::Alias, false).await.ok().unwrap();
        // What `close_when_idle` does once nothing has used it.
        conn.close("the relay connection was idle");
        forget(host, &Route::Alias, &conn);
        assert!(slot(host, &Route::Alias).try_lock().unwrap().conn.is_none());
        // Another connection in the slot is not this one's to take.
        let next = relay_conn(host, &Route::Alias, false).await.ok().unwrap();
        forget(host, &Route::Alias, &conn);
        let held = slot(host, &Route::Alias).try_lock().unwrap().conn.clone();
        assert!(held.is_some_and(|held| Arc::ptr_eq(&held, &next)));
    }

    #[tokio::test]
    async fn a_spawned_command_hands_back_its_output_and_status_and_has_no_pid() {
        relay_on();
        let command = line("echo started; exit 4", "echo started& exit /b 4");
        // On pipes, and on a terminal of its own (`tty`) where the relay has
        // them: a relay on Windows has none.
        for tty in [false, cfg!(unix)] {
            let mut child = spawn("spawn-host", &command, tty).await.unwrap();
            assert_eq!(child.id(), None);
            assert!(child.rides_relay_connection());
            if tty {
                // A terminal merges the command's errors into its output.
                assert!(child.take_stderr().is_none());
            }
            let mut out = String::new();
            child
                .take_stdout()
                .unwrap()
                .read_to_string(&mut out)
                .await
                .unwrap();
            assert_eq!(out.trim(), "started", "tty {tty}");
            assert_eq!(child.wait().await.unwrap().code(), Some(4), "tty {tty}");
        }
    }

    /// The whole local path of a login-node terminal: the app's endpoint,
    /// a bridge, and the relay's terminal stream, with the bridge's side
    /// driven by hand (its console is the only part left out).
    #[tokio::test]
    async fn a_terminal_rides_the_relay_connection_through_the_bridge() {
        use crate::terminal_bridge::{self, Size};
        relay_on();
        let host = "terminal-host";
        assert!(relay_has_terminals(host).await.unwrap());
        let dir = chimaera_core::test_support::temp_path("chimaera-transport-terminal");
        let ticket =
            terminal_bridge::serve_in(&dir, Duration::from_secs(30), move |size| async move {
                terminal(host, size).await.map_err(|e| format!("{e:#}"))
            })
            .await
            .unwrap();
        let token = terminal_bridge::take_ticket(&dir, &ticket.name).unwrap();
        let (events, received) = std::sync::mpsc::sync_channel(16);
        let shown = Arc::new(Mutex::new(Vec::<u8>::new()));
        let run = tokio::task::spawn_blocking({
            let shown = Arc::clone(&shown);
            move || {
                let sock = std::net::TcpStream::connect(("127.0.0.1", ticket.port)).unwrap();
                let size = Size { cols: 90, rows: 30 };
                terminal_bridge::pump(sock, &token, size, received, &mut |bytes| {
                    lock(&shown).extend_from_slice(bytes);
                    Ok(())
                })
            }
        });
        let text = |shown: &Mutex<Vec<u8>>| String::from_utf8_lossy(&lock(shown)).into_owned();
        if cfg!(windows) {
            // A relay on Windows has no terminals: the window says so and
            // the bridge fails, on the connection that is still fine.
            assert_eq!(run.await.unwrap(), Ok(terminal_bridge::FAILED));
            assert!(text(&shown).contains("no terminals"), "{}", text(&shown));
            assert!(existing(host, &Route::Alias).is_some());
            return;
        }
        events
            .send(terminal_bridge::Input::Data(
                b"stty size; echo m$((6*7))m; exit 5\n".to_vec(),
            ))
            .unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(20), run)
            .await
            .expect("the terminal did not end")
            .unwrap();
        assert_eq!(ended, Ok(5), "{}", text(&shown));
        let shown = text(&shown);
        assert!(shown.contains("m42m"), "{shown}");
        assert!(shown.contains("30 90"), "{shown}");
    }

    #[tokio::test]
    async fn a_live_connection_is_not_wedged_and_a_host_without_one_has_nothing_to_clear() {
        relay_on();
        assert!(!clear_wedged_relay("never-dialed-host", &Route::Alias, 1).await);
        exec("healthy-host", ExecSpec::new(&line("true", "ver>nul")))
            .await
            .unwrap();
        assert!(!clear_wedged_relay("healthy-host", &Route::Alias, 5).await);
        assert!(existing("healthy-host", &Route::Alias).is_some());
    }

    /// Hold this thread's dials at a gate, and count them.
    fn gated_dials(refuse_batch: Option<&str>) -> TestDial {
        relay_on();
        let plan = TestDial {
            gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
            refuse_batch: refuse_batch.map(str::to_string),
            ..TestDial::default()
        };
        TEST_DIAL.with(|d| *d.borrow_mut() = plan.clone());
        plan
    }

    fn ssh_stderr(result: Result<Arc<Conn>, DialError>) -> String {
        match result {
            Err(DialError::Ssh(stderr)) => stderr,
            Err(DialError::Other(e)) => panic!("not an ssh failure: {e:#}"),
            Ok(_) => panic!("the dial went through"),
        }
    }

    #[test]
    fn a_failed_dial_answers_only_those_who_waited_on_it_and_could_not_have_done_better() {
        let before = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        let refused = FailedDial::of(&DialError::Ssh("Permission denied".into()), true);
        let cancelled = FailedDial::of(&DialError::Ssh(ASKPASS_CANCELLED.into()), false);
        std::thread::sleep(Duration::from_millis(5));
        let after = Instant::now();
        // A dial that could not prompt says nothing about one that can.
        assert!(refused.answers(before, true));
        assert!(!refused.answers(before, false));
        // One that could prompt answers everybody who was waiting.
        assert!(cancelled.answers(before, true));
        assert!(cancelled.answers(before, false));
        // Nobody who asks afterwards: that is a new attempt.
        assert!(!cancelled.answers(after, false));
        assert!(!refused.answers(after, true));
        // Any other failure is passed on in its own words.
        let no_binary = FailedDial::of(&DialError::Other(anyhow!("no build for this host")), false);
        match no_binary.error() {
            DialError::Other(e) => assert_eq!(e.to_string(), "no build for this host"),
            DialError::Ssh(stderr) => panic!("read as ssh's failure: {stderr}"),
        }
    }

    #[tokio::test]
    async fn a_no_prompt_dials_refusal_is_not_the_answer_for_a_caller_that_may_prompt() {
        let plan = gated_dials(Some("u@host: Permission denied (password)."));
        let host = "batch-then-ask-host";
        // A background poll dials first and cannot prompt; a click queues
        // behind it. On a password host only the click's dial can sign in.
        let poll = relay_conn(host, &Route::Alias, true);
        let click = relay_conn(host, &Route::Alias, false);
        let gate = plan.gate.clone().unwrap();
        let open = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            gate.add_permits(2);
        };
        let (poll, click, ()) = tokio::join!(poll, click, open);
        assert!(ssh_stderr(poll).contains("Permission denied"));
        assert!(click.is_ok(), "the click was handed the poll's refusal");
        assert_eq!(plan.dials.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_abandoned_sign_in_answers_its_waiters_as_cancelled_instead_of_asking_again() {
        let plan = gated_dials(None);
        let host = "abandoned-host";
        let mut first = Box::pin(relay_conn(host, &Route::Alias, false));
        let mut waiter = Box::pin(relay_conn(host, &Route::Alias, false));
        // Both are in: the first sits in its sign-in, the second behind it.
        tokio::select! {
            biased;
            _ = &mut first => panic!("the gate is shut"),
            _ = &mut waiter => panic!("the gate is shut"),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        // The user cancels the connect: its future is dropped mid-dial.
        drop(first);
        let stderr = ssh_stderr(waiter.await);
        assert!(
            stderr.lines().any(|l| l.trim() == ASKPASS_CANCELLED),
            "{stderr}"
        );
        assert_eq!(plan.dials.load(Ordering::SeqCst), 1, "the waiter dialed");
        // A later attempt is a new one.
        plan.gate.as_ref().unwrap().add_permits(1);
        assert!(relay_conn(host, &Route::Alias, false).await.is_ok());
        assert_eq!(plan.dials.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn using_a_connection_restarts_its_idle_clock() {
        relay_on();
        let host = "idle-clock-host";
        let conn = relay_conn(host, &Route::Alias, false).await.ok().unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(conn.idle() >= Duration::from_millis(300));
        // A short command between two of the idle timer's looks still counts.
        let again = relay_conn(host, &Route::Alias, false).await.ok().unwrap();
        assert!(Arc::ptr_eq(&conn, &again));
        assert!(
            conn.idle() < Duration::from_millis(300),
            "{:?}",
            conn.idle()
        );
    }

    #[test]
    fn a_lost_connections_reason_is_never_the_logins_banner() {
        // ssh failed by itself: its line is last, where the parsers read.
        let failed = reason_then_ssh(
            "the connection closed before the relay started",
            "Welcome to the cluster\nssh: connect to host h port 22: Connection refused\n",
        );
        assert_eq!(
            last_line(&failed),
            "ssh: connect to host h port 22: Connection refused"
        );
        // It did not: what it printed is a banner, and ours is the reason.
        let stalled = ssh_then_reason(
            "Welcome to the cluster\nAuthorized use only\n",
            "the connection stalled for 240s",
        );
        assert_eq!(last_line(&stalled), "the connection stalled for 240s");
        assert!(stalled.contains("Authorized use only"));
        // Nothing from ssh at all leaves no blank line to trip on.
        assert_eq!(reason_then_ssh("gone", "  \n"), "gone");
        assert_eq!(ssh_then_reason("", "gone"), "gone");
    }

    #[test]
    fn a_cancelled_sign_in_is_reported_as_one_not_as_an_unreachable_host() {
        let cancelled = dialed(
            "h",
            Err(DialError::Ssh(format!(
                "Welcome\n{ASKPASS_CANCELLED}\nu@h: Permission denied (password)."
            ))),
        );
        assert_eq!(cancelled.err().unwrap().to_string(), ASKPASS_CANCELLED);
        let down = dialed(
            "h",
            Err(DialError::Ssh(
                "ssh: connect to host h port 22: Connection refused".into(),
            )),
        );
        assert_eq!(
            down.err().unwrap().to_string(),
            "could not reach h: ssh: connect to host h port 22: Connection refused"
        );
    }

    #[tokio::test]
    async fn a_copy_is_given_up_on_when_nothing_moves_not_when_it_is_slow() {
        let stall = Duration::from_secs(1);
        // Slow, for well past the limit, but never still for that long.
        let moved = AtomicU64::new(0);
        let slow = async {
            for _ in 0..25 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                moved.fetch_add(1, Ordering::Relaxed);
            }
            "copied"
        };
        let ended = while_moving("a slow copy", 25, &moved, stall, slow).await;
        assert_eq!(ended, Some("copied"));

        let moved = AtomicU64::new(7);
        let started = Instant::now();
        let dead = std::future::pending::<()>();
        let ended = while_moving("a dead copy", 25, &moved, stall, dead).await;
        assert_eq!(ended, None);
        assert!(started.elapsed() >= stall, "{:?}", started.elapsed());
    }

    #[tokio::test]
    async fn a_counted_reader_reports_every_byte_it_hands_out() {
        let moved = Arc::new(AtomicU64::new(0));
        let mut from = Counted {
            inner: &[5u8; 40_000][..],
            moved: moved.clone(),
        };
        let mut to = Vec::new();
        tokio::io::copy(&mut from, &mut to).await.unwrap();
        assert_eq!(to.len(), 40_000);
        assert_eq!(moved.load(Ordering::Relaxed), 40_000);
    }

    #[test]
    fn what_the_bootstrap_sent_is_only_that_file_at_that_place() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-transport-sent-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let local = dir.join("chimaera");
        std::fs::write(&local, b"one build").unwrap();
        let meta = std::fs::metadata(&local).unwrap();
        let sent = Sent::of(&local, &meta, "$HOME/.chimaera/bin/chimaera".into());
        assert!(sent.is(&local, "$HOME/.chimaera/bin/chimaera"));
        // Another home's binary is another place.
        assert!(!sent.is(&local, "$HOME/.chimaera-dev/bin/chimaera"));
        // A rebuild is another file, whatever its timestamp's resolution.
        std::fs::write(&local, b"another build").unwrap();
        assert!(!sent.is(&local, "$HOME/.chimaera/bin/chimaera"));
        std::fs::remove_file(&local).unwrap();
        assert!(!sent.is(&local, "$HOME/.chimaera/bin/chimaera"));
    }

    /// What ends a held ssh when this process is killed: its job closes.
    /// Dropping the handle is the same event, and the one a test can cause.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_held_ssh_and_what_it_started_end_when_their_owner_lets_go() {
        // A stand-in for ssh that starts a child of its own (a ProxyCommand)
        // and waits on it.
        let mut cmd = tokio::process::Command::new("cmd.exe");
        cmd.args(["/D", "/C", "ping -n 60 127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let owned = Owned::of(&child);
        // Not killed through the `Child`: only the job can end it.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(child.try_wait().unwrap().is_none());
        drop(owned);
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .expect("the child outlived the job that held it")
            .unwrap();
    }

    /// A cluster connect dials the alias, its bootstrap installs the build,
    /// then `locate` moves the route to the node the manifest names: the
    /// home is the one those nodes share, so the build is not copied again.
    #[tokio::test]
    async fn a_build_the_first_dial_installed_counts_after_the_route_moves() {
        relay_on();
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-transport-moved-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let local = dir.join("chimaera");
        std::fs::write(&local, b"this build").unwrap();
        let bin = RemoteHome::current().bin_path();
        let host = "sent-then-moved-host";
        TEST_DIAL.with(|d| d.borrow_mut().sent = Some((local.clone(), false)));
        assert!(relay_conn(host, &Route::Alias, false).await.is_ok());
        crate::set_route(host, Route::Node("login2".into()));
        assert!(bootstrap_installed(host, &local, &bin));
        // Another alias's connection says nothing about this one.
        assert!(!bootstrap_installed("never-dialed-host", &local, &bin));
        crate::set_route(host, Route::Alias);
    }

    #[tokio::test]
    async fn a_build_sent_beside_an_older_binary_is_not_the_connects_binary_in_place() {
        relay_on();
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-transport-beside-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let local = dir.join("chimaera");
        std::fs::write(&local, b"this build").unwrap();
        let bin = RemoteHome::current().bin_path();
        // Nothing was at the binary's place: the bootstrap put this build
        // there, and the connect that follows has nothing to copy. An older
        // build was there: this one went beside it, the old one is still
        // what a daemon would be started from, and the connect must deploy.
        for (host, beside, in_place) in [
            ("sent-in-place-host", false, true),
            ("sent-beside-host", true, false),
        ] {
            TEST_DIAL.with(|d| d.borrow_mut().sent = Some((local.clone(), beside)));
            assert!(relay_conn(host, &Route::Alias, false).await.is_ok());
            assert_eq!(
                bootstrap_installed(host, &local, &bin),
                in_place,
                "{host}: what `ensure_remote_binary` skips its deploy on"
            );
        }
    }

    #[tokio::test]
    async fn a_no_prompt_execs_deadline_covers_its_dial() {
        let plan = gated_dials(None);
        let host = "slow-dial-host";
        let started = Instant::now();
        let poll = ExecSpec::new("true").batch().secs(1).what("the poll");
        let err = exec(host, poll).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "the poll timed out after 1s waiting for the connection to slow-dial-host"
        );
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(plan.dials.load(Ordering::SeqCst), 1);
        // What it gave up on answers nobody who asks afterwards.
        plan.gate.as_ref().unwrap().add_permits(1);
        let again = exec(host, ExecSpec::new(&line("true", "ver>nul")).batch())
            .await
            .unwrap();
        assert!(again.status.success());
        assert_eq!(plan.dials.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_exec_waits_its_deadline_for_another_callers_dial_and_no_longer() {
        let plan = gated_dials(None);
        let host = "held-dial-host";
        // A connect sits in its sign-in.
        let mut connect = Box::pin(relay_conn(host, &Route::Alias, false));
        tokio::select! {
            biased;
            _ = &mut connect => panic!("the gate is shut"),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        let err = exec(host, ExecSpec::new("true").secs(1)).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "ssh timed out after 1s waiting for the connection to held-dial-host"
        );
        assert_eq!(
            plan.dials.load(Ordering::SeqCst),
            1,
            "the waiting exec dialed"
        );
        // The sign-in was not disturbed, and what it raises serves the next
        // call.
        plan.gate.as_ref().unwrap().add_permits(1);
        assert!(connect.await.is_ok());
        let out = exec(host, ExecSpec::new(&line("true", "ver>nul")))
            .await
            .unwrap();
        assert!(out.status.success());
        assert_eq!(plan.dials.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_exec_that_may_prompt_is_not_cut_off_in_its_own_sign_in() {
        let plan = gated_dials(None);
        let gate = plan.gate.clone().unwrap();
        // Its sign-in takes longer than the command's own deadline.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            gate.add_permits(1);
        });
        let command = line("true", "ver>nul");
        let out = exec("own-sign-in-host", ExecSpec::new(&command).secs(2))
            .await
            .unwrap();
        assert!(out.status.success());
        assert_eq!(plan.dials.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_command_the_relay_refuses_is_not_a_dropped_connection() {
        relay_on();
        let host = "refusing-host";
        // A command line no shell can be started with.
        let out = exec(host, ExecSpec::new("exit\0")).await.unwrap();
        assert_eq!(out.status.code(), Some(REFUSED_STATUS));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.starts_with(
                "the relay on refusing-host refused the command: could not run the command"
            ),
            "{stderr}"
        );
        // Nothing that reads ssh's own failures takes it for one.
        assert_ne!(out.status.code(), Some(255));
        assert!(fatal_ssh_failure(host, &stderr).is_none());
        // The connection is the same one, and still serves.
        assert!(existing(host, &Route::Alias).is_some());
        let again = exec(host, ExecSpec::new(&line("true", "ver>nul")))
            .await
            .unwrap();
        assert!(again.status.success());

        // A long-lived command the relay refuses ends the same way.
        let mut child = spawn(host, "exit\0", true).await.unwrap();
        assert!(!child.rides_relay_connection());
        assert!(child.take_stdout().is_none());
        let mut stderr = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut child.take_stderr().unwrap(), &mut stderr)
            .await
            .unwrap();
        assert!(
            stderr.starts_with("the relay on refusing-host refused the command:"),
            "{stderr}"
        );
        assert_eq!(child.wait().await.unwrap().code(), Some(REFUSED_STATUS));
        assert!(existing(host, &Route::Alias).is_some());
    }

    #[tokio::test]
    async fn a_hop_listener_carries_one_connection_and_is_closed_to_any_other() {
        relay_on();
        // The far end (a node's sshd): answers a line, then holds the
        // connection until its client goes.
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let remote = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = server.accept().await {
                tokio::spawn(async move {
                    let mut asked = [0u8; 5];
                    if sock.read_exact(&mut asked).await.is_ok() {
                        let _ = sock.write_all(b"pong\n").await;
                    }
                    let mut rest = Vec::new();
                    let _ = sock.read_to_end(&mut rest).await;
                });
            }
        });
        let conn = relay_conn("hop-host", &Route::Alias, false)
            .await
            .ok()
            .unwrap();
        let local = ephemeral_port().unwrap();
        let mut hop = RelayForward::hop(conn, local, "127.0.0.1".into(), remote).unwrap();
        // Only the address the ssh dials is bound.
        assert!(tokio::net::TcpStream::connect(("::1", local))
            .await
            .is_err());
        let mut first = tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .unwrap();
        first.write_all(b"ping\n").await.unwrap();
        let mut answer = [0u8; 5];
        first.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"pong\n");
        // The first connection is still up, and the port is nobody else's
        // way to the node.
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", local))
            .await
            .is_err());
        assert!(!hop.ended());
        // It ends with the one connection it was for.
        drop(first);
        tokio::time::timeout(Duration::from_secs(5), hop.wait())
            .await
            .expect("the hop outlived its connection");
    }

    /// The daemon-facing calls, unchanged for their callers: over the relay
    /// they still run through the login shell and `sh`.
    #[cfg(unix)] // needs `sh` and `uname` where the relay runs
    #[tokio::test]
    async fn the_connect_flows_own_commands_run_over_the_relay() {
        relay_on();
        let (os, arch) = crate::remote_target("uname-host").await.unwrap();
        assert!(!os.is_empty() && !arch.is_empty());
        assert_eq!(os, os.to_lowercase());
        crate::ssh_run("uname-host", &sh_wrap("exit 0"))
            .await
            .unwrap();
        let err = crate::ssh_run("uname-host", &sh_wrap("echo nope >&2; exit 2"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("nope"), "{err:#}");
    }
}
