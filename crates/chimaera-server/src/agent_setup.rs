//! Noninteractive managed installs. One bounded result per built-in provider,
//! shared host install locks, and no PTY/session/ledger entries. Account and
//! chat readiness are deliberately not inferred from an install that ended
//! well, and neither is the install: it is followed by a patient look for
//! the executable (`verified`), and only a found one is a success.
//! The operation record — join, cancel, output cap — is `operation`'s; the
//! install is `runtimes::install`, the daemon's own code on every platform
//! (no installer process, so `exit_status` is always null); this module owns
//! the job around it, the words and the shared install lock.
//! A launch's background update (`auto_update`) is the same operation,
//! held to the release its check saw (`install::Ctx::expected`), and prunes
//! nothing itself (`Mode::Automatic`).
use std::{path::PathBuf, sync::Arc, time::Duration};

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    agents::AgentKind,
    launcher::AgentDetection,
    lock,
    operation::{self, CancelRefused, Phase},
    runtimes::install,
    AppState,
};

const DEADLINE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Install,
    Update,
    Reinstall,
}

/// The wire record of `GET /agents/{id}/setup` (`operation`) and every
/// POST/DELETE answer; the catalog row carries its `summary`.
#[derive(Clone, Serialize)]
pub(crate) struct Progress {
    id: String,
    action: Action,
    phase: Phase,
    /// The workspace it was asked from; null when asked with none open.
    workspace_id: Option<String>,
    started_at: u64,
    /// Always null: the install is not a process. Kept for the wire.
    exit_status: Option<i32>,
    message: String,
    output: String,
    truncated: bool,
    /// What the look after a clean installer exit found; `None` while it
    /// runs, and when the installer failed or was cancelled.
    verified: Option<Verified>,
    /// A launch's background update that no person has joined: a sign-in
    /// it meets wins over it ([`yield_to_sign_in`]).
    #[serde(skip)]
    automatic: bool,
    /// It was told to stop for a sign-in: unless it finished anyway, it
    /// leaves no result, and the agent's previous one stays shown.
    #[serde(skip)]
    yielded: bool,
}

/// The check that decides an install's outcome.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Verified {
    /// The executable new sessions will run (the user's own copy can win
    /// over the one just installed: the usual resolution order decides).
    Found {
        path: PathBuf,
        version: Option<String>,
    },
    /// The login shell couldn't answer (`reason`, plain words): the install
    /// may well be fine. A later look settles it ([`settle`]).
    Unchecked { reason: String },
    /// A completed look found no executable.
    Missing,
}

impl operation::Progress for Progress {
    fn id(&self) -> &str {
        &self.id
    }
    fn phase(&self) -> Phase {
        self.phase
    }
    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
    }
    fn set_message(&mut self, message: &str) {
        self.message = message.into();
    }
    fn on_output(&mut self, _stream: operation::Stream, bytes: &[u8]) {
        // Plain text on the wire: the installer's colours and cursor moves
        // go, newlines and tabs stay.
        let text = operation::strip_controls(&String::from_utf8_lossy(bytes));
        if operation::append_capped(&mut self.output, &text) {
            self.truncated = true;
        }
    }
}

pub(crate) type Operations = operation::Operations<Progress>;
type Operation = operation::Operation<Progress>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    /// Absent or null: asked from Home with no workspace open. Agents are
    /// installed per host, and the host is the daemon serving this route, so
    /// a workspace adds nothing the install needs; one that is named must
    /// still exist.
    #[serde(default)]
    workspace_id: Option<String>,
    action: Action,
    request_id: String,
}

fn snapshot(state: &AppState, kind: AgentKind) -> Option<Progress> {
    state.agent_setup.snapshot(kind)
}
/// Whether an install or update is running, a person's or a launch's
/// background one. It runs inside the daemon, under no session, so the
/// update probe asks here: replacing the daemon now would throw the
/// download away and the update would never land.
pub(crate) fn blocks_update(state: &AppState) -> bool {
    state.agent_setup.any_running()
}
pub(crate) fn summary(state: &AppState, kind: AgentKind) -> Option<serde_json::Value> {
    state.agent_setup.summary(kind)
}

/// Whether a person's install or update of `kind` runs, which a sign-in
/// waits for: the executable may be swapped under the login. A launch's
/// background update does not count; it gives way ([`yield_to_sign_in`]).
pub(crate) fn blocks_sign_in(state: &AppState, kind: AgentKind) -> bool {
    state
        .agent_setup
        .get(kind)
        .is_some_and(|op| op.read(|p| p.phase.running() && !p.automatic))
}

/// A sign-in of `kind` is registered: a launch's background update, which
/// nobody asked for, is told to stop. Every install checks that right
/// before it points the agent at a new build (`install::activate`), so
/// nothing is swapped from here on unless that one pointer write had
/// already begun. A background update also checks for a sign-in once it has
/// registered itself ([`start_locked`]): whichever registers second sees
/// the other.
pub(crate) fn yield_to_sign_in(state: &AppState, kind: AgentKind) {
    let Some(op) = state.agent_setup.get(kind) else {
        return;
    };
    let id = op.update(|p| {
        let yields = p.phase.running() && p.automatic;
        if yields {
            p.yielded = true;
        }
        yields.then(|| p.id.clone())
    });
    let Some(id) = id else { return };
    let _ = state
        .agent_setup
        .cancel(kind, &id, "Stopping the update for a sign-in…");
    state.changes.notify_waiters();
}

/// The operation a person's POST joins (`Operations::joinable`). A running
/// background update a person joins becomes theirs: a sign-in no longer
/// stops it, and its result stays shown.
fn join(state: &AppState, kind: AgentKind, request_id: &str) -> Option<Progress> {
    let joined = state.agent_setup.joinable(kind, request_id)?;
    if let Some(op) = state.agent_setup.get(kind) {
        op.update(|p| {
            if p.id == joined.id && p.phase.running() && !p.yielded {
                p.automatic = false;
            }
        });
    }
    Some(joined)
}

/// The answer for a request that met `kind`'s install lock
/// (`runtimes::lock_install`'s `response`). Its 409 says another workspace
/// holds it; when this daemon's own background update does, that is said
/// instead.
pub(crate) fn lock_refused(state: &AppState, kind: AgentKind, response: Response) -> Response {
    if response.status() == StatusCode::CONFLICT && lock(&state.agent_auto_updates).contains(&kind)
    {
        return operation::error(
            StatusCode::CONFLICT,
            &format!(
                "{} is already updating. Try again when it finishes.",
                kind.product_name()
            ),
        );
    }
    response
}

/// Marks `kind`'s install lock as held by this daemon's background update
/// while it lives ([`lock_refused`]).
struct BackgroundHold {
    state: Arc<AppState>,
    kind: AgentKind,
}
impl BackgroundHold {
    fn new(state: &Arc<AppState>, kind: AgentKind) -> Self {
        lock(&state.agent_auto_updates).insert(kind);
        BackgroundHold {
            state: state.clone(),
            kind,
        }
    }
}
impl Drop for BackgroundHold {
    fn drop(&mut self) {
        lock(&self.state.agent_auto_updates).remove(&self.kind);
    }
}

pub(crate) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    Json(json!({
        "host": hostname::get().unwrap_or_default().to_string_lossy(),
        "root": state.managed_root,
        "operation": snapshot(&state, kind),
    }))
    .into_response()
}

pub(crate) async fn start(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<Request>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    if !operation::valid_request_id(&body.request_id) {
        return operation::error(StatusCode::BAD_REQUEST, "Invalid setup request ID.");
    }
    // A repeated POST after a lost response observes the same operation. A
    // second window joins active work instead of creating a competing run.
    if let Some(p) = join(&state, kind, &body.request_id) {
        return Json(p).into_response();
    }
    if body
        .workspace_id
        .as_ref()
        .is_some_and(|id| lock(&state.workspaces).get(id).is_none())
    {
        return operation::error(
            StatusCode::NOT_FOUND,
            "That workspace is no longer open on this host.",
        );
    }
    if crate::agent_auth::running(&state, kind) {
        return operation::error(
            StatusCode::CONFLICT,
            "Finish signing in to this agent first.",
        );
    }
    if !matches!(body.action, Action::Install) {
        let found = crate::launcher::detect(&state, kind, false).await;
        if let (false, Some(why)) = (found.managed, &found.unchecked) {
            // Which copy runs is unknown, not someone else's: say so.
            return operation::error(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("Couldn't check which copy of {} is installed. {why} Retry in Agents settings, then update.", kind.product_name()),
            );
        }
        if !found.managed {
            return operation::error(StatusCode::BAD_REQUEST, "Chimaera only updates or reinstalls its own copy. Check the executable in Agents settings.");
        }
    }
    if !install::supported(kind) {
        return operation::error(
            StatusCode::BAD_REQUEST,
            "This agent has no managed installer.",
        );
    }
    let root = state.managed_root.clone();
    let job: Job = Box::new(move |out, stop| Box::pin(install_job(root, kind, None, out, stop)));
    start_job(state, kind, body, job, look_patiently).await
}

/// The real install: the pinned sources, this host's platform, the managed
/// root. `expected`: the release an automatic update must install exactly
/// (`install::Ctx::expected`); `None` for a person's install.
async fn install_job(
    root: std::path::PathBuf,
    kind: AgentKind,
    expected: Option<String>,
    out: install::Out,
    stop: CancellationToken,
) -> Result<(), String> {
    let ctx = install::Ctx {
        root,
        sources: install::Sources::current().await?,
        platform: install::Platform::detect().await?,
        out,
        stop,
        scratch: None,
        artifact_max: install::ARTIFACT_MAX,
        expected,
    };
    install::install(kind, &ctx).await
}

/// The install itself: given where its lines go and the token that tells it
/// to stop, it runs to its own end (`runtimes::install`). Tests pass a
/// stand-in.
type Job = Box<
    dyn FnOnce(install::Out, CancellationToken) -> BoxFuture<'static, Result<(), String>> + Send,
>;

/// How an install that ended well is checked: `launcher::verify` here; tests pass a stand-in
/// so a verdict never depends on what the test host has installed.
type Look = fn(Arc<AppState>, AgentKind) -> BoxFuture<'static, AgentDetection>;

fn look_patiently(state: Arc<AppState>, kind: AgentKind) -> BoxFuture<'static, AgentDetection> {
    Box::pin(async move { crate::launcher::verify(&state, kind).await })
}

async fn start_job(
    state: Arc<AppState>,
    kind: AgentKind,
    body: Request,
    job: Job,
    look: Look,
) -> Response {
    let install_lock = match crate::runtimes::lock_install(&state.managed_root, kind).await {
        Ok(file) => file,
        Err(response) => {
            if let Some(p) = join(&state, kind, &body.request_id) {
                return Json(p).into_response();
            }
            return lock_refused(&state, kind, *response);
        }
    };
    Json(start_locked(
        state,
        kind,
        body,
        job,
        Mode::Manual,
        look,
        install_lock,
        None,
    ))
    .into_response()
}

/// An automatic update of a managed agent, after a launch saw `latest`
/// (`agent_updates::after_launch`). The release probe can outlive a
/// removal, a path change or another daemon's update, so detection is asked
/// again under the shared install lock before anything is written. The
/// install then holds to exactly `latest`: a release that moved since, or a
/// build that does not report it, activates nothing (`install::Ctx::expected`).
pub(crate) async fn auto_update(
    state: Arc<AppState>,
    kind: AgentKind,
    workspace_id: String,
    latest: &str,
) {
    if !install::supported(kind) {
        return;
    }
    let Ok(install_lock) = crate::runtimes::lock_install(&state.managed_root, kind).await else {
        return;
    };
    let hold = BackgroundHold::new(&state, kind);
    let found = crate::launcher::detect(&state, kind, true).await;
    if !found.managed
        || found.explicit
        || found.unchecked.is_some()
        || !crate::agent_updates::update_available(found.version.as_deref(), latest)
        || !lock(&state.settings).auto_update_agents()
        || crate::agent_auth::running(&state, kind)
    {
        return;
    }
    let body = Request {
        workspace_id: Some(workspace_id),
        action: Action::Update,
        request_id: crate::agents::fresh_session_id(),
    };
    let (root, expected) = (state.managed_root.clone(), latest.to_string());
    let job: Job =
        Box::new(move |out, stop| Box::pin(install_job(root, kind, Some(expected), out, stop)));
    start_locked(
        state,
        kind,
        body,
        job,
        Mode::Automatic,
        look_patiently,
        install_lock,
        Some(hold),
    );
}

/// Who asked for an install.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A person, from Settings or the launcher: cleanup runs before and
    /// after it.
    Manual,
    /// A launch's background update. Pruning takes the exclusive usage lock,
    /// and a launch meanwhile would fail its `try_lock_shared`, so this
    /// install prunes nothing: session teardown and daemon start do.
    Automatic,
}

/// `hold`: a background update's mark on the install lock, let go with it.
#[allow(clippy::too_many_arguments)]
fn start_locked(
    state: Arc<AppState>,
    kind: AgentKind,
    body: Request,
    job: Job,
    mode: Mode,
    look: Look,
    install_lock: crate::runtimes::InstallLock,
    hold: Option<BackgroundHold>,
) -> Progress {
    let automatic = mode == Mode::Automatic;
    let progress = Progress {
        id: body.request_id,
        action: body.action,
        phase: Phase::Running,
        workspace_id: body.workspace_id,
        started_at: crate::timeline::now_ms(),
        exit_status: None,
        message: "Downloading and installing the official release…".into(),
        output: String::new(),
        truncated: false,
        verified: None,
        automatic,
        yielded: false,
    };
    // What a background update that gives way to a sign-in puts back. The
    // install lock is held, so no other install of this agent replaces it
    // meanwhile.
    let previous = automatic.then(|| state.agent_setup.get(kind)).flatten();
    // Decided under the lock, after the await above: an exceptionally fast
    // first call can already have finished and released the install lock
    // while this idempotent retry waited.
    let operation = match state.agent_setup.start(kind, progress.clone()) {
        Ok(operation) => operation,
        Err(existing) => return existing,
    };
    // A sign-in that registered before this did, past its own check.
    if automatic && crate::agent_auth::running(&state, kind) {
        yield_to_sign_in(&state, kind);
    }
    tokio::spawn(async move {
        let prune = mode == Mode::Manual;
        if prune {
            crate::runtimes::prune_install_versions(state.managed_root.clone(), kind).await;
        }
        let (mut phase, code, mut message) = run(&operation, job).await;
        if prune && phase == Phase::Succeeded {
            crate::runtimes::prune_install_versions(state.managed_root.clone(), kind).await;
        }
        // Keep the shared lock through detection; there must be no false
        // completion while a competing workspace changes the executable.
        let verified = if phase == Phase::Succeeded {
            operation.set_message("Checking the installation…");
            let (checked, words, verified) = verdict(kind, look(state.clone(), kind).await);
            (phase, message) = (checked, words);
            Some(verified)
        } else {
            operation.set_message("Refreshing the installed version…");
            crate::launcher::detect(&state, kind, true).await;
            None
        };
        let update = state.clone();
        let _ =
            tokio::task::spawn_blocking(move || crate::runtimes::regenerate_shims(&update)).await;
        drop(install_lock);
        drop(hold);
        // A background update nobody asked for that did not land (it gave
        // way to a sign-in, the network failed, the release moved) leaves no
        // result to attend to: the agent's last one stays shown and the next
        // launch tries again. One a person joined is theirs and stays.
        let unasked = operation.update(|p| {
            p.phase = phase;
            p.exit_status = code;
            p.message = message;
            p.verified = verified;
            p.automatic && phase != Phase::Succeeded
        });
        if unasked {
            tracing::info!(
                "the background update of {kind:?} did not finish; its result is not kept"
            );
            state.agent_setup.restore(kind, &operation, previous);
        }
        state.changes.notify_waiters();
    });
    progress
}

pub(crate) async fn cancel(
    State(state): State<Arc<AppState>>,
    Path((id, operation)): Path<(String, String)>,
) -> Response {
    let Some(kind) = operation::kind(&id) else {
        return operation::error(StatusCode::NOT_FOUND, "Unknown agent.");
    };
    match state
        .agent_setup
        .cancel(kind, &operation, "Stopping the installer…")
    {
        Ok(p) => Json(p).into_response(),
        Err(CancelRefused::Gone) => operation::error(
            StatusCode::NOT_FOUND,
            "This setup result is no longer available.",
        ),
        // An old dialog must never cancel a newer retry.
        Err(CancelRefused::Newer) => operation::error(
            StatusCode::CONFLICT,
            "A newer setup operation has started. Refresh its status.",
        ),
    }
}

/// Run the install as this operation. A cancel or the deadline tells it to
/// stop and then waits for it: an install ends by itself, removing what it
/// staged, so a retry never meets a staging folder still being written.
async fn run(op: &Arc<Operation>, job: Job) -> (Phase, Option<i32>, String) {
    let mut cancel = op.cancelled();
    // A cancel that arrived before anything was started.
    if *cancel.borrow() {
        return (
            Phase::Cancelled,
            None,
            "Installation cancelled before it started.".into(),
        );
    }
    let out: install::Out = {
        let op = op.clone();
        Arc::new(move |line: &str| {
            op.update(|p| {
                use operation::Progress as _;
                p.on_output(operation::Stream::Stdout, line.as_bytes());
                p.on_output(operation::Stream::Stdout, b"\n");
            });
        })
    };
    let stop = CancellationToken::new();
    let mut work = job(out.clone(), stop.clone());
    let deadline = tokio::time::sleep(DEADLINE);
    tokio::pin!(deadline);
    enum Stopped {
        Cancel,
        Deadline,
    }
    let mut stopped = None;
    let result = loop {
        tokio::select! {
            result = &mut work => break result,
            _ = async { let _ = cancel.wait_for(|asked| *asked).await; }, if stopped.is_none() => {
                stopped = Some(Stopped::Cancel);
                stop.cancel();
            }
            _ = &mut deadline, if stopped.is_none() => {
                stopped = Some(Stopped::Deadline);
                stop.cancel();
            }
        }
    };
    match (stopped, result) {
        // Provisional: `verdict` decides once the executable is looked for.
        (None, Ok(())) => (Phase::Succeeded, None, String::new()),
        (None, Err(error)) => {
            out(&format!("chimaera: {error}"));
            (Phase::Failed, None, failure_hint(&op.snapshot().output).into())
        }
        (Some(Stopped::Cancel), _) => (
            Phase::Cancelled,
            None,
            "Installation cancelled. Files may already have changed; check the installed version before retrying.".into(),
        ),
        (Some(Stopped::Deadline), _) => (
            Phase::Failed,
            None,
            "The installer exceeded 15 minutes and was stopped. Check the output and connection, then retry.".into(),
        ),
    }
}
/// An install that ended well is a success only once the executable is found.
/// A login shell that couldn't answer fails the operation — it needs
/// attention — but with a retry of the check, not of the install.
fn verdict(kind: AgentKind, found: AgentDetection) -> (Phase, String, Verified) {
    let name = kind.product_name();
    match (found.path, found.unchecked) {
        (Ok(path), _) => (
            Phase::Succeeded,
            installed(kind),
            Verified::Found {
                path,
                version: found.version,
            },
        ),
        (Err(_), Some(reason)) => (
            Phase::Failed,
            format!("The installer finished, but Chimaera couldn't check where {name} is. {reason}"),
            Verified::Unchecked { reason },
        ),
        (Err(_), None) => (
            Phase::Failed,
            format!("The installer finished, but {name} still can't be found. Review the output below, then retry."),
            Verified::Missing,
        ),
    }
}

/// Found is all a success says: an account and chat are separate checks.
fn installed(kind: AgentKind) -> String {
    format!(
        "{} is installed. Sign-in and chat have not been checked.",
        kind.product_name()
    )
}

/// A later look settles an install whose own check couldn't conclude: a
/// found executable makes it a success, a completed look that found nothing
/// makes it missing (so the way on is another install), and a shell that
/// again couldn't answer leaves it waiting. Only a finished, unchecked
/// result changes; never a running operation or a verdict already reached.
pub(crate) fn settle(state: &AppState, kind: AgentKind, found: &AgentDetection) {
    if found.path.is_err() && found.unchecked.is_some() {
        return;
    }
    let Some(operation) = state.agent_setup.get(kind) else {
        return;
    };
    let settled = operation.update(|p| {
        if !matches!(p.verified, Some(Verified::Unchecked { .. })) {
            return false;
        }
        let (phase, message, verified) = verdict(kind, found.clone());
        (p.phase, p.message, p.verified) = (phase, message, Some(verified));
        true
    });
    if settled {
        state.changes.notify_waiters();
    }
}

fn failure_hint(output: &str) -> &'static str {
    let lower = output.to_ascii_lowercase();
    if lower.contains("no space left")
        || lower.contains("disk quota")
        || lower.contains("not enough space on the disk")
    {
        "Not enough storage on this host. Free space or check your quota, then retry. See output for the affected path."
    } else if lower.contains("glibc_")
        || lower.contains("glibcxx_")
        || lower.contains("requires glibc")
    {
        "This release needs system libraries this host does not provide. Reinstalling the same release will not fix it. Use a compatible host or runtime."
    } else if lower.contains("permission denied") || lower.contains("access is denied") {
        "The installer could not access a file. Check the path and permissions in the output before retrying."
    } else {
        "Installation failed. Review the output below, resolve the reported problem, then retry."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::Progress as _;

    fn state() -> Arc<AppState> {
        let root = chimaera_core::test_support::temp_path(format!(
            "chimaera-setup-{}",
            chimaera_core::generate_token()
        ));
        Arc::new(AppState::new(
            "token".into(),
            "test".into(),
            1,
            0,
            root.join("data"),
            root.join("config"),
        ))
    }
    fn request(id: &str) -> Request {
        Request {
            workspace_id: Some("test".into()),
            action: Action::Install,
            request_id: id.into(),
        }
    }
    fn detection(path: Result<PathBuf, String>, unchecked: Option<&str>) -> AgentDetection {
        AgentDetection {
            path,
            version: Some("codex-cli 9.9.9".into()),
            managed: true,
            explicit: false,
            mtime: None,
            unchecked: unchecked.map(str::to_string),
        }
    }
    /// An install that says `lines` and ends as `result`.
    fn job(lines: &'static [&'static str], result: Result<(), &'static str>) -> Job {
        Box::new(move |out, _stop| {
            Box::pin(async move {
                for line in lines {
                    out(line);
                }
                result.map_err(str::to_string)
            })
        })
    }
    fn found(_: Arc<AppState>, _: AgentKind) -> BoxFuture<'static, AgentDetection> {
        Box::pin(async { detection(Ok("/fixture/codex".into()), None) })
    }
    fn unchecked(_: Arc<AppState>, _: AgentKind) -> BoxFuture<'static, AgentDetection> {
        Box::pin(async {
            detection(
                Err("login shell `/bin/zsh` timed out".into()),
                Some("Your login shell (/bin/zsh) took longer than 30 seconds to start."),
            )
        })
    }
    fn missing(_: Arc<AppState>, _: AgentKind) -> BoxFuture<'static, AgentDetection> {
        Box::pin(async { detection(Err("codex not found".into()), None) })
    }
    async fn completed(state: &AppState) -> Progress {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(p) = snapshot(state, AgentKind::Codex).filter(|p| !p.running()) {
                    return p;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }
    /// A package folder retention recognizes, and `bin/codex` pointing at
    /// `active` (a link on Unix, a pointer file on Windows).
    fn packages(root: &std::path::Path, versions: &[&str], active: &str) {
        let entry =
            std::path::Path::new("bin").join(crate::runtimes::activation::exe_name("codex"));
        for version in versions {
            let exe = root.join("codex").join(version).join(&entry);
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(&exe, "fixture").unwrap();
        }
        let target = crate::runtimes::activation::target(AgentKind::Codex, active, &entry);
        crate::runtimes::activation::point(root, "codex", &target).unwrap();
    }

    /// Pruning takes the exclusive usage lock, which a launch meanwhile would
    /// fail to share: an automatic install leaves it to session teardown and
    /// daemon start, a person's install cleans up as before.
    #[tokio::test]
    async fn automatic_updates_leave_exclusive_cleanup_to_session_teardown() {
        let state = state();
        let root = &state.managed_root;
        let kind = AgentKind::Codex;
        packages(root, &["1.0.0", "2.0.0"], "2.0.0");
        let stale = root.join("codex/1.0.0");
        let install_lock = crate::runtimes::lock_install(root, kind).await.unwrap();
        start_locked(
            state.clone(),
            kind,
            Request {
                action: Action::Update,
                ..request("auto")
            },
            job(&[], Ok(())),
            Mode::Automatic,
            found,
            install_lock,
            None,
        );
        assert!(completed(&state).await.phase == Phase::Succeeded);
        assert!(
            stale.exists(),
            "neither pre- nor post-install pruning should run"
        );

        let install_lock = crate::runtimes::lock_install(root, kind).await.unwrap();
        start_locked(
            state.clone(),
            kind,
            Request {
                action: Action::Update,
                ..request("manual")
            },
            job(&[], Ok(())),
            Mode::Manual,
            found,
            install_lock,
            None,
        );
        assert!(completed(&state).await.phase == Phase::Succeeded);
        assert!(!stale.exists(), "a person's install still cleans up");
        assert!(root.join("codex/2.0.0").exists());
    }

    /// A running install, a background update included, is work no session
    /// shows: the update probe answers 409 until it ends, so an idle host is
    /// not replaced mid-download.
    #[tokio::test]
    async fn a_running_install_holds_the_update_probe() {
        use axum::extract::{Query, State};
        use axum::http::StatusCode;
        let state = state();
        let probe = || async {
            let uri = "/api/v1/sessions?for_update=true".parse().unwrap();
            let query = Query::try_from_uri(&uri).unwrap();
            crate::api::list_sessions(State(state.clone()), query)
                .await
                .status()
        };
        assert_eq!(probe().await, StatusCode::OK);

        let release = Arc::new(tokio::sync::Notify::new());
        let held = release.clone();
        let waiting: Job = Box::new(move |_out, _stop| {
            Box::pin(async move {
                held.notified().await;
                Ok(())
            })
        });
        let install_lock = crate::runtimes::lock_install(&state.managed_root, AgentKind::Codex)
            .await
            .unwrap();
        start_locked(
            state.clone(),
            AgentKind::Codex,
            Request {
                action: Action::Update,
                ..request("held")
            },
            waiting,
            Mode::Automatic,
            found,
            install_lock,
            None,
        );
        assert!(blocks_update(&state));
        assert_eq!(probe().await, StatusCode::CONFLICT);

        release.notify_one();
        assert!(completed(&state).await.phase == Phase::Succeeded);
        assert!(!blocks_update(&state));
        assert_eq!(probe().await, StatusCode::OK);
    }

    /// An install that runs until it is told to stop, then ends as an
    /// install does.
    fn until_stopped() -> Job {
        Box::new(|out, stop| {
            Box::pin(async move {
                out("downloading");
                stop.cancelled().await;
                Err(install::STOPPED.to_string())
            })
        })
    }
    async fn background(state: &Arc<AppState>, id: &str, job: Job) {
        let install_lock = crate::runtimes::lock_install(&state.managed_root, AgentKind::Codex)
            .await
            .unwrap();
        let hold = BackgroundHold::new(state, AgentKind::Codex);
        start_locked(
            state.clone(),
            AgentKind::Codex,
            Request {
                action: Action::Update,
                ..request(id)
            },
            job,
            Mode::Automatic,
            found,
            install_lock,
            Some(hold),
        );
    }

    /// A sign-in wins over an update nobody asked for: the update stops,
    /// leaves no result of its own (the last one stays shown) and lets go
    /// of the install lock. A person's install still makes the sign-in wait.
    #[tokio::test]
    async fn a_sign_in_stops_a_background_update_and_leaves_the_last_result() {
        let state = state();
        let kind = AgentKind::Codex;
        start_job(
            state.clone(),
            kind,
            request("before"),
            job(&[], Ok(())),
            found,
        )
        .await;
        assert!(completed(&state).await.phase == Phase::Succeeded);

        background(&state, "auto", until_stopped()).await;
        assert_eq!(snapshot(&state, kind).unwrap().id, "auto");
        assert!(!blocks_sign_in(&state, kind));
        yield_to_sign_in(&state, kind);
        tokio::time::timeout(Duration::from_secs(10), async {
            while snapshot(&state, kind).unwrap().id != "before" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let p = snapshot(&state, kind).unwrap();
        assert!(p.phase == Phase::Succeeded);
        assert!(lock(&state.agent_auto_updates).is_empty());
        drop(
            crate::runtimes::lock_install(&state.managed_root, kind)
                .await
                .unwrap(),
        );

        // With no earlier result, none is left at all.
        let state = self::state();
        background(&state, "auto", until_stopped()).await;
        yield_to_sign_in(&state, kind);
        tokio::time::timeout(Duration::from_secs(10), async {
            while snapshot(&state, kind).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        // One that fails on its own leaves none either.
        background(&state, "auto", job(&[], Err("the download failed"))).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while snapshot(&state, kind).is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        drop(
            crate::runtimes::lock_install(&state.managed_root, kind)
                .await
                .unwrap(),
        );

        // A person's install: the sign-in waits, and nothing stops it.
        start_job(
            state.clone(),
            kind,
            request("person"),
            until_stopped(),
            found,
        )
        .await;
        assert!(blocks_sign_in(&state, kind));
        yield_to_sign_in(&state, kind);
        assert!(snapshot(&state, kind).unwrap().phase == Phase::Running);
        state.agent_setup.cancel(kind, "person", "Stopping…").ok();
        assert!(completed(&state).await.phase == Phase::Cancelled);
    }

    /// A person who joins a running background update (Update in Settings)
    /// makes it theirs: a sign-in then waits for it like any install.
    #[tokio::test]
    async fn a_background_update_a_person_joins_is_theirs() {
        let state = state();
        let kind = AgentKind::Codex;
        background(&state, "auto", until_stopped()).await;
        assert!(!blocks_sign_in(&state, kind));
        assert_eq!(join(&state, kind, "person").unwrap().id, "auto");
        assert!(blocks_sign_in(&state, kind));
        yield_to_sign_in(&state, kind);
        assert!(snapshot(&state, kind).unwrap().phase == Phase::Running);
        state.agent_setup.cancel(kind, "auto", "Stopping…").ok();
        let p = completed(&state).await;
        assert!(p.phase == Phase::Cancelled && p.id == "auto");
    }

    /// While this daemon's own background update holds the install lock (it
    /// checks the installed copy before it registers), a person's request is
    /// told so; another daemon's lock still reads as another workspace.
    #[tokio::test]
    async fn a_person_meeting_the_background_update_is_told_it_is_updating() {
        let state = state();
        let kind = AgentKind::Codex;
        let message = |response: Response| async move {
            assert_eq!(response.status(), StatusCode::CONFLICT);
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["error"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let held = crate::runtimes::lock_install(&state.managed_root, kind)
            .await
            .unwrap();
        let hold = BackgroundHold::new(&state, kind);
        let refused = start_job(
            state.clone(),
            kind,
            request("person"),
            job(&[], Ok(())),
            found,
        )
        .await;
        assert_eq!(
            message(refused).await,
            "Codex is already updating. Try again when it finishes."
        );
        drop(hold);
        let refused = start_job(
            state.clone(),
            kind,
            request("person"),
            job(&[], Ok(())),
            found,
        )
        .await;
        assert!(message(refused).await.contains("another workspace"));
        drop(held);
    }

    /// The launch saw a newer release, but by the time the install lock is
    /// held nothing managed is there to update: no operation starts.
    #[tokio::test]
    async fn an_automatic_update_without_a_managed_install_starts_nothing() {
        let state = state();
        auto_update(state.clone(), AgentKind::Codex, "test".into(), "9.9.9").await;
        assert!(snapshot(&state, AgentKind::Codex).is_none());
    }

    #[tokio::test]
    async fn output_and_failed_exit_survive_without_a_session() {
        let state = state();
        let response = start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            job(
                &["No space left on device"],
                Err("could not write the download"),
            ),
            found,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let p = completed(&state).await;
        assert!(p.phase == Phase::Failed);
        assert_eq!(p.exit_status, None);
        assert!(p.output.contains("No space left"));
        assert!(p.output.contains("chimaera: could not write the download"));
        assert!(p.message.contains("storage"));
        assert!(state.sessions.list().is_empty());
    }
    #[tokio::test]
    async fn duplicate_requests_join_and_cancel_is_generation_scoped() {
        let state = state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            // Stops only when told to, and cleans up before it ends.
            Box::new(|out, stop| {
                Box::pin(async move {
                    out("started");
                    stop.cancelled().await;
                    out("cleanup");
                    Err("the installation was stopped".to_string())
                })
            }),
            found,
        )
        .await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !snapshot(&state, AgentKind::Codex)
                .unwrap()
                .output
                .contains("started")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("two"),
            job(&["WRONG"], Ok(())),
            found,
        )
        .await;
        assert_eq!(snapshot(&state, AgentKind::Codex).unwrap().id, "one");
        let stale = cancel(State(state.clone()), Path(("codex".into(), "two".into()))).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert!(snapshot(&state, AgentKind::Codex).unwrap().running());
        cancel(State(state.clone()), Path(("codex".into(), "one".into()))).await;
        let p = completed(&state).await;
        assert!(p.phase == Phase::Cancelled);
        assert!(p.output.contains("cleanup"));
    }
    #[tokio::test]
    async fn large_output_is_bounded_and_success_never_claims_authentication() {
        let state = state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            Box::new(|out, _stop| {
                Box::pin(async move {
                    for _ in 0..100 {
                        out(&"x".repeat(1000));
                    }
                    out("end");
                    Ok(())
                })
            }),
            found,
        )
        .await;
        let p = completed(&state).await;
        assert!(p.phase == Phase::Succeeded);
        assert!(p.output.len() <= operation::OUTPUT_LIMIT);
        assert!(p.output.ends_with("end\n"));
        assert!(p.truncated);
        assert!(p.message.contains("have not been checked"));
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            job(&["WRONG"], Err("wrong")),
            found,
        )
        .await;
        assert_eq!(snapshot(&state, AgentKind::Codex).unwrap().output, p.output);
    }
    #[tokio::test]
    async fn a_clean_exit_succeeds_only_once_the_executable_is_found() {
        let state = state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            job(&[], Ok(())),
            found,
        )
        .await;
        let p = completed(&state).await;
        assert!(p.phase == Phase::Succeeded);
        assert_eq!(
            p.verified,
            Some(Verified::Found {
                path: "/fixture/codex".into(),
                version: Some("codex-cli 9.9.9".into())
            })
        );

        let state = self::state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("two"),
            job(&[], Ok(())),
            missing,
        )
        .await;
        let p = completed(&state).await;
        assert!(p.phase == Phase::Failed);
        assert_eq!(p.verified, Some(Verified::Missing));
        assert!(p.message.contains("still can't be found"));

        // A failed installer is never looked for: nothing is verified.
        let state = self::state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("three"),
            job(&[], Err("failed")),
            found,
        )
        .await;
        assert_eq!(completed(&state).await.verified, None);
    }
    #[tokio::test]
    async fn a_shell_that_cannot_answer_reads_as_unchecked_until_a_later_look_finds_it() {
        let state = state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("one"),
            job(&[], Ok(())),
            unchecked,
        )
        .await;
        let p = completed(&state).await;
        assert!(p.phase == Phase::Failed);
        assert!(p.message.contains("took longer than 30 seconds"));
        assert!(matches!(p.verified, Some(Verified::Unchecked { .. })));
        assert_eq!(
            summary(&state, AgentKind::Codex).unwrap()["phase"],
            "failed"
        );

        // A later look that also can't answer changes nothing.
        settle(
            &state,
            AgentKind::Codex,
            &detection(Err("again".into()), Some("again")),
        );
        assert!(snapshot(&state, AgentKind::Codex).unwrap().phase == Phase::Failed);
        // One that finds it confirms the install, wherever it is shown.
        settle(
            &state,
            AgentKind::Codex,
            &detection(Ok("/later/codex".into()), None),
        );
        let p = snapshot(&state, AgentKind::Codex).unwrap();
        assert!(p.phase == Phase::Succeeded);
        assert!(
            matches!(p.verified, Some(Verified::Found { ref path, .. }) if path == std::path::Path::new("/later/codex"))
        );

        // A missing result is a verdict, not a pending check.
        let state = self::state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("two"),
            job(&[], Ok(())),
            missing,
        )
        .await;
        completed(&state).await;
        settle(
            &state,
            AgentKind::Codex,
            &detection(Ok("/later/codex".into()), None),
        );
        assert_eq!(
            snapshot(&state, AgentKind::Codex).unwrap().verified,
            Some(Verified::Missing)
        );

        // A later look that completes and finds nothing settles it as
        // missing: the way on is another install, not another check.
        let state = self::state();
        start_job(
            state.clone(),
            AgentKind::Codex,
            request("three"),
            job(&[], Ok(())),
            unchecked,
        )
        .await;
        completed(&state).await;
        settle(
            &state,
            AgentKind::Codex,
            &detection(Err("codex not found".into()), None),
        );
        let p = snapshot(&state, AgentKind::Codex).unwrap();
        assert!(p.phase == Phase::Failed);
        assert_eq!(p.verified, Some(Verified::Missing));
        assert!(p.message.contains("still can't be found"));
    }
    #[tokio::test]
    async fn a_cancel_before_the_start_runs_nothing() {
        let state = state();
        let progress = Progress {
            id: "one".into(),
            action: Action::Install,
            phase: Phase::Running,
            workspace_id: Some("test".into()),
            started_at: 0,
            exit_status: None,
            message: String::new(),
            output: String::new(),
            truncated: false,
            verified: None,
            automatic: false,
            yielded: false,
        };
        let Ok(op) = state.agent_setup.start(AgentKind::Codex, progress) else {
            panic!("nothing else is running for this agent");
        };
        assert!(state
            .agent_setup
            .cancel(AgentKind::Codex, "one", "Stopping the installer…")
            .is_ok());
        let (phase, _, message) = run(&op, job(&["RAN"], Ok(()))).await;
        assert!(phase == Phase::Cancelled);
        assert!(message.contains("before it started"));
        assert!(!op.snapshot().output.contains("RAN"));
    }
    #[test]
    fn a_windows_failure_gets_the_same_hints() {
        assert!(
            failure_hint("There is not enough space on the disk. (os error 112)")
                .contains("Not enough storage")
        );
        assert!(failure_hint("Access is denied. (os error 5)").contains("could not access a file"));
    }
    #[test]
    fn incompatible_libraries_do_not_offer_an_unhelpful_retry() {
        assert!(failure_hint("libc.so.6: GLIBC_2.28 not found")
            .contains("Reinstalling the same release will not fix it"));
    }
}
