//! The user's own status line, which `agent-hook statusline` runs after its
//! post: read from the session's passthrough file, run through the shell
//! the user's settings name for it (Windows), else the one the agent ran
//! this command through, fed the agent's input, and stopped with its whole
//! tree past [`USER_LINE_LIMIT`].

use std::io::{Read, Write};
use std::path::Path;
#[cfg(any(windows, test))]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::{drain, Input, SUBCOMMAND};

/// The most of a passthrough file read: a status line command is one line
/// or a short script, never more.
pub(super) const MAX_USER_COMMAND: u64 = 64 * 1024;

/// How long the user's own status line may run before it is stopped: a
/// command that hangs (a network call, a lock) must not keep processes
/// behind it for ever. Generous on purpose. A stopped line shows nothing
/// for that repaint, and Claude Code itself waits up to 10 minutes. A cold
/// Windows PowerShell 5.1 on a fresh CI VM ran past 10 s (the first launch
/// there took about 30 s across both shells), and a slow PC right after
/// boot or an update can be that cold too. Claude Code ends a run that a
/// newer repaint replaces on its own (`taskkill /T` on Windows), so a long
/// limit doesn't pile up superseded runs.
const USER_LINE_LIMIT: Duration = Duration::from_secs(30);

/// The exit code of a user's line stopped at [`USER_LINE_LIMIT`], as
/// coreutils' `timeout` reports it.
const TIMED_OUT: i32 = 124;

/// The user's own status line command from its passthrough file, written by
/// the daemon at spawn (`agents::write_user_line_file`). A file that is gone
/// (scrubbed), unreadable, too large or blank means no line of theirs.
pub(super) fn read_user_command(path: &Path) -> Option<String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_USER_COMMAND + 1)
        .read_to_string(&mut text)
        .ok()?;
    let text = text.trim();
    (!text.is_empty() && text.len() as u64 <= MAX_USER_COMMAND).then(|| text.to_string())
}

/// The user's own status line command, run with the agent's input as the
/// agent itself would run it: the whole input (streamed past
/// `MAX_INPUT`, never held) with its trailing newlines cut and one put
/// back (a line-oriented `read -r line` needs it), its output passed to the
/// agent, stderr left as it was, its exit code the run's. Stopped at
/// [`USER_LINE_LIMIT`]: what it printed so far is kept, and the code is
/// [`TIMED_OUT`].
///
/// The shell is picked by [`user_line_command`]: `sh -c` on Unix, where
/// Claude Code and Antigravity both run a status line through `/bin/sh`; on
/// Windows the shell the user's settings name for the line (read from the
/// file beside `passthrough`), else the shell that ran this command, so a
/// line written for Git Bash or PowerShell runs in the one it was written
/// for.
pub(super) fn user_line(
    cmd: &str,
    passthrough: &Path,
    input: &Input,
    rest: &mut (impl Read + Send),
    out: &mut impl Write,
) -> i32 {
    run_user_line(
        user_line_command(cmd, passthrough),
        input,
        rest,
        out,
        USER_LINE_LIMIT,
    )
}

fn run_user_line(
    mut command: std::process::Command,
    input: &Input,
    rest: &mut (impl Read + Send),
    out: &mut impl Write,
    limit: Duration,
) -> i32 {
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    // The limit ends the line's whole tree, grandchildren too (a pipeline, a
    // `sleep`, a PowerShell's native commands): ending only the shell would
    // leave them running. Unix keeps the line in this process's group, the
    // one the agent ran the hook in, as the agent itself would run it: a
    // group of its own is a background job on the agent's terminal, and a
    // line that reads `/dev/tty` or sets it with `stty` would stop there
    // (SIGTTIN, SIGTTOU). So the tree is found by parent ids at the limit
    // instead ([`kill_line_tree`]). Windows puts it in a job that ends with
    // this process while the run waits on it: an agent ends a run that a
    // newer repaint replaced with `taskkill /T`, which misses a grandchild
    // whose parent already exited, and the job takes that one along. Not
    // `proc::spawn_tree`, whose Unix arm would give the line a group.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(chimaera_core::proc::TREE_CREATION_FLAGS);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("chimaera {SUBCOMMAND}: your status line did not start: {error}");
            if !input.whole {
                drain(rest);
            }
            // What sh reports for a command it can't run.
            return 127;
        }
    };
    #[cfg(windows)]
    let tree = chimaera_core::proc::ProcessTree::adopt(child.id()).ok();
    #[cfg(windows)]
    if let Some(tree) = &tree {
        tree.set_end_with_owner(true).ok();
    }
    let deadline = Instant::now() + limit;
    let stdin = child.stdin.take();
    // The output is read on a thread of its own that nobody joins: past the
    // limit a process that left the tree (a `setsid`, a job breakaway) may
    // hold the pipe open, and the run must still end.
    let (chunks, output) = std::sync::mpsc::channel::<Vec<u8>>();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if chunks.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        });
    } else {
        drop(chunks);
    }
    let mut timed_out = false;
    // Fed from a thread while its output is read here: neither side's pipe
    // buffer may fill and stall the other, and a command that never reads
    // its input must not stall us. Ending the line at the limit closes its
    // end of the input, which ends the feed.
    std::thread::scope(|scope| {
        if let Some(stdin) = stdin {
            scope.spawn(move || feed_line(stdin, input, rest));
        }
        loop {
            match output.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(chunk) => {
                    out.write_all(&chunk).ok();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    timed_out = true;
                    break;
                }
            }
        }
        // The output ended; the shell exits with it, normally at once.
        timed_out = timed_out || !exits_by(&mut child, deadline);
        if timed_out {
            #[cfg(windows)]
            if let Some(tree) = &tree {
                tree.kill();
            }
            #[cfg(unix)]
            kill_line_tree(child.id());
            child.kill().ok();
        }
    });
    if timed_out {
        eprintln!(
            "chimaera {SUBCOMMAND}: your status line ran past {} s and was stopped",
            limit.as_secs()
        );
        child.wait().ok();
        return TIMED_OUT;
    }
    // Run to its end: what it left running on purpose (a background
    // refresh of a cache the next repaint reads) outlives this run, as it
    // would under the agent.
    #[cfg(windows)]
    if let Some(tree) = &tree {
        tree.set_end_with_owner(false).ok();
    }
    match child.wait() {
        Ok(status) => exit_code(status),
        Err(_) => 1,
    }
}

/// The most processes [`kill_line_tree`] follows: a status line is a
/// handful; a line that forks without end is stopped at this many.
#[cfg(unix)]
const MAX_LINE_TREE: usize = 256;

/// End the user's line at `root` (this process's child, so its pid can't be
/// reused before it is waited for) and every process below it. Each one is
/// stopped (SIGSTOP) before its children are looked up, so it can neither
/// fork more nor reap one whose pid is about to be signalled; then all are
/// killed. A process that left the tree on purpose (`setsid` and a double
/// fork) is not found, as no process group would have held it either.
#[cfg(unix)]
fn kill_line_tree(root: u32) {
    use nix::sys::signal::{kill, Signal};
    use nix::unistd::Pid;
    let signal = |pid: u32, signal: Signal| {
        if let Ok(pid) = i32::try_from(pid) {
            kill(Pid::from_raw(pid), signal).ok();
        }
    };
    let mut tree = vec![root];
    signal(root, Signal::SIGSTOP);
    let mut next = 0;
    while next < tree.len() && tree.len() < MAX_LINE_TREE {
        let parent = tree[next];
        next += 1;
        for child in children_of(parent) {
            if !tree.contains(&child) && tree.len() < MAX_LINE_TREE {
                signal(child, Signal::SIGSTOP);
                tree.push(child);
            }
        }
    }
    for pid in tree {
        signal(pid, Signal::SIGKILL);
    }
}

/// The pids whose parent is `parent`. Linux: `/proc/<pid>/stat`'s fourth
/// field (after the parenthesized command name, which may hold spaces).
#[cfg(target_os = "linux")]
fn children_of(parent: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let stat = std::fs::read_to_string(entry.path().join("stat")).ok()?;
            let ppid = stat[stat.rfind(')')? + 1..]
                .split_whitespace()
                .nth(1)?
                .parse::<u32>()
                .ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

/// macOS: libproc's list of a parent's children.
#[cfg(target_os = "macos")]
fn children_of(parent: u32) -> Vec<u32> {
    libproc::processes::pids_by_type(libproc::processes::ProcFilter::ByParentProcess {
        ppid: parent,
    })
    .unwrap_or_default()
    .into_iter()
    .filter(|pid| *pid != 0)
    .collect()
}

/// Elsewhere only the line's shell is ended.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn children_of(_parent: u32) -> Vec<u32> {
    Vec::new()
}

/// Whether `child` exits before `deadline`.
fn exits_by(child: &mut std::process::Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => return false,
            Err(_) => return true,
        }
    }
}

/// The command that runs the user's line. Unix: `sh -c`, as the agents do;
/// a `shell` in the settings is not looked at (the daemon writes no shell
/// file there).
#[cfg(unix)]
fn user_line_command(cmd: &str, _passthrough: &Path) -> std::process::Command {
    let mut command = chimaera_core::proc::command("sh");
    command.arg("-c").arg(cmd);
    command
}

/// Windows: the user's command runs in the shell their settings entry
/// names (`"shell": "bash"` or `"powershell"`), which the daemon writes
/// beside their command (`agent_hook::user_shell_path`). The shell that ran
/// this command (its parent process) can't stand in for it: Claude Code
/// 2.1.337 runs a status line through Git Bash whenever it finds one,
/// whatever `shell` the entry names (seen live: a `"powershell"` line ran
/// in bash and drew nothing).
///
/// An entry that names no shell, or names one this host lacks (`bash` with
/// no Git Bash), runs in the parent, as before: the parent is the shell the
/// agent really used, so the line means what it would have meant without
/// Chimaera. Claude Code uses Git Bash when it finds one, else PowerShell;
/// an agent that starts this command some other way gets `cmd.exe /d /s
/// /c`, Node's `shell: true`. When the parent already is the named kind of
/// shell it is the one used, so no lookup runs on a repaint.
#[cfg(windows)]
fn user_line_command(cmd: &str, passthrough: &Path) -> std::process::Command {
    let parent = parent_shell_image().and_then(|image| ShellKind::of(&image).map(|k| (k, image)));
    let (kind, image) = pick_shell(
        read_named_shell(passthrough),
        parent,
        named_shell_image,
        comspec,
    );
    shell_command(kind, &image, cmd)
}

/// The shell the user's line runs in: the `named` kind (found by `find`)
/// unless the `parent` already is one; else the parent; else `cmd.exe`
/// (`fallback`).
#[cfg(any(windows, test))]
fn pick_shell(
    named: Option<ShellKind>,
    parent: Option<(ShellKind, PathBuf)>,
    find: impl FnOnce(ShellKind) -> Option<PathBuf>,
    fallback: impl FnOnce() -> PathBuf,
) -> (ShellKind, PathBuf) {
    if let Some(kind) = named {
        if parent.as_ref().map(|(k, _)| *k) != Some(kind) {
            if let Some(image) = find(kind) {
                return (kind, image);
            }
        }
    }
    parent.unwrap_or_else(|| (ShellKind::Cmd, fallback()))
}

/// The most of a shell file read: it holds one word.
#[cfg(windows)]
const MAX_SHELL_NAME: u64 = 64;

/// The shell the user's settings name for their line, from the file beside
/// its command; `None` when there is none (no `shell` in the entry, a
/// session an older daemon started) or it names no shell Claude Code knows.
#[cfg(windows)]
fn read_named_shell(passthrough: &Path) -> Option<ShellKind> {
    let mut text = String::new();
    std::fs::File::open(super::user_shell_path(passthrough))
        .ok()?
        .take(MAX_SHELL_NAME)
        .read_to_string(&mut text)
        .ok()?;
    ShellKind::named(&text)
}

/// Where the shell a settings entry names is on this host, as Claude Code
/// would find it: Git Bash by its own lookup (`git_bash::claude_finds`, the
/// settings' `CLAUDE_CODE_GIT_BASH_PATH` reaching this process through the
/// agent's environment); PowerShell 7 on `PATH`, else Windows PowerShell.
#[cfg(windows)]
fn named_shell_image(kind: ShellKind) -> Option<PathBuf> {
    match kind {
        ShellKind::Posix => crate::git_bash::claude_finds(),
        ShellKind::PowerShell => {
            chimaera_core::paths::find_on_path("pwsh.exe", None).or_else(|| {
                let inbox = chimaera_core::win::windows_powershell();
                inbox.is_file().then_some(inbox)
            })
        }
        ShellKind::Cmd => None,
    }
}

/// A shell a status line command may have been run through, by how it
/// takes a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(any(windows, test))]
enum ShellKind {
    /// `bash`, `sh` and kin: `-c <command>`.
    Posix,
    /// Windows PowerShell or PowerShell 7: `-Command <command>`.
    PowerShell,
    /// `cmd.exe`: `/d /s /c "<command>"`.
    Cmd,
}

#[cfg(any(windows, test))]
impl ShellKind {
    /// The kind of shell an executable is, by its file name; `None` for one
    /// that isn't a shell (an agent that started this command itself).
    fn of(image: &Path) -> Option<Self> {
        let stem = image.file_stem()?.to_str()?.to_ascii_lowercase();
        match stem.as_str() {
            "bash" | "sh" | "dash" | "zsh" | "ksh" => Some(Self::Posix),
            "pwsh" | "powershell" => Some(Self::PowerShell),
            "cmd" => Some(Self::Cmd),
            _ => None,
        }
    }

    /// The kind a settings entry's `shell` names: Claude Code's two values.
    fn named(shell: &str) -> Option<Self> {
        match shell.trim().to_ascii_lowercase().as_str() {
            "bash" => Some(Self::Posix),
            "powershell" => Some(Self::PowerShell),
            _ => None,
        }
    }
}

/// The arguments Claude Code (2.1.337) gives PowerShell for a command it
/// runs as a hook or status line, `cmd` its own: the profile and prompts
/// off, the execution policy bypassed unless
/// `CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY` is set, `${VAR}` of
/// its three variables read from the environment, and its exit-code
/// epilogue, which keeps a failing last command from failing the run.
#[cfg(any(windows, test))]
fn powershell_args(cmd: &str, respect_policy: bool) -> Vec<String> {
    let mut args = vec!["-NoProfile".to_string(), "-NonInteractive".to_string()];
    if !respect_policy {
        args.extend(["-ExecutionPolicy".to_string(), "Bypass".to_string()]);
    }
    let mut cmd = cmd.to_string();
    for var in [
        "CLAUDE_PROJECT_DIR",
        "CLAUDE_PLUGIN_ROOT",
        "CLAUDE_PLUGIN_DATA",
    ] {
        cmd = cmd.replace(&format!("${{{var}}}"), &format!("${{env:{var}}}"));
    }
    args.push("-Command".to_string());
    args.push(format!(
        "{cmd}\n; if (-not $?) {{ if ($LASTEXITCODE -eq 2) {{ exit 2 }} }}"
    ));
    args
}

/// A command for Git Bash as Claude Code (2.1.337) hands it over on
/// Windows: one whose first word names a `.sh` file runs through `bash`
/// (Windows can't start a script by itself). The first word is read as
/// bash reads it: quotes join, a backslash takes the next character.
#[cfg(any(windows, test))]
fn bash_line(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let mut first = String::new();
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                for q in chars.by_ref() {
                    if q == c {
                        break;
                    }
                    first.push(q);
                }
            }
            '\\' if chars.peek().is_some() => first.extend(chars.next()),
            c if c.is_whitespace() => break,
            c => first.push(c),
        }
    }
    if first.ends_with(".sh") {
        format!("bash {cmd}")
    } else {
        cmd.to_string()
    }
}

/// The user's command for `shell` at `image`. `cmd.exe` takes its command
/// line as it is (`/s` strips the outer quotes), so it is passed raw.
#[cfg(windows)]
fn shell_command(kind: ShellKind, image: &Path, cmd: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = chimaera_core::proc::command(image);
    match kind {
        ShellKind::Posix => {
            command.arg("-c").arg(bash_line(cmd));
        }
        ShellKind::PowerShell => {
            let respect =
                std::env::var_os("CLAUDE_CODE_POWERSHELL_RESPECT_EXECUTION_POLICY").is_some();
            command.args(powershell_args(cmd, respect));
        }
        ShellKind::Cmd => {
            command.raw_arg(format!("/d /s /c \"{cmd}\""));
        }
    }
    command
}

/// `%ComSpec%`, else `cmd.exe` in the system folder.
#[cfg(windows)]
fn comspec() -> PathBuf {
    std::env::var_os("ComSpec")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| chimaera_core::win::system_dir().join("cmd.exe"))
}

/// The executable of this process's parent, while it runs: the shell an
/// agent ran this command through. `None` when it has exited or can't be
/// read, or when the parent id now names a process started after this one
/// (the id was reused). Read through the one handle that pins the parent.
#[cfg(windows)]
fn parent_shell_image() -> Option<PathBuf> {
    use std::os::windows::io::AsHandle;
    let (_, parent) = chimaera_core::win::open_parent()?;
    chimaera_core::win::image_path(parent.as_handle())
}

/// Write the input to the user's line: what was read, then the rest of
/// stdin, every trailing newline held back and one written at the end. A
/// command that stops reading ends the feed; the rest of stdin is still
/// read, for the agent's sake.
fn feed_line(mut to: impl Write, input: &Input, rest: &mut impl Read) {
    let mut trimmed = TrimNewlines {
        to: &mut to,
        held: 0,
    };
    let mut fed = trimmed.feed(&input.bytes);
    if !input.whole {
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match rest.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) if fed.is_ok() => fed = trimmed.feed(&chunk[..n]),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    }
    if fed.is_ok() {
        to.write_all(b"\n").ok();
    }
}

/// A writer that holds back a trailing run of newlines until more text
/// follows them.
struct TrimNewlines<'a, W: Write> {
    to: &'a mut W,
    held: usize,
}

impl<W: Write> TrimNewlines<'_, W> {
    fn feed(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        match chunk.iter().rposition(|&b| b != b'\n') {
            Some(last) => {
                self.to.write_all(&b"\n".repeat(self.held))?;
                self.to.write_all(&chunk[..=last])?;
                self.held = chunk.len() - last - 1;
            }
            None => self.held += chunk.len(),
        }
        Ok(())
    }
}

/// The code `sh` would report for the user's line: its own, or 128 + the
/// signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::super::{read_input, MAX_INPUT};
    use super::*;

    fn whole(bytes: &[u8]) -> Input {
        Input {
            bytes: bytes.to_vec(),
            whole: true,
        }
    }

    /// A shell command for the platform's own shell: `sh -c` on Unix,
    /// `cmd.exe /d /s /c` on Windows (the fallback when no shell ran us).
    fn platform_line(unix: &str, windows: &str) -> std::process::Command {
        if cfg!(windows) {
            user_line_command_for_test(windows)
        } else {
            user_line_command_for_test(unix)
        }
    }

    #[cfg(unix)]
    fn user_line_command_for_test(cmd: &str) -> std::process::Command {
        user_line_command(cmd, Path::new(""))
    }

    #[cfg(windows)]
    fn user_line_command_for_test(cmd: &str) -> std::process::Command {
        shell_command(ShellKind::Cmd, &comspec(), cmd)
    }

    /// The user's line gets the whole input, also past the cap (streamed),
    /// its trailing newlines cut to one, however they fall across reads.
    #[test]
    fn the_users_line_is_fed_the_whole_input_with_one_newline() {
        let mut fed = Vec::new();
        let whole = Input {
            bytes: b"{\"a\":1}\n\n\n".to_vec(),
            whole: true,
        };
        feed_line(&mut fed, &whole, &mut std::io::empty());
        assert_eq!(fed, b"{\"a\":1}\n");

        let mut big = vec![b'x'; MAX_INPUT + 50];
        big.extend_from_slice(b"\n\ny\n\n");
        let mut reader: &[u8] = &big;
        let first = read_input(&mut reader);
        let mut fed = Vec::new();
        feed_line(&mut fed, &first, &mut reader);
        let mut expected = vec![b'x'; MAX_INPUT + 50];
        expected.extend_from_slice(b"\n\ny\n");
        assert_eq!(fed.len(), expected.len());
        assert!(fed == expected);

        // Newlines that end one read and a text that starts the next.
        let mut out = Vec::new();
        let mut trimmed = TrimNewlines {
            to: &mut out,
            held: 0,
        };
        trimmed.feed(b"a\n").unwrap();
        trimmed.feed(b"\n").unwrap();
        trimmed.feed(b"b\n").unwrap();
        assert_eq!(out, b"a\n\nb");
    }

    /// The user's line gets the input and its output and exit code are the
    /// run's, through the platform's shell; a failing one keeps its code.
    #[test]
    fn the_users_line_output_and_code_pass_through() {
        let mut out = Vec::new();
        let code = run_user_line(
            platform_line(
                "read -r l; printf 'ok:%s' \"$l\"",
                "echo off& set /p L=& call echo ok:%L%",
            ),
            &whole(b"{\"a\":\"b c\"}\n"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 0);
        assert_eq!(
            String::from_utf8(out).unwrap().trim_end(),
            "ok:{\"a\":\"b c\"}"
        );

        let mut out = Vec::new();
        let code = run_user_line(
            platform_line("printf partial; exit 7", "echo partial& exit /b 7"),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 7);
        assert_eq!(String::from_utf8(out).unwrap().trim_end(), "partial");

        // A shell that can't start: sh's code for that, nothing printed.
        let mut out = Vec::new();
        let missing = chimaera_core::test_support::temp_path("chimaera-agent-hook-noshell")
            .join("no-such-shell");
        let code = run_user_line(
            chimaera_core::proc::command(missing),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 127);
        assert!(out.is_empty());
    }

    /// A line that runs past the limit is stopped, with what it printed so
    /// far kept, even when it left a grandchild holding its output (Windows:
    /// the job ends the whole tree) and never reads its input.
    #[test]
    fn a_slow_users_line_is_stopped_at_the_limit() {
        let mut out = Vec::new();
        let started = Instant::now();
        let code = run_user_line(
            platform_line(
                "printf partial; sleep 30; printf never",
                "echo partial& ping -n 30 127.0.0.1 >nul& echo never",
            ),
            // More than a pipe buffer, never read by the line.
            &whole(&vec![b'x'; 256 * 1024]),
            &mut std::io::empty(),
            &mut out,
            Duration::from_millis(1500),
        );
        let took = started.elapsed();
        assert_eq!(code, TIMED_OUT);
        assert_eq!(String::from_utf8(out).unwrap().trim_end(), "partial");
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    /// Unix: the user's line runs in the hook's own process group, as the
    /// agent would run it, so on the agent's terminal it is a foreground
    /// process: one that reads `/dev/tty` or runs `stty` doesn't stop on
    /// SIGTTIN or SIGTTOU.
    #[cfg(unix)]
    #[test]
    fn the_users_line_runs_in_the_hooks_process_group() {
        let line = if cfg!(target_os = "linux") {
            // `sh`'s command name has no space: the group is field 5.
            "cut -d' ' -f5 /proc/$$/stat"
        } else {
            "ps -o pgid= -p $$"
        };
        let mut out = Vec::new();
        let code = run_user_line(
            user_line_command(line, Path::new("")),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_secs(20),
        );
        assert_eq!(code, 0);
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            nix::unistd::getpgrp().to_string()
        );
    }

    /// Unix: past the limit the whole tree below the line's shell ends, a
    /// background grandchild too, without a process group of its own.
    #[cfg(unix)]
    #[test]
    fn a_stopped_line_takes_its_grandchildren_along() {
        let mut out = Vec::new();
        let code = run_user_line(
            user_line_command("sleep 60 & echo $!; sh -c 'sleep 60'", Path::new("")),
            &whole(b"{}"),
            &mut std::io::empty(),
            &mut out,
            Duration::from_millis(1500),
        );
        assert_eq!(code, TIMED_OUT);
        let pid: i32 = String::from_utf8(out).unwrap().trim().parse().unwrap();
        // Killed, then reaped by whoever adopted it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
            assert!(Instant::now() < deadline, "the grandchild {pid} still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shells_are_known_by_their_file_names() {
        for (image, kind) in [
            (
                r"C:\Program Files\Git\usr\bin\bash.exe",
                Some(ShellKind::Posix),
            ),
            (r"C:\Program Files\Git\bin\BASH.EXE", Some(ShellKind::Posix)),
            (r"C:\msys64\usr\bin\sh.exe", Some(ShellKind::Posix)),
            ("/bin/sh", Some(ShellKind::Posix)),
            (
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                Some(ShellKind::PowerShell),
            ),
            (
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                Some(ShellKind::PowerShell),
            ),
            (r"C:\Windows\System32\cmd.exe", Some(ShellKind::Cmd)),
            (r"C:\Users\u\.local\bin\claude.exe", None),
            (r"C:\tools\agy.exe", None),
        ] {
            let image = image.replace('\\', std::path::MAIN_SEPARATOR_STR);
            assert_eq!(ShellKind::of(Path::new(&image)), kind, "{image}");
        }
    }

    /// PowerShell gets Claude Code's own arguments for a status line.
    #[test]
    fn powershell_runs_the_line_as_claude_code_does() {
        assert_eq!(
            powershell_args("& \"C:\\x y\\line.ps1\" ${CLAUDE_PROJECT_DIR}", false),
            [
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                "& \"C:\\x y\\line.ps1\" ${env:CLAUDE_PROJECT_DIR}\n; \
                 if (-not $?) { if ($LASTEXITCODE -eq 2) { exit 2 } }",
            ]
        );
        assert_eq!(
            powershell_args("x", true)[..3],
            ["-NoProfile", "-NonInteractive", "-Command"]
        );
    }

    /// Git Bash gets a `.sh` first word through `bash`, as Claude Code
    /// hands it over on Windows; anything else as it is.
    #[test]
    fn a_shell_script_first_word_runs_through_bash() {
        for (cmd, line) in [
            ("~/.claude/line.sh", "bash ~/.claude/line.sh"),
            (
                "'C:/My Tools/line.sh' --x",
                "bash 'C:/My Tools/line.sh' --x",
            ),
            (r"C:/My\ Tools/line.sh", r"bash C:/My\ Tools/line.sh"),
            ("node line.js", "node line.js"),
            ("line.shx", "line.shx"),
            ("echo a.sh", "echo a.sh"),
        ] {
            assert_eq!(bash_line(cmd), line, "{cmd}");
        }
    }

    /// Windows: each shell an agent may run the line through takes it with
    /// its own syntax, quotes and all, and gets the agent's input.
    #[cfg(windows)]
    #[test]
    fn windows_shells_run_the_line_in_their_own_syntax() {
        let input = whole("{\"model\":{\"id\":\"opus\"},\"cwd\":\"C:\\\\a b\"}\n".as_bytes());
        let run = |kind, image: &Path, cmd: &str| {
            let mut out = Vec::new();
            let code = run_user_line(
                shell_command(kind, image, cmd),
                &input,
                &mut std::io::empty(),
                &mut out,
                Duration::from_secs(30),
            );
            (code, String::from_utf8_lossy(&out).trim_end().to_string())
        };
        let powershell = chimaera_core::win::windows_powershell();
        assert_eq!(
            run(
                ShellKind::PowerShell,
                &powershell,
                "$j = [Console]::In.ReadToEnd() | ConvertFrom-Json; \"ps: $($j.model.id) in $($j.cwd)\"",
            ),
            (0, "ps: opus in C:\\a b".to_string())
        );
        assert_eq!(
            run(
                ShellKind::Cmd,
                &comspec(),
                "echo \"quoted & kept\"& findstr opus >nul && echo found"
            ),
            (0, "\"quoted & kept\"\r\nfound".to_string())
        );
        // Git Bash, where installed (it is on CI's Windows runners).
        let bash = Path::new(r"C:\Program Files\Git\bin\bash.exe");
        if bash.exists() {
            assert_eq!(
                run(
                    ShellKind::Posix,
                    bash,
                    "printf 'sh:%s' \"$(cat | tr -d '\\r')\" | head -c 30"
                ),
                (0, "sh:{\"model\":{\"id\":\"opus\"},\"cwd".to_string())
            );
        }
    }

    /// The shell a settings entry names wins over the shell that ran the
    /// hook, which Claude Code picks by itself (Git Bash whenever it finds
    /// one); with none named, or one this host lacks, the parent stays.
    #[test]
    fn a_named_shell_wins_over_the_shell_that_ran_the_hook() {
        let bash = (ShellKind::Posix, PathBuf::from("parent-bash.exe"));
        let ps = (
            ShellKind::PowerShell,
            PathBuf::from("parent-powershell.exe"),
        );
        let find = |kind| {
            Some(PathBuf::from(match kind {
                ShellKind::Posix => "found-bash.exe",
                ShellKind::PowerShell => "found-pwsh.exe",
                ShellKind::Cmd => "found-cmd.exe",
            }))
        };
        let no_lookup = |_| -> Option<PathBuf> { panic!("the parent is the named kind") };
        let cmd = || PathBuf::from("cmd.exe");
        // PowerShell named, Git Bash ran the hook: PowerShell.
        assert_eq!(
            pick_shell(Some(ShellKind::PowerShell), Some(bash.clone()), find, cmd),
            (ShellKind::PowerShell, PathBuf::from("found-pwsh.exe"))
        );
        // bash named, PowerShell ran the hook: Git Bash.
        assert_eq!(
            pick_shell(Some(ShellKind::Posix), Some(ps.clone()), find, cmd),
            (ShellKind::Posix, PathBuf::from("found-bash.exe"))
        );
        // Named and the parent is that shell: the parent itself, no lookup.
        assert_eq!(
            pick_shell(Some(ShellKind::Posix), Some(bash.clone()), no_lookup, cmd),
            bash
        );
        assert_eq!(
            pick_shell(
                Some(ShellKind::PowerShell),
                Some(ps.clone()),
                no_lookup,
                cmd
            ),
            ps
        );
        // Named, and no shell ran the hook: the named one.
        assert_eq!(
            pick_shell(Some(ShellKind::PowerShell), None, find, cmd),
            (ShellKind::PowerShell, PathBuf::from("found-pwsh.exe"))
        );
        // None named: the parent, as before; no parent shell: cmd.exe.
        for parent in [bash.clone(), ps.clone()] {
            assert_eq!(
                pick_shell(None, Some(parent.clone()), no_lookup, cmd),
                parent
            );
        }
        assert_eq!(
            pick_shell(None, None, no_lookup, cmd),
            (ShellKind::Cmd, PathBuf::from("cmd.exe"))
        );
        // Named but not on this host (bash with no Git Bash): the parent.
        assert_eq!(
            pick_shell(Some(ShellKind::Posix), Some(ps.clone()), |_| None, cmd),
            ps
        );
        assert_eq!(
            pick_shell(Some(ShellKind::Posix), None, |_| None, cmd),
            (ShellKind::Cmd, PathBuf::from("cmd.exe"))
        );
    }

    #[test]
    fn settings_shells_are_claude_codes_two() {
        for (shell, kind) in [
            ("bash", Some(ShellKind::Posix)),
            ("powershell", Some(ShellKind::PowerShell)),
            (" PowerShell\n", Some(ShellKind::PowerShell)),
            ("pwsh", None),
            ("cmd", None),
            ("zsh", None),
            ("", None),
        ] {
            assert_eq!(ShellKind::named(shell), kind, "{shell:?}");
        }
    }

    /// Windows, real shells: the line runs in the shell the file beside the
    /// user's command names, whichever shell ran the hook; with no file, in
    /// the hook's parent.
    #[cfg(windows)]
    #[test]
    fn the_named_shell_runs_the_line_whoever_ran_the_hook() {
        let dir = chimaera_core::test_support::temp_path("chimaera-agent-hook-named-shell");
        std::fs::create_dir_all(&dir).unwrap();
        let passthrough = dir.join("s-test1-statusline.user");
        let shell_file = super::super::user_shell_path(&passthrough);
        let run = |parent: (ShellKind, PathBuf), cmd: &str| {
            let (kind, image) = pick_shell(
                read_named_shell(&passthrough),
                Some(parent),
                named_shell_image,
                comspec,
            );
            let mut out = Vec::new();
            let code = run_user_line(
                shell_command(kind, &image, cmd),
                &whole(b"{}\n"),
                &mut std::io::empty(),
                &mut out,
                Duration::from_secs(30),
            );
            (
                kind,
                code,
                String::from_utf8_lossy(&out).trim_end().to_string(),
            )
        };
        let git_bash = crate::git_bash::claude_finds();

        // PowerShell named, Git Bash ran the hook (the live case). Without
        // Git a stand-in parent, never started.
        std::fs::write(&shell_file, "powershell").unwrap();
        let bash_parent = git_bash
            .clone()
            .unwrap_or_else(|| PathBuf::from(r"C:\no-git\bin\bash.exe"));
        assert_eq!(
            run((ShellKind::Posix, bash_parent), "Write-Output ps-line"),
            (ShellKind::PowerShell, 0, "ps-line".to_string())
        );

        // bash named, PowerShell ran the hook: Git Bash, where there is one.
        std::fs::write(&shell_file, "bash").unwrap();
        let ps_parent = (
            ShellKind::PowerShell,
            chimaera_core::win::windows_powershell(),
        );
        if git_bash.is_some() {
            assert_eq!(
                run(
                    ps_parent,
                    "printf sh-line; [ -n \"$BASH_VERSION\" ] && printf :bash"
                ),
                (ShellKind::Posix, 0, "sh-line:bash".to_string())
            );
        }

        // No shell named: the hook's parent, as before.
        std::fs::remove_file(&shell_file).unwrap();
        assert_eq!(
            run((ShellKind::Cmd, comspec()), "echo cmd-line"),
            (ShellKind::Cmd, 0, "cmd-line".to_string())
        );
    }
}
