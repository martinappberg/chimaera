//! Session internals: PTY plumbing, the headless terminal, and the pump
//! threads that keep them in sync.
//!
//! Lock ordering (to avoid deadlocks): `term` -> `master` -> `state` ->
//! `title`. Never acquire an earlier lock while holding a later one.

use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config as TermConfig, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use anyhow::Context;
use bytes::Bytes;
#[cfg(unix)]
use portable_pty::ChildKiller;
use portable_pty::{native_pty_system, MasterPty, PtySize};
use tokio::sync::{broadcast, mpsc};

use crate::exec::ShellKind;
use crate::{
    lock_unpoisoned, marks::now_ms, marks::Marks, marks::ShellPhase, snapshot, validate_dimensions,
    Attachment, SessionEvent, SessionId, SessionInfo, SpawnOpts,
};

/// How long `kill()` waits after SIGHUP before force-killing a still-living
/// child with SIGKILL. A shell normally exits on SIGHUP at once, so this only
/// elapses for a child that ignores or misses it. Public because the daemon's
/// shutdown path must outlive it: the escalation runs on a detached thread that
/// dies with the process, so a caller about to `exit()` has to wait this long
/// after `kill_all` for the force-kill to actually land.
pub const KILL_ESCALATION_GRACE: Duration = Duration::from_secs(2);

/// Scrollback history kept per session.
const SCROLLBACK_LINES: usize = 10_000;
/// Capacity of the live-output broadcast channel — in chunks, not bytes, so
/// the memory bound is this × the 8 KiB read buffer: 16 MiB per session with
/// at least one (possibly parked) receiver pinning the ring. The ring only
/// serves catch-up; a receiver that falls further behind repaints from the
/// server-side grid instead, so a deeper ring buys RSS, not fidelity (it was
/// 4096 = 32 MiB/session, a fifth of the login-node budget each). It is not
/// cut further because a visible attachment on a slow link that trips
/// `Lagged` pays an uncapped scrollback repaint down that same link, and a
/// chatty small-chunk producer fills slots far faster than bytes: the depth
/// stays the burst absorber until lag repaints are coalesced.
const OUTPUT_CHANNEL_CAPACITY: usize = 2048;
/// Capacity of the session-event broadcast channel.
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// Capacity of the stdin mpsc channel. Terminal WebSocket input is split into
/// 64 KiB chunks before it reaches this queue, so a stalled PTY can retain at
/// most about 4 MiB of interactive input rather than hundreds of large frames.
const INPUT_CHANNEL_CAPACITY: usize = 64;

/// Minimal `Dimensions` impl for constructing/resizing the headless `Term`.
struct TermDimensions {
    cols: u16,
    rows: u16,
}

impl Dimensions for TermDimensions {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }

    fn screen_lines(&self) -> usize {
        self.rows as usize
    }

    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Mutable per-session state guarded by one mutex.
struct SessionState {
    /// Display name; renameable for the session's whole life.
    name: String,
    /// Whether `name` was pinned explicitly (spawn name or user rename).
    renamed: bool,
    cols: u16,
    rows: u16,
    alive: bool,
    exit_status: Option<i32>,
}

/// Receives events from the headless `Term` (OSC title changes, bell, ...)
/// while the vte parser is advancing it.
#[derive(Clone)]
pub(crate) struct EventProxy {
    events_tx: broadcast::Sender<SessionEvent>,
    title: Arc<Mutex<Option<String>>>,
    #[cfg(windows)]
    replies: Option<TermReplies>,
}

/// Where the headless `Term` answers terminal queries on Windows. ConPTY
/// (created with `PSEUDOCONSOLE_INHERIT_CURSOR` by portable-pty) asks for the
/// cursor position at startup and holds back all output until it is
/// answered, so a session nobody has attached to yet would never draw its
/// first prompt. The headless `Term` answers only while no client shows the
/// live stream ([`Viewers`]): a shown xterm.js answers the same query
/// itself, and a second reply would land in the shell as typed input. A
/// parked view receives nothing until it is shown again, so it does not
/// count: a TUI started in a background tab gets its answers. `send_event`
/// runs inside `parser.advance` under the term lock, the same lock a
/// rendering `attach` counts itself under, so the count is exact for the
/// chunk at hand there.
#[cfg(windows)]
#[derive(Clone)]
struct TermReplies {
    viewers: Arc<Viewers>,
    input_tx: mpsc::Sender<Bytes>,
}

/// Who answers the terminal's queries: the clients that show the live
/// stream, counted, and how many queries the output has carried. A view
/// parked while a query went by must not replay it on unpark (its xterm
/// would answer what was already answered), so it repaints instead
/// ([`crate::View::unpark`]).
#[derive(Default)]
pub(crate) struct Viewers {
    pub(crate) shown: std::sync::atomic::AtomicUsize,
    pub(crate) queries: AtomicU64,
}

/// A console window's title, unless it is Windows' default: a console is
/// titled with its program's full path (`C:\\WINDOWS\\...\\powershell.exe`)
/// until the program sets its own, and that names nothing the session's own
/// naming (the shell, the agent's first prompt, the running command) doesn't
/// name better, so it counts as no title. cmd.exe appends the command it runs
/// (`C:\\…\\cmd.exe - ping host`) and ConPTY never reports the title going
/// back, so that form counts as no title too: the session's naming polls the
/// running command itself. Any other title is kept.
#[cfg(any(windows, test))]
pub(crate) fn console_title(title: String) -> Option<String> {
    let head = title
        .split_once(" - ")
        .map_or(title.as_str(), |(head, _)| head);
    // An elevated console prefixes its role in the user's language
    // ("Administrator: C:\\…\\pwsh.exe"), so the path is the title's tail.
    let path = head.rsplit_once(": ").map_or(head, |(_, tail)| tail);
    let bytes = path.as_bytes();
    let is_drive_path = bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let default = is_drive_path && path.to_ascii_lowercase().ends_with(".exe");
    (!default).then_some(title)
}

/// ConPTY's startup cursor query (`PSEUDOCONSOLE_INHERIT_CURSOR`, set by
/// portable-pty): it is the console's first output, and the console draws
/// nothing until it is answered. A client may or may not be attached by then,
/// and an attached one may not answer (a parked view receives no output), so
/// the daemon answers this one query itself — a fresh console starts at the
/// top left — and keeps it off the stream clients see, so no xterm answers
/// it a second time. Later queries take the usual path.
#[cfg(windows)]
struct StartupQuery {
    input: mpsc::Sender<Bytes>,
    /// Output bytes looked at so far without finding the query.
    seen: usize,
}

/// How far into a console's output its startup query is looked for.
#[cfg(windows)]
const STARTUP_QUERY_WINDOW: usize = 4096;

/// After the program exits, how long the reader is given to bring its last
/// output into the grid before the owner snapshots the screen as the
/// session's last words. A Unix pty holds the output in the kernel buffer
/// by the time the child exits; a console still has to draw it, as long as
/// a bare program's console is kept for the same reason.
#[cfg(windows)]
const LAST_WORDS_GRACE: Duration = crate::PtyProcess::CLOSE_GRACE;
#[cfg(not(windows))]
const LAST_WORDS_GRACE: Duration = Duration::from_millis(60);

/// Answer and strip [`StartupQuery`] when `chunk` holds it: `Some(chunk
/// without it)`, or `None` to use the chunk as read.
#[cfg(windows)]
fn answer_startup_query(pending: &mut Option<StartupQuery>, chunk: &[u8]) -> Option<Vec<u8>> {
    let query = pending.as_mut()?;
    match crate::console::answer_cursor_queries(chunk, &query.input, true) {
        Some(rest) => {
            *pending = None;
            Some(rest)
        }
        None => {
            query.seen += chunk.len();
            if query.seen > STARTUP_QUERY_WINDOW {
                *pending = None;
            }
            None
        }
    }
}

impl EventListener for EventProxy {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::Title(title) => {
                #[cfg(windows)]
                let Some(title) = console_title(title) else {
                    *lock_unpoisoned(&self.title) = None;
                    return;
                };
                *lock_unpoisoned(&self.title) = Some(title.clone());
                let _ = self.events_tx.send(SessionEvent::Title { title });
            }
            TermEvent::ResetTitle => {
                *lock_unpoisoned(&self.title) = None;
            }
            // Bell is intentionally ignored for now.
            TermEvent::Bell => {}
            #[cfg(windows)]
            TermEvent::PtyWrite(reply) => {
                if let Some(replies) = &self.replies {
                    // Counted before the check, so an unpark that counts
                    // itself in before reading this never misses a query
                    // answered here (`View::unpark`).
                    replies.viewers.queries.fetch_add(1, Ordering::SeqCst);
                    if replies.viewers.shown.load(Ordering::SeqCst) == 0 {
                        // A full input queue means the shell is not reading;
                        // dropping a query reply then costs nothing more.
                        let _ = replies.input_tx.try_send(Bytes::from(reply));
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) struct Session {
    id: SessionId,
    cwd: PathBuf,
    created_at: u64,
    /// OS pid of the direct child, captured at spawn.
    child_pid: Option<u32>,
    term: Arc<Mutex<Term<EventProxy>>>,
    /// The pty. Windows: taken and dropped to close the console
    /// (`ClosePseudoConsole`), the hangup of [`Session::kill`].
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    /// The child's killer (SIGHUP). Windows hangs up by closing the console.
    #[cfg(unix)]
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    state: Arc<Mutex<SessionState>>,
    title: Arc<Mutex<Option<String>>>,
    input_tx: mpsc::Sender<Bytes>,
    output_tx: broadcast::Sender<Bytes>,
    events_tx: broadcast::Sender<SessionEvent>,
    /// Shell-integration marks: OSC 133 phase + command journal.
    marks: Arc<Marks>,
    /// Unix ms of the most recent PTY output chunk (the spawn instant until
    /// the first byte arrives), stamped by the reader thread. Output recency
    /// is the busy signal for agent TUIs with no deeper integration.
    last_output_at: Arc<AtomicU64>,
    /// Serializes agent execs against this session's shell.
    exec_lock: Arc<tokio::sync::Mutex<()>>,
    /// Which shell language the exec engine's sentinel line is typed in.
    shell: ShellKind,
    /// The clients that show the live stream, and the queries it carried.
    viewers: Arc<Viewers>,
    /// The child's Job Object, kill-on-close: what ends the terminal's
    /// processes if the daemon dies without closing its consoles (a crash,
    /// a forced kill). A closed terminal ends its programs another way, by
    /// closing the console ([`Session::kill`]), and lets this go first, so
    /// a program with windows started from it lives on. `None` when
    /// assignment failed.
    #[cfg(windows)]
    tree: Option<chimaera_core::proc::ProcessTree>,
    /// The console's host, ended when a program on the closed console never
    /// took the close ([`crate::console::ConsoleHost`]). Taken by the
    /// hangup; `None` when it was not found.
    #[cfg(windows)]
    console_host: Mutex<Option<crate::console::ConsoleHost>>,
}

impl Session {
    pub(crate) fn spawn(
        id: SessionId,
        opts: &SpawnOpts,
        on_exit: Box<dyn FnOnce() + Send + 'static>,
    ) -> anyhow::Result<Arc<Session>> {
        // openpty and the headless Term must never see an invalid or
        // allocation-hostile grid. `resize` shares this exact boundary.
        validate_dimensions(opts.cols, opts.rows)?;
        let cwd = opts.cwd.clone();
        let explicit_name = opts.name.clone().filter(|n| !n.is_empty());
        let renamed = explicit_name.is_some();
        let name = explicit_name.unwrap_or_else(|| {
            cwd.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| cwd.to_string_lossy().into_owned())
        });

        let open = || {
            native_pty_system().openpty(PtySize {
                rows: opts.rows,
                cols: opts.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
        };
        #[cfg(windows)]
        let (pty, console_host) = crate::console::open_with_host(open);
        #[cfg(not(windows))]
        let pty = open();
        let pty = pty.context("openpty failed")?;

        let (mut cmd, shell) = match &opts.command {
            Some(argv) => {
                let program = argv
                    .first()
                    .ok_or_else(|| anyhow::anyhow!("empty command"))?;
                // A launcher the process redirects (the daemon's: Cursor's
                // `cursor-agent.cmd`) runs as its program here too, as in
                // every other spawn (`chimaera_core::proc::launcher_redirect`).
                let mut cmd =
                    match chimaera_core::proc::launcher_redirect(std::ffi::OsStr::new(program)) {
                        Some(redirect) => {
                            let mut cmd = crate::console::pty_command(&redirect.program);
                            cmd.args(&redirect.args);
                            for (name, value) in &redirect.env {
                                cmd.env(name, value);
                            }
                            cmd
                        }
                        None => crate::console::pty_command(program),
                    };
                cmd.args(&argv[1..]);
                (cmd, ShellKind::of(program))
            }
            None => {
                #[cfg(unix)]
                let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
                #[cfg(windows)]
                let shell = chimaera_core::login_shell();
                let kind = ShellKind::of(&shell);
                // A shell whose stdin is a PTY starts in interactive mode.
                (crate::console::pty_command(shell), kind)
            }
        };
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        for name in &opts.env_remove {
            cmd.env_remove(name);
        }
        for (name, value) in &opts.env {
            cmd.env(name, value);
        }

        #[cfg(windows)]
        crate::console::take_ctrl_c(&id);
        let mut child = pty
            .slave
            .spawn_command(cmd)
            .context("failed to spawn command in pty")?;
        // Drop the slave side so the master reader sees EOF when the child
        // (and any descendants holding the tty) exit.
        drop(pty.slave);
        let master = pty.master;

        let mut reader = master
            .try_clone_reader()
            .context("failed to clone pty reader")?;
        let mut writer = master.take_writer().context("failed to take pty writer")?;
        #[cfg(unix)]
        let killer = child.clone_killer();
        let child_pid = child.process_id();
        // Held for as long as the session lives. A session that ends closes
        // its console instead and lets the job go (`Session::kill`, `Drop`).
        #[cfg(windows)]
        let tree = crate::console::adopt_tree(child_pid, &id);

        let (output_tx, _) = broadcast::channel::<Bytes>(OUTPUT_CHANNEL_CAPACITY);
        let (events_tx, _) = broadcast::channel::<SessionEvent>(EVENT_CHANNEL_CAPACITY);
        let (input_tx, mut input_rx) = mpsc::channel::<Bytes>(INPUT_CHANNEL_CAPACITY);

        let title = Arc::new(Mutex::new(None));
        let viewers = Arc::new(Viewers::default());
        let proxy = EventProxy {
            events_tx: events_tx.clone(),
            title: Arc::clone(&title),
            #[cfg(windows)]
            replies: Some(TermReplies {
                viewers: Arc::clone(&viewers),
                input_tx: input_tx.clone(),
            }),
        };
        let term_config = TermConfig {
            scrolling_history: opts
                .scrollback
                .unwrap_or(SCROLLBACK_LINES)
                .min(crate::MAX_SCROLLBACK_LINES),
            ..TermConfig::default()
        };
        let dims = TermDimensions {
            cols: opts.cols,
            rows: opts.rows,
        };
        let term = Arc::new(Mutex::new(Term::new(term_config, &dims, proxy)));

        let state = Arc::new(Mutex::new(SessionState {
            name: name.clone(),
            renamed,
            cols: opts.cols,
            rows: opts.rows,
            alive: true,
            exit_status: None,
        }));

        let marks = Arc::new(Marks::new());
        // The folder the daemon chose: a shell reporting a folder on the same
        // share is believed (the server adds the workspace root).
        marks.trust(cwd.clone());
        // Seeded with the spawn instant so a TUI reads as active while it
        // boots (before its first paint) instead of flickering idle->active.
        let last_output_at = Arc::new(AtomicU64::new(now_ms()));

        // Reader thread: pump PTY output into the headless Term and the live
        // broadcast channel. Advancing the parser and broadcasting happen
        // under the term lock so attach() (which subscribes and renders the
        // snapshot under the same lock) sees each chunk exactly once: either
        // in the snapshot or on the live stream, never both or neither.
        // The marks scanner is fed outside the term lock (it has its own).
        {
            let term = Arc::clone(&term);
            let output_tx = output_tx.clone();
            let events_tx = events_tx.clone();
            let marks = Arc::clone(&marks);
            let last_output_at = Arc::clone(&last_output_at);
            let id = id.clone();
            #[cfg(windows)]
            let mut handshake = Some(StartupQuery {
                input: input_tx.clone(),
                seen: 0,
            });
            std::thread::Builder::new()
                .name(format!("pty-read-{id}"))
                .spawn(move || {
                    let mut parser: Processor<StdSyncHandler> = Processor::new();
                    let mut buf = [0u8; 8192];
                    let mut phase = ShellPhase::Unknown;
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                #[cfg(windows)]
                                let answered = answer_startup_query(&mut handshake, &buf[..n]);
                                #[cfg(windows)]
                                let chunk: &[u8] = answered.as_deref().unwrap_or(&buf[..n]);
                                #[cfg(not(windows))]
                                let chunk: &[u8] = &buf[..n];
                                last_output_at.store(now_ms(), Ordering::Relaxed);
                                marks.feed(chunk);
                                {
                                    let mut term = lock_unpoisoned(&term);
                                    parser.advance(&mut *term, chunk);
                                    if output_tx.receiver_count() > 0 {
                                        let _ = output_tx.send(Bytes::copy_from_slice(chunk));
                                    }
                                }
                                let now = marks.phase();
                                if now != phase {
                                    phase = now;
                                    let _ = events_tx.send(SessionEvent::Shell { phase });
                                }
                            }
                            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                            Err(e) => {
                                tracing::debug!(session = %id, error = %e, "pty reader stopped");
                                break;
                            }
                        }
                    }
                    tracing::debug!(session = %id, "pty reader thread exited");
                })
                .context("failed to spawn pty reader thread")?;
        }

        // Writer thread: drain the input channel into the PTY master. The
        // portable-pty writer is blocking, so this lives on its own thread.
        {
            let id = id.clone();
            std::thread::Builder::new()
                .name(format!("pty-write-{id}"))
                .spawn(move || {
                    while let Some(data) = input_rx.blocking_recv() {
                        if let Err(e) = writer.write_all(&data).and_then(|()| writer.flush()) {
                            tracing::debug!(session = %id, error = %e, "pty writer stopped");
                            break;
                        }
                    }
                })
                .context("failed to spawn pty writer thread")?;
        }

        // Wait thread: reap the child, record its exit status, publish
        // Exited, then hand control back to the owner (which unregisters the
        // session — exited shells vanish, tmux-style).
        {
            let state = Arc::clone(&state);
            let events_tx = events_tx.clone();
            let id = id.clone();
            std::thread::Builder::new()
                .name(format!("pty-wait-{id}"))
                .spawn(move || {
                    let status = match child.wait() {
                        Ok(status) => {
                            if status.signal().is_some() {
                                None
                            } else {
                                Some(status.exit_code() as i32)
                            }
                        }
                        Err(e) => {
                            tracing::warn!(session = %id, error = %e, "failed to wait for child");
                            None
                        }
                    };
                    {
                        let mut state = lock_unpoisoned(&state);
                        state.alive = false;
                        state.exit_status = status;
                    }
                    let _ = events_tx.send(SessionEvent::Exited { status });
                    tracing::info!(session = %id, exit_status = ?status, "session exited");
                    // The owner snapshots the screen as the session's last
                    // words before unregistering it.
                    std::thread::sleep(LAST_WORDS_GRACE);
                    on_exit();
                })
                .context("failed to spawn child wait thread")?;
        }

        tracing::info!(session = %id, name = %name, cwd = %cwd.display(), "spawned session");

        Ok(Arc::new(Session {
            id,
            cwd,
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            child_pid,
            term,
            master: Mutex::new(Some(master)),
            #[cfg(unix)]
            killer: Mutex::new(killer),
            state,
            title,
            input_tx,
            output_tx,
            events_tx,
            marks,
            last_output_at,
            exec_lock: Arc::new(tokio::sync::Mutex::new(())),
            shell,
            viewers,
            #[cfg(windows)]
            tree,
            #[cfg(windows)]
            console_host: Mutex::new(console_host),
        }))
    }

    pub(crate) fn info(&self) -> SessionInfo {
        let (name, renamed, cols, rows, alive, exit_status) = {
            let state = lock_unpoisoned(&self.state);
            (
                state.name.clone(),
                state.renamed,
                state.cols,
                state.rows,
                state.alive,
                state.exit_status,
            )
        };
        SessionInfo {
            id: self.id.clone(),
            name,
            cwd: self.cwd.clone(),
            cols,
            rows,
            created_at: self.created_at,
            alive,
            exit_status,
            title: lock_unpoisoned(&self.title).clone(),
            pid: self.child_pid,
            renamed,
            phase: self.marks.phase(),
            last_output_at: self.last_output_at.load(Ordering::Relaxed),
        }
    }

    /// Pin a user-chosen display name; it stays authoritative over every
    /// derived name (OSC titles, agent titles, foreground commands) for the
    /// session's whole life.
    pub(crate) fn rename(&self, name: String) {
        let mut state = lock_unpoisoned(&self.state);
        state.name = name;
        state.renamed = true;
    }

    /// Shell-integration marks (phase + command journal) for this session.
    pub(crate) fn marks(&self) -> Arc<Marks> {
        Arc::clone(&self.marks)
    }

    /// Queue bytes to the PTY without an attachment (exec engine path).
    pub(crate) fn input(&self) -> mpsc::Sender<Bytes> {
        self.input_tx.clone()
    }

    /// Per-session exec serialization lock.
    pub(crate) fn exec_lock(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.exec_lock)
    }

    /// The shell language this session's sentinel execs are typed in.
    pub(crate) fn shell(&self) -> ShellKind {
        self.shell
    }

    /// Plain-text rendering of the last `last_n` logical lines on screen.
    pub(crate) fn screen_text(&self, last_n: usize) -> String {
        let term = lock_unpoisoned(&self.term);
        snapshot::screen_text(&term, last_n)
    }

    /// Foreground process group on the tty (`tcgetpgrp` on the master fd).
    /// `None` when the platform or tty cannot answer.
    pub(crate) fn foreground_pid(&self) -> Option<i32> {
        #[cfg(unix)]
        {
            lock_unpoisoned(&self.master)
                .as_ref()
                .and_then(|master| master.process_group_leader())
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// The one attach body (both public shapes delegate here, so the
    /// subscribe discipline can't drift between them). Rendering holds the
    /// term lock across subscribe + render so no output chunk can land
    /// between the snapshot and the live stream (see reader thread). The
    /// quiet path renders nothing, so there is no snapshot/stream boundary
    /// to protect and the plain atomic subscribes suffice — it never takes
    /// the term lock the output mirror contends on.
    fn attach_inner(&self, render: bool) -> Attachment {
        let (snapshot, output, events, view) = if render {
            let term = lock_unpoisoned(&self.term);
            let output = self.output_tx.subscribe();
            let events = self.events_tx.subscribe();
            // Shown from the first chunk it receives: counted under the
            // lock the output is advanced (and queries answered) under.
            let view = crate::View::shown(Arc::clone(&self.viewers));
            let title = lock_unpoisoned(&self.title).clone();
            let snapshot = snapshot::render_snapshot(&term, title.as_deref());
            drop(term);
            (snapshot, output, events, view)
        } else {
            (
                Vec::new(),
                self.output_tx.subscribe(),
                self.events_tx.subscribe(),
                crate::View::parked(Arc::clone(&self.viewers)),
            )
        };
        Attachment {
            info: self.info(),
            snapshot,
            output,
            events,
            input: self.input_tx.clone(),
            view,
        }
    }

    pub(crate) fn attach(&self) -> Attachment {
        self.attach_inner(true)
    }

    /// Attach without rendering a snapshot (empty `snapshot`): the parked
    /// attach for clients that will not display the grid until later — a
    /// full-scrollback render (~95 ms under the term lock, plus the bytes on
    /// the wire) is pure waste for a hidden window. The caller repaints via a
    /// fresh `attach()` when the terminal is first shown.
    pub(crate) fn attach_quiet(&self) -> Attachment {
        self.attach_inner(false)
    }

    pub(crate) fn resize(&self, cols: u16, rows: u16) -> anyhow::Result<()> {
        // Echoed dims are routine (every attached client mirrors resize
        // events back); a no-op must not winch the child or broadcast —
        // each Resized event costs every client a full repaint.
        {
            let state = lock_unpoisoned(&self.state);
            if state.cols == cols && state.rows == rows {
                return Ok(());
            }
        }
        // Resize the real PTY first — it's the only fallible step. Only once
        // it succeeds do we commit the headless Term and the stored dims, so a
        // failed winch leaves all three (pty, Term, `state`) at the old size
        // instead of diverging (previously the Term was resized first, so a
        // master-resize error left `info()` reporting dims the grid didn't have).
        lock_unpoisoned(&self.master)
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("the terminal is closing"))?
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("failed to resize pty")?;
        lock_unpoisoned(&self.term).resize(TermDimensions { cols, rows });
        {
            let mut state = lock_unpoisoned(&self.state);
            state.cols = cols;
            state.rows = rows;
        }
        let _ = self.events_tx.send(SessionEvent::Resized { cols, rows });
        Ok(())
    }

    /// Terminate the child: SIGHUP first (via portable-pty, so a shell can run
    /// its exit traps and vanish tmux-style), escalating to SIGKILL if it is
    /// still alive after a short grace period. The escalation matters — a child
    /// that ignores or misses SIGHUP would otherwise never die, its wait thread
    /// (blocked on `child.wait()`) would never wake, and the session would leak
    /// in the registry forever. Non-blocking: the escalation runs on a detached
    /// thread. Killing a session whose child already exited is a no-op. Reaping
    /// and state bookkeeping still happen on the wait thread.
    ///
    /// Windows: the hangup is closing the console (`ClosePseudoConsole`).
    /// Every program attached to it gets `CTRL_CLOSE_EVENT` (Node and other
    /// libuv programs see SIGHUP) and is ended by Windows once its handler
    /// returns or times out, as a Unix PTY's hangup ends its foreground
    /// programs. The job is let go first, so a program with windows (`code`,
    /// `notepad`, a browser from `start`) or one that left the console
    /// (`Start-Process`, a new console window) lives on, as it does after a
    /// Unix hangup. The escalation then ends the shell alone, as on Unix.
    pub(crate) fn kill(&self) {
        if !lock_unpoisoned(&self.state).alive {
            return;
        }
        #[cfg(windows)]
        self.hang_up();
        #[cfg(unix)]
        if let Err(e) = lock_unpoisoned(&self.killer).kill() {
            // Racing with a natural exit is fine; the wait thread has the
            // authoritative outcome either way.
            tracing::debug!(session = %self.id, error = %e, "kill failed (child likely already exited)");
        }
        let Some(pid) = self.child_pid else {
            return;
        };
        let state = Arc::clone(&self.state);
        let id = self.id.clone();
        std::thread::spawn(move || {
            std::thread::sleep(KILL_ESCALATION_GRACE);
            // Still alive after the grace period => it ignored SIGHUP; force it.
            // The wait thread flips `alive` only after `child.wait()` reaps, so
            // the tiny window where we could signal a reused pid is the same one
            // the daemon's SIGTERM-then-poll stop paths already accept.
            if lock_unpoisoned(&state).alive {
                tracing::warn!(session = %id, pid, "child ignored SIGHUP; sending SIGKILL");
                chimaera_core::proc::kill_pid(pid);
            }
        });
    }

    /// Windows: let the job go and close the console, which ends what is
    /// attached to it (see [`Session::kill`]). A program the close never
    /// reached (one still starting as it came) is left on a console nobody
    /// holds, so a host still running [`crate::console::CLOSE_SETTLE`]
    /// later is ended, which ends that console under it. Idempotent. The
    /// close can wait for the console host to finish, so it runs on a
    /// thread of its own; the reader thread keeps draining the output
    /// meanwhile.
    #[cfg(windows)]
    pub(crate) fn hang_up(&self) {
        if let Some(tree) = &self.tree {
            if let Err(e) = tree.set_end_with_owner(false) {
                tracing::warn!(session = %self.id, error = %e, "programs started in the terminal may end with it");
            }
        }
        let Some(master) = lock_unpoisoned(&self.master).take() else {
            return;
        };
        let host = lock_unpoisoned(&self.console_host).take();
        let id = self.id.clone();
        let closed = std::thread::Builder::new()
            .name(format!("pty-close-{id}"))
            .spawn(move || {
                let settle_id = id.clone();
                let settle = move || {
                    if host.is_some_and(|h| h.end_if_stuck(crate::console::CLOSE_SETTLE)) {
                        tracing::warn!(session = %settle_id, "a program on the closed terminal never took the close; its console was ended");
                    }
                };
                close_while_settling(&id, move || drop(master), settle);
            });
        if let Err(e) = closed {
            tracing::warn!(session = %self.id, error = %e, "the terminal's console was not closed");
        }
    }

    /// Test-only access to the live headless terminal.
    #[cfg(test)]
    pub(crate) fn with_term<R>(&self, f: impl FnOnce(&Term<EventProxy>) -> R) -> R {
        let term = lock_unpoisoned(&self.term);
        f(&term)
    }
}

/// Run `close` (`ClosePseudoConsole`) with `settle` (end a host that outlives
/// the close) already under way on a thread of its own.
///
/// The order matters. Before Windows 11 24H2 (Windows 10 included)
/// `ClosePseudoConsole` returns only once the console host has exited, and a
/// program that missed the close keeps the host up, so a settle run after the
/// close would never run and the close would block for good. Started first,
/// the settle ends the stuck host after its grace and the close then returns.
/// Where the close returns at once the grace still counts from the close, as
/// it is started just before it. A settle thread that cannot start runs after
/// the close instead.
#[cfg(windows)]
fn close_while_settling(id: &str, close: impl FnOnce(), settle: impl FnOnce() + Send + 'static) {
    let slot = Arc::new(Mutex::new(Some(settle)));
    let on_thread = Arc::clone(&slot);
    let started = std::thread::Builder::new()
        .name(format!("pty-settle-{id}"))
        .spawn(move || {
            let settle = lock_unpoisoned(&on_thread).take();
            if let Some(settle) = settle {
                settle();
            }
        });
    close();
    if started.is_err() {
        let settle = lock_unpoisoned(&slot).take();
        if let Some(settle) = settle {
            settle();
        }
    }
}

/// A session that ends on its own (the shell exited) closes its console as
/// it drops, which ends what was still attached; the job is let go first,
/// as in [`Session::kill`], so a program with windows started from it lives
/// on.
#[cfg(windows)]
impl Drop for Session {
    fn drop(&mut self) {
        self.hang_up();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::View;

    /// A close that returns only once the settle has run (as
    /// `ClosePseudoConsole` does before Windows 11 24H2 while a program that
    /// missed the close keeps the host up) still returns: the settle is
    /// already running when the close starts.
    #[test]
    fn the_settle_runs_while_a_blocking_close_waits() {
        let (ended, host_gone) = std::sync::mpsc::channel::<()>();
        let (finished, closed) = std::sync::mpsc::channel::<bool>();
        std::thread::spawn(move || {
            close_while_settling(
                "test",
                || {
                    let took_it = host_gone.recv_timeout(Duration::from_secs(10)).is_ok();
                    let _ = finished.send(took_it);
                },
                move || {
                    let _ = ended.send(());
                },
            );
        });
        assert_eq!(
            closed.recv_timeout(Duration::from_secs(20)),
            Ok(true),
            "the close waited on a host the settle never ended"
        );
    }

    /// The headless terminal answers a query (here a cursor report, which
    /// the Term answers with a `PtyWrite`) only while no view is shown: a
    /// parked view answers nothing, a shown one answers itself. Which
    /// queries a ConPTY forwards rather than answers itself depends on the
    /// Windows build, so this drives the Term directly.
    #[test]
    fn the_daemon_answers_queries_while_no_view_is_shown() {
        let (input_tx, mut input) = mpsc::channel::<Bytes>(8);
        let viewers = Arc::new(Viewers::default());
        let proxy = EventProxy {
            events_tx: broadcast::channel(8).0,
            title: Arc::default(),
            replies: Some(TermReplies {
                viewers: Arc::clone(&viewers),
                input_tx,
            }),
        };
        let dims = TermDimensions { cols: 80, rows: 24 };
        let mut term = Term::new(TermConfig::default(), &dims, proxy);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut ask = || {
            parser.advance(&mut term, b"\x1b[6n");
            input.try_recv().ok()
        };

        assert_eq!(ask().as_deref(), Some(&b"\x1b[1;1R"[..]), "no view");
        let mut parked = View::parked(Arc::clone(&viewers));
        assert!(ask().is_some(), "a parked view answers nothing");
        assert!(
            parked.unpark(),
            "a query went by while it was parked: it repaints"
        );
        assert!(ask().is_none(), "a shown view answers for itself");
        assert!(!parked.unpark(), "unparking twice changes nothing");
        parked.park();
        assert!(!parked.unpark(), "no query went by: no repaint");
        parked.park();
        assert!(ask().is_some(), "parked again");
        drop(parked);
        assert!(ask().is_some(), "a dropped view counts out");

        let shown = View::shown(Arc::clone(&viewers));
        assert!(ask().is_none(), "a rendering attach shows the stream");
        drop(shown);
        assert!(ask().is_some(), "and counts out when dropped");
        assert_eq!(viewers.shown.load(Ordering::SeqCst), 0);
    }
}
