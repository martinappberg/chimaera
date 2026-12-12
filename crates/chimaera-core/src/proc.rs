//! Process trees and liveness, one implementation per platform.
//!
//! Every spawn starts at [`command`]. Unix: a child spawned with
//! `process_group(0)` leads its own process group, and the tree is signalled
//! through the group. Windows has neither process groups that can be
//! signalled nor SIGTERM: the tree is a Job Object the child is assigned to
//! right after spawn, and ending the job ends every process in it,
//! grandchildren included.
//!
//! A tree is started one way: [`spawn_tree`] for a std `Command`, or
//! [`spawn_tree_with`] for a command type that wraps one (tokio's), under a
//! [`TreePolicy`] that says how the tree is held. A caller that must tell a
//! failed start from a failed adoption runs the two halves itself:
//! [`TreePolicy::prepare`] before its spawn, [`TreePolicy::take`] after.
//!
//! ```ignore
//! let mut cmd = tokio::process::Command::from(proc::command(program));
//! let (child, tree) = proc::spawn_tree_with(
//!     &mut cmd,
//!     TreePolicy::default(),
//!     tokio::process::Command::as_std_mut,
//!     tokio::process::Command::spawn,
//!     tokio::process::Child::id,
//! )?;
//! ```
//!
//! The policy's levers are Windows-only except the group itself:
//! kill-on-close for a tree whose life is its owner's
//! ([`ProcessTree::set_end_with_owner`]), [`JobLimits`], an explicit breakaway
//! ([`ProcessTree::allow_breakaway`]), and containment: the child starts
//! suspended and runs only once it is in its job with the rest applied
//! (`proc/suspended.rs`), so nothing it starts escapes them. Unix sets limits
//! in the child before `exec` (a `ulimit` preamble), and a group has no
//! kill-on-close; the tree's signals are the same everywhere it is held.
//!
//! A ConPTY start (`chimaera-pty`) cannot use this: portable-pty makes the
//! `CreateProcessW` call, so its child is adopted running, and the headless
//! browser's (`chimaera-server` `agent_browser/chromium/windows.rs`) calls
//! `CreateProcessW` itself for an explicit handle list and resumes through
//! the thread handle it gets back. Both hold their tree through
//! [`TreePolicy::take`] or [`ProcessTree`] all the same.

use std::io;

#[cfg(windows)]
mod suspended;
#[cfg(windows)]
mod tray;

/// How a tree started by [`spawn_tree`] or [`spawn_tree_with`] is held. The
/// default is a plain kill tree: its own group or job, no limits, outliving
/// its handle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreePolicy {
    /// End the tree when its handle goes away
    /// ([`ProcessTree::set_end_with_owner`]). Windows only.
    pub end_with_owner: bool,
    /// Let an explicit breakaway leave the tree
    /// ([`ProcessTree::allow_breakaway`]). Windows only.
    pub allow_breakaway: bool,
    /// The job's limits ([`ProcessTree::limit`]). Windows only.
    pub limits: JobLimits,
    /// Windows: start the child suspended and let it run only once it is in
    /// its job with everything above applied. [`TreePolicy::take`] is then
    /// blocking (the resume walks a snapshot of every thread on the machine),
    /// so an async caller runs it on the blocking pool. Nothing on Unix.
    pub contain: bool,
}

impl TreePolicy {
    /// Make `cmd`'s child lead its own tree: `process_group(0)` on Unix; on
    /// Windows `TREE_CREATION_FLAGS`, plus a suspended start when the
    /// policy contains. Replaces any creation flags set before.
    pub fn prepare<'a>(&self, cmd: &'a mut std::process::Command) -> &'a mut std::process::Command {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let suspended = if self.contain {
                suspended::CREATE_SUSPENDED
            } else {
                0
            };
            cmd.creation_flags(TREE_CREATION_FLAGS | suspended);
        }
        cmd
    }

    /// Hold the tree of `pid`, a child spawned a moment ago from a command
    /// [`TreePolicy::prepare`]d with this policy: adopt it, apply the limits
    /// and flags, and (containment) let it run. An error leaves the child as
    /// it is, running or still suspended: the caller ends it. Blocking when
    /// the policy contains (see [`TreePolicy::contain`]).
    pub fn take(&self, pid: u32) -> io::Result<ProcessTree> {
        let tree = ProcessTree::adopt(pid)?;
        tree.limit(self.limits)?;
        if self.end_with_owner {
            tree.set_end_with_owner(true)?;
        }
        if self.allow_breakaway {
            tree.allow_breakaway()?;
        }
        #[cfg(windows)]
        if self.contain {
            suspended::resume(pid)?;
        }
        Ok(tree)
    }
}

/// Spawn `cmd` as the root of a tree held as `policy` says. A tree that
/// can't be held as asked is not run: the child is killed and reaped, and
/// the error returned. Blocking when the policy contains.
pub fn spawn_tree(
    cmd: &mut std::process::Command,
    policy: TreePolicy,
) -> io::Result<(std::process::Child, ProcessTree)> {
    policy.prepare(cmd);
    let mut child = cmd.spawn()?;
    match policy.take(child.id()) {
        Ok(tree) => Ok((child, tree)),
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(err)
        }
    }
}

/// [`spawn_tree`] for a command type that wraps a std one, which keeps
/// tokio out of this crate: `as_std` reaches the std command
/// (`tokio::process::Command::as_std_mut`), `spawn` starts it, `pid` reads
/// the child's id (`tokio::process::Child::id`). A tree that can't be held
/// is not run: its root is killed by pid and the error returned, and the
/// child handle is dropped (tokio reaps a dropped child itself). Blocking
/// when the policy contains, and so is tokio's spawn there: an async caller
/// runs the whole call on the blocking pool.
pub fn spawn_tree_with<Cmd, C>(
    cmd: &mut Cmd,
    policy: TreePolicy,
    as_std: impl FnOnce(&mut Cmd) -> &mut std::process::Command,
    spawn: impl FnOnce(&mut Cmd) -> io::Result<C>,
    pid: impl FnOnce(&C) -> Option<u32>,
) -> io::Result<(C, ProcessTree)> {
    policy.prepare(as_std(cmd));
    let child = spawn(cmd)?;
    let id = pid(&child).ok_or_else(|| io::Error::other("the process ended before it started"))?;
    match policy.take(id) {
        Ok(tree) => Ok((child, tree)),
        Err(err) => {
            kill_pid(id);
            Err(err)
        }
    }
}

/// What really runs a launcher: `program`, then `args` before the caller's
/// own, with `env` set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redirect {
    pub program: std::path::PathBuf,
    pub args: Vec<std::ffi::OsString>,
    pub env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

/// Answers whether a program is a launcher that runs as another
/// ([`redirect_launchers`]).
pub type Redirector = fn(&std::ffi::OsStr) -> Option<Redirect>;

static REDIRECTOR: std::sync::OnceLock<Redirector> = std::sync::OnceLock::new();

/// Have every [`command`] (and the terminal engine's spawn, through
/// [`launcher_redirect`]) start a launcher `redirector` recognizes as the
/// program it launches. Which launchers those are is the agent layer's
/// knowledge (the daemon sets Cursor's at start, `chimaera-server`
/// `cursor_launcher.rs`); this crate keeps only the mechanism. Once per
/// process: `false` when one was set already, which stays.
pub fn redirect_launchers(redirector: Redirector) -> bool {
    REDIRECTOR.set(redirector).is_ok()
}

/// The direct start of `program` when it is a launcher the process's
/// redirector recognizes; `None` for every other program and when none is
/// set. Blocking only as the redirector is (a few stats, for its names).
pub fn launcher_redirect(program: &std::ffi::OsStr) -> Option<Redirect> {
    REDIRECTOR.get().and_then(|redirect| redirect(program))
}

/// Creation flags for a child that will own its own kill tree on Windows: no
/// console window flashes for a console-subsystem child of a windowless
/// daemon, and the child leads a new process group, so a console control
/// event aimed at the daemon never reaches it.
#[cfg(windows)]
pub const TREE_CREATION_FLAGS: u32 = crate::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;

/// `CREATE_NEW_PROCESS_GROUP` (winbase.h).
#[cfg(windows)]
pub const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// `DETACHED_PROCESS` (winbase.h): the child gets no console at all, for a
/// process that must outlive the console that started it (the daemon).
#[cfg(windows)]
pub const DETACHED_PROCESS: u32 = 0x0000_0008;

/// `CREATE_BREAKAWAY_FROM_JOB` (winbase.h).
#[cfg(windows)]
pub const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Creation flags for a process that must outlive whoever started it (the
/// daemon): no console, its own process group, no window.
#[cfg(windows)]
pub const DETACHED_CREATION_FLAGS: u32 =
    DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | crate::CREATE_NO_WINDOW;

/// A [`std::process::Command`] for `program` that opens no console window on
/// Windows: the daemon (and the app) have no console, so a console-subsystem
/// child started without `CREATE_NO_WINDOW` gets a window of its own on the
/// user's desktop. Unix: a plain `Command::new`.
///
/// Every production spawn starts here: `clippy.toml` disallows both
/// `std::process::Command::new` and `tokio::process::Command::new`. An async
/// spawn is `tokio::process::Command::from(proc::command(program))`, which
/// keeps the flags and keeps tokio out of this crate. A later
/// `creation_flags` call replaces these flags rather than adding to them, so
/// flags set afterwards must carry `CREATE_NO_WINDOW` too, as
/// [`TREE_CREATION_FLAGS`] and [`DETACHED_CREATION_FLAGS`] do
/// (`scripts/check-spawn-flags.mjs` holds every call to that, unless a
/// `console-ok: <reason>` comment marks a deliberate console). Test code
/// allows the lint once per crate root and at the top of each integration
/// test, with a reason.
///
/// Neither check sees a dependency that starts processes itself. Each one
/// has been read, and none opens a console: `open` sets `CREATE_NO_WINDOW`
/// on every Windows command, `portable-pty` starts its child on a ConPTY,
/// Tauri's `restart` reruns the GUI-subsystem app, and
/// `tauri-plugin-updater` opens the installer or `msiexec` with
/// `ShellExecuteW` (their window is the installer UI). A new dependency
/// that spawns gets the same reading.
///
/// A launcher the process's redirector recognizes ([`redirect_launchers`]:
/// the daemon's is Cursor CLI's `cursor-agent.cmd`) is started as the
/// program it launches: the redirect's arguments come first, the caller's
/// follow, and `get_program` names the redirect's program.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let program = program.as_ref();
    let redirect = launcher_redirect(program);
    #[allow(clippy::disallowed_methods, reason = "the sanctioned constructor")]
    let mut cmd =
        std::process::Command::new(redirect.as_ref().map_or(program, |r| r.program.as_os_str()));
    if let Some(redirect) = redirect {
        cmd.args(redirect.args);
        cmd.envs(redirect.env);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::CREATE_NO_WINDOW);
    }
    cmd
}

/// Spawn `cmd` detached ([`DETACHED_CREATION_FLAGS`]), outside its parent's
/// job when that is allowed: a terminal, IDE or ssh session that runs its
/// children in a kill-on-close job would otherwise take the daemon down
/// when it closes. A job that forbids breakaway refuses the flag with
/// `ERROR_ACCESS_DENIED`; the spawn is then retried inside it.
#[cfg(windows)]
pub fn spawn_detached(cmd: &mut std::process::Command) -> io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    /// `ERROR_ACCESS_DENIED` (winerror.h).
    const ERROR_ACCESS_DENIED: i32 = 5;
    cmd.creation_flags(DETACHED_CREATION_FLAGS | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        Err(err) if err.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {
            cmd.creation_flags(DETACHED_CREATION_FLAGS);
            cmd.spawn()
        }
        spawned => spawned,
    }
}

/// Run `on_end` when this process's console closes, or the user signs out
/// or the machine shuts down while it runs in one (`CTRL_CLOSE_EVENT`,
/// `CTRL_LOGOFF_EVENT`, `CTRL_SHUTDOWN_EVENT`), and keep the process alive
/// for as long as Windows allows after it (about 5 s for a closed console).
/// Once per process; Ctrl+C and Ctrl+Break are left to other handlers.
///
/// Windows runs a control handler on a thread of its own and ends the
/// process when the handler returns, so this one never returns. While it
/// runs, every console call from any other thread of the process blocks
/// (probed on Windows Server 2025): so it first leaves the dying console,
/// then makes [`terminate_pid`]'s calls itself on behalf of the threads
/// that ask, which is what lets a graceful stop still send its agents
/// Ctrl+Break. Output written to the console afterwards is dropped; a file
/// or pipe the standard handles name is unaffected.
#[cfg(windows)]
pub fn on_console_end(on_end: impl Fn(&'static str) + Send + Sync + 'static) -> io::Result<()> {
    windows::on_console_end(Box::new(on_end))
}

/// Let the processes this one starts from now on take Ctrl+C.
///
/// A process started with `CREATE_NEW_PROCESS_GROUP` ignores Ctrl+C, and
/// everything it starts inherits that: the daemon is started so
/// ([`DETACHED_CREATION_FLAGS`]), and without this a terminal's programs
/// would never see the Ctrl+C their console makes of a typed 0x03. The
/// attribute is process-wide; a child spawned with [`TREE_CREATION_FLAGS`]
/// still leads its own group and ignores Ctrl+C as before. Once is enough
/// (at startup): after the first success later calls return at once.
#[cfg(windows)]
pub fn take_ctrl_c() -> io::Result<()> {
    windows::take_ctrl_c()
}

/// The kill tree of one spawned child.
///
/// Dropping it never kills anything, on either platform: the call sites that
/// need a kill-on-drop guard say so explicitly, as they did with process
/// groups. On Windows the job is created without kill-on-close for the same
/// reason; closing the handle only releases it.
pub struct ProcessTree {
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: windows::OwnedHandle,
    /// The adopted child (the agent or shell) by pid and, when it could be
    /// read, creation time: never spared as the user's notification-area
    /// program.
    #[cfg(windows)]
    root: (u32, Option<u64>),
}

impl ProcessTree {
    /// Take the tree rooted at `pid`, a child spawned a moment ago from a
    /// command [`TreePolicy::prepare`]d for it (or one that leads its own
    /// session or group by other means); [`TreePolicy::take`] does this and
    /// the rest of a policy.
    ///
    /// Windows assigns the child to a fresh job here, so a grandchild it
    /// started before this call is outside the job. Call this straight after
    /// `spawn`, or start the child suspended ([`TreePolicy::contain`]).
    pub fn adopt(pid: u32) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let pgid = i32::try_from(pid).map_err(|_| io::Error::other("pid out of range"))?;
            Ok(Self { pgid })
        }
        #[cfg(windows)]
        {
            let job = windows::job_for(pid)?;
            Ok(Self {
                job,
                root: (pid, windows::created_ticks_of(pid)),
            })
        }
    }

    /// Ask the tree to stop. Unix: SIGTERM to the group, so handlers such as
    /// an installer's EXIT trap or an agent's cleanup run. Windows has no
    /// polite signal that reaches a console-less child, so this returns
    /// `false` and does nothing; the caller's grace (stdin closed, a bounded
    /// wait) is the only notice the tree gets before [`ProcessTree::kill`].
    pub fn terminate(&self) -> bool {
        #[cfg(unix)]
        {
            signal_group(self.pgid, nix::sys::signal::Signal::SIGTERM)
        }
        #[cfg(windows)]
        {
            false
        }
    }

    /// Hang the tree up, as a closed terminal or a dropped ssh session
    /// would. Unix: SIGHUP to the group, which a process may handle (and a
    /// daemon that made its own session never sees). Windows has no hangup:
    /// the job is ended.
    pub fn hangup(&self) {
        #[cfg(unix)]
        {
            signal_group(self.pgid, nix::sys::signal::Signal::SIGHUP);
        }
        #[cfg(windows)]
        {
            windows::terminate_job(&self.job);
        }
    }

    /// End every process in the tree now. Unix: SIGKILL to the group.
    /// Windows: terminate the job.
    pub fn kill(&self) {
        #[cfg(unix)]
        {
            signal_group(self.pgid, nix::sys::signal::Signal::SIGKILL);
        }
        #[cfg(windows)]
        {
            windows::terminate_job(&self.job);
        }
    }

    /// Whether any process of the tree still runs. Unix: a signal-0 probe of
    /// the group (EPERM still means alive). Windows: the job's active process
    /// count, which covers every process ever started in it, grandchildren
    /// whose parent already exited included.
    pub fn alive(&self) -> bool {
        #[cfg(unix)]
        {
            match nix::sys::signal::killpg(nix::unistd::Pid::from_raw(self.pgid), None) {
                Ok(()) => true,
                Err(nix::errno::Errno::EPERM) => true,
                Err(_) => false,
            }
        }
        #[cfg(windows)]
        {
            windows::job_active(&self.job)
        }
    }
}

/// Resource limits for a whole tree, applied by [`ProcessTree::limit`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobLimits {
    /// Committed memory any one process in the tree may hold, in bytes (the
    /// counterpart of `ulimit -v`, which is per process too).
    pub memory_bytes: Option<u64>,
    /// User-mode CPU time the whole tree may use, in seconds. Unlike
    /// `ulimit -t` it is shared by every process in the tree, so a child
    /// can't reset the budget by forking.
    pub cpu_seconds: Option<u64>,
    /// Run every process in the tree at below-normal priority (`nice`).
    pub below_normal_priority: bool,
}

impl ProcessTree {
    /// Put `limits` on every process in the tree, the ones started later
    /// included. Windows only: the job's extended limits, and a process that
    /// passes one is ended by the system. Unix sets its limits in the child
    /// before the program starts (a `ulimit` preamble), so this is a no-op
    /// there. There is no per-file size limit on Windows.
    ///
    /// The tree runs unlimited between spawn and this call; call it straight
    /// after [`ProcessTree::adopt`].
    pub fn limit(&self, limits: JobLimits) -> io::Result<()> {
        #[cfg(unix)]
        {
            let _ = limits;
            Ok(())
        }
        #[cfg(windows)]
        {
            windows::limit_job(&self.job, limits)
        }
    }

    /// `true`: end the tree when this handle goes away — dropped, or its
    /// owner exits or crashes. The backstop for an owner that dies without
    /// ending the tree its own way: a program a terminal or an agent started
    /// that is on no console the owner closes would otherwise outlive it.
    /// It overrides the "dropping never kills" default, so only a tree whose
    /// life is its owner's should ask for it. `false` puts the default back:
    /// the tree outlives this handle again (a tree that ends with its owner
    /// only while the owner waits on it, or one let go before a hangup).
    /// Windows only (the job's kill-on-close limit); a no-op on Unix.
    pub fn set_end_with_owner(&self, yes: bool) -> io::Result<()> {
        #[cfg(unix)]
        {
            let _ = yes;
            Ok(())
        }
        #[cfg(windows)]
        {
            if yes {
                windows::kill_on_close(&self.job)
            } else {
                windows::keep_on_close(&self.job)
            }
        }
    }

    /// Let a process in the tree leave it when it asks to at spawn
    /// (`CREATE_BREAKAWAY_FROM_JOB`, which [`spawn_detached`] passes), so
    /// `chimaera serve --daemonize` typed into a terminal starts a daemon
    /// that outlives the tab and the daemon that owns the terminal, as the
    /// new session it makes on Unix does. Without it the job refuses the
    /// flag, the spawn falls back inside the job, and the daemon dies with
    /// the tree.
    ///
    /// The trade-off: any program in the tree can escape it the same way,
    /// on purpose. Ordinary descendants (no flag) stay in and still end with
    /// the tree; only an explicit breakaway leaves, which is no more than a
    /// Unix program gets from `setsid`. Windows only; a no-op on Unix.
    pub fn allow_breakaway(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            Ok(())
        }
        #[cfg(windows)]
        {
            windows::breakaway_ok(&self.job)
        }
    }

    /// End the tree the way its user would expect a closed window to:
    /// every process in it ends now except programs with windows of their
    /// own and whatever those started, which are let go
    /// (`set_end_with_owner(false)`). A browser, an editor or a file viewer the
    /// tree opened for the user stays open; its console programs (an agent,
    /// a sign-in CLI and everything they run) end. Blocking: it reads each
    /// process's executable header and waits briefly for the ended ones,
    /// so async callers run it off the reactor.
    ///
    /// A program with windows is one whose executable names the Windows GUI
    /// subsystem (`IMAGE_SUBSYSTEM_WINDOWS_GUI`) and that shows a visible
    /// top-level window when the tree ends: a GUI-subsystem program with
    /// none (`pythonw` or `javaw` running a server, `wscript` running a
    /// background script) ends like a console program. A GUI program that
    /// lives in the notification area with no visible window is kept only
    /// where Windows lists it there (Windows 11 22H2 and later; the narrow
    /// rule is in `proc/tray.rs`); elsewhere it ends. A daemon off the
    /// interactive window station (an SSH session, a service) does not apply
    /// the notification-area rule, so there only a visible window keeps a
    /// program. A console program that a kept one started (an
    /// editor's language server, its terminal's shell) is kept with it.
    /// Each process is asked and ended through one handle, so a recycled
    /// pid is never the one ended. When a process could not be opened
    /// (another integrity level) and no program with a visible window is
    /// kept, the whole job is ended instead, a notification-area program
    /// included; when one is kept, such a process is let go with it. Unix: the same as
    /// [`ProcessTree::kill`]; a program there opens a window outside the
    /// group (macOS `open`) or not at all.
    pub fn end_except_windowed(&self) {
        #[cfg(unix)]
        {
            self.kill();
        }
        #[cfg(windows)]
        {
            windows::end_except_windowed(&self.job, self.root);
            let _ = windows::keep_on_close(&self.job);
        }
    }
}

#[cfg(unix)]
fn signal_group(pgid: i32, signal: nix::sys::signal::Signal) -> bool {
    nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), signal).is_ok()
}

/// Whether a process with this pid exists. Unix: a signal-0 probe, where
/// EPERM (someone else's process) still means alive. Windows: the process can
/// be opened and has not exited. A recycled pid reads as alive on both;
/// callers that care compare a start time as well.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        match nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None) {
            Ok(()) => true,
            Err(nix::errno::Errno::EPERM) => true,
            Err(_) => false,
        }
    }
    #[cfg(windows)]
    {
        windows::pid_alive(pid)
    }
}

/// Ask a process to stop. Unix: SIGTERM to that one process.
///
/// Windows has no SIGTERM; its counterpart is Ctrl+Break, which a console
/// program sees as `SIGBREAK` and, with no handler, exits on. It goes to the
/// process group `pid` leads, in the console `pid` runs in: a child spawned
/// with [`TREE_CREATION_FLAGS`] from a console-less daemon has a hidden
/// console of its own and leads its own group, so the break reaches the agent
/// and whatever it started in that group, and nothing outside it. A process
/// that leads no group, or has no console, gets nothing. Returns `false`
/// when nothing could be sent, including when this process has a console of
/// its own (a daemon started in the foreground of a terminal): leaving it to
/// reach another console would cut this one's standard handles. Once that
/// console is closing ([`on_console_end`]) it has been left, and the break
/// goes out again.
///
/// Windows: blocking, for at most about 6 s. One break at a time takes a
/// process-wide lock (waited on up to 5 s), and during a console close the
/// break waits (up to a second more) for the thread that handles the close
/// to send it; async callers run it off the reactor.
pub fn terminate_pid(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        )
        .is_ok()
    }
    #[cfg(windows)]
    {
        windows::ctrl_break(pid)
    }
}

/// End one process (not its tree) now. Unix: SIGKILL. Windows:
/// `TerminateProcess`. Returns whether the request was delivered.
pub fn kill_pid(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGKILL,
        )
        .is_ok()
    }
    #[cfg(windows)]
    {
        windows::kill_pid(pid)
    }
}

/// Windows: when `pid`'s process was created, in whole seconds since the Unix
/// epoch; `None` if it can't be opened or asked. Windows recycles pids
/// quickly, so a recorded pid names the process it was recorded for only
/// while this still matches the time recorded with it.
#[cfg(windows)]
pub fn pid_started_at(pid: u32) -> Option<u64> {
    windows::pid_started_at(pid)
}

/// Windows: [`kill_pid`], but only while the process was created within
/// `started` (seconds since the Unix epoch). The check and the
/// `TerminateProcess` go through one handle, which pins the process object,
/// so a pid recycled in between can't be the one ended. Returns whether the
/// request was delivered.
#[cfg(windows)]
pub fn kill_pid_started_within(pid: u32, started: std::ops::RangeInclusive<u64>) -> bool {
    windows::kill_pid_started_within(pid, started)
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::sync::{Mutex, PoisonError};

    pub(super) use std::os::windows::io::OwnedHandle;
    use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle};

    use crate::win::{created_ticks, image_path, open_process};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_JOB_TIME, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PRESERVE_JOB_TIME, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, TerminateProcess, BELOW_NORMAL_PRIORITY_CLASS,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    /// `STILL_ACTIVE` (minwinbase.h): the exit code of a running process.
    const STILL_ACTIVE: u32 = 259;

    pub(super) fn job_for(pid: u32) -> io::Result<OwnedHandle> {
        let process = open_process(pid, PROCESS_SET_QUOTA | PROCESS_TERMINATE)
            .ok_or_else(io::Error::last_os_error)?;
        // SAFETY: default security, unnamed job; null is the failure case.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a handle just created, owned here and closed once on drop.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        // SAFETY: both handles are open for the duration of the call.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub(super) fn limit_job(job: &OwnedHandle, limits: super::JobLimits) -> io::Result<()> {
        if limits.memory_bytes.is_none()
            && limits.cpu_seconds.is_none()
            && !limits.below_normal_priority
        {
            return Ok(());
        }
        // Start from the job's current limits so one set earlier (kill on
        // close) survives this write.
        let mut info = query_limits(job)?;
        let basic = &mut info.BasicLimitInformation;
        if let Some(bytes) = limits.memory_bytes {
            basic.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.ProcessMemoryLimit = usize::try_from(bytes).unwrap_or(usize::MAX);
        }
        if let Some(secs) = limits.cpu_seconds {
            basic.LimitFlags |= JOB_OBJECT_LIMIT_JOB_TIME;
            // In 100 ns ticks.
            basic.PerJobUserTimeLimit =
                i64::try_from(secs.saturating_mul(10_000_000)).unwrap_or(i64::MAX);
        }
        if limits.below_normal_priority {
            basic.LimitFlags |= JOB_OBJECT_LIMIT_PRIORITY_CLASS;
            basic.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS;
        }
        // SAFETY: the job handle is open; `info` is the struct this class
        // takes and outlives the call.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The job's current extended limits, so a write can add to them.
    fn query_limits(job: &OwnedHandle) -> io::Result<JOBOBJECT_EXTENDED_LIMIT_INFORMATION> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: the job handle is open; `info` is the struct this class
        // fills and outlives the call.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    pub(super) fn kill_on_close(job: &OwnedHandle) -> io::Result<()> {
        change_limit_flags(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0)
    }

    pub(super) fn keep_on_close(job: &OwnedHandle) -> io::Result<()> {
        change_limit_flags(job, 0, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
    }

    pub(super) fn breakaway_ok(job: &OwnedHandle) -> io::Result<()> {
        // Never JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK: that would let every
        // descendant out, and the tree would no longer end with its owner.
        change_limit_flags(job, JOB_OBJECT_LIMIT_BREAKAWAY_OK, 0)
    }

    fn change_limit_flags(job: &OwnedHandle, set: u32, clear: u32) -> io::Result<()> {
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        // Read first so limits set earlier survive the write.
        let mut info = query_limits(job)?;
        let mut flags = (info.BasicLimitInformation.LimitFlags | set) & !clear;
        // Writing JOB_TIME again would establish the CPU budget anew; the
        // documented way to keep it (and the time already used) while other
        // flags change is PRESERVE_JOB_TIME in its place.
        if flags & JOB_OBJECT_LIMIT_JOB_TIME != 0 {
            flags = (flags & !JOB_OBJECT_LIMIT_JOB_TIME) | JOB_OBJECT_LIMIT_PRESERVE_JOB_TIME;
        }
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: as above.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn terminate_job(job: &OwnedHandle) {
        // SAFETY: the job handle is open; a failure (already empty) is moot.
        unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
    }

    pub(super) fn job_active(job: &OwnedHandle) -> bool {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the job handle is open; `info` is the struct this class
        // fills and outlives the call.
        let ok = unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        // A job that can't be asked is reported alive: callers wait or kill
        // on `true`, and neither is wrong for a tree that is already gone.
        ok == 0 || info.ActiveProcesses > 0
    }

    pub(super) fn pid_alive(pid: u32) -> bool {
        let Some(process) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) else {
            return false;
        };
        let mut code = 0u32;
        // SAFETY: the handle is open and `code` outlives the call.
        let ok = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } != 0;
        ok && code == STILL_ACTIVE
    }

    pub(super) fn kill_pid(pid: u32) -> bool {
        let Some(process) = open_process(pid, PROCESS_TERMINATE) else {
            return false;
        };
        // SAFETY: the handle is open with terminate rights.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) != 0 }
    }

    /// Seconds between 1601-01-01 (the `FILETIME` epoch) and 1970-01-01.
    const FILETIME_UNIX_OFFSET_SECS: u64 = 11_644_473_600;

    /// The creation time of the process behind `process`, in Unix seconds.
    fn created_at(process: &OwnedHandle) -> Option<u64> {
        (created_ticks(process.as_handle())? / 10_000_000).checked_sub(FILETIME_UNIX_OFFSET_SECS)
    }

    /// How many times [`end_except_windowed`] looks at the job again: a
    /// process it ends may have started another a moment before.
    const SWEEP_ROUNDS: usize = 4;

    /// How long [`end_except_windowed`] waits, in all, for the processes it
    /// ended to be gone before it looks at the job again.
    const SWEEP_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

    /// What the sweep knows of one process in the job, and the one handle
    /// it is asked and ended through: the handle pins the process object,
    /// so a pid recycled after the look can't be the one ended.
    struct Member {
        process: OwnedHandle,
        created: u64,
        parent: Option<u32>,
        windowed: bool,
        /// Kept for a visible window, not only by the notification-area rule.
        shown: bool,
    }

    pub(super) fn end_except_windowed(job: &OwnedHandle, root: (u32, Option<u64>)) {
        use std::collections::{HashMap, HashSet};
        use std::path::PathBuf;
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
        let deadline = std::time::Instant::now() + SWEEP_WAIT;
        // Read once per ending tree, not per process or round. Off the
        // interactive station the rule spares nothing, so the list is unread.
        let interactive = super::tray::on_interactive_station();
        let tray = if interactive {
            super::tray::TrayPrograms::read()
        } else {
            super::tray::TrayPrograms::default()
        };
        let own_dirs = if tray.is_empty() {
            Vec::new()
        } else {
            super::tray::own_dirs()
        };
        // Keyed by pid and creation time: a pid seen again is the same
        // process only while that time matches.
        let mut images: HashMap<(u32, u64), (bool, Option<PathBuf>)> = HashMap::new();
        for _ in 0..SWEEP_ROUNDS {
            let pids = job_pids(job);
            if pids.is_empty() {
                return;
            }
            let parents = parent_pids();
            let shown = pids_with_visible_windows();
            // Only the notification-area rule asks who owns hidden windows.
            let owners = if tray.is_empty() {
                HashSet::new()
            } else {
                super::tray::window_owners()
            };
            let mut members = HashMap::new();
            // A member this process may not open (another integrity level)
            // can be neither asked nor ended one by one.
            let mut closed_to_us = false;
            for pid in pids {
                let access =
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE;
                let Some(process) = open_process(pid, access) else {
                    // Anything else: it ended between the list and the open.
                    closed_to_us |= io::Error::last_os_error().raw_os_error()
                        == Some(ERROR_ACCESS_DENIED as i32);
                    continue;
                };
                let Some(created) = created_ticks(process.as_handle()) else {
                    continue;
                };
                // A GUI-subsystem program counts only while it shows a
                // window or Windows lists it in the notification area:
                // `pythonw`, `javaw` or `wscript` running a background job
                // has neither, and ends like a console program.
                let (gui, image) = images.entry((pid, created)).or_insert_with(|| {
                    let image = image_path(process.as_handle());
                    (image.as_deref().is_some_and(image_is_windowed), image)
                });
                let facts = super::tray::Facts {
                    image: image.as_deref(),
                    gui: *gui,
                    shows_window: shown.contains(&pid),
                    owns_window: owners.contains(&pid),
                    is_root: super::tray::is_root(root, pid, created),
                    interactive,
                };
                let windowed = super::tray::spared(&facts, &tray, &own_dirs);
                let by_window = super::tray::spared_by_window(&facts);
                let parent = parents.get(&pid).copied();
                members.insert(
                    pid,
                    Member {
                        process,
                        created,
                        parent,
                        windowed,
                        shown: by_window,
                    },
                );
            }
            // A notification-area program alone is weaker evidence than a
            // member left running that this process could not even ask.
            let keeps_shown = members.values().any(|member| member.shown);
            if closed_to_us && !keeps_shown {
                // Nothing to spare: the job ends them all, the ones this
                // process could not open included.
                terminate_job(job);
                return;
            }
            let ending: Vec<&OwnedHandle> = members
                .iter()
                .filter(|&(&pid, _)| !kept(pid, &members))
                .map(|(_, member)| &member.process)
                .filter(|process| {
                    // SAFETY: the handle is open with terminate rights.
                    unsafe { TerminateProcess(process.as_raw_handle(), 1) != 0 }
                })
                .collect();
            if ending.is_empty() {
                return;
            }
            for process in ending {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                // SAFETY: the handle is open with synchronize rights.
                let waited = unsafe {
                    WaitForSingleObject(process.as_raw_handle(), left.as_millis() as u32)
                };
                // Out of time: what is still ending is left to finish alone.
                if waited == WAIT_TIMEOUT {
                    return;
                }
            }
        }
    }

    /// The pids that own a visible top-level window on this desktop.
    pub(super) fn pids_with_visible_windows() -> std::collections::HashSet<u32> {
        use windows_sys::core::BOOL;
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
        };
        unsafe extern "system" fn each(window: HWND, data: LPARAM) -> BOOL {
            // SAFETY: `data` is the set passed to `EnumWindows` below, alive
            // and borrowed by nothing else for the whole enumeration.
            let pids = unsafe { &mut *(data as *mut std::collections::HashSet<u32>) };
            // SAFETY: `window` is a live top-level window handed to us by
            // the enumeration; both calls only read it.
            if unsafe { IsWindowVisible(window) } != 0 {
                let mut pid = 0u32;
                // SAFETY: as above; `pid` outlives the call, which fills it.
                unsafe { GetWindowThreadProcessId(window, &mut pid) };
                if pid != 0 {
                    pids.insert(pid);
                }
            }
            1
        }
        let mut pids = std::collections::HashSet::new();
        // SAFETY: the callback runs only during this call, while `pids` is
        // alive; a failure leaves the set as far as it got.
        unsafe { EnumWindows(Some(each), std::ptr::from_mut(&mut pids) as LPARAM) };
        pids
    }

    /// Whether the sweep keeps `pid`: it shows windows of its own, or one of
    /// its ancestors in the job does. A parent counts only if it was created
    /// before the child, so a recycled pid is never taken for one.
    fn kept(pid: u32, members: &std::collections::HashMap<u32, Member>) -> bool {
        let mut at = pid;
        // At most one step per member: a cycle of recycled pids ends here.
        for _ in 0..=members.len() {
            let Some(member) = members.get(&at) else {
                return false;
            };
            if member.windowed {
                return true;
            }
            match member.parent.and_then(|p| Some((p, members.get(&p)?))) {
                Some((parent, up))
                    if crate::win::parent_counts(up.created, member.created) && parent != at =>
                {
                    at = parent
                }
                _ => return false,
            }
        }
        false
    }

    /// [`parent_pids`], for tests.
    #[cfg(test)]
    pub(super) fn parent_pids_for_tests() -> std::collections::HashMap<u32, u32> {
        parent_pids()
    }

    /// Every running process's parent pid.
    fn parent_pids() -> std::collections::HashMap<u32, u32> {
        crate::win::processes()
            .into_iter()
            .map(|p| (p.pid, p.parent))
            .collect()
    }

    /// Whether the executable at `path` is a program with windows: its PE
    /// header names the Windows GUI subsystem. `false` for a console program
    /// and for anything unreadable, which is then ended like one.
    pub(super) fn image_is_windowed(path: &std::path::Path) -> bool {
        read_subsystem(path) == Some(IMAGE_SUBSYSTEM_WINDOWS_GUI)
    }

    /// `IMAGE_SUBSYSTEM_WINDOWS_GUI` (winnt.h).
    const IMAGE_SUBSYSTEM_WINDOWS_GUI: u16 = 2;

    fn read_subsystem(path: &std::path::Path) -> Option<u16> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(path).ok()?;
        let mut dos = [0u8; 64];
        file.read_exact(&mut dos).ok()?;
        if &dos[..2] != b"MZ" {
            return None;
        }
        let pe = u32::from_le_bytes(dos[0x3c..0x40].try_into().ok()?);
        file.seek(SeekFrom::Start(u64::from(pe))).ok()?;
        // The signature, the 20-byte file header, then the optional header,
        // whose `Subsystem` is at offset 68 in both PE32 and PE32+.
        let mut head = [0u8; 4 + 20 + 70];
        file.read_exact(&mut head).ok()?;
        if &head[..4] != b"PE\0\0" {
            return None;
        }
        let at = 4 + 20 + 68;
        Some(u16::from_le_bytes([head[at], head[at + 1]]))
    }

    /// `pid`'s creation time in `FILETIME` ticks, the unit the sweep keys
    /// its members by.
    pub(super) fn created_ticks_of(pid: u32) -> Option<u64> {
        created_ticks(open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.as_handle())
    }

    pub(super) fn pid_started_at(pid: u32) -> Option<u64> {
        created_at(&open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?)
    }

    pub(super) fn kill_pid_started_within(
        pid: u32,
        started: std::ops::RangeInclusive<u64>,
    ) -> bool {
        let Some(process) =
            open_process(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
        else {
            return false;
        };
        if !created_at(&process).is_some_and(|secs| started.contains(&secs)) {
            return false;
        }
        // SAFETY: the handle is open with terminate rights.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) != 0 }
    }

    /// The pids of the processes running in `job`, at most [`MAX_JOB_PIDS`].
    pub(super) fn job_pids(job: &OwnedHandle) -> Vec<u32> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicProcessIdList, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        };
        let ids = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
            / std::mem::size_of::<usize>();
        let mut room = 64;
        loop {
            // The struct's two counts, then the pid array it declares as
            // `[usize; 1]`.
            let mut buf = vec![0usize; ids + room];
            // SAFETY: the job handle is open; `buf` is usize-aligned,
            // outlives the call, and its size is what is passed.
            let ok = unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * std::mem::size_of::<usize>()) as u32,
                    std::ptr::null_mut(),
                )
            };
            // SAFETY: the buffer starts with the struct's header, zeroed
            // above and filled in by a call that had room for it.
            let list = unsafe { &*buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
            // Short of room the call reports how many there are: ask again
            // with room for them all, up to the cap.
            let assigned = list.NumberOfAssignedProcesses as usize;
            if assigned > room && room < MAX_JOB_PIDS {
                room = assigned.clamp(room * 2, MAX_JOB_PIDS);
                continue;
            }
            if ok == 0 && list.NumberOfProcessIdsInList == 0 {
                return Vec::new();
            }
            let n = (list.NumberOfProcessIdsInList as usize).min(room);
            return buf[ids..ids + n]
                .iter()
                .filter_map(|&pid| u32::try_from(pid).ok())
                .collect();
        }
    }

    /// The most pids [`job_pids`] reads from one job.
    const MAX_JOB_PIDS: usize = 4096;

    /// The file name of `pid`'s executable (tests).
    #[cfg(test)]
    pub(super) fn image_name(pid: u32) -> Option<String> {
        let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        let path = image_path(process.as_handle())?;
        Some(path.file_name()?.to_string_lossy().into_owned())
    }

    /// `pid`'s priority class, if it can be read (tests).
    #[cfg(test)]
    pub(super) fn priority_class(pid: u32) -> Option<u32> {
        use windows_sys::Win32::System::Threading::GetPriorityClass;
        let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        // SAFETY: the handle is open; zero is the failure case.
        let class = unsafe { GetPriorityClass(process.as_raw_handle()) };
        (class != 0).then_some(class)
    }

    /// Held while this process borrows or gives up a console, which it has
    /// one of at a time.
    static CONSOLE: Mutex<()> = Mutex::new(());

    /// Ctrl+Break to the group `pid` leads, sent from inside its console.
    ///
    /// `GenerateConsoleCtrlEvent` reaches only processes that share the
    /// caller's console, so this process attaches to `pid`'s for the call.
    /// A process holds one console at a time: the lock keeps two of these
    /// from crossing, and an `AttachConsole` refused because this process
    /// already has a console ends the attempt (`false`) rather than freeing a
    /// console it may be using. The standard handles are put back afterwards
    /// in case attaching filled empty ones in with the borrowed console's.
    /// This process leads its own group (the daemon is spawned so), so the
    /// break, aimed at `pid`'s group alone, never comes back to it.
    ///
    /// The console calls run on a thread of their own, waited on for at
    /// most [`BREAK_WAIT`]: a console control event that comes while one is
    /// under way (a sign-out is when a graceful stop sends its breaks) blocks
    /// that thread until the process ends, lock held, and the caller then
    /// hands the break to the handler's thread instead of waiting forever.
    ///
    /// A thread the caller gave up on is not stopped, so it must never break
    /// whatever holds the pid by the time it gets the lock: the caller marks
    /// it abandoned, and the thread holds a handle to the process from the
    /// start, which keeps Windows from giving the pid to another process.
    pub(super) fn ctrl_break(pid: u32) -> bool {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        if pid == 0 || pid == std::process::id() {
            return false;
        }
        // After a console control event only the handler's thread may make
        // console calls; anywhere else they block until the process ends.
        if let Some(sent) = relay_break(pid) {
            return sent;
        }
        // Opened before the thread starts so the pid is still this process's
        // for as long as the thread can use it. A process this one may not
        // query can still be attached to, so a refusal is not a failure.
        let held = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION);
        let abandoned = Arc::new(AtomicBool::new(false));
        let given_up = Arc::clone(&abandoned);
        let (done, outcome) = std::sync::mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("chimaera-ctrl-break".into())
            .spawn(move || {
                let sent = locked_break(&given_up, || break_into(pid));
                drop(held);
                let _ = done.send(sent);
            });
        if worker.is_err() {
            return false;
        }
        match outcome.recv_timeout(BREAK_WAIT) {
            Ok(Some(sent)) => sent,
            // The event came first, or froze this break mid-way: the
            // handler's thread sends it (a second break is harmless).
            Ok(None) => relay_break(pid).unwrap_or(false),
            Err(_) => {
                abandoned.store(true, Ordering::Release);
                relay_break(pid).unwrap_or(false)
            }
        }
    }

    /// Runs `send` under [`CONSOLE`] unless the caller gave up while this
    /// waited for the lock (`Some(false)`, nothing sent) or a console control
    /// event came meanwhile (`None`: the handler's thread must send it).
    fn locked_break(
        abandoned: &std::sync::atomic::AtomicBool,
        send: impl FnOnce() -> bool,
    ) -> Option<bool> {
        let one_at_a_time = CONSOLE.lock().unwrap_or_else(PoisonError::into_inner);
        let ending = ENDING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        let sent = if ending {
            None
        } else if abandoned.load(std::sync::atomic::Ordering::Acquire) {
            Some(false)
        } else {
            Some(send())
        };
        drop(one_at_a_time);
        sent
    }

    /// Once a console control event is being handled, have its thread send
    /// the break: `Some(sent)`. `None` while no event is.
    fn relay_break(pid: u32) -> Option<bool> {
        let handler = ENDING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let (reply, answer) = std::sync::mpsc::sync_channel(1);
        if handler.send((pid, reply)).is_err() {
            return Some(false);
        }
        Some(answer.recv_timeout(BREAK_RELAY_WAIT).unwrap_or(false))
    }

    fn break_into(pid: u32) -> bool {
        use windows_sys::Win32::System::Console::{
            AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, GetStdHandle, SetStdHandle,
            CTRL_BREAK_EVENT, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        let std_handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
        // SAFETY: plain reads of this process's standard handles.
        let saved = std_handles.map(|which| (which, unsafe { GetStdHandle(which) }));
        // SAFETY: plain call; zero is the failure case (no such process, it
        // has no console, or this process already has one).
        if unsafe { AttachConsole(pid) } == 0 {
            return false;
        }
        // SAFETY: plain call, made while attached to the target's console.
        let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } != 0;
        // SAFETY: detaches the console attached just above.
        unsafe { FreeConsole() };
        for (which, handle) in saved {
            // SAFETY: restores a value read above; a failure leaves the
            // handle as the attach left it, which is no worse.
            unsafe { SetStdHandle(which, handle) };
        }
        sent
    }

    /// A Ctrl+Break the console-end handler's thread sends for another
    /// thread, and where its outcome goes.
    type BreakRequest = (u32, std::sync::mpsc::SyncSender<bool>);

    /// Set once a console control event is being handled: the handler's
    /// thread takes [`ctrl_break`]'s calls from then on.
    static ENDING: Mutex<Option<std::sync::mpsc::Sender<BreakRequest>>> = Mutex::new(None);

    /// The caller's reaction to a console control event.
    static ON_END: std::sync::OnceLock<Box<dyn Fn(&'static str) + Send + Sync>> =
        std::sync::OnceLock::new();

    /// How long a thread waits for the handler's thread to send its break.
    const BREAK_RELAY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

    /// How long [`ctrl_break`] waits for its own console calls: the lock
    /// behind other breaks (each a few milliseconds) and the break itself.
    const BREAK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    pub(super) fn on_console_end(
        on_end: Box<dyn Fn(&'static str) + Send + Sync>,
    ) -> io::Result<()> {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        if ON_END.get().is_some() {
            return Err(io::Error::other("a console-end reaction is already set"));
        }
        // Registered before the reaction is kept, so a failed registration
        // leaves nothing set and can be tried again.
        // SAFETY: registers a handler with the 'static lifetime of the fn.
        if unsafe { SetConsoleCtrlHandler(Some(console_end_handler), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        ON_END
            .set(on_end)
            .map_err(|_| io::Error::other("a console-end reaction is already set"))
    }

    unsafe extern "system" fn console_end_handler(kind: u32) -> windows_sys::core::BOOL {
        use windows_sys::Win32::System::Console::{
            FreeConsole, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
        };
        let what = match kind {
            CTRL_CLOSE_EVENT => "the console closed",
            CTRL_LOGOFF_EVENT => "sign-out",
            CTRL_SHUTDOWN_EVENT => "shutdown",
            // Not ours: the next handler (tokio's Ctrl+C) decides.
            _ => return 0,
        };
        let (requests, served) = std::sync::mpsc::channel::<BreakRequest>();
        {
            let mut ending = ENDING.lock().unwrap_or_else(PoisonError::into_inner);
            if ending.is_some() {
                // A second event while the first is handled: the first
                // thread serves both; this one only holds the process up.
                drop(ending);
                loop {
                    std::thread::park();
                }
            }
            *ending = Some(requests);
        }
        // SAFETY: plain call, on the one thread whose console calls still
        // run; failing (no console) leaves nothing to undo.
        unsafe { FreeConsole() };
        if let Some(on_end) = ON_END.get() {
            on_end(what);
        }
        for (pid, reply) in served {
            let _ = reply.send(break_into(pid));
        }
        // Unreachable while ENDING keeps a sender; never return either way,
        // since returning ends the process.
        loop {
            std::thread::park();
        }
    }

    /// Set once [`take_ctrl_c`] has cleared the attribute: nothing in this
    /// process sets it again, so later calls have nothing to do.
    static CTRL_C_TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub(super) fn take_ctrl_c() -> io::Result<()> {
        use std::sync::atomic::Ordering;
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        if CTRL_C_TAKEN.load(Ordering::Acquire) {
            return Ok(());
        }
        // SAFETY: a null handler registers nothing; FALSE only clears this
        // process's inherited ignore-Ctrl+C attribute.
        if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        CTRL_C_TAKEN.store(true, Ordering::Release);
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use std::io::{BufRead, BufReader};
        use std::os::windows::process::CommandExt;
        use std::process::Stdio;
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use super::*;

        /// Puts [`ENDING`] back however the test ends.
        struct Unset;
        impl Drop for Unset {
            fn drop(&mut self) {
                *ENDING.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
        }

        fn ending(requests: Option<mpsc::Sender<BreakRequest>>) {
            *ENDING.lock().unwrap_or_else(PoisonError::into_inner) = requests;
        }

        /// While a console event is handled, a break goes to the handler's
        /// thread and comes back with its answer; with nobody serving it
        /// gives up after [`BREAK_RELAY_WAIT`], and with the handler gone it
        /// fails at once. No console call is made here (the pid is never
        /// attached to), so the test's own console is never touched.
        #[test]
        fn a_break_during_a_console_close_goes_to_the_handlers_thread() {
            let _unset = Unset;
            let (requests, served) = mpsc::channel::<BreakRequest>();
            ending(Some(requests));
            let handler = std::thread::spawn(move || {
                let (pid, reply) = served.recv().expect("a relayed break");
                reply.send(true).expect("answer it");
                pid
            });
            assert!(ctrl_break(4242), "the handler's answer");
            assert_eq!(handler.join().expect("handler"), 4242);

            let (requests, unserved) = mpsc::channel::<BreakRequest>();
            ending(Some(requests));
            let asked = Instant::now();
            assert!(!ctrl_break(4242), "nobody served it");
            assert!(asked.elapsed() >= BREAK_RELAY_WAIT);

            drop(unserved);
            let asked = Instant::now();
            assert!(!ctrl_break(4242), "the handler is gone");
            assert!(asked.elapsed() < BREAK_RELAY_WAIT);
        }

        /// A break thread the caller gave up on while it waited for the
        /// console lock sends nothing once it gets the lock; one still
        /// wanted sends unless a console event came meanwhile (another test
        /// may set [`ENDING`] at the same time, so that case is allowed).
        #[test]
        fn an_abandoned_break_sends_nothing_once_it_gets_the_lock() {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;

            let held = CONSOLE.lock().unwrap_or_else(PoisonError::into_inner);
            let abandoned = Arc::new(AtomicBool::new(false));
            let sent = Arc::new(AtomicBool::new(false));
            let worker = {
                let (abandoned, sent) = (Arc::clone(&abandoned), Arc::clone(&sent));
                std::thread::spawn(move || {
                    locked_break(&abandoned, || {
                        sent.store(true, Ordering::SeqCst);
                        true
                    })
                })
            };
            // The worker is now waiting for the lock, as a held-up break does.
            std::thread::sleep(Duration::from_millis(50));
            abandoned.store(true, Ordering::Release);
            drop(held);
            let outcome = worker.join().expect("worker");
            assert!(!sent.load(Ordering::SeqCst), "an abandoned break was sent");
            assert_ne!(outcome, Some(true));

            let wanted = AtomicBool::new(false);
            let mut called = false;
            let outcome = locked_break(&wanted, || {
                called = true;
                true
            });
            assert_eq!(called, outcome.is_some(), "{outcome:?}");
        }

        /// Set on the detached copy of this test binary that
        /// [`a_closing_console_relays_breaks_through_its_handler`] starts.
        const CONSOLE_END_HELPER_ENV: &str = "CHIMAERA_TEST_CONSOLE_END_HELPER";

        /// Not a test of its own (ignored): run detached, with no console,
        /// as the daemon runs. It registers a reaction, starts a `ping` on a
        /// hidden console of its own, plays a console close into the real
        /// handler, and then asks for a break from another thread, which the
        /// handler's thread must send. ping prints "Control-Break" for it.
        #[test]
        #[ignore = "a helper process, run by a_closing_console_relays_breaks_through_its_handler"]
        fn console_end_helper() {
            use windows_sys::Win32::System::Console::CTRL_CLOSE_EVENT;
            if std::env::var_os(CONSOLE_END_HELPER_ENV).is_none() {
                return;
            }
            let (ended, what) = mpsc::channel();
            let ended = Mutex::new(ended);
            super::on_console_end(Box::new(move |w| {
                let _ = ended.lock().unwrap_or_else(PoisonError::into_inner).send(w);
            }))
            .expect("register the handler");
            let mut ping = crate::proc::command("ping.exe")
                .args(["-n", "30", "127.0.0.1"])
                .creation_flags(crate::proc::TREE_CREATION_FLAGS)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn ping");
            let (lines, seen) = mpsc::channel();
            let stdout = ping.stdout.take().expect("stdout");
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    if lines.send(line).is_err() {
                        break;
                    }
                }
            });
            let wait_for = |want: &str| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                    match seen.recv_timeout(left) {
                        Ok(line) if line.contains(want) => return true,
                        Ok(_) => {}
                        Err(_) => return false,
                    }
                }
                false
            };
            assert!(wait_for("127.0.0.1:"), "ping never replied");
            // Windows runs a handler on a thread of its own, which it never
            // returns from.
            std::thread::spawn(|| {
                // SAFETY: called as Windows calls it, with a close event.
                unsafe { console_end_handler(CTRL_CLOSE_EVENT) }
            });
            let what = what.recv_timeout(Duration::from_secs(10));
            let sent = ctrl_break(ping.id());
            let arrived = sent && wait_for("Control-Break");
            let _ = ping.kill();
            let _ = ping.wait();
            assert_eq!(what, Ok("the console closed"));
            assert!(sent, "the handler's thread did not send the break");
            assert!(arrived, "ping never saw the break");
            // libtest may already have written `test … ... ` on this line.
            println!("\nRELAY_OK");
        }

        #[test]
        fn a_closing_console_relays_breaks_through_its_handler() {
            let exe = std::env::current_exe().expect("test binary");
            let out = crate::proc::command(exe)
                .args([
                    "--exact",
                    "proc::windows::tests::console_end_helper",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CONSOLE_END_HELPER_ENV, "1")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(crate::proc::DETACHED_CREATION_FLAGS)
                .output()
                .expect("run the detached copy");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("RELAY_OK"),
                "the detached copy failed: {stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_own_pid_is_alive() {
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn a_reaped_child_is_not_alive() {
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "exit 0"]);
            c
        } else {
            std::process::Command::new("true")
        };
        let mut child = cmd.spawn().expect("spawn");
        let pid = child.id();
        child.wait().expect("wait");
        assert!(!pid_alive(pid));
    }

    /// A process's creation time reads as "just now" in Unix seconds, and a
    /// guarded kill ends it only when that time is inside the range given.
    #[cfg(windows)]
    #[test]
    fn a_guarded_kill_needs_the_recorded_start_time() {
        let now = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        // Ends the child if an assertion fails first.
        struct Reap(std::process::Child);
        impl Drop for Reap {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let before = now();
        let mut child = Reap(
            std::process::Command::new("ping")
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("spawn ping"),
        );
        let after = now();
        let pid = child.0.id();
        let started = pid_started_at(pid).expect("a live child's start time");
        assert!(
            (before.saturating_sub(1)..=after + 1).contains(&started),
            "{before} <= {started} <= {after}"
        );

        // A record whose time is not this process's: nothing is ended.
        assert!(!kill_pid_started_within(pid, 0..=started - 10));
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "ended on a stale time"
        );

        assert!(kill_pid_started_within(pid, started..=started));
        let ended = std::time::Instant::now();
        child.0.wait().expect("wait");
        assert!(ended.elapsed() < std::time::Duration::from_secs(10));
    }

    #[cfg(windows)]
    #[test]
    fn a_tree_that_ends_with_its_owner_dies_on_drop() {
        let mut cmd = command("cmd");
        cmd.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
        let policy = TreePolicy {
            end_with_owner: true,
            ..TreePolicy::default()
        };
        let (mut child, tree) = spawn_tree(&mut cmd, policy).expect("spawn");
        let started = std::time::Instant::now();
        drop(tree);
        // A kill-on-close job ends its processes with exit code 0, so the
        // proof is that ping's 29 s never ran.
        child.wait().expect("wait");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    /// The leader and what it started end together: on Unix the group's
    /// background `sleep`, on Windows cmd's `ping`.
    #[test]
    fn killing_a_tree_ends_its_leader_and_its_children() {
        let mut cmd = if cfg!(windows) {
            let mut c = command("cmd");
            c.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
            c
        } else {
            let mut c = command("sh");
            c.args(["-c", "sleep 30 & sleep 30"]);
            c
        };
        let (mut child, tree) = spawn_tree(&mut cmd, TreePolicy::default()).expect("spawn");
        assert!(tree.alive());
        tree.kill();
        let status = child.wait().expect("wait");
        assert!(!status.success());
        // The rest of the group (Unix: the orphaned `sleep`, reaped by
        // init) or the job (Windows: ping) empties once it is gone.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while tree.alive() {
            assert!(
                std::time::Instant::now() < deadline,
                "the tree outlived its kill"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A live tree takes an empty set of limits (a no-op on Unix, a job
    /// write that adds nothing on Windows) and every flag change after it.
    #[test]
    fn empty_limits_and_flag_changes_are_accepted_on_a_live_tree() {
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(TREE_CREATION_FLAGS);
        }
        let mut child = cmd
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("spawn");
        fn apply(tree: &ProcessTree) -> std::io::Result<()> {
            tree.limit(JobLimits::default())?;
            tree.set_end_with_owner(true)?;
            tree.allow_breakaway()?;
            tree.set_end_with_owner(false)
        }
        let tree = ProcessTree::adopt(child.id()).expect("adopt a live child");
        let outcome = apply(&tree);
        tree.kill();
        let _ = child.wait();
        outcome.expect("limits and flags on a live tree");
    }

    /// The one redirector this test binary sets: a made-up launcher name
    /// only, so no other test's spawn is touched.
    fn test_redirect(program: &std::ffi::OsStr) -> Option<Redirect> {
        (program == "chimaera-test-launcher").then(|| Redirect {
            program: "chimaera-test-real".into(),
            args: vec!["--entry".into()],
            env: vec![("CHIMAERA_TEST_REDIRECTED".into(), "1".into())],
        })
    }

    /// A launcher the redirector names starts as its program, the
    /// redirect's arguments first; every other program is left alone; a
    /// second redirector is refused.
    #[test]
    fn a_redirected_launcher_starts_as_its_program() {
        let _ = redirect_launchers(test_redirect);
        assert!(!redirect_launchers(|_| None), "set once");
        let mut cmd = command("chimaera-test-launcher");
        cmd.arg("--own");
        assert_eq!(cmd.get_program(), "chimaera-test-real");
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--entry", "--own"]);
        assert!(cmd
            .get_envs()
            .any(|(k, v)| k == "CHIMAERA_TEST_REDIRECTED" && v == Some("1".as_ref())));
        assert_eq!(command("git").get_program(), "git");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    fn powershell(script: &str) -> Command {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(TREE_CREATION_FLAGS);
        cmd
    }

    /// Wait for `child` at most `limit`, killing it if it overruns.
    /// Windows PowerShell's cold start alone can pass a minute on a loaded,
    /// emulated host; the limits under test act in seconds once it runs.
    const CHILD_DEADLINE: Duration = Duration::from_secs(300);

    fn wait_within(child: &mut std::process::Child, limit: Duration) -> Option<i32> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status.code();
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("the limited process outlived {limit:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Set on the copy of this test binary that
    /// [`detached_from_a_terminal_job`] starts as its helper.
    const DETACH_HELPER_ENV: &str = "CHIMAERA_TEST_SPAWN_DETACHED_HELPER";

    /// Not a test of its own (ignored, so no run reports it as a pass): the
    /// process inside the job, run with `--ignored` by
    /// [`detached_from_a_terminal_job`], a no-op without [`DETACH_HELPER_ENV`].
    /// It waits for a line on stdin (by then the parent has put it in the
    /// job), starts a `ping` through [`spawn_detached`] and prints its pid.
    #[test]
    #[ignore = "a helper process, run by detached_from_a_terminal_job"]
    fn spawn_detached_helper() {
        if std::env::var_os(DETACH_HELPER_ENV).is_none() {
            return;
        }
        let mut go = String::new();
        std::io::stdin().read_line(&mut go).expect("go");
        let mut cmd = Command::new("ping.exe");
        cmd.args(["-n", "120", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Left running on purpose (no wait): the parent test watches it
        // outlive, or die with, the job and ends it.
        #[allow(clippy::zombie_processes)]
        let child = spawn_detached(&mut cmd).expect("spawn detached");
        // libtest may already have written `test … ... ` on this line.
        println!("\nDETACHED_PID={}", child.id());
    }

    /// Whether this test process may break away from the job it runs in (if
    /// any): a harness that runs tests in a job forbidding it leaves nothing
    /// to observe.
    fn breakaway_allowed_here() -> bool {
        let spawned = Command::new("cmd.exe")
            .args(["/d", "/c", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(crate::CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .spawn();
        match spawned {
            Ok(mut child) => {
                let _ = child.wait();
                true
            }
            Err(_) => false,
        }
    }

    /// Run [`spawn_detached_helper`] in a kill-on-close job, the way a
    /// terminal's shell runs (`chimaera-pty`), close the job once the helper
    /// has exited, and return the pid of the process it detached.
    fn detached_from_a_terminal_job(allow_breakaway: bool) -> u32 {
        use std::io::{BufRead, BufReader, Write};
        let exe = std::env::current_exe().expect("test binary");
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "proc::windows_tests::spawn_detached_helper",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(DETACH_HELPER_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(TREE_CREATION_FLAGS)
            .spawn()
            .expect("spawn the helper");
        let tree = ProcessTree::adopt(child.id()).expect("adopt");
        tree.set_end_with_owner(true).expect("kill on close");
        if allow_breakaway {
            tree.allow_breakaway().expect("breakaway ok");
        }
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(stdin, "go").expect("tell the helper to spawn");
        drop(stdin);
        // Read up to the pid, never to the end: the detached process holds
        // a copy of the helper's inheritable stdout and would keep it open.
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let pid = stdout
            .lines()
            .map_while(Result::ok)
            .find_map(|l| {
                let digits = l.split("DETACHED_PID=").nth(1)?;
                let end = digits
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(digits.len());
                digits[..end].parse::<u32>().ok()
            })
            .expect("the helper's detached pid");
        let _ = wait_within(&mut child, CHILD_DEADLINE);
        drop(tree);
        pid
    }

    #[test]
    fn a_breakaway_spawn_outlives_a_terminal_job_that_allows_it() {
        if !breakaway_allowed_here() {
            // GitHub's Windows runner holds its steps in a job that forbids
            // breakaway, and a job nested in it cannot allow what an outer
            // one refuses: there this runs only on a developer's machine.
            eprintln!("skipped: this test process may not break away from its own job");
            return;
        }
        let pid = detached_from_a_terminal_job(true);
        // Let a kill-on-close that did reach it land first.
        std::thread::sleep(Duration::from_millis(500));
        let survived = pid_alive(pid);
        kill_pid(pid);
        assert!(survived, "the detached process died with the job");
    }

    #[test]
    fn without_breakaway_the_detached_spawn_dies_with_the_job() {
        let pid = detached_from_a_terminal_job(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        while pid_alive(pid) {
            if Instant::now() > deadline {
                kill_pid(pid);
                panic!("a spawn inside a job that refused breakaway outlived the job");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_windowed_program_is_told_from_a_console_one_by_its_header() {
        let system = crate::win::system_dir();
        assert!(windows::image_is_windowed(&system.join("wscript.exe")));
        assert!(windows::image_is_windowed(&system.join("notepad.exe")));
        assert!(!windows::image_is_windowed(&system.join("cscript.exe")));
        assert!(!windows::image_is_windowed(&system.join("cmd.exe")));
        assert!(!windows::image_is_windowed(&system.join("no-such.exe")));
    }

    /// A tree like an agent's: `cmd` (the agent) runs a console `ping`
    /// and opens `wscript` (a GUI-subsystem program), which starts a hidden
    /// console `ping` of its own (as an editor starts its helpers). With
    /// `shown`, `wscript` then shows a message box, a window of its own;
    /// without, it only sleeps, as a `pythonw` server would.
    /// Returns the tree and those four pids once all four run (and the
    /// window is up).
    #[allow(
        clippy::zombie_processes,
        reason = "the caller waits on the child it is handed"
    )]
    fn agent_like_tree(
        script: &std::path::Path,
        shown: bool,
    ) -> (std::process::Child, ProcessTree, [u32; 4]) {
        use std::io::Write;
        let wait = if shown {
            "MsgBox \"chimaera proc test\", 0, \"chimaera\"\r\n"
        } else {
            "WScript.Sleep 120000\r\n"
        };
        std::fs::write(
            script,
            format!(
                "CreateObject(\"WScript.Shell\").Run \"ping -n 120 127.0.0.1\", 0, False\r\n{wait}"
            ),
        )
        .expect("write the script");
        let mut child = Command::new("cmd.exe")
            .args(["/d", "/q", "/c"])
            // Verbatim: cmd.exe reads no backslash-escaped quote.
            .raw_arg(format!(
                "\"set /p go= & start \"\" wscript.exe \"{}\" & ping -n 120 127.0.0.1 >NUL\"",
                script.display()
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(TREE_CREATION_FLAGS)
            .spawn()
            .expect("spawn");
        let leader = child.id();
        let tree = ProcessTree::adopt(leader).expect("adopt");
        tree.set_end_with_owner(true).expect("kill on close");
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(stdin, "go").expect("start the tree");
        drop(stdin);

        let named = |pid: u32, name: &str| {
            windows::image_name(pid).is_some_and(|n| n.eq_ignore_ascii_case(name))
        };
        let deadline = Instant::now() + CHILD_DEADLINE;
        loop {
            let pids = windows::job_pids(&tree.job);
            let parents = windows::parent_pids_for_tests();
            let wscript = pids.iter().copied().find(|&p| named(p, "wscript.exe"));
            let ping_of = |parent: Option<u32>| {
                pids.iter()
                    .copied()
                    .find(|&p| named(p, "PING.EXE") && parents.get(&p).copied() == parent)
            };
            if let (Some(w), Some(console), Some(helper)) =
                (wscript, ping_of(Some(leader)), ping_of(wscript))
            {
                if !shown || windows::pids_with_visible_windows().contains(&w) {
                    return (child, tree, [leader, console, w, helper]);
                }
            }
            if Instant::now() > deadline {
                tree.kill();
                let _ = child.wait();
                panic!("the tree never started: {pids:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Ends what a test started, however it ends.
    struct Reap(Vec<u32>);
    impl Drop for Reap {
        fn drop(&mut self) {
            for &pid in &self.0 {
                kill_pid(pid);
            }
        }
    }

    fn ends_within(pid: u32, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        while pid_alive(pid) {
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    #[test]
    fn ending_a_tree_spares_its_windowed_programs_and_what_they_started() {
        let script = crate::test_support::temp_path(format!(
            "chimaera-proc-windowed-{}.vbs",
            std::process::id()
        ));
        let (mut child, tree, [leader, console, windowed, helper]) = agent_like_tree(&script, true);
        let _reap = Reap(vec![leader, console, windowed, helper]);
        tree.end_except_windowed();
        let _ = wait_within(&mut child, CHILD_DEADLINE);
        assert!(
            ends_within(console, Duration::from_secs(5)),
            "the console program lived on"
        );
        // Let go: dropping the handle no longer ends what is left.
        drop(tree);
        std::thread::sleep(Duration::from_millis(500));
        assert!(pid_alive(windowed), "the windowed program was ended");
        assert!(pid_alive(helper), "the windowed program's helper was ended");
    }

    /// A GUI-subsystem program that shows no window (`pythonw`, `javaw`
    /// running a server) is no window the user would miss: it ends with
    /// the tree, and so does what it started.
    #[test]
    fn ending_a_tree_ends_a_gui_program_that_shows_no_window() {
        let script = crate::test_support::temp_path(format!(
            "chimaera-proc-hidden-{}.vbs",
            std::process::id()
        ));
        let (mut child, tree, pids) = agent_like_tree(&script, false);
        let _reap = Reap(pids.to_vec());
        tree.end_except_windowed();
        let _ = wait_within(&mut child, CHILD_DEADLINE);
        for pid in pids {
            assert!(
                ends_within(pid, Duration::from_secs(5)),
                "{pid} outlived the stop"
            );
        }
    }

    #[test]
    fn killing_a_tree_ends_its_windowed_programs_too() {
        let script = crate::test_support::temp_path(format!(
            "chimaera-proc-killed-{}.vbs",
            std::process::id()
        ));
        let (mut child, tree, pids) = agent_like_tree(&script, true);
        let _reap = Reap(pids.to_vec());
        tree.kill();
        let _ = wait_within(&mut child, CHILD_DEADLINE);
        for pid in pids {
            assert!(
                ends_within(pid, Duration::from_secs(5)),
                "{pid} outlived the kill"
            );
        }
    }

    #[test]
    fn a_cpu_limit_ends_a_busy_tree() {
        // The 2 s budget covers powershell's own startup as well.
        let mut child = powershell("while ($true) { }").spawn().expect("spawn");
        let tree = ProcessTree::adopt(child.id()).expect("adopt");
        tree.limit(JobLimits {
            cpu_seconds: Some(2),
            ..JobLimits::default()
        })
        .expect("limit");
        // Later flag changes keep the CPU budget (PRESERVE_JOB_TIME).
        tree.set_end_with_owner(true)
            .expect("kill on close over a CPU limit");
        tree.set_end_with_owner(false).expect("and back");
        let code = wait_within(&mut child, CHILD_DEADLINE);
        assert_ne!(code, Some(0));
    }

    #[test]
    fn a_memory_limit_fails_an_oversized_allocation() {
        let mut child = powershell("try { $b = New-Object byte[] (1GB); exit 0 } catch { exit 7 }")
            .spawn()
            .expect("spawn");
        let tree = ProcessTree::adopt(child.id()).expect("adopt");
        tree.limit(JobLimits {
            memory_bytes: Some(512 << 20),
            ..JobLimits::default()
        })
        .expect("limit");
        let code = wait_within(&mut child, CHILD_DEADLINE);
        assert_ne!(code, Some(0), "a 1 GiB allocation passed a 512 MiB limit");
    }

    /// `cmd` waits for a line on stdin before it starts its `ping`, so the
    /// `ping` is started after the limit is set, whatever the host's load;
    /// it lives until the test ends the job, and the test finds it in the
    /// job and reads its priority. The test used to leave all of it to a
    /// PowerShell script that checked a 2 s `ping` 300 ms after starting it,
    /// and a loaded host broke that: the limit puts the script itself at
    /// below-normal priority, so it was starved for minutes behind the
    /// host's normal-priority work (past `CHILD_DEADLINE`, or past the
    /// `ping`'s life), and it could start the `ping` before the test had put
    /// it in the job. `cmd` needs next to no CPU to start the `ping`, and
    /// nothing below normal priority is waited on to finish.
    #[test]
    fn below_normal_priority_reaches_a_process_started_later() {
        use std::io::Write;
        use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;

        let mut child = Command::new("cmd.exe")
            .args(["/d", "/q", "/c", "set /p go= & ping -n 600 127.0.0.1 >NUL"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(TREE_CREATION_FLAGS)
            .spawn()
            .expect("spawn");
        let leader = child.id();
        let tree = ProcessTree::adopt(leader).expect("adopt");
        tree.limit(JobLimits {
            below_normal_priority: true,
            ..JobLimits::default()
        })
        .expect("limit");
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(stdin, "go").expect("tell cmd to start the ping");
        drop(stdin);

        let deadline = Instant::now() + CHILD_DEADLINE;
        let ping = loop {
            let ping = windows::job_pids(&tree.job).into_iter().find(|&pid| {
                pid != leader
                    && windows::image_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("ping.exe"))
            });
            if let Some(pid) = ping {
                break pid;
            }
            if Instant::now() > deadline {
                tree.kill();
                panic!("no ping started in the job within {CHILD_DEADLINE:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Set when the process is created in the job: nothing to wait for.
        let class = windows::priority_class(ping);
        tree.kill();
        let _ = wait_within(&mut child, CHILD_DEADLINE);
        assert_eq!(
            class,
            Some(BELOW_NORMAL_PRIORITY_CLASS),
            "the later process's priority class"
        );
    }

    /// A contained tree's root runs nothing before it is held: no child of
    /// it exists until [`TreePolicy::take`], and the `ping` it starts at
    /// once afterwards is in the job, under its limits, and ends with the
    /// handle (kill on close).
    #[test]
    fn a_contained_tree_runs_only_once_it_is_held() {
        use windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS;

        let policy = TreePolicy {
            end_with_owner: true,
            limits: JobLimits {
                below_normal_priority: true,
                ..JobLimits::default()
            },
            contain: true,
            ..TreePolicy::default()
        };
        let mut cmd = command("cmd.exe");
        cmd.args(["/d", "/q", "/c", "ping -n 600 127.0.0.1 >NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        policy.prepare(&mut cmd);
        let mut child = cmd.spawn().expect("spawn");
        let leader = child.id();
        std::thread::sleep(Duration::from_millis(500));
        let started_early = windows::parent_pids_for_tests()
            .values()
            .any(|&parent| parent == leader);
        let ended_early = child.try_wait().expect("try_wait").is_some();
        if started_early || ended_early {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(!ended_early, "the root ended before it was held");
        assert!(!started_early, "the root ran before it was held");

        let tree = policy.take(leader).expect("hold the tree");
        let deadline = Instant::now() + CHILD_DEADLINE;
        let ping = loop {
            let ping = windows::job_pids(&tree.job).into_iter().find(|&pid| {
                pid != leader
                    && windows::image_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("ping.exe"))
            });
            if let Some(pid) = ping {
                break pid;
            }
            if Instant::now() > deadline {
                tree.kill();
                panic!("no ping started in the job within {CHILD_DEADLINE:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(
            windows::priority_class(ping),
            Some(BELOW_NORMAL_PRIORITY_CLASS),
            "the limits reached the child the root started"
        );
        drop(tree);
        assert!(
            ends_within(ping, Duration::from_secs(10)),
            "the tree outlived its handle"
        );
        let _ = wait_within(&mut child, CHILD_DEADLINE);
    }

    /// `spawn_tree_with` drives a command type that wraps a std one, as
    /// tokio's does, and hands back its child with the tree.
    #[test]
    fn a_wrapped_command_spawns_a_held_tree() {
        struct Wrapped(Command);
        let mut cmd = Wrapped(command("cmd.exe"));
        cmd.0
            .args(["/d", "/c", "ping -n 30 127.0.0.1 >NUL"])
            .stdout(Stdio::null());
        let (mut child, tree) = spawn_tree_with(
            &mut cmd,
            TreePolicy::default(),
            |w| &mut w.0,
            |w| w.0.spawn(),
            |c| Some(c.id()),
        )
        .expect("spawn");
        assert!(tree.alive());
        tree.kill();
        assert_ne!(wait_within(&mut child, CHILD_DEADLINE), Some(0));
    }
}
