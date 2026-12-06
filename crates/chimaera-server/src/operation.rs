//! One bounded, cancellable operation per agent — the engine the managed
//! installs (`agent_setup`) and the sign-ins (`agent_auth`) share. It owns
//! what both routes do the same way: the progress record every window polls,
//! start-or-join under one lock, generation-scoped cancel, a capped output
//! buffer, and the process loop (its own process group; select on exit,
//! cancel and deadline; SIGTERM, a grace, then SIGKILL the whole group; on
//! Windows a Job Object stands in for the group and gets no SIGTERM, and a
//! process that needs a terminal runs on a ConPTY, `chimaera_pty::PtyProcess`,
//! killed at once on a cancel). What
//! differs — the wire payload, the words, how a clean exit becomes a verdict —
//! stays in the module that owns the route, behind the [`Progress`] trait.
use std::{
    collections::HashMap,
    io,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{agents::AgentKind, lock};

/// How much of a process's text an operation keeps (the tail): enough for a
/// failure's cause, bounded for the daemon.
pub(crate) const OUTPUT_LIMIT: usize = 64 * 1024;
/// After a cancel or the deadline: SIGTERM, this long for EXIT traps and the
/// pipes to land what they hold, then SIGKILL.
const TERM_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}
impl Phase {
    /// A cancel in flight still counts: the record changes again.
    pub(crate) fn running(self) -> bool {
        matches!(self, Phase::Running | Phase::Cancelling)
    }
}

/// The record a window polls. It stays the owning module's own struct — a
/// route's wire shape is that route's contract — and the engine reads and
/// drives it through these.
pub(crate) trait Progress: Clone + Serialize + Send + 'static {
    fn id(&self) -> &str;
    fn phase(&self) -> Phase;
    fn set_phase(&mut self, phase: Phase);
    fn set_message(&mut self, message: &str);
    /// A chunk the process wrote to `stream`. Each pipe's chunks arrive in
    /// the order written; between the two pipes, only in the order read.
    fn on_output(&mut self, stream: Stream, bytes: &[u8]);
    fn running(&self) -> bool {
        self.phase().running()
    }
}

/// Which of the process's pipes a chunk came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

pub(crate) struct Operation<P> {
    progress: Mutex<P>,
    cancel: watch::Sender<bool>,
    /// Lines for the process's stdin (a pasted code), one at a time.
    input: mpsc::Sender<String>,
    lines: Mutex<Option<mpsc::Receiver<String>>>,
    /// The last lines typed into a console, which echoes them into the
    /// output the record keeps ([`Unecho`]): a pasted one-time code must not
    /// land in a card or a failure's tail.
    #[cfg(windows)]
    typed: Mutex<Vec<Vec<u8>>>,
}

impl<P: Progress> Operation<P> {
    fn new(progress: P) -> Arc<Self> {
        let (input, lines) = mpsc::channel(1);
        Arc::new(Self {
            progress: Mutex::new(progress),
            cancel: watch::channel(false).0,
            input,
            lines: Mutex::new(Some(lines)),
            #[cfg(windows)]
            typed: Mutex::new(Vec::new()),
        })
    }
    pub(crate) fn snapshot(&self) -> P {
        lock(&self.progress).clone()
    }
    /// Read the record under its lock without cloning it — briefly, never
    /// across an await.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&P) -> T) -> T {
        f(&lock(&self.progress))
    }
    /// Change the record under its lock — briefly, never across an await.
    pub(crate) fn update<T>(&self, f: impl FnOnce(&mut P) -> T) -> T {
        f(&mut lock(&self.progress))
    }
    pub(crate) fn set_message(&self, message: &str) {
        self.update(|p| p.set_message(message));
    }
    /// The cancel flag, for work that is not a process (`agent_setup` runs
    /// an install in the daemon): `true` once a cancel has been asked for.
    pub(crate) fn cancelled(&self) -> watch::Receiver<bool> {
        self.cancel.subscribe()
    }
    /// A line for the process's stdin. `Err` while the previous one is still
    /// being written.
    pub(crate) fn send_line(&self, line: String) -> Result<(), ()> {
        self.input.try_send(line).map_err(|_| ())
    }

    /// Run the process as this operation and say how it ended; the owning
    /// module turns that into a phase and words. Cancel and the deadline
    /// both stop the whole group.
    pub(crate) async fn run(self: &Arc<Self>, mut run: Run) -> Exit {
        let mut cancel = self.cancel.subscribe();
        // A cancel that arrived before anything was started.
        if *cancel.borrow() {
            return Exit::NotStarted;
        }
        let (mut child, mut stdin, reads) = match self.spawn(&mut run) {
            Ok(spawned) => spawned,
            Err(err) => return Exit::SpawnFailed(err),
        };
        let mut lines = lock(&self.lines).take();
        let mut reads = Some(reads);
        let exit = {
            // The reader handle stays in `reads` (borrowed, never moved): a
            // cancel that drops this future mid-drain must still find it, to
            // give the pipes their grace before the group is killed.
            let wait = async {
                if let OutputEnd::Drained = run.output {
                    if let Some(handle) = reads.as_mut() {
                        let _ = handle.await;
                    }
                    reads = None;
                }
                child.wait().await
            };
            tokio::pin!(wait);
            let stopped = async {
                if !*cancel.borrow() {
                    let _ = cancel.changed().await;
                }
            };
            tokio::pin!(stopped);
            let deadline = tokio::time::sleep(run.deadline);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    result = &mut wait => break Some(result),
                    _ = &mut stopped => break None,
                    _ = &mut deadline => break None,
                    line = next_line(&mut lines), if stdin.is_some() => {
                        let Some(input) = stdin.as_mut() else { continue };
                        // Before it is typed: the echo can come back at once.
                        #[cfg(windows)]
                        if matches!(input, Input::Console(_)) {
                            Unecho::remember(&mut lock(&self.typed), &line);
                        }
                        if input.line(&line).await.is_err() {
                            if let Stdin::Lines { closed } | Stdin::Terminal { closed } = run.stdin {
                                self.set_message(closed);
                            }
                        }
                    }
                }
            }
        };
        match exit {
            Some(code) => {
                // The leader is reaped: never signal a possibly recycled
                // group id.
                child.release();
                if child.on_console() {
                    // A console's output ends only after it is closed, a
                    // grace past the exit, and its last words (a failure's
                    // cause) come in that window: wait for the end, bounded.
                    settle_reads(&mut reads, CONSOLE_END).await;
                } else if let OutputEnd::Grace(grace) = run.output {
                    settle_reads(&mut reads, grace).await;
                }
                Exit::Exited(code)
            }
            None => {
                let cancelled = *cancel.borrow();
                if child.on_console() {
                    // A console has no polite stop and its output ends only
                    // once it closes, after its program: the tree goes now,
                    // and the grace lands the console's last words.
                    child.kill();
                    settle_reads(&mut reads, TERM_GRACE).await;
                } else {
                    // SIGTERM first so EXIT traps can clean up, the pipes a
                    // moment to land the rest, then the whole group goes.
                    // Wait AFTER the kill so the group id cannot be recycled
                    // in between. Windows has no SIGTERM: a closed stdin is
                    // the only notice before the grace runs out and the job
                    // is killed.
                    child.terminate();
                    #[cfg(windows)]
                    drop(stdin.take());
                    settle_reads(&mut reads, TERM_GRACE).await;
                    child.kill();
                }
                let code = child.wait().await;
                if cancelled {
                    Exit::Cancelled(code)
                } else {
                    Exit::TimedOut(code)
                }
            }
        }
    }

    /// Start `run`'s process with the stdio its [`Stdin`] asks for, in its
    /// own kill tree, and its output already being read on a task of its
    /// own (so a chunk never waits on the exit, whichever `OutputEnd` the
    /// operation chose).
    fn spawn(
        self: &Arc<Self>,
        run: &mut Run,
    ) -> io::Result<(Child, Option<Input>, JoinHandle<()>)> {
        #[cfg(windows)]
        if let Stdin::Terminal { .. } = run.stdin {
            let mut process = console(run.command.as_std())?;
            let output = process
                .take_output()
                .ok_or_else(|| io::Error::other("the console has no output"))?;
            let input = Input::Console(process.input());
            let op = self.clone();
            let reads = tokio::spawn(async move { drain_console(output, &op).await });
            return Ok((Child::Console(process), Some(input), reads));
        }
        let mut terminal = None;
        run.command
            .stdin(match run.stdin {
                Stdin::Closed => Stdio::null(),
                Stdin::Lines { .. } => Stdio::piped(),
                Stdin::Terminal { .. } => {
                    let (master, slave) = stdin_terminal()?;
                    terminal = Some(tokio::fs::File::from_std(master));
                    Stdio::from(slave)
                }
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        run.command.process_group(0);
        #[cfg(windows)]
        run.command
            .creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS);
        let mut child = run.command.spawn()?;
        let Some(pid) = child.id() else {
            return Err(io::Error::other("the process ended before it started"));
        };
        // A tree the engine can't stop is not run: kill_on_drop ends the
        // leader as `child` drops.
        let group = Group(Some(chimaera_core::proc::ProcessTree::adopt(pid)?));
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let stdin = match terminal {
            Some(master) => Some(Input::Pipe(Box::new(master))),
            None => child.stdin.take().map(|pipe| Input::Pipe(Box::new(pipe))),
        };
        let op = self.clone();
        let reads = tokio::spawn(async move {
            tokio::join!(
                drain(stdout, Stream::Stdout, &op),
                drain(stderr, Stream::Stderr, &op)
            );
        });
        Ok((Child::Piped { child, group }, stdin, reads))
    }
}

/// An operation's running process.
enum Child {
    /// Piped stdio (a stdin pty on Unix): its own process group, or Job
    /// Object on Windows.
    Piped {
        child: tokio::process::Child,
        group: Group,
    },
    /// On a ConPTY ([`Stdin::Terminal`] on Windows): the console's output is
    /// stdout and stderr in one, and the tree is its kill-on-close job.
    #[cfg(windows)]
    Console(chimaera_pty::PtyProcess),
}

impl Child {
    /// The exit code; `None` for a signal or an unreadable status.
    async fn wait(&mut self) -> Option<i32> {
        match self {
            Child::Piped { child, .. } => child.wait().await.ok().and_then(|s| s.code()),
            #[cfg(windows)]
            Child::Console(process) => process.wait().await,
        }
    }
    fn on_console(&self) -> bool {
        match self {
            Child::Piped { .. } => false,
            #[cfg(windows)]
            Child::Console(_) => true,
        }
    }
    /// Ask the tree to stop (SIGTERM on Unix; nothing on Windows).
    fn terminate(&self) {
        match self {
            Child::Piped { group, .. } => group.terminate(),
            #[cfg(windows)]
            Child::Console(_) => {}
        }
    }
    /// End the whole tree now.
    fn kill(&mut self) {
        match self {
            Child::Piped { group, .. } => drop(std::mem::replace(group, Group(None))),
            #[cfg(windows)]
            Child::Console(process) => process.kill(),
        }
    }
    /// The leader exited on its own: let go of its group without signalling
    /// it. A console's processes still end with the console, as a Unix
    /// terminal's do with its hangup.
    fn release(&mut self) {
        match self {
            Child::Piped { group, .. } => group.release(),
            #[cfg(windows)]
            Child::Console(_) => {}
        }
    }
}

/// Where an operation's lines of input are written.
enum Input {
    Pipe(Box<dyn AsyncWrite + Unpin + Send>),
    #[cfg(windows)]
    Console(chimaera_pty::PtyInput),
}

impl Input {
    async fn line(&mut self, line: &str) -> io::Result<()> {
        match self {
            Input::Pipe(pipe) => {
                pipe.write_all(line.as_bytes()).await?;
                pipe.write_all(b"\n").await?;
                pipe.flush().await
            }
            // A console reads keys: Return is CR.
            #[cfg(windows)]
            Input::Console(input) => input.write_all(format!("{line}\r").as_bytes()).await,
        }
    }
}

/// The console a sign-in's CLI runs on under Windows (an operation's
/// [`Stdin::Terminal`], Claude's connector sign-in). Wide, so a sign-in URL
/// stays on one line; short, since nothing keeps its screen. `command`'s
/// environment changes apply on top of the daemon's; an `env_clear()` does
/// not ([`chimaera_pty::PtyProcess::spawn`]). Started in place on the async
/// worker, as `tokio::process::Command::spawn` is: brief, and never waiting
/// on the program.
#[cfg(windows)]
pub(crate) fn console(command: &std::process::Command) -> io::Result<chimaera_pty::PtyProcess> {
    chimaera_pty::PtyProcess::spawn(command, CONSOLE_COLS, CONSOLE_ROWS)
}
#[cfg(windows)]
const CONSOLE_COLS: u16 = chimaera_pty::MAX_TERMINAL_COLS;
#[cfg(windows)]
const CONSOLE_ROWS: u16 = 24;
/// How long a console's output may take to end after its program exited:
/// the console's own close grace, then as long as a pipe gets after a stop
/// (closing a console waits for its host to finish drawing). A program that
/// left a descendant on the console never holds the result longer.
const CONSOLE_END: Duration = chimaera_pty::PtyProcess::CLOSE_GRACE.saturating_add(TERM_GRACE);

/// Every operation of one kind: at most one per agent, and the last result
/// kept until a new start replaces it or the daemon restarts.
pub(crate) struct Operations<P>(Mutex<HashMap<AgentKind, Arc<Operation<P>>>>);

impl<P> Default for Operations<P> {
    fn default() -> Self {
        Self(Mutex::new(HashMap::new()))
    }
}

impl<P: Progress> Operations<P> {
    pub(crate) fn get(&self, kind: AgentKind) -> Option<Arc<Operation<P>>> {
        lock(&self.0).get(&kind).cloned()
    }
    pub(crate) fn snapshot(&self, kind: AgentKind) -> Option<P> {
        self.get(kind).map(|op| op.snapshot())
    }
    /// The catalog row's summary of this agent's operation.
    pub(crate) fn summary(&self, kind: AgentKind) -> Option<serde_json::Value> {
        self.get(kind).map(|op| {
            op.read(|p| json!({"id": p.id(), "running": p.running(), "phase": p.phase()}))
        })
    }
    /// The operation a POST joins instead of starting another: one still
    /// running (a second window), or the finished one this same request
    /// started (a retry after a lost reply).
    pub(crate) fn joinable(&self, kind: AgentKind, request_id: &str) -> Option<P> {
        self.get(kind)
            .and_then(|op| op.read(|p| joins(p, request_id).then(|| p.clone())))
    }
    /// Register `progress` as the agent's operation — unless one is joinable,
    /// which comes back instead. Decided under the lock: two first clicks
    /// never both start.
    pub(crate) fn start(&self, kind: AgentKind, progress: P) -> Result<Arc<Operation<P>>, P> {
        let mut map = lock(&self.0);
        if let Some(existing) = map.get(&kind) {
            if let Some(p) = existing.read(|p| joins(p, progress.id()).then(|| p.clone())) {
                return Err(p);
            }
        }
        let op = Operation::new(progress);
        map.insert(kind, op.clone());
        Ok(op)
    }
    /// Ask the operation `id` to stop, with `stopping` as its message. Only
    /// the current generation: an old dialog's cancel never reaches a newer
    /// retry.
    pub(crate) fn cancel(
        &self,
        kind: AgentKind,
        id: &str,
        stopping: &str,
    ) -> Result<P, CancelRefused> {
        let op = self.get(kind).ok_or(CancelRefused::Gone)?;
        let mut p = lock(&op.progress);
        if p.id() != id {
            return Err(CancelRefused::Newer);
        }
        if p.running() {
            p.set_phase(Phase::Cancelling);
            p.set_message(stopping);
            op.cancel.send_replace(true);
        }
        Ok(p.clone())
    }
}

/// Whether a POST carrying `request_id` observes `p` instead of starting
/// anew: still running, or the finished operation this same request started.
fn joins<P: Progress>(p: &P, request_id: &str) -> bool {
    p.running() || p.id() == request_id
}

pub(crate) enum CancelRefused {
    /// No operation for this agent (none yet, or the daemon restarted).
    Gone,
    /// A newer operation has replaced the one named.
    Newer,
}

// ---------------------------------------------------------------- routes --

/// A request id the client made up: short, plain, the same on a retry.
pub(crate) fn valid_request_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}
/// A route's `{id}` as a catalog agent.
pub(crate) fn kind(id: &str) -> Option<AgentKind> {
    AgentKind::parse(id).filter(|k| AgentKind::ALL.contains(k))
}
pub(crate) fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

// ---------------------------------------------------------------- output --

/// Append `text` to a buffer that keeps its last `OUTPUT_LIMIT` bytes (cut
/// on a char boundary). True when something was cut.
pub(crate) fn append_capped(buf: &mut String, text: &str) -> bool {
    buf.push_str(text);
    if buf.len() <= OUTPUT_LIMIT {
        return false;
    }
    let mut cut = buf.len() - OUTPUT_LIMIT;
    while !buf.is_char_boundary(cut) {
        cut += 1;
    }
    buf.drain(..cut);
    true
}

/// [`append_capped`] for raw bytes: append, keeping the newest
/// [`OUTPUT_LIMIT`].
pub(crate) fn append_bytes_capped(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(bytes);
    if buf.len() > OUTPUT_LIMIT {
        buf.drain(..buf.len() - OUTPUT_LIMIT);
    }
}

/// Terminal output minus its controls: ANSI CSI/OSC sequences and other
/// control characters, newlines and tabs kept. A cursor move to another row
/// counts as a newline: a ConPTY draws line breaks and blank lines that way
/// (`ESC[3;1H`), and a URL must not run into the next line's words. A move
/// within the row (a column, or an absolute move to the row the text is
/// known to be on) adds nothing, so a URL redrawn in pieces stays whole; an
/// absolute move while the row is unknown counts as another row.
pub(crate) fn strip_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // The cursor's row as far as the moves seen tell it (1-based); text
    // that wraps at the terminal's width goes unnoticed.
    let mut row: Option<u32> = None;
    let mut params = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    // CSI: parameters/intermediates, then one final byte.
                    params.clear();
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            if let Some((to, breaks)) = row_move(c, &params, row) {
                                if breaks && !out.is_empty() && !out.ends_with('\n') {
                                    out.push('\n');
                                }
                                row = to;
                            }
                            break;
                        }
                        // Bounded: a cursor move's parameters are short.
                        if params.len() < 32 {
                            params.push(c);
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    // OSC: until BEL or ST (ESC \).
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        if c == '\n' {
            row = row.map(|r| r.saturating_add(1));
        }
        if !c.is_control() || matches!(c, '\n' | '\t') {
            out.push(c);
        }
    }
    out
}

/// What the CSI sequence ending in `fin` with `params` does to the cursor's
/// row, from `row`: the row it lands on (`None` when unknown) and whether
/// that is a line break in the text. `None` for anything but a row move.
/// CUP, HVP and VPA move absolutely (a break unless the row is known to be
/// the same), CNL and CPL to the start of another line (always a break), CUU
/// and CUD up or down within a column (never one: a redraw, not a new line).
fn row_move(fin: char, params: &str, row: Option<u32>) -> Option<(Option<u32>, bool)> {
    // A private sequence (`ESC[?25h`) moves nothing.
    if params.starts_with(['?', '<', '=', '>']) {
        return None;
    }
    // The first parameter: missing or 0 means 1.
    let first = params.split(';').next().unwrap_or("");
    let n = if first.is_empty() {
        Some(1)
    } else {
        first.parse::<u32>().ok().map(|n| n.max(1))
    };
    match fin {
        'H' | 'f' | 'd' => Some((n, n.is_none() || row != n)),
        'E' | 'B' => Some((row.zip(n).map(|(r, n)| r.saturating_add(n)), fin == 'E')),
        'F' | 'A' => Some((
            row.zip(n).map(|(r, n)| r.saturating_sub(n).max(1)),
            fin == 'F',
        )),
        _ => None,
    }
}

// --------------------------------------------------------------- process --

/// A process to run as the operation. The owning module configures the
/// command (program, argv, cwd, env); the engine adds the stdio and the
/// process group.
pub(crate) struct Run {
    pub(crate) command: tokio::process::Command,
    pub(crate) stdin: Stdin,
    pub(crate) deadline: Duration,
    pub(crate) output: OutputEnd,
}

pub(crate) enum Stdin {
    /// `/dev/null`.
    Closed,
    /// Kept open for [`Operation::send_line`]; `closed` is the message when
    /// a line could not be written (the process stopped reading).
    Lines { closed: &'static str },
    /// [`Stdin::Lines`] through a pseudo-terminal instead of a pipe, for a
    /// CLI that treats a piped stdin as its input and stops asking (agy's
    /// print-mode login). Unix: echo is off; stdout and stderr stay pipes.
    /// Windows: the whole process runs on a ConPTY ([`console`]), whose
    /// output is stdout and stderr in one ([`Stream::Stdout`]); a typed line
    /// the console echoes is taken out of that output (`Unecho`), and the
    /// output is waited for past a clean exit, since it ends only once the
    /// console closes.
    Terminal { closed: &'static str },
}

/// The pseudo-terminal behind [`Stdin::Terminal`] on Unix: the parent's
/// writing end and the end the child gets as stdin. Both close on exec, so
/// no other child the daemon spawns meanwhile inherits either.
#[cfg(unix)]
fn stdin_terminal() -> io::Result<(std::fs::File, std::os::fd::OwnedFd)> {
    use nix::{
        fcntl::{fcntl, FcntlArg, FdFlag},
        sys::termios::{tcgetattr, tcsetattr, LocalFlags, SetArg},
    };
    let pty = nix::pty::openpty(None, None).map_err(io::Error::from)?;
    for fd in [&pty.master, &pty.slave] {
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).map_err(io::Error::from)?;
    }
    // Nobody reads the master: an echoed code would only sit in its buffer.
    let mut modes = tcgetattr(&pty.slave).map_err(io::Error::from)?;
    modes.local_flags.remove(LocalFlags::ECHO);
    tcsetattr(&pty.slave, SetArg::TCSANOW, &modes).map_err(io::Error::from)?;
    Ok((std::fs::File::from(pty.master), pty.slave))
}

/// Never reached: Windows runs a [`Stdin::Terminal`] process on a ConPTY
/// before stdio is chosen ([`Operation::spawn`]).
#[cfg(not(unix))]
fn stdin_terminal() -> io::Result<(std::fs::File, std::fs::File)> {
    Err(io::ErrorKind::Unsupported.into())
}

/// When the operation's result is read.
pub(crate) enum OutputEnd {
    /// Once the pipes close: the output IS the result (an installer script),
    /// and the leader stays unreaped while descendants hold them, so a
    /// cancel cannot signal a recycled group id.
    // Unused since managed installs moved into the daemon (`runtimes::install`).
    #[allow(dead_code)]
    Drained,
    /// As soon as the leader exits, the pipes given this long to land what
    /// they still hold: the verdict comes from elsewhere (a status command),
    /// and a helper the process left holding stdout must not turn a success
    /// into a deadline failure.
    Grace(Duration),
}

pub(crate) enum Exit {
    /// Cancelled before the process was started.
    NotStarted,
    SpawnFailed(io::Error),
    /// The process ended on its own, with its exit code (none for a signal).
    Exited(Option<i32>),
    /// Stopped on a cancel, after the group was signalled.
    Cancelled(Option<i32>),
    /// Stopped at the deadline, after the group was signalled.
    TimedOut(Option<i32>),
}

/// `argv` in `cwd` with exactly `env` (the names in `remove` taken out of
/// the inherited environment).
pub(crate) fn command(
    argv: &[String],
    cwd: &Path,
    env: Vec<(String, String)>,
    remove: Vec<String>,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::from(chimaera_core::proc::command(&argv[0]));
    cmd.args(&argv[1..]).current_dir(cwd).envs(env);
    for name in remove {
        cmd.env_remove(name);
    }
    cmd
}

/// The process group (Windows: the Job Object), killed outright when
/// dropped. Release it once the leader is reaped — its id may be someone
/// else's by then.
struct Group(Option<chimaera_core::proc::ProcessTree>);
impl Group {
    fn terminate(&self) {
        if let Some(tree) = &self.0 {
            tree.terminate();
        }
    }
    /// Let go without killing: a dropped tree never signals anything.
    fn release(&mut self) {
        self.0 = None;
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if let Some(tree) = &self.0 {
            tree.kill();
        }
    }
}

/// Give the pipe readers `grace` to land what the pipes still hold, then end
/// them: a helper the process left behind holding stdout must not keep this
/// task, the pipes and the record alive for its own lifetime.
async fn settle_reads(reads: &mut Option<JoinHandle<()>>, grace: Duration) {
    if let Some(handle) = reads.as_mut() {
        if tokio::time::timeout(grace, &mut *handle).await.is_err() {
            handle.abort();
        }
    }
    *reads = None;
}

async fn drain<P: Progress>(mut pipe: impl AsyncRead + Unpin, stream: Stream, op: &Operation<P>) {
    let mut buf = [0; 4096];
    while let Ok(n) = pipe.read(&mut buf).await {
        if n == 0 {
            break;
        }
        op.update(|p| p.on_output(stream, &buf[..n]));
    }
}

/// [`drain`] for a console: its one stream, minus the echo of each line
/// typed into it.
#[cfg(windows)]
async fn drain_console<P: Progress>(mut output: impl AsyncRead + Unpin, op: &Operation<P>) {
    let mut buf = [0; 4096];
    let mut unecho = Unecho::default();
    while let Ok(n) = output.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let kept = unecho.filter(&buf[..n], &lock(&op.typed));
        if !kept.is_empty() {
            op.update(|p| p.on_output(Stream::Stdout, &kept));
        }
    }
    let rest = unecho.finish();
    if !rest.is_empty() {
        op.update(|p| p.on_output(Stream::Stdout, &rest));
    }
}

/// Takes the lines typed into a console out of what the console prints: a
/// console in its usual (cooked) mode echoes a pasted code, and the output
/// is kept and shown. Exact bytes only, never a pattern; an occurrence split
/// across two reads is held back until the next one decides it.
#[cfg(any(windows, test))]
#[derive(Default)]
struct Unecho {
    /// The output's tail that is the start of a typed line, held back.
    carry: Vec<u8>,
}

#[cfg(any(windows, test))]
impl Unecho {
    /// Lines kept to take out: a sign-in types one code, perhaps a retry.
    const LINES: usize = 4;
    /// Bytes kept of each: a code is far shorter, and the scan's cost and
    /// the carry stay bounded. A longer line loses only its start.
    const LINE_BYTES: usize = 512;
    /// Shorter lines are left in the output: they are no secret, and taking
    /// them out would eat ordinary words.
    const MIN_BYTES: usize = 4;

    fn remember(typed: &mut Vec<Vec<u8>>, line: &str) {
        let line = &line.as_bytes()[..line.len().min(Self::LINE_BYTES)];
        if line.len() < Self::MIN_BYTES || typed.iter().any(|t| t == line) {
            return;
        }
        if typed.len() == Self::LINES {
            typed.remove(0);
        }
        typed.push(line.to_vec());
    }

    /// `chunk` without any typed line, minus a tail that may still become
    /// one (kept for the next call).
    fn filter(&mut self, chunk: &[u8], typed: &[Vec<u8>]) -> Vec<u8> {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(chunk);
        let mut out = Vec::with_capacity(buf.len());
        let mut at = 0;
        'scan: while at < buf.len() {
            let rest = &buf[at..];
            for line in typed {
                if rest.starts_with(line) {
                    at += line.len();
                    continue 'scan;
                }
            }
            if typed.iter().any(|line| line.starts_with(rest)) {
                self.carry = rest.to_vec();
                break;
            }
            out.push(buf[at]);
            at += 1;
        }
        out
    }

    /// The output ended: a held-back tail was not a typed line after all.
    fn finish(self) -> Vec<u8> {
        self.carry
    }
}

/// The next stdin line, or forever when there is no channel (the sender
/// lives as long as the operation, so a closed channel is the same).
async fn next_line(lines: &mut Option<mpsc::Receiver<String>>) -> String {
    match lines {
        Some(rx) => match rx.recv().await {
            Some(line) => line,
            None => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_short_plain_and_never_empty() {
        assert!(valid_request_id("install-1"));
        assert!(valid_request_id(&"a".repeat(128)));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id(&"a".repeat(129)));
        assert!(!valid_request_id("bad id!"));
        assert!(!valid_request_id("a/b"));
    }

    #[test]
    fn the_output_cap_cuts_the_head_on_a_char_boundary() {
        let mut buf = String::new();
        assert!(!append_capped(&mut buf, "head"));
        let cut = append_capped(&mut buf, &"é".repeat(OUTPUT_LIMIT));
        assert!(cut);
        assert!(buf.len() <= OUTPUT_LIMIT);
        assert!(buf.chars().all(|c| c == 'é'));
        assert!(buf.ends_with('é'));
    }

    #[test]
    fn controls_go_text_stays() {
        assert_eq!(
            strip_controls(
                "\x1b[31merror:\x1b[0m x\ty\n\x1b]8;;https://a.test\x07link\x1b]8;;\x07\x07"
            ),
            "error: x\ty\nlink"
        );
        // What a ConPTY draws for "line\n\nurl\n\nprompt": cursor moves.
        assert_eq!(
            strip_controls(
                "\x1b[?25lsign in:\x1b[3;1H\x1b[?25lhttps://a.test/x\x1b[6;1HEnter code: \x1b[?25h"
            ),
            "sign in:\nhttps://a.test/x\nEnter code: "
        );
    }

    #[test]
    fn a_move_within_the_row_never_splits_a_url() {
        let url = format!("https://a.test/{}", "x".repeat(300));
        // An absolute move to the row the text is on, after a known row and
        // after a newline counted from it.
        assert_eq!(
            strip_controls(&format!("\x1b[2;1H{url}\x1b[2;316Hrest")),
            format!("{url}rest")
        );
        assert_eq!(
            strip_controls(&format!(
                "\x1b[1;1Hsign in:\n{url}\x1b[2;316Hrest\x1b[4;1Hdone"
            )),
            format!("sign in:\n{url}rest\ndone")
        );
        // Column-only moves and a redraw up or down a column add nothing.
        assert_eq!(
            strip_controls(&format!("{url}\x1b[316Gr\x1b[1Ce\x1b[1A\x1b[1Bst")),
            format!("{url}rest")
        );
        // The next line is always another row, known or not.
        assert_eq!(
            strip_controls("one\x1b[Etwo\x1b[1Fthree"),
            "one\ntwo\nthree"
        );
    }

    #[test]
    fn typed_lines_are_taken_out_of_the_echo_even_split_across_reads() {
        let mut typed = Vec::new();
        Unecho::remember(&mut typed, "4/0Abc_def");
        // Too short to be a secret, left in the output.
        Unecho::remember(&mut typed, "y");
        assert_eq!(typed, [b"4/0Abc_def".to_vec()]);

        let mut unecho = Unecho::default();
        let mut out = unecho.filter(b"Enter the code: 4/0A", &typed);
        out.extend(unecho.filter(b"bc_def\r\nok 4/0Abc_def 4/0", &typed));
        out.extend(unecho.finish());
        assert_eq!(out, b"Enter the code: \r\nok  4/0");

        // A held-back start that never became the line is not lost.
        let mut unecho = Unecho::default();
        let mut out = unecho.filter(b"go 4/0", &typed);
        out.extend(unecho.filter(b"x", &typed));
        assert_eq!(out, b"go 4/0x");
    }
}
