//! In-app SSH auth prompts. From a windowed app ssh has no tty to ask for a
//! password or a Duo passcode, so we point `SSH_ASKPASS` at ourselves: when
//! ssh (bringing up the ControlMaster — see `chimaera-remote`) needs input, it
//! runs this binary in `--askpass` mode with the prompt; that helper hands the
//! prompt to the running app over a unix socket, the app shows a modal, and
//! the typed answer flows back to ssh on stdout. Because every ssh call to a
//! host multiplexes one ControlMaster, the user is asked once per host, not
//! once per command. Windows' OpenSSH has no ControlMaster, so there a
//! password or 2FA host asks once per ssh call.
//!
//! Transport: a unix socket in a private dir (unix); a token-gated loopback
//! TCP listener (Windows), where ssh runs this executable itself as
//! `SSH_ASKPASS` — no shell shim exists there to add `--askpass`, so the
//! relay's env var plus a single argument marks the helper role
//! ([`is_helper_invocation`]).
//!
//! Keyboard-interactive prompts (Duo's "Passcode or option (1-3):") reach
//! askpass too, so the same modal — prompt text over a single input — covers
//! both password and 2FA. Host-key confirmation is not an askpass prompt and
//! is out of scope here (chimaera-remote's ssh options decide whether an
//! unknown host's key is recorded; a changed key always stops the connect).
//! Each child also frames its normalized host alias with the prompt, so the
//! native relay can target only that host's windows (plus local home).
//!
//! Cancel means cancel. OpenSSH reads an askpass that fails as an empty answer
//! and asks again (three times per method, then the next method), so a cancel
//! cannot be conveyed by what the helper prints or how it exits. Instead the
//! helper exits [`CANCELLED_EXIT`] and its shim ends the ssh that asked; the
//! "authentication cancelled" line it leaves on stderr tells the connect flow
//! not to carry on into a fresh ssh (see `ASKPASS_CANCELLED`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::Shutdown;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::UnixStream as StdUnixStream;
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;

/// Env var carrying the askpass socket path to the helper (and to ssh, which
/// passes its environment through to the askpass program it runs).
#[cfg(unix)]
const SOCK_ENV: &str = "CHIMAERA_ASKPASS_SOCK";

/// Env var carrying the loopback relay's `"<port> <token>"` to the helper
/// (Windows). It also marks a single-argument run of this executable as the
/// helper, so only ssh may see it: the app sets it on its ssh/scp children
/// alone (`chimaera_remote::set_ssh_child_env`), never in its own
/// environment, which every program it starts would inherit.
#[cfg(windows)]
const RELAY_ENV: &str = "CHIMAERA_ASKPASS_RELAY";

/// Every variable `install` puts in this process's environment for its OWN
/// ssh children (unix; on Windows they go on those children alone, and the
/// list covers an environment inherited from an older app). The local daemon
/// must not inherit them: its terminals and agents would then prompt through
/// the app's modal (hanging with no Home open, and letting any agent raise a
/// native prompt labelled with a real host) — see `daemon::spawn_detached`.
#[cfg(unix)]
pub(crate) const APP_ASKPASS_ENV: &[&str] = &[
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "CHIMAERA_ASKPASS_SOCK",
    chimaera_remote::ASKPASS_ALIAS_ENV,
];
#[cfg(windows)]
pub(crate) const APP_ASKPASS_ENV: &[&str] = &[
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    RELAY_ENV,
    chimaera_remote::ASKPASS_ALIAS_ENV,
];
pub(crate) const SCOPE_FRAME: &str = "chimaera-askpass-scope-v1";

/// The frame of a request that also names the process that asked (the ssh
/// that ran the helper): marker, alias, that pid, then the prompt. A helper
/// that does not know its asker sends [`SCOPE_FRAME`].
const ASKER_FRAME: &str = "chimaera-askpass-scope-v2";

/// Env var carrying the asking ssh's pid from the unix shim to the helper it
/// runs (the helper's own parent is the shim).
#[cfg(unix)]
const ASKER_ENV: &str = "CHIMAERA_ASKPASS_ASKER";

/// Exit status of `--askpass` for a prompt that got no answer (cancelled,
/// timed out, or its window gone). The shim ends the asking ssh on it.
pub(crate) const CANCELLED_EXIT: i32 = 75;

/// The tail of the unix askpass shim: run right after the helper with its
/// status in `$?`. A cancel ends the process that exec'd the shim — ssh,
/// whose `$PPID` this is — because the only other thing a cancelled ssh does
/// is ask again. (Windows has no shim: the helper ends its ssh itself.)
#[cfg(unix)]
fn cancel_epilogue() -> String {
    format!(
        "rc=$?\n\
         [ \"$rc\" -eq {CANCELLED_EXIT} ] && kill -TERM \"$PPID\"\n\
         exit \"$rc\"\n"
    )
}

/// What the relay answers a prompt that got no answer (cancelled, timed out,
/// its window gone). A secret always ends in a newline and this never does, so
/// the two cannot be confused — and an empty or cut-off reply, a relay that
/// refused or died, stays [`Reply::Unanswered`]: ssh's old "no answer" rather
/// than the user's cancel.
const CANCEL_REPLY: &str = "cancelled";

/// What the helper makes of the relay's reply.
#[derive(Debug, PartialEq)]
enum Reply {
    Secret(String),
    Cancelled,
    Unanswered,
}

/// What the relay writes back: the secret and ONE newline — an empty secret
/// (Enter on a prompt) is still an answer — or [`CANCEL_REPLY`].
fn encode_reply(answer: Option<&str>) -> Vec<u8> {
    match answer {
        Some(secret) => format!("{secret}\n"),
        None => CANCEL_REPLY.to_string(),
    }
    .into_bytes()
}

/// A reply cut short before its newline is never a secret: a half-read
/// password is never handed to ssh.
fn decode_reply(reply: &str) -> Reply {
    if let Some(secret) = reply.strip_suffix('\n') {
        Reply::Secret(secret.to_string())
    } else if reply == CANCEL_REPLY {
        Reply::Cancelled
    } else {
        Reply::Unanswered
    }
}

/// The helper's cancel: leave the note the connect flow reads on stderr
/// (ssh's stderr is captured) and exit with the status the shim acts on. On
/// Windows there is no shim, so the helper ends the asking ssh itself.
fn cancelled() -> ! {
    eprintln!("{}", chimaera_remote::ASKPASS_CANCELLED);
    #[cfg(windows)]
    end_asking_ssh();
    std::process::exit(CANCELLED_EXIT)
}

/// Whether this process is the askpass helper: `--askpass` (the unix shim's
/// form), or on Windows the relay variable plus exactly one argument — how
/// ssh runs `SSH_ASKPASS` (`<program> <prompt>`). Only the app's ssh/scp
/// children (and what they start) carry the variable: no program the app
/// opens, and no relaunch of it, inherits it.
pub fn is_helper_invocation() -> bool {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "--askpass") {
        return true;
    }
    #[cfg(windows)]
    if args.len() == 1 && std::env::var_os(RELAY_ENV).is_some() {
        return true;
    }
    false
}

/// The prompt ssh handed the helper: the argument after `--askpass`, else
/// the only argument (Windows, where ssh runs this executable directly).
fn helper_prompt(args: &[String]) -> String {
    match args.iter().position(|a| a == "--askpass") {
        Some(i) => args.get(i + 1).cloned().unwrap_or_default(),
        None => args.first().cloned().unwrap_or_default(),
    }
}

/// End the ssh that ran this helper: its parent, only while that is still
/// the process that started it (created no later than this one) and its
/// image is ssh, held open meanwhile so its pid can't be reused. Best
/// effort: if the parent is not ssh, the cancel degrades to ssh's own "no
/// answer" — it asks again.
#[cfg(windows)]
fn end_asking_ssh() {
    use std::os::windows::io::AsHandle;
    let Some((pid, parent)) = chimaera_core::win::open_parent() else {
        return;
    };
    let is_ssh = chimaera_core::win::image_path(parent.as_handle()).is_some_and(|image| {
        image
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("ssh.exe"))
    });
    if is_ssh {
        chimaera_core::proc::kill_pid(pid);
    }
}

/// Held by the tests that write a script and exec it. A fork in one test
/// thread while another still has its fresh script open for writing makes
/// that exec fail with ETXTBSY on Linux.
#[cfg(all(test, unix))]
pub(crate) static EXEC_LOCK: Mutex<()> = Mutex::new(());

/// How long a prompt waits for the UI before giving up. A dropped window or
/// an ignored modal must not pin an ssh process open forever — on timeout we
/// return no answer, which the helper turns into ending that ssh (a cancel).
const PROMPT_TIMEOUT: Duration = Duration::from_secs(180);

/// Prompts awaiting a UI answer, keyed by a per-request id. Managed as Tauri
/// state so the socket task and the `answer_askpass` command share it.
///
/// The prompt TEXT is kept alongside the answer channel because the
/// `ssh-askpass` emit is fire-and-forget: a window that mounts after the
/// emit (startup window restore kicks off remote connects before any webview
/// has loaded) would otherwise never learn a prompt exists, and ssh would
/// silently wait out the timeout — the "host stuck connecting with no
/// prompt" failure. Eligible windows fetch `pending_scoped()` on mount to
/// close that gap without exposing another host's challenge.
#[derive(Default)]
pub struct Askpass {
    pending: Mutex<HashMap<u64, PendingPrompt>>,
    seq: AtomicU64,
}

struct PendingPrompt {
    alias: Option<String>,
    prompt: String,
    tx: oneshot::Sender<Option<String>>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum AnswerResult {
    Answered(Option<String>),
    Missing,
    Forbidden,
}

/// `ssh-askpass` event payload: a prompt the UI must answer.
#[derive(Clone, Serialize)]
pub struct PromptEvent {
    id: u64,
    alias: Option<String>,
    prompt: String,
}

impl PromptEvent {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }
}

impl Askpass {
    fn register(
        &self,
        alias: Option<String>,
        prompt: String,
        tx: oneshot::Sender<Option<String>>,
    ) -> u64 {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        lock(&self.pending).insert(id, PendingPrompt { alias, prompt, tx });
        id
    }

    fn discard(&self, id: u64) {
        lock(&self.pending).remove(&id);
    }

    /// Drop every prompt for `alias` (its connect was cancelled: the ssh that
    /// asked is gone). Dropping the answer channel ends each prompt's wait at
    /// once, which discards it and tells its windows it is done.
    pub(crate) fn discard_alias(&self, alias: &str) -> usize {
        let mut pending = lock(&self.pending);
        let before = pending.len();
        pending.retain(|_, prompt| prompt.alias.as_deref() != Some(alias));
        before - pending.len()
    }

    /// Resolve a prompt only when the shell-owned caller scope is allowed to
    /// see its alias. Authorization and removal share one lock, so a caller
    /// cannot race a scope check against another answer.
    pub fn answer_scoped(
        &self,
        id: u64,
        secret: Option<String>,
        window_scope: &crate::shell::WindowScope,
    ) -> AnswerResult {
        let mut pending = lock(&self.pending);
        let Some(prompt) = pending.get(&id) else {
            return AnswerResult::Missing;
        };
        if !window_scope.allows_askpass(prompt.alias.as_deref()) {
            return AnswerResult::Forbidden;
        }
        let prompt = pending.remove(&id).expect("prompt checked above");
        let alias = prompt.alias.clone();
        let _ = prompt.tx.send(secret);
        AnswerResult::Answered(alias)
    }

    /// Prompts this shell-owned caller scope may observe, oldest first (ssh
    /// asks sequentially, so order is answer order).
    pub fn pending_scoped(&self, window_scope: &crate::shell::WindowScope) -> Vec<PromptEvent> {
        let mut prompts: Vec<PromptEvent> = lock(&self.pending)
            .iter()
            .filter(|(_, prompt)| window_scope.allows_askpass(prompt.alias.as_deref()))
            .map(|(id, p)| PromptEvent {
                id: *id,
                alias: p.alias.clone(),
                prompt: p.prompt.clone(),
            })
            .collect();
        prompts.sort_by_key(|p| p.id);
        prompts
    }
}

/// Deliver an askpass event only to shell-registered windows allowed to
/// observe this host. Tauri event subscriptions are directly available to
/// daemon pages, and even `emit_to` reaches every page's catch-all listener,
/// so only per-window delivery (`shell::deliver_to`) is an auth boundary.
fn emit_scoped<T: Serialize>(app: &AppHandle, event: &str, payload: T, alias: Option<&str>) {
    let Some(shell) = app.try_state::<crate::shell::Shell>() else {
        return;
    };
    for label in shell.askpass_targets(alias) {
        if let Err(error) = crate::shell::deliver_to(app, &label, event, &payload) {
            tracing::warn!("askpass: could not deliver {event} to {label}: {error}");
        }
    }
}

pub(crate) fn emit_done(app: &AppHandle, id: u64, alias: Option<&str>) {
    emit_scoped(app, "ssh-askpass-done", id, alias);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The leaf name of the askpass relay socket.
#[cfg(unix)]
const SOCK_LEAF: &str = "askpass.sock";

/// The askpass socket DIRECTORY for a given runtime dir: the runtime dir
/// itself normally, or a short `/tmp/chimaera-<home-hash>/run` when the full
/// socket path would overshoot the ~104-byte unix-socket (`sun_path`) limit —
/// a `CHIMAERA_HOME` deep in a worktree pushes `<home>/run/askpass.sock` past
/// it and the bind fails, so ssh auth dies with no prompt. The twin of
/// `control_dir` in chimaera-remote (same cap, same fallback shape, still
/// distinct per home so a dev app's relay never collides with the real
/// app's); keep the two in step. Pure so the length invariant is testable.
#[cfg(unix)]
fn socket_dir(runtime_dir: &Path) -> PathBuf {
    /// Headroom under the ~104-byte `sun_path` cap.
    const SUN_PATH_SAFE: usize = 100;

    if runtime_dir.as_os_str().len() + 1 + SOCK_LEAF.len() <= SUN_PATH_SAFE {
        return runtime_dir.to_path_buf();
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    runtime_dir.hash(&mut h);
    // Keep the `/run` tail so the socket shape (`…/run/askpass.sock`) is
    // stable per home.
    PathBuf::from(format!("/tmp/chimaera-{:08x}", h.finish() as u32)).join("run")
}

#[cfg(unix)]
fn socket_path() -> Result<PathBuf> {
    let runtime = chimaera_core::runtime_dir();
    let dir = socket_dir(&runtime);
    if dir == runtime {
        // The runtime dir itself: best-effort like the core dir resolvers,
        // the bind reports the real failure.
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        if let Err(e) = builder.create(&dir) {
            tracing::warn!("failed to create askpass socket dir {}: {e}", dir.display());
        }
    } else {
        ensure_private_fallback(&dir)?;
    }
    Ok(dir.join(SOCK_LEAF))
}

/// The `/tmp` fallback's name is predictable, so another local user could
/// pre-create it (or its parent) and later swap our socket for a relay that
/// reads every typed secret. Both levels must be real directories this user
/// owns with no group/other access; otherwise askpass stays off.
#[cfg(unix)]
fn ensure_private_fallback(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent() {
        chimaera_core::ensure_private_dir(parent)
            .with_context(|| format!("askpass socket dir {}", parent.display()))?;
    }
    chimaera_core::ensure_private_dir(dir)
        .with_context(|| format!("askpass socket dir {}", dir.display()))
}

/// `SSH_ASKPASS` / `SSH_ASKPASS_REQUIRE` as they were before `install`, for
/// the local daemon's environment. Never the app's own shim (an app started
/// from a terminal whose daemon inherited it from an older app).
static USER_ASKPASS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();

/// `shim` is what the app sets `SSH_ASKPASS` to: the unix shim script, or
/// on Windows this executable itself.
fn remember_user_askpass(shim: &std::path::Path) {
    let current: Vec<(String, String)> = ["SSH_ASKPASS", "SSH_ASKPASS_REQUIRE"]
        .iter()
        .filter_map(|key| Some((key.to_string(), std::env::var(key).ok()?)))
        .collect();
    let _ = USER_ASKPASS.set(user_askpass(current, shim));
}

/// The user's askpass settings among `current`: none at all when
/// `SSH_ASKPASS` is unset or names the app's shim.
fn user_askpass(current: Vec<(String, String)>, shim: &std::path::Path) -> Vec<(String, String)> {
    let theirs = current
        .iter()
        .any(|(k, v)| k == "SSH_ASKPASS" && !v.is_empty() && std::path::Path::new(v) != shim);
    if theirs {
        current
    } else {
        Vec::new()
    }
}

/// What `remember_user_askpass` kept (empty before `install` or when none).
pub(crate) fn user_askpass_env() -> &'static [(String, String)] {
    USER_ASKPASS.get().map_or(&[], Vec::as_slice)
}

#[cfg(unix)]
fn shim_path() -> PathBuf {
    chimaera_core::runtime_dir().join("askpass.sh")
}

/// ssh runs `$SSH_ASKPASS "<prompt>"` with exactly one arg, so a tiny shim
/// re-invokes us in --askpass mode (`$@` forwards that single prompt arg) and
/// then acts on the helper's status (see [`cancel_epilogue`]). No `exec`: the
/// shim has to outlive the helper to end ssh after it. The helper is told who
/// asked ([`ASKER_ENV`]: the shim's parent, ssh), so the relay can withdraw
/// the prompt when that ssh is gone.
#[cfg(unix)]
fn shim_script(exe: &Path) -> String {
    format!(
        "#!/bin/sh\n{ASKER_ENV}=\"$PPID\" {exe:?} --askpass \"$@\"\n{}",
        cancel_epilogue()
    )
}

/// Wire ssh/scp spawned from this process (and their ControlMaster children)
/// to prompt through the app: write the askpass shim, export the ssh env, and
/// start the socket listener. Called once at startup, before any connect.
#[cfg(unix)]
pub fn install(app: &AppHandle) -> Result<()> {
    let sock = socket_path()?;
    // A stale socket from a previous run would refuse the bind.
    std::fs::remove_file(&sock).ok();

    let exe = std::env::current_exe().context("resolve current executable")?;
    let shim = shim_path();
    std::fs::write(&shim, shim_script(&exe))
        .with_context(|| format!("write {}", shim.display()))?;
    let mut perms = std::fs::metadata(&shim)?.permissions();
    perms.set_mode(0o700);
    std::fs::set_permissions(&shim, perms)?;

    // The user's own askpass, if any, before ours replaces it: the daemon's
    // sessions get it back (`daemon::spawn_detached`).
    remember_user_askpass(&shim);
    // ssh children inherit these. REQUIRE=force makes ssh use askpass even
    // when a tty exists — the default only kicks in with no tty, and a GUI
    // app's environment is murky enough that we don't want to depend on it.
    std::env::set_var("SSH_ASKPASS", &shim);
    std::env::set_var("SSH_ASKPASS_REQUIRE", "force");
    std::env::set_var(SOCK_ENV, &sock);

    let std_listener = std::os::unix::net::UnixListener::bind(&sock)
        .with_context(|| format!("bind {}", sock.display()))?;
    std_listener.set_nonblocking(true)?;

    let app = app.clone();
    // `UnixListener::from_std` registers with the Tokio reactor, so it must
    // run inside the runtime — spawn first, convert there. `install` itself is
    // called from Tauri's synchronous setup, which has no reactor.
    tauri::async_runtime::spawn(async move {
        let listener = match UnixListener::from_std(std_listener) {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("askpass listener unavailable: {e}");
                return;
            }
        };
        let reading = Readers::default();
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let Some(permit) = reading.admit() else {
                        continue;
                    };
                    let app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        serve_one(app, stream, permit).await;
                    });
                }
                Err(e) => {
                    tracing::warn!("askpass listener stopped: {e}");
                    break;
                }
            }
        }
    });
    tracing::info!("askpass ready on {}", sock.display());
    Ok(())
}

/// A version marker and per-child host context precede the arbitrary ssh
/// prompt. The marker matters during rolling updates: an older helper can send
/// a multi-line Duo prompt, and treating its first line as an alias would show
/// it in no remote window. Unknown/old framing remains deliberately unscoped.
fn split_prompt_request(input: String) -> (Option<String>, String) {
    let Some(scoped) = input
        .strip_prefix(SCOPE_FRAME)
        .and_then(|rest| rest.strip_prefix('\n'))
    else {
        return (None, input);
    };
    let Some((alias, prompt)) = scoped.split_once('\n') else {
        return (None, input);
    };
    (
        (!alias.is_empty()).then(|| alias.to_string()),
        prompt.to_string(),
    )
}

/// One prompt request, as the relay reads it.
#[derive(Debug, PartialEq)]
struct PromptRequest {
    alias: Option<String>,
    /// The process that asked, when the helper named it ([`ASKER_FRAME`]).
    asker: Option<u32>,
    prompt: String,
}

/// Read a request in either frame. One in [`ASKER_FRAME`] that is cut short
/// stays unscoped like any unknown framing.
fn parse_request(input: String) -> PromptRequest {
    let framed = input
        .strip_prefix(ASKER_FRAME)
        .and_then(|rest| rest.strip_prefix('\n'))
        .and_then(|rest| {
            let mut lines = rest.splitn(3, '\n');
            Some((lines.next()?, lines.next()?, lines.next()?))
        });
    if let Some((alias, asker, prompt)) = framed {
        return PromptRequest {
            alias: (!alias.is_empty()).then(|| alias.to_string()),
            asker: asker.parse().ok().filter(|&pid| pid != 0),
            prompt: prompt.to_string(),
        };
    }
    let (alias, prompt) = split_prompt_request(input);
    PromptRequest {
        alias,
        asker: None,
        prompt,
    }
}

/// Windows: a token-gated loopback TCP listener, and this executable as
/// `SSH_ASKPASS` (Win32-OpenSSH runs it with the prompt as its one argument).
/// The token exists because loopback TCP lacks the unix socket's private-dir
/// confidentiality: without it any local process could present a fake prompt
/// and be handed a typed password. It reaches the helper through the
/// environment the app gives its ssh children, never argv.
#[cfg(windows)]
pub fn install(app: &AppHandle) -> Result<()> {
    let token = chimaera_core::generate_token();
    let std_listener =
        std::net::TcpListener::bind(("127.0.0.1", 0)).context("bind askpass relay")?;
    std_listener.set_nonblocking(true)?;
    let port = std_listener.local_addr()?.port();

    let exe = std::env::current_exe().context("resolve current executable")?;
    // The user's own askpass, if any, before ours replaces it: the daemon's
    // sessions get it back (`daemon::spawn_detached`).
    remember_user_askpass(&exe);
    // An older app that relaunched this one after an update (its installer
    // inherited that app's environment) may have left its relay here.
    forget_inherited_relay(&exe);
    // On the ssh/scp children only, never this process's environment: every
    // program the app starts would inherit it, and a one-argument run of
    // this exe with the relay variable set is the helper role. REQUIRE=force:
    // ssh would otherwise try the console first, and the app's ssh children
    // have none.
    let relay = format!("{port} {token}");
    let vars = [
        ("SSH_ASKPASS", exe.as_os_str()),
        ("SSH_ASKPASS_REQUIRE", "force".as_ref()),
        (RELAY_ENV, relay.as_ref()),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value.to_os_string()))
    .collect();
    if !chimaera_remote::set_ssh_child_env(vars) {
        anyhow::bail!("the askpass relay was already installed");
    }

    let app = app.clone();
    // Same reactor rule as the unix listener: convert inside the runtime.
    tauri::async_runtime::spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(std_listener) {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("askpass relay unavailable: {e}");
                return;
            }
        };
        let reading = Readers::default();
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let Some(permit) = reading.admit() else {
                        continue;
                    };
                    let app = app.clone();
                    let token = token.clone();
                    tauri::async_runtime::spawn(async move {
                        serve_one_tcp(app, stream, token, permit).await;
                    });
                }
                Err(e) => {
                    tracing::warn!("askpass relay stopped: {e}");
                    break;
                }
            }
        }
    });
    tracing::info!("askpass relay on 127.0.0.1:{port}");
    Ok(())
}

/// Drop the askpass settings an older app put in its own environment (before
/// they moved to its ssh children) and so handed to the installer and to this
/// relaunched app: its relay variable, and `SSH_ASKPASS` when it names this
/// executable. A user's own `SSH_ASKPASS` stays.
#[cfg(windows)]
fn forget_inherited_relay(exe: &std::path::Path) {
    std::env::remove_var(RELAY_ENV);
    if std::env::var_os("SSH_ASKPASS").is_some_and(|v| std::path::Path::new(&v) == exe) {
        std::env::remove_var("SSH_ASKPASS");
        std::env::remove_var("SSH_ASKPASS_REQUIRE");
    }
}

/// One relay request: first line is the auth token, the rest (to the
/// client's half-close) is the scoped prompt; reply as [`encode_reply`].
/// Unlike the unix socket, any local process can connect to this port, so
/// the token guards secrecy and the request bounds guard availability.
#[cfg(windows)]
async fn serve_one_tcp(
    app: AppHandle,
    mut stream: tokio::net::TcpStream,
    token: String,
    reading: tokio::sync::OwnedSemaphorePermit,
) {
    let request = authenticated_request(&mut stream, &token).await;
    // Proven or refused: it no longer counts against the cap.
    drop(reading);
    let Some(request) = request else {
        return;
    };
    let answer = resolve_prompt(&app, parse_request(request)).await;
    if let Some(reply) = answer.reply() {
        let _ = stream.write_all(&reply).await;
    }
    let _ = stream.shutdown().await;
}

/// The request a Windows relay connection sent, once its first line proved
/// it holds the token: compared in constant time, so how long a wrong guess
/// takes says nothing of how much of it was right.
#[cfg(windows)]
async fn authenticated_request<R: tokio::io::AsyncRead + Unpin>(
    stream: &mut R,
    token: &str,
) -> Option<String> {
    let input = read_request(stream, MAX_PROMPT_REQUEST, PROMPT_READ_TIMEOUT).await?;
    let Some((client_token, request)) = input.split_once('\n') else {
        tracing::warn!("askpass: malformed relay request");
        return None;
    };
    if !chimaera_core::tokens_equal(client_token.trim().as_bytes(), token.as_bytes()) {
        tracing::warn!("askpass: relay request with a bad token refused");
        return None;
    }
    Some(request.to_string())
}

/// The connections still sending their request, at most
/// [`chimaera_remote::terminal_bridge::MAX_PENDING`] at once, as the terminal
/// bridge holds its unproven ones. Any local process can connect to the
/// Windows relay (any of the user's own to the unix socket), and each may
/// take [`PROMPT_READ_TIMEOUT`] to send nothing: past the cap a new
/// connection is closed at once instead of piling up tasks. A request that
/// was read leaves the count while its prompt waits for the user.
struct Readers(std::sync::Arc<tokio::sync::Semaphore>);

impl Default for Readers {
    fn default() -> Self {
        Self(std::sync::Arc::new(tokio::sync::Semaphore::new(
            chimaera_remote::terminal_bridge::MAX_PENDING,
        )))
    }
}

impl Readers {
    fn admit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let permit = self.0.clone().try_acquire_owned().ok();
        if permit.is_none() {
            tracing::warn!("askpass: too many connections sending at once; closing one");
        }
        permit
    }
}

/// A generous ceiling for any real ssh prompt request, and how long a client
/// may take to send it. Any same-user process can connect to the socket;
/// without bounds one could stream without end into a String or pin a task.
/// (The Windows token line fits well inside the same ceiling.)
const MAX_PROMPT_REQUEST: u64 = 64 * 1024;
const PROMPT_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Read one whole request (to the client's half-close), or `None` when it is
/// larger than `max` bytes, not UTF-8, or not finished within `timeout`.
async fn read_request<R: tokio::io::AsyncRead + Unpin>(
    stream: &mut R,
    max: u64,
    timeout: Duration,
) -> Option<String> {
    let mut request = String::new();
    // One byte past the cap tells "exactly max" from "too long".
    let read =
        tokio::time::timeout(timeout, stream.take(max + 1).read_to_string(&mut request)).await;
    match read {
        Ok(Ok(_)) if request.len() as u64 <= max => Some(request),
        Ok(Ok(_)) => {
            tracing::warn!("askpass: prompt request over {max} bytes refused");
            None
        }
        Ok(Err(e)) => {
            tracing::warn!("askpass: could not read prompt: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("askpass: prompt request timed out");
            None
        }
    }
}

/// Serve one askpass request: read the prompt (the helper half-closes its
/// write side to mark the end), ask the UI, write the answer back.
#[cfg(unix)]
async fn serve_one(
    app: AppHandle,
    mut stream: UnixStream,
    reading: tokio::sync::OwnedSemaphorePermit,
) {
    let request = read_request(&mut stream, MAX_PROMPT_REQUEST, PROMPT_READ_TIMEOUT).await;
    drop(reading);
    let Some(request) = request else {
        return;
    };
    let answer = resolve_prompt(&app, parse_request(request)).await;
    if let Some(reply) = answer.reply() {
        let _ = stream.write_all(&reply).await;
    }
    let _ = stream.shutdown().await;
}

/// Register the prompt, ask the UI, wait for how it ends — the transport-
/// agnostic middle both the unix socket and the Windows TCP relay feed.
async fn resolve_prompt(app: &AppHandle, request: PromptRequest) -> Answer {
    let PromptRequest {
        alias,
        asker,
        prompt,
    } = request;
    let state = app.state::<Askpass>();
    let (tx, rx) = oneshot::channel();
    let prompt = prompt.trim_end().to_string();
    let id = state.register(alias.clone(), prompt.clone(), tx);
    let event = PromptEvent { id, alias, prompt };
    // Emit only to matching windows that are ALREADY listening. Windows that
    // mount later find this prompt through the equally scoped list command;
    // zero targets at emit time is fine during startup restore.
    emit_scoped(app, "ssh-askpass", event.clone(), event.alias.as_deref());
    let answer = wait_for_answer(rx, asker, PROMPT_TIMEOUT, ASKER_POLL).await;
    // Cancelled, timed out, the app dropped the sender, or the asker is
    // gone: no answer. Windows still showing the prompt must drop it —
    // there is no one left to receive an answer.
    if !matches!(answer, Answer::Secret(_)) {
        state.discard(id);
        emit_done(app, id, event.alias.as_deref());
    }
    answer
}

/// How a prompt ended.
#[derive(Debug, PartialEq)]
enum Answer {
    Secret(String),
    /// Cancelled or timed out: the helper ends the waiting ssh rather than
    /// leave it hanging (or asking again).
    Unanswered,
    /// The process that asked has exited (the server closed the sign-in, the
    /// connect was dropped): nobody is left to answer, or to end.
    AskerGone,
}

impl Answer {
    /// What goes back to the helper. Nothing for a gone asker: the helper
    /// reads that as [`Reply::Unanswered`] and ends no one, where a cancel
    /// would have it signal a pid that is no longer its ssh.
    fn reply(&self) -> Option<Vec<u8>> {
        match self {
            Answer::Secret(secret) => Some(encode_reply(Some(secret.as_str()))),
            Answer::Unanswered => Some(encode_reply(None)),
            Answer::AskerGone => None,
        }
    }
}

/// How often a waiting prompt looks whether its asker still runs.
const ASKER_POLL: Duration = Duration::from_secs(1);

/// Wait for the UI's answer, for at most `timeout`, or until the asker is
/// gone. An answer that is already there wins over a gone asker.
async fn wait_for_answer(
    rx: oneshot::Receiver<Option<String>>,
    asker: Option<u32>,
    timeout: Duration,
    poll: Duration,
) -> Answer {
    tokio::select! {
        biased;
        answer = tokio::time::timeout(timeout, rx) => match answer {
            Ok(Ok(Some(secret))) => Answer::Secret(secret),
            _ => Answer::Unanswered,
        },
        () = asker_gone(asker, poll) => Answer::AskerGone,
    }
}

/// Resolves once `asker` has exited; never for an unknown asker, or one that
/// was not seen running at the start (a pid this process cannot look at reads
/// as not running, and must not withdraw a live prompt: the timeout still
/// bounds it). A recycled pid reads as running, which leaves the timeout too.
async fn asker_gone(asker: Option<u32>, poll: Duration) {
    let Some(pid) = asker.filter(|&pid| chimaera_core::proc::pid_alive(pid)) else {
        return std::future::pending().await;
    };
    while asker_running(pid) {
        tokio::time::sleep(poll).await;
    }
}

/// Whether the asker still runs. An ssh that has exited stays a zombie until
/// `chimaera-remote` reaps it, and it reaps only after reading the ssh's
/// output to its end, which this prompt's helper still holds open: `kill(pid,
/// 0)` answers true for it. Linux shows the zombie in `/proc`; elsewhere
/// (macOS) an unreaped ssh reads as running and the timeout ends the prompt.
fn asker_running(pid: u32) -> bool {
    // A block: an attribute may not sit on an `if` expression.
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        if stat.is_ok_and(|s| stat_is_zombie(&s)) {
            return false;
        }
    }
    chimaera_core::proc::pid_alive(pid)
}

/// Whether a `/proc/<pid>/stat` line is a zombie's. The state is the first
/// field after the command name, which is in parentheses and may itself hold
/// spaces and `)`, so read after the last `)`.
#[cfg(any(test, target_os = "linux"))]
fn stat_is_zombie(stat: &str) -> bool {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        == Some("Z")
}

/// `chimaera-app --askpass <prompt>`: the helper ssh execs. Relays the prompt
/// to the running app and prints the answer for ssh to read. A prompt that
/// gets no answer — cancelled or timed out — exits [`CANCELLED_EXIT`] for the
/// shim to end ssh; a missing socket or app yields an empty answer (ssh then
/// fails cleanly, never hangs).
#[cfg(unix)]
pub fn run_helper() {
    let prompt = helper_prompt(&std::env::args().skip(1).collect::<Vec<_>>());
    let Some(sock) = std::env::var_os(SOCK_ENV) else {
        return;
    };
    let alias = std::env::var(chimaera_remote::ASKPASS_ALIAS_ENV)
        .ok()
        .filter(|alias| !alias.is_empty());
    // The shim's parent: the ssh that ran it.
    let asker = std::env::var(ASKER_ENV)
        .ok()
        .and_then(|pid| pid.parse().ok());
    match ask(&sock, alias.as_deref(), asker, &prompt, HELPER_REPLY_WAIT) {
        Ok(Reply::Secret(secret)) => print!("{secret}"),
        Ok(Reply::Cancelled) => cancelled(),
        Ok(Reply::Unanswered) | Err(_) => {}
    }
    std::io::stdout().flush().ok();
}

/// Windows: the same helper over the loopback relay named by [`RELAY_ENV`].
/// Any failure prints nothing: ssh gets an empty answer and fails cleanly,
/// never hangs. A prompt that got no answer ends the asking ssh
/// ([`cancelled`]).
#[cfg(windows)]
pub fn run_helper() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let prompt = helper_prompt(&args);
    let Some(relay) = std::env::var(RELAY_ENV).ok() else {
        return;
    };
    let Some((port, token)) = relay
        .split_once(' ')
        .and_then(|(port, token)| Some((port.parse::<u16>().ok()?, token)))
    else {
        return;
    };
    let alias = std::env::var(chimaera_remote::ASKPASS_ALIAS_ENV)
        .ok()
        .filter(|alias| !alias.is_empty());
    // This helper's parent: the ssh that ran it.
    let asker = chimaera_core::win::open_parent().map(|(pid, _)| pid);
    match ask_tcp(
        port,
        token,
        alias.as_deref(),
        asker,
        &prompt,
        HELPER_REPLY_WAIT,
    ) {
        Ok(Reply::Secret(secret)) => print!("{secret}"),
        Ok(Reply::Cancelled) => cancelled(),
        Ok(Reply::Unanswered) | Err(_) => {}
    }
    std::io::stdout().flush().ok();
}

/// One loopback relay round trip: the token line, then the same framing as
/// the unix socket's, and the relay's reply back within `wait`.
#[cfg(windows)]
fn ask_tcp(
    port: u16,
    token: &str,
    alias: Option<&str>,
    asker: Option<u32>,
    prompt: &str,
    wait: Duration,
) -> Result<Reply> {
    use std::io::ErrorKind;

    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).context("connect askpass relay")?;
    stream.write_all(token.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.write_all(&scoped_request(alias, asker, prompt))?;
    stream.shutdown(Shutdown::Write)?;
    let deadline = std::time::Instant::now() + wait;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            // See HELPER_REPLY_WAIT: past it, the prompt got no answer.
            return Ok(Reply::Cancelled);
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            // The socket's receive timeout ran out (WSAETIMEDOUT), or an
            // interrupted read: the loop's deadline decides.
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e).context("read askpass reply"),
        }
    }
    let reply = String::from_utf8(bytes).context("askpass reply is not UTF-8")?;
    Ok(decode_reply(&reply))
}

/// The scope frame, the alias, the asker when known, and the prompt, one per
/// line (the prompt may span several).
fn scoped_request(alias: Option<&str>, asker: Option<u32>, prompt: &str) -> Vec<u8> {
    let alias = alias.unwrap_or_default();
    match asker {
        Some(pid) => format!("{ASKER_FRAME}\n{alias}\n{pid}\n{prompt}"),
        None => format!("{SCOPE_FRAME}\n{alias}\n{prompt}"),
    }
    .into_bytes()
}

/// How long the helper waits for the relay's reply. The relay gives up on the
/// user after [`PROMPT_TIMEOUT`] (after up to [`PROMPT_READ_TIMEOUT`] reading
/// the request), so no reply by then means the app is wedged: the prompt is
/// treated as one that got no answer, which ends ssh like the relay's own
/// timeout does, rather than ssh waiting forever or asking the wedged app
/// again. About 3 min 20 s: longer than anyone takes to type a password or
/// approve a Duo push, since the relay's own [`PROMPT_TIMEOUT`] is what
/// bounds the person; this only catches an app that stopped answering. The
/// unix socket helper and the Windows loopback helper wait the same.
const HELPER_REPLY_WAIT: Duration = PROMPT_TIMEOUT
    .saturating_add(PROMPT_READ_TIMEOUT)
    .saturating_add(Duration::from_secs(10));

/// How often a blocking read in [`read_to_eof`] wakes to look again.
#[cfg(unix)]
const EOF_POLL: Duration = Duration::from_millis(200);

/// Read a unix socket to the peer's end, or fail once `within` has passed.
///
/// A thread blocked in `read(2)` on a socket macOS has just accepted can miss
/// the wakeup for the peer's half-close: the end is recorded (the next read
/// returns 0 at once), but the sleeping read never returns. A test's relay
/// thread hung on this for 2 h 45 min in CI (2026-11-28); under load on a Mac
/// it is about 1 round in 30 000. kqueue, which tokio's relay uses, still
/// reports it. So the read wakes every [`EOF_POLL`] to look again, and gives up
/// at the deadline.
#[cfg(unix)]
fn read_to_eof(stream: &mut StdUnixStream, within: Duration) -> std::io::Result<String> {
    use std::io::ErrorKind;

    let deadline = std::time::Instant::now() + within;
    let mut bytes = Vec::new();
    match stream.set_read_timeout(Some(EOF_POLL)) {
        Ok(()) => {}
        // macOS refuses every socket option (EINVAL) once the socket can
        // neither send nor receive: our half-close, then the peer's close.
        // A read can no longer block then, so take what is left.
        Err(e) if e.kind() == ErrorKind::InvalidInput => {
            stream.read_to_end(&mut bytes)?;
            return String::from_utf8(bytes)
                .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e));
        }
        Err(e) => return Err(e),
    }
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            // SO_RCVTIMEO ran out (EAGAIN, i.e. WouldBlock) or a signal: look
            // again.
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        if std::time::Instant::now() >= deadline {
            return Err(std::io::Error::new(
                ErrorKind::TimedOut,
                format!("the peer did not finish within {within:?}"),
            ));
        }
    }
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))
}

/// One relay round trip: the prompt out, the relay's reply back within `wait`.
#[cfg(unix)]
fn ask(
    sock: &std::ffi::OsStr,
    alias: Option<&str>,
    asker: Option<u32>,
    prompt: &str,
    wait: Duration,
) -> Result<Reply> {
    let mut stream = StdUnixStream::connect(sock).context("connect askpass socket")?;
    stream.write_all(&scoped_request(alias, asker, prompt))?;
    // Half-close so the server's read-to-EOF returns the whole prompt.
    stream.shutdown(Shutdown::Write)?;
    match read_to_eof(&mut stream, wait) {
        Ok(reply) => Ok(decode_reply(&reply)),
        // See HELPER_REPLY_WAIT: past it, the prompt got no answer.
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => Ok(Reply::Cancelled),
        Err(e) => Err(e).context("read askpass reply"),
    }
}

#[cfg(test)]
mod portable_tests {
    use super::*;

    #[test]
    fn the_prompt_is_the_argument_after_the_flag_or_the_only_one() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(
            helper_prompt(&args(&["--askpass", "Password:"])),
            "Password:"
        );
        assert_eq!(helper_prompt(&args(&["Password: "])), "Password: ");
        assert_eq!(helper_prompt(&args(&["--askpass"])), "");
        assert_eq!(helper_prompt(&[]), "");
    }

    #[test]
    fn a_scoped_request_round_trips_through_the_relays_parser() {
        let sent = |alias, asker, prompt| {
            parse_request(String::from_utf8(scoped_request(alias, asker, prompt)).unwrap())
        };
        let request = sent(Some("cluster"), None, "Passcode:\nDuo");
        assert_eq!(request.alias.as_deref(), Some("cluster"));
        assert_eq!(request.asker, None);
        assert_eq!(request.prompt, "Passcode:\nDuo");
        assert_eq!(sent(None, None, "Password:").alias, None);

        // With the asker named, and a prompt that itself spans lines.
        assert_eq!(
            sent(Some("cluster"), Some(4242), "Passcode:\nDuo"),
            PromptRequest {
                alias: Some("cluster".into()),
                asker: Some(4242),
                prompt: "Passcode:\nDuo".into(),
            }
        );
        assert_eq!(sent(None, Some(7), "Password:").alias, None);
    }

    /// An asker that is no number, or zero, is no asker; a frame cut short
    /// is shown unscoped, as unknown framing always was.
    #[test]
    fn a_malformed_asker_frame_names_no_asker() {
        let parse = |text: &str| parse_request(text.to_string());
        for asker in ["", "0", "ssh", "-4", "99999999999"] {
            let request = parse(&format!("{ASKER_FRAME}\ncluster\n{asker}\nPassword:"));
            assert_eq!(request.alias.as_deref(), Some("cluster"), "{asker:?}");
            assert_eq!(request.asker, None, "{asker:?}");
            assert_eq!(request.prompt, "Password:");
        }
        let cut = format!("{ASKER_FRAME}\ncluster\n4242");
        assert_eq!(
            parse(&cut),
            PromptRequest {
                alias: None,
                asker: None,
                prompt: cut.clone(),
            }
        );
    }

    /// A process that runs until it is killed, for the asker tests.
    fn long_lived_process() -> std::process::Child {
        let mut cmd = if cfg!(windows) {
            let mut cmd = chimaera_core::proc::command("ping");
            cmd.args(["-n", "120", "127.0.0.1"]);
            cmd
        } else {
            let mut cmd = chimaera_core::proc::command("sleep");
            cmd.arg("120");
            cmd
        };
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start a long-lived process")
    }

    /// The state field follows the last `)`: a command name can hold spaces,
    /// parentheses and a `Z` of its own.
    #[test]
    fn a_zombie_is_read_from_the_state_after_the_command_name() {
        assert!(stat_is_zombie("4242 (ssh) Z 1 4242 4242 0 -1"));
        assert!(!stat_is_zombie("4242 (ssh) S 1 4242 4242 0 -1"));
        assert!(stat_is_zombie("7 (a) Z (b)) Z 1 7"));
        assert!(!stat_is_zombie("7 (x) Z) R 1 7"));
        assert!(!stat_is_zombie("7 (ssh"));
        assert!(!stat_is_zombie(""));
    }

    /// An ssh that exited but is not reaped yet (its output still open in
    /// the helper) is gone to the prompt.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exited_unreaped_asker_is_not_running() {
        let mut asker = long_lived_process();
        let pid = asker.id();
        asker.kill().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while asker_running(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(chimaera_core::proc::pid_alive(pid), "not reaped yet");
        assert!(!asker_running(pid));
        asker.wait().unwrap();
    }

    /// THE bug: the server closed an unanswered sign-in, ssh exited, and the
    /// prompt stayed on screen until its 3 minute timeout. A prompt now ends
    /// when the process that asked is gone.
    #[tokio::test]
    async fn a_prompt_ends_when_its_asker_exits() {
        let mut asker = long_lived_process();
        let (_tx, rx) = oneshot::channel();
        let waiting = tokio::spawn(wait_for_answer(
            rx,
            Some(asker.id()),
            Duration::from_secs(60),
            Duration::from_millis(50),
        ));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waiting.is_finished(), "the asker still runs");

        asker.kill().unwrap();
        asker.wait().unwrap();
        let answer = tokio::time::timeout(Duration::from_secs(20), waiting)
            .await
            .expect("the prompt ends soon after its asker")
            .unwrap();
        assert_eq!(answer, Answer::AskerGone);
        // Nothing goes back: the helper must not end a pid that is no
        // longer its ssh.
        assert_eq!(answer.reply(), None);
    }

    /// An answer, a cancel and the timeout are what they were, asker or not.
    #[tokio::test]
    async fn an_answer_or_a_cancel_wins_while_the_asker_runs() {
        let mut asker = long_lived_process();
        let poll = Duration::from_millis(50);
        let long = Duration::from_secs(60);

        let (tx, rx) = oneshot::channel();
        tx.send(Some("hunter2".to_string())).unwrap();
        let answer = wait_for_answer(rx, Some(asker.id()), long, poll).await;
        assert_eq!(answer, Answer::Secret("hunter2".into()));
        assert_eq!(answer.reply(), Some(encode_reply(Some("hunter2"))));

        let (tx, rx) = oneshot::channel();
        tx.send(None).unwrap();
        let answer = wait_for_answer(rx, Some(asker.id()), long, poll).await;
        assert_eq!(answer, Answer::Unanswered);
        assert_eq!(answer.reply(), Some(encode_reply(None)));

        // The sender dropped (a cancelled connect withdrew the prompt).
        let (tx, rx) = oneshot::channel::<Option<String>>();
        drop(tx);
        assert_eq!(
            wait_for_answer(rx, Some(asker.id()), long, poll).await,
            Answer::Unanswered
        );

        let (_tx, rx) = oneshot::channel();
        assert_eq!(
            wait_for_answer(rx, Some(asker.id()), Duration::from_millis(200), poll).await,
            Answer::Unanswered,
            "the timeout"
        );
        asker.kill().unwrap();
        asker.wait().unwrap();
    }

    /// No asker named, or one that was never seen running, leaves the
    /// prompt to its timeout: it is never withdrawn on a guess.
    #[tokio::test]
    async fn an_unknown_asker_never_withdraws_a_prompt() {
        let mut gone = long_lived_process();
        let pid = gone.id();
        gone.kill().unwrap();
        gone.wait().unwrap();

        for asker in [None, Some(pid)] {
            let (tx, rx) = oneshot::channel();
            let waiting = tokio::spawn(wait_for_answer(
                rx,
                asker,
                Duration::from_secs(60),
                Duration::from_millis(20),
            ));
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!waiting.is_finished(), "{asker:?}");
            tx.send(Some("late".to_string())).unwrap();
            assert_eq!(waiting.await.unwrap(), Answer::Secret("late".into()));
        }
    }

    /// The Windows helper's framing against a stand-in relay: token line
    /// first, then the scoped prompt; the reply decodes as on unix.
    #[cfg(windows)]
    #[test]
    fn the_tcp_helper_sends_the_token_then_the_scoped_prompt() {
        for (reply, want) in [
            (
                encode_reply(Some("hunter2")),
                Reply::Secret("hunter2".into()),
            ),
            (encode_reply(None), Reply::Cancelled),
            (Vec::new(), Reply::Unanswered),
        ] {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut request = String::new();
                s.read_to_string(&mut request).unwrap();
                s.write_all(&reply).unwrap();
                request
            });
            let got = ask_tcp(
                port,
                "tok",
                Some("cluster"),
                Some(4242),
                "Password:",
                Duration::from_secs(30),
            )
            .unwrap();
            assert_eq!(
                server.join().unwrap(),
                "tok\nchimaera-askpass-scope-v2\ncluster\n4242\nPassword:"
            );
            assert_eq!(got, want);
        }
    }

    /// A relay that took the request and never answers (a wedged app) is a
    /// prompt that got no answer once the wait is over, so ssh is ended
    /// rather than left waiting.
    #[cfg(windows)]
    #[test]
    fn the_tcp_helper_gives_up_on_a_relay_that_never_replies() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (done, held) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut request = String::new();
            s.read_to_string(&mut request).unwrap();
            // Holds the connection open, unanswered, until the helper is done.
            let _ = held.recv();
        });
        let started = std::time::Instant::now();
        let got = ask_tcp(
            port,
            "tok",
            None,
            None,
            "Password:",
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(got, Reply::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(10));
        done.send(()).unwrap();
        server.join().unwrap();
    }

    /// Connections still sending are capped; one that has been read (or
    /// refused) frees its place.
    #[test]
    fn connections_still_sending_are_capped() {
        let reading = Readers::default();
        let held: Vec<_> = (0..chimaera_remote::terminal_bridge::MAX_PENDING)
            .map(|_| reading.admit().expect("under the cap"))
            .collect();
        assert!(reading.admit().is_none(), "past the cap");
        drop(held);
        assert!(reading.admit().is_some());
    }

    /// The Windows relay hands on a request only after its token line.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_relay_request_needs_the_whole_token() {
        let token = "a".repeat(64);
        let send = |text: String| async move {
            let (mut client, mut server) = tokio::io::duplex(1024);
            client.write_all(text.as_bytes()).await.unwrap();
            client.shutdown().await.unwrap();
            authenticated_request(&mut server, &"a".repeat(64)).await
        };
        assert_eq!(
            send(format!("{token}\nscoped prompt")).await.as_deref(),
            Some("scoped prompt")
        );
        // A trailing CR or space is the helper's line ending, not the token.
        assert!(send(format!("{token} \r\nx")).await.is_some());
        for wrong in [
            format!("{}b\nx", "a".repeat(63)),
            format!("{}\nx", "a".repeat(63)),
            format!("{token}a\nx"),
            "\nx".to_string(),
            token.clone(),
        ] {
            assert_eq!(send(wrong.clone()).await, None, "{wrong:?}");
        }
    }

    /// The cancel path's parent lookup finds a real, different process and
    /// reads its image.
    #[cfg(windows)]
    #[test]
    fn the_parent_process_is_found_and_its_image_read() {
        use std::os::windows::io::AsHandle;
        let (pid, parent) = chimaera_core::win::open_parent().expect("a parent");
        assert_ne!(pid, std::process::id());
        let image = chimaera_core::win::image_path(parent.as_handle()).expect("its image");
        assert!(image.file_name().is_some(), "{}", image.display());
    }
}

// unix-only: the relay here is a Unix domain socket (its `sun_path` cap,
// its private `/tmp` fallback, the exec shim); the TCP relay Windows uses
// is tested in the module above, on every platform.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// The askpass socket must always bind: a short runtime dir is used
    /// as-is, while a deep isolated `CHIMAERA_HOME` (whose `<home>/run`
    /// overshoots the ~104-byte `sun_path` cap) falls back to a short `/tmp`
    /// dir keyed by the home — still ending in `/run`, still distinct per
    /// home so a dev app's relay never answers the real app's ssh. Mirrors
    /// `control_dir_stays_under_sun_path_for_a_deep_home` in chimaera-remote.
    #[test]
    fn socket_dir_stays_under_sun_path_for_a_deep_home() {
        // Normal home: unchanged — the runtime dir itself.
        let normal = socket_dir(Path::new("/Users/x/.chimaera-dev-app/worktree/run"));
        assert_eq!(normal, Path::new("/Users/x/.chimaera-dev-app/worktree/run"));

        // Deep isolated home (CHIMAERA_HOME inside a worktree) overshoots →
        // /tmp fallback that keeps the full socket path legal.
        let deep = socket_dir(Path::new(
            "/Users/martinkjellberg/dev/chimaera/.claude/worktrees/magical-colden-00b63c/.chimaera-dev/run",
        ));
        assert!(deep.starts_with("/tmp/"), "{}", deep.display());
        assert!(deep.ends_with("run"), "{}", deep.display());
        assert!(
            deep.as_os_str().len() + 1 + SOCK_LEAF.len() <= 104,
            "{}",
            deep.display()
        );
        // A different deep home resolves to a different socket dir.
        let other = socket_dir(Path::new(
            "/Users/martinkjellberg/dev/chimaera/.claude/worktrees/some-other-worktree-abcdef/.chimaera-dev/run",
        ));
        assert_ne!(other, deep);
    }

    /// How long either end of a test round trip waits before the test fails.
    const ROUND_TRIP_WAIT: Duration = Duration::from_secs(10);

    /// Serve the bytes `reply` on a fresh socket and return what the helper's
    /// `ask` made of them, plus the prompt the server saw.
    fn ask_against(tag: &str, reply: Vec<u8>) -> (Reply, String) {
        // A private dir, not `runtime_dir()`: another test points CHIMAERA_HOME
        // at a temp dir and removes it again while the suite runs in parallel.
        let dir = chimaera_core::test_support::temp_path(format!(
            "askpass-ask-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s");
        std::fs::remove_file(&sock).ok();
        let listener = UnixListener::bind(&sock).unwrap();

        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // Ends on the client's half-close. A plain `read_to_string` here
            // hung CI: see `read_to_eof`.
            let prompt = read_to_eof(&mut s, ROUND_TRIP_WAIT).unwrap();
            s.write_all(&reply).unwrap();
            prompt
        });

        let got = ask(
            sock.as_os_str(),
            Some("cluster"),
            None,
            "user@host's password:",
            ROUND_TRIP_WAIT,
        )
        .unwrap();
        let prompt = server.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (got, prompt)
    }

    /// A peer that never finishes fails the read at its deadline instead of
    /// pinning the reader (the helper, and ssh behind it).
    #[test]
    fn a_read_to_the_end_gives_up_at_its_deadline() {
        let (mut near, mut far) = StdUnixStream::pair().unwrap();
        far.write_all(b"partial").unwrap();
        let started = std::time::Instant::now();
        let err = read_to_eof(&mut near, Duration::from_millis(300)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(300), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
    }

    /// A relay that takes the prompt and never replies (a wedged app) ends
    /// the prompt as unanswered at the helper's deadline, which ends ssh.
    #[test]
    fn a_relay_that_never_replies_is_a_cancel_at_the_deadline() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "askpass-silent-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s");
        std::fs::remove_file(&sock).ok();
        let listener = UnixListener::bind(&sock).unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            read_to_eof(&mut s, ROUND_TRIP_WAIT).unwrap();
            // Hold the stream open, unanswered, until the helper gave up.
            held.recv_timeout(ROUND_TRIP_WAIT).ok();
        });

        let started = std::time::Instant::now();
        let got = ask(
            sock.as_os_str(),
            None,
            None,
            "Password:",
            Duration::from_millis(300),
        )
        .unwrap();
        assert_eq!(got, Reply::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
        release.send(()).unwrap();
        server.join().unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The relay can reply and close before the helper starts reading; macOS
    /// then refuses the read timeout, and the reply must still be read.
    #[test]
    fn a_reply_already_closed_before_the_read_is_still_read() {
        let (mut near, mut far) = StdUnixStream::pair().unwrap();
        near.shutdown(Shutdown::Write).unwrap();
        far.write_all(b"cancelled").unwrap();
        drop(far);
        assert_eq!(
            read_to_eof(&mut near, ROUND_TRIP_WAIT).unwrap(),
            "cancelled"
        );
    }

    /// The helper and server must agree on framing: the client half-closes to
    /// mark the prompt's end, the server replies with the secret + one newline
    /// which the client strips.
    #[test]
    fn helper_round_trips_prompt_and_secret() {
        let (got, prompt) = ask_against("secret", encode_reply(Some("hunter2")));
        assert_eq!(
            prompt,
            "chimaera-askpass-scope-v1\ncluster\nuser@host's password:"
        );
        assert_eq!(got, Reply::Secret("hunter2".into()));
    }

    /// Only an explicit cancel ends the ssh that asked. Enter on a prompt is
    /// an empty SECRET and stays an answer; a relay that refused or died
    /// replies nothing (or is cut off), which is no cancel and no password.
    #[test]
    fn only_an_explicit_reply_cancels() {
        assert_eq!(
            ask_against("cancel", encode_reply(None)).0,
            Reply::Cancelled
        );
        assert_eq!(
            ask_against("enter", encode_reply(Some(""))).0,
            Reply::Secret(String::new())
        );
        assert_eq!(ask_against("refused", Vec::new()).0, Reply::Unanswered);
        assert_eq!(decode_reply("hunt"), Reply::Unanswered);
        assert_eq!(decode_reply("cancel"), Reply::Unanswered);
    }

    /// Run a shim built around a fake helper that exits `helper_status`
    /// (printing `printed`), as a child of an `sh` that would go on to print
    /// "survived" — the stand-in for ssh. Returns that outer sh's stdout and
    /// how it ended.
    fn run_shim(
        tag: &str,
        helper_status: i32,
        printed: &str,
    ) -> (String, std::process::ExitStatus) {
        let _exec = lock(&EXEC_LOCK);
        let dir = chimaera_core::test_support::temp_path(format!(
            "askpass-shim-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("helper");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\nprintf '{printed}'\nexit {helper_status}\n"),
        )
        .unwrap();
        let shim = dir.join("askpass.sh");
        std::fs::write(&shim, shim_script(&fake)).unwrap();
        for f in [&fake, &shim] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("'{}' 'a prompt'; echo survived", shim.display()))
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).ok();
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            out.status,
        )
    }

    /// THE bug: OpenSSH takes a failed askpass for an empty answer and asks
    /// again, so the shim ends the process that ran it when the helper reports
    /// a cancel — and only then.
    #[test]
    fn the_shim_ends_the_asking_process_on_a_cancel_only() {
        use std::os::unix::process::ExitStatusExt;

        let (out, status) = run_shim("cancel", CANCELLED_EXIT, "");
        assert_eq!(status.signal(), Some(15), "asker is sent SIGTERM");
        assert!(!out.contains("survived"), "{out}");

        // An answer passes through untouched, and the asker lives on.
        let (out, status) = run_shim("answer", 0, "hunter2");
        assert_eq!(out, "hunter2survived\n");
        assert!(status.success());

        // Any other helper failure keeps its old meaning: no answer, ssh
        // decides.
        let (out, status) = run_shim("failed", 1, "");
        assert_eq!(out, "survived\n");
        assert!(status.success());
    }

    /// The helper is told who asked: the process that ran the shim (ssh),
    /// whose exit withdraws the prompt.
    #[test]
    fn the_shim_names_the_process_that_ran_it_as_the_asker() {
        let _exec = lock(&EXEC_LOCK);
        let dir = chimaera_core::test_support::temp_path(format!(
            "askpass-shim-asker-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let seen = dir.join("asker");
        let fake = dir.join("helper");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s' \"${ASKER_ENV}\" > '{}'\n",
                seen.display()
            ),
        )
        .unwrap();
        let shim = dir.join("askpass.sh");
        std::fs::write(&shim, shim_script(&fake)).unwrap();
        for f in [&fake, &shim] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o700)).unwrap();
        }

        // The stand-in for ssh: an sh that runs the shim as its child (the
        // command after it keeps the sh from exec'ing it in place).
        let ran = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("'{}' 'a prompt'; true", shim.display()))
            .spawn()
            .unwrap();
        let ssh = ran.id();
        let out = ran.wait_with_output().unwrap();
        assert!(out.status.success());
        let named = std::fs::read_to_string(&seen).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(named, ssh.to_string());
    }

    #[test]
    fn prompt_scope_round_trips_and_old_helpers_stay_unscoped() {
        let (alias, prompt) = split_prompt_request(
            "chimaera-askpass-scope-v1\ncluster\nPasscode or option (1-3):\nDuo".into(),
        );
        assert_eq!(alias.as_deref(), Some("cluster"));
        assert_eq!(prompt, "Passcode or option (1-3):\nDuo");

        let (alias, prompt) = split_prompt_request("Passcode or option (1-3):\nDuo prompt".into());
        assert_eq!(alias, None);
        assert_eq!(prompt, "Passcode or option (1-3):\nDuo prompt");
    }

    #[test]
    fn pending_and_answer_enforce_the_shell_window_scope() {
        let askpass = Askpass::default();
        let (tx, rx) = oneshot::channel();
        let id = askpass.register(Some("remote-2".into()), "Password:".into(), tx);
        let remote_1 = crate::shell::WindowScope::new(
            Some("remote-1".into()),
            Some("workspace".into()),
            "remote-1-window".into(),
        );

        assert!(askpass.pending_scoped(&remote_1).is_empty());
        assert_eq!(
            askpass.answer_scoped(id, Some("wrong-window".into()), &remote_1),
            AnswerResult::Forbidden
        );
        let local_workspace = crate::shell::WindowScope::new(
            None,
            Some("local-workspace".into()),
            "local-window".into(),
        );
        assert!(askpass.pending_scoped(&local_workspace).is_empty());

        // Home-granted fallback is shell-owned: later workspace navigation
        // cannot hide an in-flight startup/first-connect prompt.
        let mut fallback = crate::shell::WindowScope::new(None, None, "fallback-window".into());
        fallback.ws = Some("opened-after-connect-started".into());
        assert_eq!(askpass.pending_scoped(&fallback).len(), 1);
        assert_eq!(
            askpass.answer_scoped(id, Some("secret".into()), &fallback),
            AnswerResult::Answered(Some("remote-2".into()))
        );
        assert_eq!(rx.blocking_recv().unwrap(), Some("secret".into()));
    }

    #[test]
    fn compute_prompts_require_an_explicit_login_host_scope() {
        let askpass = Askpass::default();
        let (tx, rx) = oneshot::channel();
        let id = askpass.register(Some("cluster".into()), "Password:".into(), tx);

        // This is a valid ordinary ssh alias, not proof that the window is a
        // compute view reached through `cluster`.
        let colliding_remote = crate::shell::WindowScope::new(
            Some("cluster#job123".into()),
            Some("workspace".into()),
            "ordinary-remote".into(),
        );
        assert!(askpass.pending_scoped(&colliding_remote).is_empty());
        assert_eq!(
            askpass.answer_scoped(id, Some("wrong-window".into()), &colliding_remote),
            AnswerResult::Forbidden
        );

        let compute = crate::shell::WindowScope::new_compute(
            "cluster#job123".into(),
            "cluster".into(),
            Some("workspace".into()),
            "compute-window".into(),
        );
        assert_eq!(askpass.pending_scoped(&compute).len(), 1);
        assert_eq!(
            askpass.answer_scoped(id, Some("secret".into()), &compute),
            AnswerResult::Answered(Some("cluster".into()))
        );
        assert_eq!(rx.blocking_recv().unwrap(), Some("secret".into()));
    }

    /// A cancelled connect drops exactly its own host's prompts, and each
    /// dropped prompt's waiter sees the sender go (so `resolve_prompt` ends
    /// it and dismisses it in its windows) instead of waiting out 180 s.
    #[test]
    fn discarding_an_alias_drops_only_that_hosts_prompts() {
        let askpass = Askpass::default();
        let (tx_a, rx_a) = oneshot::channel();
        let (tx_a2, rx_a2) = oneshot::channel();
        let (tx_b, mut rx_b) = oneshot::channel();
        let (tx_none, mut rx_none) = oneshot::channel();
        askpass.register(Some("host-a".into()), "Password:".into(), tx_a);
        askpass.register(Some("host-a".into()), "Passcode:".into(), tx_a2);
        askpass.register(Some("host-b".into()), "Password:".into(), tx_b);
        askpass.register(None, "Password:".into(), tx_none);

        assert_eq!(askpass.discard_alias("host-a"), 2);
        assert!(rx_a.blocking_recv().is_err(), "the waiter is released");
        assert!(rx_a2.blocking_recv().is_err());
        assert!(rx_b
            .try_recv()
            .is_err_and(|e| e == oneshot::error::TryRecvError::Empty));
        assert!(rx_none
            .try_recv()
            .is_err_and(|e| e == oneshot::error::TryRecvError::Empty));
        let home = crate::shell::WindowScope::new(None, None, "home".into());
        assert_eq!(askpass.pending_scoped(&home).len(), 2);
        assert_eq!(askpass.discard_alias("host-a"), 0);
    }

    /// Any same-user process can connect to the relay socket: a request past
    /// the cap or one that never finishes is dropped, never read without end.
    #[tokio::test]
    async fn a_prompt_request_is_bounded_in_size_and_time() {
        use tokio::io::AsyncWriteExt;

        let (mut client, mut server) = tokio::io::duplex(1024);
        let writer = tokio::spawn(async move {
            client.write_all(&[b'x'; 200]).await.unwrap();
            client.shutdown().await.unwrap();
        });
        assert_eq!(
            read_request(&mut server, 200, Duration::from_secs(5)).await,
            Some("x".repeat(200)),
            "exactly the cap is a request"
        );
        writer.await.unwrap();

        let (mut client, mut server) = tokio::io::duplex(1024);
        let writer = tokio::spawn(async move {
            // Past the cap; the reader stops after cap + 1 bytes.
            let _ = client.write_all(&[b'x'; 900]).await;
        });
        assert_eq!(
            read_request(&mut server, 200, Duration::from_secs(5)).await,
            None
        );
        writer.abort();

        // Opened and never finished: the deadline ends the read.
        let (_client, mut server) = tokio::io::duplex(1024);
        assert_eq!(
            read_request(&mut server, 200, Duration::from_millis(50)).await,
            None
        );
    }

    /// The daemon gets back the user's own askpass, never the app's shim.
    #[test]
    fn only_the_users_own_askpass_is_remembered_for_the_daemon() {
        let shim = Path::new("/home/u/.chimaera/run/askpass.sh");
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let theirs = pairs(&[
            ("SSH_ASKPASS", "/usr/libexec/ssh-askpass"),
            ("SSH_ASKPASS_REQUIRE", "prefer"),
        ]);
        assert_eq!(user_askpass(theirs.clone(), shim), theirs);
        let ours = pairs(&[
            ("SSH_ASKPASS", "/home/u/.chimaera/run/askpass.sh"),
            ("SSH_ASKPASS_REQUIRE", "force"),
        ]);
        assert!(user_askpass(ours, shim).is_empty());
        assert!(user_askpass(pairs(&[("SSH_ASKPASS_REQUIRE", "force")]), shim).is_empty());
        assert!(user_askpass(Vec::new(), shim).is_empty());
    }

    /// The `/tmp` fallback is refused when another user could have planted
    /// it: a world-accessible dir at either level, or a symlink.
    #[test]
    fn the_tmp_fallback_dir_must_be_private_at_both_levels() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-askpass-private-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&root).ok();
        std::fs::create_dir_all(&root).unwrap();

        let fresh = root.join("fresh").join("run");
        ensure_private_fallback(&fresh).unwrap();
        for dir in [fresh.parent().unwrap(), fresh.as_path()] {
            let mode = std::fs::metadata(dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
        }

        let planted_parent = root.join("planted");
        std::fs::create_dir(&planted_parent).unwrap();
        std::fs::set_permissions(&planted_parent, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(ensure_private_fallback(&planted_parent.join("run")).is_err());
        assert!(
            !planted_parent.join("run").exists(),
            "nothing created inside it"
        );

        let planted_leaf = root.join("leaf");
        std::fs::create_dir(&planted_leaf).unwrap();
        std::fs::create_dir(planted_leaf.join("run")).unwrap();
        std::fs::set_permissions(
            planted_leaf.join("run"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::set_permissions(&planted_leaf, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(ensure_private_fallback(&planted_leaf.join("run")).is_err());

        let linked = root.join("linked");
        std::os::unix::fs::symlink(&fresh, &linked).unwrap();
        assert!(ensure_private_fallback(&linked.join("run")).is_err());

        std::fs::set_permissions(&planted_parent, std::fs::Permissions::from_mode(0o700)).ok();
        std::fs::remove_dir_all(&root).ok();
    }
}
