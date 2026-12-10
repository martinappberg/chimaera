//! A job's program asking the user (a `[[programs]]` entry's `asks`, a job
//! spec's `ask`). A job has no terminal, so `ssh` can't ask for a password,
//! a second-factor code or a host key there; OpenSSH asks through
//! `SSH_ASKPASS` instead. For such a job the host sets, on that child only:
//!
//! - `SSH_ASKPASS`: a link named `chimaera-plugin-askpass` to the running
//!   `chimaera` binary, in a folder of this daemon's own in its runtime dir
//!   (`askpass-<pid>`: two daemons of different versions never repoint each
//!   other's), which `main` runs in this module's helper mode (`helper`) by
//!   that name. A link, not a script: the binary's own folder is executable
//!   where a runtime dir on a `noexec` tmpfs is not. A binary replaced on
//!   disk since the daemon started (a self-update) is refused clearly.
//!   Windows: a symlink needs a privilege there, so it is a hard link (else
//!   a copy) named `chimaera-plugin-askpass.exe`, of this build's own pinned
//!   copy when there is one (`agent_hook::hook_exe`): a hard link is the
//!   file, so a later update can't change what it runs. The name is matched
//!   in any case, `.exe` or not. The folder gets the owner-only DACL
//!   (`agents::owner_only`) before anything is placed in it, since whoever
//!   may write there picks the program that reads the user's answer.
//!   Nothing scrubs the Windows runtime dir, so the daemon removes its own
//!   folder when it stops (on every platform) and, at start, the folders of
//!   daemons whose pid no longer runs (`sweep_stale_at_start`). Windows
//!   OpenSSH (8.4 and later honour `SSH_ASKPASS_REQUIRE`) runs the helper
//!   directly with the prompt as its one argument, as the app's own askpass
//!   relies on too.
//! - `SSH_ASKPASS_REQUIRE=force` (OpenSSH 8.4+), and, when the login
//!   environment has no `DISPLAY`, the placeholder `DISPLAY_PLACEHOLDER`:
//!   OpenSSH before 8.4 asks only with a `DISPLAY` set, and a host under the
//!   `.invalid` name (RFC 6761) never resolves, so it can't be anyone's
//!   real X server, for this job or what it keeps.
//! - `CHIMAERA_ASKPASS_URL` and `CHIMAERA_ASKPASS_KEY`: where the helper
//!   reaches THIS daemon over loopback (`POST /api/v1/plugin-askpass/{job}`)
//!   and the job's own random key. Never the app's relay: the daemon may run
//!   inside a cluster job, far from any window. A plugin can't set a
//!   `CHIMAERA_*` variable, and the captured login environment drops them.
//!
//! The helper's request holds one pending question on the job (at most
//! one: a second asked while one waits gets 409, and that helper ends its
//! program as for a cancel), its text bounded and stripped of control and
//! direction characters. Windows of the workspace hear it in the `job`
//! frame's `question` (never an answer), the plugin's `signin` node draws
//! it under the program's name, and the user's answer comes back on
//! `POST /workspaces/{id}/plugins/{pid}/jobs/{job}/question`, the bearer-
//! authenticated route scoped to that workspace, plugin and job, checked
//! against the question's id. The host hands the answer from that route to
//! the helper's open request and so to the program: the host never logs
//! it, never writes it into the job's output, never gives it to the plugin
//! (its `job_status` says only `asking`) and never puts it on a WebSocket
//! frame.
//!
//! What this does NOT promise: that the plugin can't see the answer. The
//! plugin chooses the program's arguments, and ssh's own options run
//! commands (`ProxyCommand`, `LocalCommand`, `KnownHostsCommand`) that
//! inherit the job's environment, the helper's URL and key included; such
//! a command can read what ssh is told or ask questions of its own. So a
//! program that asks is only ever the user's own copy on the PATH (never
//! one of the plugin's tools: `jobs::start` refuses that), the node always
//! names the program, and the card says a plugin that runs ssh can run any
//! command.
//!
//! The question lasts as long as the job: its wall time, a cancel, a switch
//! off end the job, which drops the question and answers the helper
//! "cancelled". The daemon stopping answers it "cancelled" at once (graceful
//! shutdown drains in-flight requests, and one held for a job's whole wall
//! time would hold the ledger's last flush). A cancel (the user's, or any
//! question that gets no answer) makes the helper end the program that
//! asked (`SIGTERM` to its parent, only while that is still the process
//! that started it; Windows ends the parent at once, only while its pid
//! still names a process created no later than the helper and at the time
//! recorded when the helper started, so a recycled pid is never hit):
//! OpenSSH reads a failed askpass as an empty password and asks again, so
//! a cancel can't be said any other way.
//!
//! OpenSSH's `SSH_ASKPASS_PROMPT`: `confirm` is a yes/no question answered
//! by the helper's exit status, `none` a notice (touch your key) that needs
//! no answer; a prompt that asks "(yes/no…)" itself (an unknown host key) is
//! a yes/no question answered with the word. Anything else is a secret,
//! drawn masked.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::AppState;

/// The helper's name: `main` runs the helper when invoked by it.
pub const HELPER_NAME: &str = "chimaera-plugin-askpass";
/// The helper's file in its folder: Windows runs a file by its `.exe`.
#[cfg(unix)]
const HELPER_FILE: &str = HELPER_NAME;
#[cfg(windows)]
const HELPER_FILE: &str = "chimaera-plugin-askpass.exe";
/// A daemon's helper folder in the runtime dir: this, then its pid.
const DIR_PREFIX: &str = "askpass-";
pub(crate) const URL_ENV: &str = "CHIMAERA_ASKPASS_URL";
pub(crate) const KEY_ENV: &str = "CHIMAERA_ASKPASS_KEY";
/// `DISPLAY` for a job whose environment has none: set so OpenSSH before
/// 8.4 uses `SSH_ASKPASS`, under a name that never resolves.
pub(crate) const DISPLAY_PLACEHOLDER: &str = "chimaera-askpass.invalid:0";
/// A question's text, in characters (a host-key question is ~400).
const TEXT_MAX: usize = 2000;
/// An answer, in bytes.
const ANSWER_MAX: usize = 4096;
/// A request body, either side.
const BODY_MAX: usize = 16 << 10;
/// What the helper exits with when the question got no answer.
const CANCELLED_EXIT: i32 = 75;

/// What kind of answer a question wants.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    /// A password, a code: a masked field.
    Secret,
    /// Yes or no (a host key, `confirm`): two buttons, the text unmasked.
    Confirm,
    /// Nothing to answer (`none`: touch your security key): an OK.
    Notice,
}

impl Kind {
    fn of(prompt: &str, hint: &str) -> Kind {
        match hint {
            "confirm" => Kind::Confirm,
            "none" => Kind::Notice,
            _ if prompt.contains("(yes/no") => Kind::Confirm,
            _ => Kind::Secret,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Kind::Secret => "secret",
            Kind::Confirm => "confirm",
            Kind::Notice => "notice",
        }
    }
}

enum Reply {
    Answer(String),
    Yes(bool),
    Cancel,
}

struct Pending {
    id: String,
    kind: Kind,
    text: String,
    tx: oneshot::Sender<Reply>,
}

/// One job's asking: its key and its question, if one is pending.
pub(crate) struct Asker {
    key: String,
    pending: Mutex<Option<Pending>>,
}

impl Asker {
    pub(crate) fn new() -> Asker {
        Asker {
            key: chimaera_core::generate_token(),
            pending: Mutex::new(None),
        }
    }

    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn asking(&self) -> bool {
        crate::lock(&self.pending).is_some()
    }

    /// The pending question as windows see it (never an answer), or null.
    pub(crate) fn question_json(&self, program: &str) -> Value {
        match &*crate::lock(&self.pending) {
            Some(p) => json!({
                "id": p.id,
                "kind": p.kind.as_str(),
                "text": p.text,
                "program": program,
            }),
            None => Value::Null,
        }
    }

    /// Tests only: a pending question whose answer goes nowhere.
    #[cfg(test)]
    pub(crate) fn ask_for_tests(&self, prompt: &str, hint: &str, program: &str) {
        let (tx, _rx) = oneshot::channel();
        *crate::lock(&self.pending) = Some(Pending {
            id: "q-0123456789ab".into(),
            kind: Kind::of(prompt, hint),
            text: shown_text(prompt, program),
            tx,
        });
    }

    /// The job ended: its question goes, and the helper hears "cancelled".
    pub(crate) fn end(&self) {
        crate::lock(&self.pending).take();
    }

    /// Drop the pending question if it is still `id` (its helper went away);
    /// whether it was.
    fn clear(&self, id: &str) -> bool {
        let mut pending = crate::lock(&self.pending);
        if pending.as_ref().is_some_and(|p| p.id == id) {
            pending.take();
            true
        } else {
            false
        }
    }
}

/// A question's text as shown: plain (no control or direction character but
/// line breaks; a tab is a space), at most `TEXT_MAX` characters.
fn shown_text(prompt: &str, program: &str) -> String {
    let plain: String = prompt
        .replace("\r\n", "\n")
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| super::surfaces::plain_char(*c, true))
        .collect();
    let trimmed = plain.trim();
    if trimmed.is_empty() {
        return format!("{program} asks for an answer");
    }
    let mut out: String = trimmed.chars().take(TEXT_MAX).collect();
    if trimmed.chars().nth(TEXT_MAX).is_some() {
        out.push('…');
    }
    out
}

/// `Bearer <key>`, compared in time that depends only on the lengths.
fn key_matches(headers: &HeaderMap, key: &str) -> bool {
    let Some(given) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.as_bytes().strip_prefix(b"Bearer "))
    else {
        return false;
    };
    let want = key.as_bytes();
    given.len() == want.len()
        && given
            .iter()
            .zip(want)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

fn error(status: StatusCode, what: &str) -> Response {
    (status, Json(json!({"error": what}))).into_response()
}

/// Clears its question when the helper's request ends any way but an
/// answer (the helper killed, the connection gone), and tells the windows.
struct Asked {
    state: Arc<AppState>,
    job: Arc<super::jobs::Job>,
    id: String,
}

impl Drop for Asked {
    fn drop(&mut self) {
        if let Some(asker) = self.job.asker() {
            if asker.clear(&self.id) {
                super::jobs::push_frame(&self.state, &self.job);
            }
        }
    }
}

/// `POST /api/v1/plugin-askpass/{job}` `{prompt, hint}` with the job's key
/// as the bearer: the helper's question. Held until it is answered, or the
/// job ends; answers `{answer}`, `{yes}` or `{cancelled: true}`.
pub(crate) async fn helper_route(
    State(state): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    // One answer for an unknown job, a job that doesn't ask and a wrong
    // key: nothing to learn about which jobs exist.
    let Some(job) = state.plugin_platform.jobs.get(&id) else {
        return error(StatusCode::FORBIDDEN, "not allowed");
    };
    let Some(asker) = job.asker() else {
        return error(StatusCode::FORBIDDEN, "not allowed");
    };
    if !key_matches(&headers, asker.key()) {
        return error(StatusCode::FORBIDDEN, "not allowed");
    }
    if job.is_done() {
        return error(StatusCode::GONE, "the job has ended");
    }
    if body.len() > BODY_MAX {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "a question is at most 16 KiB",
        );
    }
    let Ok(req) = serde_json::from_slice::<Value>(&body) else {
        return error(StatusCode::BAD_REQUEST, "not a question");
    };
    let prompt = req["prompt"].as_str().unwrap_or("");
    let hint = req["hint"].as_str().unwrap_or("");
    let program = job.program().to_string();
    let (tx, rx) = oneshot::channel();
    let qid = format!("q-{}", &chimaera_core::generate_token()[..12]);
    {
        let mut pending = crate::lock(&asker.pending);
        if pending.is_some() {
            return error(StatusCode::CONFLICT, "a question is already waiting");
        }
        *pending = Some(Pending {
            id: qid.clone(),
            kind: Kind::of(prompt, hint),
            text: shown_text(prompt, &program),
            tx,
        });
    }
    tracing::info!(plugin = %job.plugin, job = %job.id, "plugin job asks the user");
    let asked = Asked {
        state: state.clone(),
        job: job.clone(),
        id: qid,
    };
    super::jobs::push_frame(&state, &job);
    let mut done = job.done_rx();
    let reply = tokio::select! {
        r = rx => r.unwrap_or(Reply::Cancel),
        _ = done.wait_for(|d| *d) => Reply::Cancel,
        () = stopping(&state) => Reply::Cancel,
    };
    drop(asked);
    Json(match reply {
        Reply::Answer(a) => json!({"answer": a}),
        Reply::Yes(yes) => json!({"yes": yes}),
        Reply::Cancel => json!({"cancelled": true}),
    })
    .into_response()
}

/// Ready once the daemon is stopping (`lifecycle` sets the flag, then wakes
/// `changes`).
async fn stopping(state: &AppState) {
    loop {
        let wake = state.changes.notified();
        tokio::pin!(wake);
        // Register before reading the flag: `Notify` wakes only waiters
        // registered at wake time (as `notices::get_notices` does).
        let _ = futures::poll!(wake.as_mut());
        if state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        wake.await;
    }
}

/// The job, if it is `pid`'s in `ws` and asks.
fn scoped(state: &AppState, ws: &str, pid: &str, id: &str) -> Option<Arc<super::jobs::Job>> {
    state
        .plugin_platform
        .jobs
        .get(id)
        .filter(|j| j.workspace == ws && j.plugin == pid)
}

/// `GET /workspaces/{id}/plugins/{pid}/jobs/{job}/question`: what a window
/// draws when it opens (it then follows the `job` frames).
pub(crate) async fn question_route(
    State(state): State<Arc<AppState>>,
    UrlPath((ws, pid, id)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(job) = scoped(&state, &ws, &pid, &id) else {
        return super::not_found(&format!("job {id}"));
    };
    let question = job
        .asker()
        .map_or(Value::Null, |a| a.question_json(job.program()));
    Json(json!({
        "id": job.id,
        "state": if job.is_done() { "done" } else { "live" },
        "question": question,
    }))
    .into_response()
}

/// `POST /workspaces/{id}/plugins/{pid}/jobs/{job}/question` `{id, answer}`
/// (a secret), `{id, yes}` (a yes/no or a notice) or `{id, cancel: true}`:
/// the user's answer, to the question `id` only.
pub(crate) async fn answer_route(
    State(state): State<Arc<AppState>>,
    UrlPath((ws, pid, id)): UrlPath<(String, String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let Some(job) = scoped(&state, &ws, &pid, &id) else {
        return super::not_found(&format!("job {id}"));
    };
    let Some(asker) = job.asker() else {
        return error(StatusCode::CONFLICT, "this job asks nothing");
    };
    if body.len() > BODY_MAX {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "a request is at most 16 KiB (an answer, 4 KiB)",
        );
    }
    // Parsed by hand: a serde error could echo the answer back.
    let Ok(Value::Object(req)) = serde_json::from_slice::<Value>(&body) else {
        return error(StatusCode::BAD_REQUEST, "not an answer");
    };
    if req
        .keys()
        .any(|k| !matches!(k.as_str(), "id" | "answer" | "yes" | "cancel"))
    {
        return error(
            StatusCode::BAD_REQUEST,
            "an answer is {id, answer | yes | cancel}",
        );
    }
    let qid = req.get("id").and_then(Value::as_str).unwrap_or("");
    let cancel = req.get("cancel").and_then(Value::as_bool) == Some(true);
    let mut pending = crate::lock(&asker.pending);
    let Some(p) = pending.as_ref().filter(|p| p.id == qid) else {
        return error(StatusCode::CONFLICT, "that question is no longer asked");
    };
    let reply = if cancel {
        Reply::Cancel
    } else {
        match (p.kind, req.get("answer"), req.get("yes")) {
            (Kind::Secret, Some(Value::String(a)), None) => {
                if a.len() > ANSWER_MAX || a.contains(['\n', '\r', '\0']) {
                    return error(
                        StatusCode::BAD_REQUEST,
                        "an answer is one line of at most 4 KiB",
                    );
                }
                Reply::Answer(a.clone())
            }
            (Kind::Confirm | Kind::Notice, None, Some(Value::Bool(yes))) => Reply::Yes(*yes),
            (Kind::Secret, ..) => {
                return error(StatusCode::BAD_REQUEST, "this question wants `answer`")
            }
            _ => return error(StatusCode::BAD_REQUEST, "this question wants `yes`"),
        }
    };
    let p = pending.take().expect("checked above");
    drop(pending);
    let _ = p.tx.send(reply);
    tracing::info!(plugin = %job.plugin, job = %job.id, cancelled = cancel, "plugin job question answered");
    super::jobs::push_frame(&state, &job);
    Json(json!({"ok": true})).into_response()
}

/// This daemon's own helper folder in `runtime`.
fn helper_dir(runtime: &Path) -> PathBuf {
    runtime.join(format!("{DIR_PREFIX}{}", std::process::id()))
}

/// The helper's link, in this daemon's own folder of `runtime` (made, or
/// repointed at this binary). Blocking.
pub(crate) fn helper_link(runtime: &Path) -> Result<PathBuf, String> {
    let dir = helper_dir(runtime);
    std::fs::create_dir_all(&dir).map_err(|e| format!("the askpass helper: {e}"))?;
    place_helper(&dir)
}

#[cfg(unix)]
fn place_helper(dir: &Path) -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("this program's path: {e}"))?;
    usable_exe(&exe)?;
    let link = dir.join(HELPER_FILE);
    if std::fs::read_link(&link).is_ok_and(|to| to == exe) {
        return Ok(link);
    }
    let tmp = dir.join(format!(
        ".{HELPER_NAME}.{}",
        &chimaera_core::generate_token()[..8]
    ));
    std::os::unix::fs::symlink(&exe, &tmp).map_err(|e| format!("the askpass helper: {e}"))?;
    std::fs::rename(&tmp, &link).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("the askpass helper: {e}")
    })?;
    Ok(link)
}

/// Windows: a hard link to this build (its pinned copy, else its own
/// path), else a copy, placed once per folder for the daemon's life. A file
/// already at the name that this process did not place (a dead daemon's of
/// the same pid) is replaced.
#[cfg(windows)]
fn place_helper(dir: &Path) -> Result<PathBuf, String> {
    // Held while placing: two jobs starting at once place one file.
    static PLACED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    crate::agents::owner_only::protect(dir).map_err(|e| {
        format!(
            "the askpass helper's folder {} can't be made private to this user: {e}",
            dir.display()
        )
    })?;
    let link = dir.join(HELPER_FILE);
    let mut placed = crate::lock(&PLACED);
    if placed.contains(&link) && link.is_file() {
        return Ok(link);
    }
    let exe = crate::agent_hook::hook_exe().ok_or("this program's path is unknown")?;
    usable_exe(exe)?;
    let tmp = dir.join(format!(
        ".{HELPER_NAME}.{}.exe",
        &chimaera_core::generate_token()[..8]
    ));
    let made = std::fs::hard_link(exe, &tmp).or_else(|_| {
        let _ = std::fs::remove_file(&tmp);
        std::fs::copy(exe, &tmp).map(|_| ())
    });
    if let Err(e) = made.and_then(|()| std::fs::rename(&tmp, &link)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("the askpass helper: {e}"));
    }
    if !placed.contains(&link) {
        placed.push(link.clone());
    }
    Ok(link)
}

/// Remove this daemon's helper folder (it stops). Blocking; best effort: a
/// helper still running keeps its file on Windows, and the next start's
/// sweep takes it.
pub(crate) fn remove_own(runtime: &Path) {
    let dir = helper_dir(runtime);
    if dir.exists() {
        if let Err(error) = std::fs::remove_dir_all(&dir) {
            tracing::debug!(%error, "askpass helper folder left for the next start's sweep");
        }
    }
}

/// Windows, at daemon start: remove the helper folders of daemons that no
/// longer run (nothing scrubs the Windows runtime dir). Blocking.
#[cfg(windows)]
pub(crate) fn sweep_stale_at_start(runtime: &Path) {
    let removed = sweep_stale(runtime, std::process::id(), chimaera_core::proc::pid_alive);
    if removed > 0 {
        tracing::info!(
            removed,
            "removed askpass helper folders of daemons that are gone"
        );
    }
}

/// The sweep, with the liveness check given: folders `askpass-<pid>` of a
/// pid that is not `own` and not alive. A pid that runs again (recycled)
/// keeps its folder until a later start. How many were removed.
#[cfg(windows)]
fn sweep_stale(runtime: &Path, own: u32, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(runtime) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_prefix(DIR_PREFIX))
            .and_then(|p| p.parse::<u32>().ok())
        else {
            continue;
        };
        // A link or a file under the name is never followed or removed.
        if pid == own || alive(pid) || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Refuse a binary replaced on disk since the daemon started: Linux names
/// it `… (deleted)`, and a link to that path runs nothing.
fn usable_exe(exe: &Path) -> Result<(), String> {
    if exe.to_string_lossy().ends_with(" (deleted)") || !exe.is_file() {
        return Err(format!(
            "chimaera was replaced on disk since this daemon started ({}): restart it to sign in here",
            exe.display()
        ));
    }
    Ok(())
}

/// The variables an asking job's child gets (`base` is its environment so
/// far: a `DISPLAY` already there stays).
pub(crate) fn helper_env(
    base: &[(String, String)],
    link: &Path,
    port: u16,
    job: &str,
    key: &str,
) -> Vec<(String, String)> {
    let mut env = vec![
        ("SSH_ASKPASS".to_string(), link.display().to_string()),
        ("SSH_ASKPASS_REQUIRE".to_string(), "force".to_string()),
        (
            URL_ENV.to_string(),
            format!("http://127.0.0.1:{port}/api/v1/plugin-askpass/{job}"),
        ),
        (KEY_ENV.to_string(), key.to_string()),
    ];
    if !base.iter().any(|(k, v)| k == "DISPLAY" && !v.is_empty()) {
        env.push(("DISPLAY".to_string(), DISPLAY_PLACEHOLDER.to_string()));
    }
    env
}

/// Whether this process was started as the helper (by its link's name).
/// Windows reads the name from the executable's own path, not the command
/// line's first word, which the program that started it spells.
pub fn invoked_as_helper() -> bool {
    #[cfg(unix)]
    let started_as = std::env::args_os().next().map(PathBuf::from);
    #[cfg(windows)]
    let started_as = std::env::current_exe().ok();
    started_as.is_some_and(|p| is_helper_name(&p))
}

/// Whether `path` names the helper: exactly on Unix; on Windows in any
/// case, with or without `.exe`.
fn is_helper_name(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    #[cfg(unix)]
    {
        name == std::ffi::OsStr::new(HELPER_NAME)
    }
    #[cfg(windows)]
    {
        let Some(name) = name.to_str() else {
            return false;
        };
        let name = name.to_ascii_lowercase();
        name.strip_suffix(".exe").unwrap_or(&name) == HELPER_NAME
    }
}

/// The helper: `chimaera-plugin-askpass "<prompt>"`, as ssh runs it. Hands
/// the question to the daemon and prints the answer (a secret, or the word
/// for a yes/no prompt), or exits by OpenSSH's `confirm` rules. With no
/// answer it ends the program that asked (see the module header), but only
/// when the host started it (its variables are there) and only the process
/// that started it: a parent that died meanwhile has handed this one to a
/// subreaper or init, which must never get the signal (Windows: a pid
/// recycled since, see [`Parent`]).
pub fn helper() -> ! {
    let parent = Parent::now();
    let prompt = std::env::args_os()
        .nth(1)
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_default();
    let hint = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
    let (reply, ours) = match (std::env::var(URL_ENV), std::env::var(KEY_ENV)) {
        (Ok(url), Ok(key)) => (ask(&url, &key, &prompt, &hint).ok(), true),
        _ => (None, false),
    };
    use std::io::Write;
    match reply {
        Some(HelperReply::Answer(a)) => {
            let mut out = std::io::stdout();
            let _ = out.write_all(a.as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
            std::process::exit(0);
        }
        Some(HelperReply::Yes(yes)) => {
            if hint == "confirm" || hint == "none" {
                std::process::exit(if yes { 0 } else { 1 });
            }
            println!("{}", if yes { "yes" } else { "no" });
            std::process::exit(0);
        }
        None => {
            eprintln!("authentication cancelled");
            if ours {
                parent.end();
            }
            std::process::exit(CANCELLED_EXIT);
        }
    }
}

/// The process that started the helper, as read when it started.
#[cfg(unix)]
struct Parent(nix::unistd::Pid);

#[cfg(unix)]
impl Parent {
    fn now() -> Parent {
        Parent(nix::unistd::getppid())
    }

    /// SIGTERM, while it is still this process's parent.
    fn end(&self) {
        if may_end_parent(true, self.0, nix::unistd::getppid()) {
            let _ = nix::sys::signal::kill(self.0, nix::sys::signal::SIGTERM);
        }
    }
}

/// Whether the helper may end its parent: the host started it (`ours`),
/// and the parent is still the process it started under, and not init.
#[cfg(unix)]
fn may_end_parent(ours: bool, parent: nix::unistd::Pid, now: nix::unistd::Pid) -> bool {
    ours && parent == now && parent.as_raw() > 1
}

/// The process that started the helper: its pid and creation time (whole
/// seconds), when it was created no later than the helper. Windows never
/// re-parents, so a parent that exits leaves its pid free for reuse; the
/// time is what tells the asker from a process that got its pid since.
#[cfg(windows)]
struct Parent(Option<(u32, u64)>);

#[cfg(windows)]
impl Parent {
    fn now() -> Parent {
        let own = chimaera_core::proc::pid_started_at(std::process::id());
        let parent = parent_pid().map(|pid| (pid, chimaera_core::proc::pid_started_at(pid)));
        Parent(parent_to_end(parent, own))
    }

    /// Ended at once (no SIGTERM to ask with), through one handle that
    /// checks the creation time first.
    fn end(&self) {
        if let Some((pid, started)) = self.0 {
            chimaera_core::proc::kill_pid_started_within(pid, started..=started);
        }
    }
}

/// The parent to end later: one with a known creation time no later than
/// the helper's own, and never the idle or System process.
#[cfg(windows)]
fn parent_to_end(parent: Option<(u32, Option<u64>)>, own: Option<u64>) -> Option<(u32, u64)> {
    let (pid, started) = parent?;
    let started = started?;
    (pid > 4 && started <= own?).then_some((pid, started))
}

/// This process's parent pid, from one process snapshot.
#[cfg(windows)]
fn parent_pid() -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let own = std::process::id();
    // SAFETY: a process snapshot; the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut parent = None;
    // SAFETY: zeroed is a valid PROCESSENTRY32W; dwSize is set before use.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: the snapshot handle is open and `entry` is sized.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while more {
        if entry.th32ProcessID == own {
            parent = Some(entry.th32ParentProcessID);
            break;
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: closing the snapshot handle this function opened.
    unsafe { CloseHandle(snapshot) };
    parent
}

enum HelperReply {
    Answer(String),
    Yes(bool),
}

/// One HTTP/1.1 request to the daemon's loopback port; no client library.
fn ask(url: &str, key: &str, prompt: &str, hint: &str) -> Result<HelperReply, String> {
    use std::io::{Read, Write};
    let rest = url
        .strip_prefix("http://127.0.0.1:")
        .ok_or("not a loopback URL")?;
    let (port, path) = rest.split_once('/').ok_or("no path")?;
    let port: u16 = port.parse().map_err(|_| "no port")?;
    let body = json!({"prompt": prompt, "hint": hint}).to_string();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
    // The question waits as long as the job may run, and a little more.
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(
        super::jobs::WALL_MAX + 60,
    )));
    let req = format!(
        "POST /{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.take(64 << 10)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response")?;
    if !head.starts_with("HTTP/1.1 200") {
        return Err("refused".into());
    }
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase()
            .starts_with("transfer-encoding: chunked")
    });
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_string()
    };
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    if let Some(a) = v["answer"].as_str() {
        return Ok(HelperReply::Answer(a.to_string()));
    }
    if let Some(yes) = v["yes"].as_bool() {
        return Ok(HelperReply::Yes(yes));
    }
    Err("cancelled".into())
}

/// A chunked body's data.
fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let Ok(n) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if n == 0 || rest.len() < n {
            break;
        }
        out.push_str(&rest[..n]);
        body = rest[n..].strip_prefix("\r\n").unwrap_or(&rest[n..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_is_plain_bounded_text_and_its_kind_follows_openssh() {
        assert_eq!(
            shown_text("pass\u{202e}word:\u{7}\t", "ssh"),
            "password:".to_string()
        );
        assert_eq!(shown_text("  \u{1b} ", "ssh"), "ssh asks for an answer");
        let long = "x".repeat(TEXT_MAX + 5);
        assert_eq!(shown_text(&long, "ssh").chars().count(), TEXT_MAX + 1);
        assert_eq!(
            shown_text("line one\r\nline two", "ssh"),
            "line one\nline two"
        );
        assert_eq!(Kind::of("Password:", ""), Kind::Secret);
        assert_eq!(Kind::of("Allow use of key?", "confirm"), Kind::Confirm);
        assert_eq!(Kind::of("Confirm user presence", "none"), Kind::Notice);
        assert_eq!(
            Kind::of(
                "Are you sure you want to continue connecting (yes/no/[fingerprint])?",
                ""
            ),
            Kind::Confirm
        );
    }

    #[test]
    fn a_chunked_body_is_read_whole() {
        assert_eq!(
            dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"),
            "hello world"
        );
    }

    #[test]
    fn the_helper_env_keeps_a_display_and_names_this_daemon() {
        let link = Path::new("/run/x/chimaera-plugin-askpass");
        let env = helper_env(&[], link, 4321, "j-1", "k");
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("SSH_ASKPASS"), Some("/run/x/chimaera-plugin-askpass"));
        assert_eq!(get("SSH_ASKPASS_REQUIRE"), Some("force"));
        assert_eq!(get("DISPLAY"), Some(DISPLAY_PLACEHOLDER));
        assert_eq!(
            get(URL_ENV),
            Some("http://127.0.0.1:4321/api/v1/plugin-askpass/j-1")
        );
        let env = helper_env(&[("DISPLAY".into(), ":5".into())], link, 1, "j", "k");
        assert!(!env.iter().any(|(k, _)| k == "DISPLAY"));
    }

    #[cfg(unix)]
    #[test]
    fn the_helper_ends_only_the_parent_it_started_under() {
        use nix::unistd::Pid;
        let p = Pid::from_raw(4242);
        assert!(may_end_parent(true, p, p));
        // Run by hand, without the host's variables: never.
        assert!(!may_end_parent(false, p, p));
        // Re-parented (the asker died): never the new parent.
        assert!(!may_end_parent(true, p, Pid::from_raw(1)));
        assert!(!may_end_parent(true, p, Pid::from_raw(777)));
        assert!(!may_end_parent(true, Pid::from_raw(1), Pid::from_raw(1)));
    }

    #[test]
    fn a_binary_replaced_on_disk_is_refused_clearly() {
        let err = usable_exe(Path::new("/usr/bin/chimaera (deleted)")).unwrap_err();
        assert!(err.contains("restart"), "{err}");
        assert!(usable_exe(&std::env::current_exe().unwrap()).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn each_daemon_has_its_own_helper_folder() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-askpass-link-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let link = helper_link(&root).unwrap();
        assert_eq!(link.file_name().unwrap(), HELPER_NAME);
        assert_eq!(
            link.parent().unwrap(),
            root.join(format!("askpass-{}", std::process::id()))
        );
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            std::env::current_exe().unwrap()
        );
        // Again: the same link, left as it is.
        assert_eq!(helper_link(&root).unwrap(), link);
        remove_own(&root);
        assert!(!link.parent().unwrap().exists());
    }

    /// Windows: a hard link (or copy) of this build named `….exe`, in a
    /// folder private to this user, placed once, and gone when the daemon
    /// stops.
    #[cfg(windows)]
    #[test]
    fn each_daemon_has_its_own_helper_file_on_windows() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-askpass-link-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&root).unwrap();
        let link = helper_link(&root).unwrap();
        assert_eq!(link.file_name().unwrap(), "chimaera-plugin-askpass.exe");
        let dir = root.join(format!("askpass-{}", std::process::id()));
        assert_eq!(link.parent().unwrap(), dir);
        assert!(is_helper_name(&link));
        let exe = crate::agent_hook::hook_exe().unwrap();
        assert_eq!(
            std::fs::metadata(&link).unwrap().len(),
            std::fs::metadata(exe).unwrap().len()
        );
        // The folder is already private: `protect` finds nothing to change.
        crate::agents::owner_only::protect(&dir).unwrap();
        let modified = std::fs::metadata(&link).unwrap().modified().unwrap();
        // Again: the same file, left as it is (no temporary left beside it).
        assert_eq!(helper_link(&root).unwrap(), link);
        assert_eq!(
            std::fs::metadata(&link).unwrap().modified().unwrap(),
            modified
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        remove_own(&root);
        assert!(!dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn the_helper_name_ignores_case_and_the_exe_suffix_on_windows() {
        for name in [
            r"C:\run\askpass-1\chimaera-plugin-askpass.exe",
            r"C:\run\askpass-1\Chimaera-Plugin-Askpass.EXE",
            "chimaera-plugin-askpass",
        ] {
            assert!(is_helper_name(Path::new(name)), "{name}");
        }
        for name in [
            r"C:\Program Files\Chimaera\chimaera.exe",
            "chimaera-plugin-askpass.exe.old",
            "chimaera-plugin-askpass.cmd",
            r"C:\chimaera-plugin-askpass.exe\chimaera.exe",
        ] {
            assert!(!is_helper_name(Path::new(name)), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_sweep_takes_only_gone_daemons_helper_folders() {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-askpass-sweep-{}-{}",
            std::process::id(),
            &chimaera_core::generate_token()[..8]
        ));
        for name in [
            "askpass-10",
            "askpass-20",
            "askpass-30",
            "askpass-x",
            "agents",
        ] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("f"), b"x").unwrap();
        }
        std::fs::write(root.join("askpass-40"), b"a file").unwrap();
        // 10 is this daemon, 20 still runs, 30 and 40 are gone.
        let removed = sweep_stale(&root, 10, |pid| pid == 20);
        assert_eq!(removed, 1);
        for kept in [
            "askpass-10",
            "askpass-20",
            "askpass-x",
            "agents",
            "askpass-40",
        ] {
            assert!(root.join(kept).exists(), "{kept}");
        }
        assert!(!root.join("askpass-30").exists());
    }

    #[cfg(windows)]
    #[test]
    fn the_helper_ends_only_a_parent_created_before_it_on_windows() {
        assert_eq!(
            parent_to_end(Some((4242, Some(100))), Some(100)),
            Some((4242, 100))
        );
        assert_eq!(
            parent_to_end(Some((4242, Some(90))), Some(100)),
            Some((4242, 90))
        );
        // A pid recycled by a process created after the helper: never.
        assert_eq!(parent_to_end(Some((4242, Some(101))), Some(100)), None);
        // Unknown times, no parent, the System process: never.
        assert_eq!(parent_to_end(Some((4242, None)), Some(100)), None);
        assert_eq!(parent_to_end(Some((4242, Some(90))), None), None);
        assert_eq!(parent_to_end(None, Some(100)), None);
        assert_eq!(parent_to_end(Some((4, Some(1))), Some(100)), None);
        // This test's own parent (cargo) was created before it.
        let own = chimaera_core::proc::pid_started_at(std::process::id());
        let parent = parent_pid().map(|p| (p, chimaera_core::proc::pid_started_at(p)));
        assert!(parent_to_end(parent, own).is_some());
    }
}
