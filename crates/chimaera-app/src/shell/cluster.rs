//! Clusters in the native shell: the `cluster_*` commands behind the cluster
//! page. You start Slurm **jobs**, and open **workspaces** inside them; a
//! workspace keeps its chats in its own folder, so it moves between jobs.
//! Also here: workspace windows (one per open workspace), the notifications
//! that tell the user when a job is ready, about to end, or gone, and windows
//! following a workspace that moved to another job.
//!
//! Nothing here keeps anything running on a cluster's login node. Every call
//! is a short ssh exec through the ControlMaster (`chimaera_remote::cluster`)
//! or a request to the job's own job-host over a plain `ssh -L`; the only
//! long-lived things are this process's own forwards to the user's jobs and,
//! for partitions that take only interactive jobs, the foreground `srun` the
//! user asked for — both end with this app.
//!
//! Ports and tokens never reach a page: the overview's endpoints stay here,
//! and a workspace window's URL is the only carrier of its token.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chimaera_core::cluster::HostedState;
use chimaera_core::slurm::LaunchSpec;
use chimaera_remote::cluster::{
    self, ClusterOverview, HostOpen, JobStart, StartOutcome, StartRefused, StartUnclear,
};
use chimaera_remote::RemoteHome;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

use super::connect::{do_connect, emit_host_status, state_for, with_hosts, HostState, HostStatus};
use super::restore::open_compute_window;
use super::{authorize_scope_origin, lock, Shell};
use crate::windows::{ComputeScope, WindowRecord};

/// Live, per-cluster state of this process.
#[derive(Default)]
pub(crate) struct ClusterLive {
    /// What the last connect found (None until a connect ran this process).
    pub(crate) info: Option<ClusterInfo>,
    /// Open workspaces' chimaeras, from the last overview.
    endpoints: HashMap<String, cluster::Endpoint>,
    /// Running jobs' job-hosts, from the last overview.
    hosts: HashMap<String, cluster::HostEndpoint>,
    ws_names: HashMap<String, String>,
    /// Last seen state per job — the notification diff.
    last_jobs: HashMap<String, &'static str>,
    /// Last seen job per open workspace — a window follows its workspace.
    last_ws: HashMap<String, String>,
    /// Workspaces on their way from the job in `last_ws` to another (a move,
    /// or a job continuing in a new one): their windows wait, then follow.
    moving: HashSet<String>,
    /// When this app last opened each workspace's window (see [`OPEN_GRACE`]).
    opened_at: HashMap<String, Instant>,
    /// Workspaces this app added to a waiting job's start list, as
    /// (job, workspace): opened through its job-host once it runs, in case
    /// it read its record just before the change.
    queued_opens: HashSet<(String, String)>,
    /// One notification per (kind, job).
    notified: HashSet<String>,
    /// Accounting questions about each ended job (see [`may_ask_end`]).
    end_asks: HashMap<String, EndAsk>,
    /// Each job's Slurm id as last seen. An attached job's record never has
    /// one (srun starts it), yet its windows are keyed by it — so once it
    /// leaves the queue, only this still knows which windows were its.
    slurm_ids: HashMap<String, String>,
    /// Folder browsing and job launch share one staged executable per host.
    binary: std::sync::Arc<ClusterBinary>,
    /// The background watcher is running.
    watching: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ClusterInfo {
    pub(crate) scheduler: chimaera_core::slurm::Scheduler,
    pub(crate) login_daemon: Option<chimaera_remote::LoginDaemon>,
}

/// The accounting questions asked about one ended job's end reason.
#[derive(Clone, Copy, Debug, Default)]
struct EndAsk {
    tries: u32,
    last: Option<Instant>,
    /// Accounting answered and the reason is recorded: never ask again.
    settled: bool,
}

/// At most this many accounting questions per ended job. Accounting lags
/// the queue by seconds to minutes, so an early answer is "still running"
/// (nothing recorded); later overviews ask again.
const END_ASK_TRIES: u32 = 10;

/// Whether an overview may ask accounting how a job ended now: once settled
/// never, otherwise at most once per queue floor and [`END_ASK_TRIES`] in
/// all — so a job whose accounting never settles costs a bounded few execs.
fn may_ask_end(ask: Option<&EndAsk>, now: Instant) -> bool {
    ask.is_none_or(|ask| {
        !ask.settled
            && ask.tries < END_ASK_TRIES
            && ask
                .last
                .is_none_or(|last| now.saturating_duration_since(last) >= cluster::SQUEUE_FLOOR)
    })
}

/// How long a window just opened is taken as open whatever the cluster
/// folder says: a manifest written on the compute node can take a minute to
/// show on the login node (the shared filesystem's attribute cache).
const OPEN_GRACE: Duration = Duration::from_secs(120);

/// How often a job that has a node but whose job-host isn't up yet is
/// looked at (its record, not the queue).
const STARTING_CHECK: Duration = Duration::from_secs(15);

fn home() -> RemoteHome {
    RemoteHome::current()
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// A workspace window's tunnel key: one per open workspace (a job may host
/// several), naming the job so a move is a new key.
fn ws_key(alias: &str, slurm_job_id: &str, wid: &str) -> String {
    format!("{alias}#job{slurm_job_id}~{wid}")
}

/// A job-host's tunnel key.
fn host_key(alias: &str, jid: &str) -> String {
    format!("{alias}#host{jid}")
}

fn valid_ws(id: &str) -> Result<(), String> {
    if chimaera_core::cluster::valid_workspace_id(id) {
        Ok(())
    } else {
        Err("unknown workspace".to_string())
    }
}

fn valid_job(id: &str) -> Result<(), String> {
    if chimaera_core::cluster::valid_job_id(id) {
        Ok(())
    } else {
        Err("unknown job".to_string())
    }
}

/// Make sure this process has probed `alias` (the scheduler and the PATH it
/// lives on) and holds its ControlMaster — a connect, which on a cluster
/// starts nothing.
async fn ensure_cluster(app: &AppHandle, alias: &str) -> Result<(), String> {
    if chimaera_remote::scheduler_of(alias).is_some_and(|s| s.kind.is_cluster()) {
        return Ok(());
    }
    do_connect(app, alias.to_string(), false).await?;
    match chimaera_remote::scheduler_of(alias) {
        Some(s) if s.kind == chimaera_core::slurm::Scheduler::Slurm => Ok(()),
        Some(s) if s.kind.is_cluster() => Err(format!(
            "{alias} runs {}; jobs are only supported on Slurm so far",
            s.kind.tag()
        )),
        _ => Err(format!("{alias} has no batch scheduler on its login PATH")),
    }
}

/// How a job ended, as a sentence.
fn ended_sentence(state: &str) -> &'static str {
    match state {
        "TIMEOUT" => "It hit its time limit.",
        "CANCELLED" => "It was cancelled.",
        "FAILED" => "It failed.",
        "PREEMPTED" => "It was preempted.",
        "NODE_FAIL" => "Its node failed.",
        "OUT_OF_MEMORY" => "It ran out of memory.",
        "COMPLETED" => "It finished.",
        _ => "It ended.",
    }
}

fn toast(alias: &str, jid: &str, kind: &str, title: String, job_name: &str, body: String) {
    crate::notify::post(crate::notify::Toast {
        // Not a `chimaera` route id: a click just brings the app forward.
        id: format!("cluster-{alias}-{jid}-{kind}"),
        #[cfg(target_os = "macos")]
        thread: format!("cluster/{alias}"),
        title,
        subtitle: job_name.to_string(),
        body,
        sound: None,
    });
}

/// Time left as a notification says it: "1 hour", "9 minutes", "1 minute".
fn left_words(ms: u64) -> String {
    let mins = ms.div_ceil(60_000).max(1);
    match mins {
        60.. => "1 hour".to_string(),
        1 => "1 minute".to_string(),
        n => format!("{n} minutes"),
    }
}

/// "crc is", "crc and atlas are", "3 workspaces are".
fn ready_words(names: &[String]) -> String {
    match names {
        [] => "Open a workspace in it.".to_string(),
        [one] => format!("{one} is ready to open."),
        [a, b] => format!("{a} and {b} are ready to open."),
        more => format!("{} workspaces are ready to open.", more.len()),
    }
}

/// Close a tunnel by key and tell its window(s) why.
async fn end_tunnel(app: &AppHandle, key: String, reason: &str) {
    let shell = app.state::<Shell>();
    let tunnel = shell.compute_tunnels.lock().await.remove(&key);
    lock(&shell.unhealthy_tunnels).remove(&key);
    if let Some(t) = tunnel {
        t.close().await;
    }
    emit_host_status(
        app,
        HostStatus {
            alias: key,
            status: "ended",
            local_port: None,
            token: None,
            error: None,
            reason: Some(reason.to_string()),
            build: None,
            node: None,
        },
    );
}

/// Take a fresh overview into this process's state: endpoints, the
/// notification diff, windows of workspaces that closed, moved or whose job
/// ended, one accounting question per ended job, and the watcher when
/// anything is still alive.
async fn absorb(app: &AppHandle, alias: &str, ov: &ClusterOverview) {
    let shell = app.state::<Shell>();
    // (window key, reason) to end; (wid, new endpoint) to follow.
    let mut ended: Vec<(String, String)> = Vec::new();
    let mut moved: Vec<(String, String, cluster::Endpoint)> = Vec::new();
    let mut ask_end: Vec<chimaera_core::cluster::JobRecord> = Vec::new();
    // (job, workspace) this app queued while the job waited: open them now.
    let mut ensure_open: Vec<(String, String)> = Vec::new();
    let mut live = false;
    {
        let mut clusters = lock(&shell.clusters);
        let c = clusters.entry(alias.to_string()).or_default();
        c.endpoints = ov.endpoints.clone();
        c.hosts = ov.hosts.clone();
        for w in &ov.workspaces {
            c.ws_names.insert(w.id.clone(), w.name.clone());
        }
        for j in &ov.jobs {
            if let Some(id) = &j.slurm_job_id {
                c.slurm_ids.insert(j.id.clone(), id.clone());
            }
        }
        for (jid, h) in &ov.hosts {
            c.slurm_ids
                .entry(jid.clone())
                .or_insert_with(|| h.slurm_job_id.clone());
        }
        c.slurm_ids
            .retain(|jid, _| ov.jobs.iter().any(|j| &j.id == jid));
        let slurm_ids = c.slurm_ids.clone();
        let slurm_of = |jid: &str| slurm_ids.get(jid).cloned().unwrap_or_default();
        // How a job's windows are told it ended: "stopped" for the user's
        // stop, else Slurm's word.
        let end_reason = |jid: &str| {
            ov.jobs
                .iter()
                .find(|j| j.id == jid)
                .map(|j| {
                    if j.stopped_by_user {
                        "stopped".to_string()
                    } else {
                        j.ended.clone().unwrap_or_else(|| "ENDED".into())
                    }
                })
                .unwrap_or_else(|| "ENDED".into())
        };
        // Where each workspace waits to open (a job continuing another opens
        // its workspaces once that one lets go).
        let queued_in: HashMap<&str, &str> = ov
            .workspaces
            .iter()
            .filter(|w| w.state == "queued")
            .filter_map(|w| Some((w.id.as_str(), w.job.as_deref()?)))
            .collect();
        let heading_elsewhere = |moving: &HashSet<String>, wid: &str, from: &str| {
            moving.contains(wid) || queued_in.get(wid).is_some_and(|to| *to != from)
        };
        for j in &ov.jobs {
            live |= j.state != "ended";
            let prev = c.last_jobs.insert(j.id.clone(), j.state);
            let names: Vec<String> = ov
                .workspaces
                .iter()
                .filter(|w| w.job.as_deref() == Some(j.id.as_str()))
                .map(|w| w.name.clone())
                .collect();
            if j.state == "running" && !j.stopping {
                let queued: Vec<String> = c
                    .queued_opens
                    .iter()
                    .filter(|(jid, _)| jid == &j.id)
                    .map(|(_, wid)| wid.clone())
                    .collect();
                for wid in queued {
                    c.queued_opens.remove(&(j.id.clone(), wid.clone()));
                    ensure_open.push((j.id.clone(), wid));
                }
                if prev.is_some_and(|p| p != "running")
                    && c.notified.insert(format!("ready:{}", j.id))
                {
                    toast(
                        alias,
                        &j.id,
                        "ready",
                        format!("Your job on {alias} is ready"),
                        &j.name,
                        ready_words(&names),
                    );
                }
                if let Some(end) = j.ends_at_ms {
                    let left = end.saturating_sub(ov.now_ms);
                    // A mark is news only for a job longer than it: a
                    // 30-minute job isn't told "an hour left" as it starts.
                    let walltime = chimaera_core::slurm::parse_duration(&j.spec.time)
                        .map(|d| d.as_millis() as u64);
                    let crosses = |mark: u64| walltime.is_none_or(|w| w > mark);
                    let body = if j.attached {
                        "It stops then. Start a new job to keep working.".to_string()
                    } else {
                        "Continue in a new job to keep working.".to_string()
                    };
                    let mark = if left < 10 * 60_000 && crosses(10 * 60_000) {
                        Some("10m")
                    } else if left < 60 * 60_000 && crosses(60 * 60_000) {
                        Some("1h")
                    } else {
                        None
                    };
                    if let Some(mark) = mark {
                        if c.notified.insert(format!("{mark}:{}", j.id)) {
                            toast(
                                alias,
                                &j.id,
                                mark,
                                format!("Your job on {alias} ends in {}", left_words(left)),
                                &j.name,
                                body,
                            );
                        }
                    }
                }
            }
            if j.state == "ended" {
                if prev.is_some_and(|p| p != "ended") {
                    let state = j.ended.clone().unwrap_or_else(|| "ENDED".into());
                    if !j.stopped_by_user && c.notified.insert(format!("ended:{}", j.id)) {
                        toast(
                            alias,
                            &j.id,
                            "ended",
                            format!("Your job on {alias} stopped"),
                            &j.name,
                            format!("{} Chats are saved.", ended_sentence(&state)),
                        );
                    }
                    let reason = end_reason(&j.id);
                    // Every window of a workspace this job held — except one
                    // on its way to another job (told below; it follows).
                    let slurm = slurm_of(&j.id);
                    for (wid, jid) in c.last_ws.iter() {
                        if jid == &j.id && !heading_elsewhere(&c.moving, wid, jid) {
                            ended.push((ws_key(alias, &slurm, wid), reason.clone()));
                        }
                    }
                    ended.push((host_key(alias, &j.id), reason));
                }
                let now = Instant::now();
                if j.ended.is_none()
                    && !j.stopped_by_user
                    && may_ask_end(c.end_asks.get(&j.id), now)
                {
                    let ask = c.end_asks.entry(j.id.clone()).or_default();
                    ask.tries += 1;
                    ask.last = Some(now);
                    if let Some(r) = ov.records.get(&j.id) {
                        // An attached job's record learns its Slurm id here,
                        // so accounting can say how it ended.
                        let mut r = r.clone();
                        if r.slurm_job_id.is_none() {
                            r.slurm_job_id = slurm_ids.get(&j.id).cloned();
                        }
                        ask_end.push(r);
                    }
                }
            }
        }
        // Workspaces that left the job a window shows: moved (open in
        // another job now — the window follows), on their way there (the
        // window says so and waits), closed or failed (its job still runs),
        // or a move that never arrived.
        let now_open: HashMap<String, String> = ov
            .workspaces
            .iter()
            .filter(|w| w.state == "open")
            .filter_map(|w| Some((w.id.clone(), w.job.clone()?)))
            .collect();
        let mut next_ws = now_open.clone();
        let before: Vec<(String, String)> = c
            .last_ws
            .iter()
            .map(|(w, j)| (w.clone(), j.clone()))
            .collect();
        for (wid, old_job) in before {
            let old_running = ov
                .jobs
                .iter()
                .any(|j| j.id == old_job && j.state != "ended");
            let key = ws_key(alias, &slurm_of(&old_job), &wid);
            let told_moving = format!("moving:{wid}:{old_job}");
            match now_open.get(&wid) {
                Some(new_job) if new_job != &old_job => {
                    c.notified.remove(&told_moving);
                    if let Some(e) = ov.endpoints.get(&wid) {
                        moved.push((wid.clone(), slurm_of(&old_job), e.clone()));
                    }
                }
                Some(_) => {}
                None if heading_elsewhere(&c.moving, &wid, &old_job) => {
                    next_ws.insert(wid.clone(), old_job.clone());
                    if c.notified.insert(told_moving) {
                        ended.push((key, "moving".into()));
                    }
                }
                None if old_running
                    && c.opened_at
                        .get(&wid)
                        .is_some_and(|at| at.elapsed() < OPEN_GRACE) =>
                {
                    next_ws.insert(wid.clone(), old_job.clone());
                }
                None if old_running => {
                    let failed = ov
                        .workspaces
                        .iter()
                        .any(|w| w.id == wid && w.failed.is_some());
                    let why = if failed { "workspace-failed" } else { "closed" };
                    ended.push((key, why.into()));
                }
                None if c.notified.remove(&told_moving) => {
                    // Its new job never opened it (stopped, or it ended).
                    ended.push((key, end_reason(&old_job)));
                }
                None => {}
            }
        }
        c.last_ws = next_ws;
    }
    for (key, reason) in ended {
        end_tunnel(app, key, &reason).await;
    }
    for (wid, old_slurm, endpoint) in moved {
        follow_move(app, alias, &wid, &old_slurm, &endpoint).await;
    }
    for (jid, wid) in ensure_open {
        let Some(endpoint) = ov.hosts.get(&jid).cloned() else {
            continue;
        };
        let app = app.clone();
        let alias = alias.to_string();
        // Idempotent at job-host (already opening = fine); in the
        // background, and never a window — windows open only on a click.
        tauri::async_runtime::spawn(async move {
            let opened = match host_forward(&app, &alias, &jid, &endpoint).await {
                Ok((port, token)) => cluster::host_open(port, &token, &wid).await.map_err(err),
                Err(e) => Err(e),
            };
            if let Err(e) = opened {
                tracing::warn!("{alias}: opening {wid} in {jid} as queued: {e}");
            }
            let _ = app.emit("cluster-changed", json!({ "alias": alias }));
        });
    }
    if !ask_end.is_empty() {
        let app = app.clone();
        let alias = alias.to_string();
        tauri::async_runtime::spawn(async move {
            for rec in ask_end {
                match cluster::record_end(&alias, home(), &rec).await {
                    Ok(Some(_)) => {
                        let shell = app.state::<Shell>();
                        let mut clusters = lock(&shell.clusters);
                        if let Some(ask) = clusters
                            .get_mut(&alias)
                            .and_then(|c| c.end_asks.get_mut(&rec.id))
                        {
                            ask.settled = true;
                        }
                    }
                    // Accounting still calls it live: the next overview
                    // past the floor asks again.
                    Ok(None) => {
                        tracing::debug!("{alias}: accounting has not settled job {}", rec.id)
                    }
                    Err(e) => tracing::debug!("could not ask how {alias}'s job ended: {e:#}"),
                }
            }
            let _ = app.emit("cluster-changed", json!({ "alias": alias }));
        });
    }
    if live {
        ensure_watcher(app, alias);
    }
}

/// A workspace that a window shows moved to another job: open its window
/// there, then close the old one (whose chimaera already let go).
async fn follow_move(
    app: &AppHandle,
    alias: &str,
    wid: &str,
    old_slurm: &str,
    endpoint: &cluster::Endpoint,
) {
    let shell = app.state::<Shell>();
    let old_key = ws_key(alias, old_slurm, wid);
    let label = super::commands::find_by_alias(&shell.windows, &old_key);
    let name = {
        let clusters = lock(&shell.clusters);
        clusters
            .get(alias)
            .and_then(|c| c.ws_names.get(wid).cloned())
            .unwrap_or_else(|| "workspace".into())
    };
    let tunnel = shell.compute_tunnels.lock().await.remove(&old_key);
    if let Some(t) = tunnel {
        t.close().await;
    }
    if label.is_some() {
        if let Err(e) = open_ws_window(app, alias, wid, endpoint, &name).await {
            tracing::warn!("{alias}/{wid}: opening its window in the new job: {e}");
        }
    }
    if let Some(win) = label.and_then(|l| app.get_webview_window(&l)) {
        let _ = win.close();
    }
}

/// Watch a cluster while a job this app knows of is alive: the queue at most
/// once a minute while a job waits, a starting job's record every 15 s (no
/// queue question), every five minutes while jobs only run (woken at the
/// end-of-job marks; an early end — failure, preemption — still gets told),
/// and not at all once nothing is alive. It ends with the app.
fn ensure_watcher(app: &AppHandle, alias: &str) {
    let shell = app.state::<Shell>();
    {
        let mut clusters = lock(&shell.clusters);
        let c = clusters.entry(alias.to_string()).or_default();
        if c.watching {
            return;
        }
        c.watching = true;
    }
    let app = app.clone();
    let alias = alias.to_string();
    tauri::async_runtime::spawn(async move {
        let mut interval = cluster::SQUEUE_FLOOR;
        let mut failures = 0u32;
        loop {
            tokio::time::sleep(interval).await;
            let mut ov = match cluster::overview(&alias, home()).await {
                Ok(ov) => {
                    failures = 0;
                    ov
                }
                Err(e) => {
                    failures += 1;
                    tracing::debug!("cluster watch {alias}: {e:#}");
                    if failures >= 5 {
                        break;
                    }
                    interval = Duration::from_secs(300);
                    continue;
                }
            };
            overlay_live(&app, &alias, &mut ov).await;
            absorb(&app, &alias, &ov).await;
            let _ = app.emit("cluster-changed", json!({ "alias": alias }));
            let starting = ov.jobs.iter().any(|j| j.state == "starting");
            let waiting = ov.jobs.iter().any(|j| j.state == "waiting" || j.stopping);
            let alive = ov.jobs.iter().any(|j| j.state != "ended");
            if !alive {
                break;
            }
            // A job with a node is usable the moment its job-host writes its
            // record — a file read, not a scheduler question (the overview
            // asks the queue at most once a minute whatever we do), so
            // "ready" comes within seconds of it.
            interval = if starting {
                STARTING_CHECK
            } else if waiting {
                cluster::SQUEUE_FLOOR
            } else {
                Duration::from_secs(300)
            };
            // Wake at the next "ends in 1 hour / 10 minutes" mark, so the
            // notice comes when it says.
            for end in ov
                .jobs
                .iter()
                .filter(|j| j.state == "running" && !j.stopping)
                .filter_map(|j| j.ends_at_ms)
            {
                for mark in [60 * 60_000, 10 * 60_000] {
                    let at = end.saturating_sub(mark);
                    if at > ov.now_ms {
                        let wait = Duration::from_millis(at - ov.now_ms + 5_000);
                        interval = interval.min(wait.max(cluster::SQUEUE_FLOOR));
                    }
                }
            }
        }
        let shell = app.state::<Shell>();
        let mut clusters = lock(&shell.clusters);
        if let Some(c) = clusters.get_mut(&alias) {
            c.watching = false;
        }
    });
}

/// An overview, clearing a wedged ControlMaster once (after laptop sleep
/// the master often survives its dead link and every exec queues on it).
async fn fresh_overview(alias: &str) -> Result<ClusterOverview, String> {
    match cluster::overview(alias, home()).await {
        Ok(ov) => Ok(ov),
        Err(first) => {
            if chimaera_remote::clear_wedged_master(alias, 15).await {
                cluster::overview(alias, home()).await.map_err(err)
            } else {
                Err(err(first))
            }
        }
    }
}

/// A fresh overview with each running job's own word on what it holds.
async fn live_overview(app: &AppHandle, alias: &str) -> Result<ClusterOverview, String> {
    let mut ov = fresh_overview(alias).await?;
    overlay_live(app, alias, &mut ov).await;
    Ok(ov)
}

/// Ask the job-host of every running job this app already holds a forward
/// to (a read never builds one) what it holds — opening, open, closing,
/// failed, and its working agents. The cluster folder can show an open or a
/// close on the login node a minute late; job-host can't.
async fn overlay_live(app: &AppHandle, alias: &str, ov: &mut ClusterOverview) {
    let shell = app.state::<Shell>();
    let held: Vec<(String, u16, String)> = {
        let tunnels = shell.compute_tunnels.lock().await;
        ov.hosts
            .iter()
            .filter_map(|(jid, h)| {
                let t = tunnels.get(&host_key(alias, jid))?;
                Some((jid.clone(), t.local_port, h.token.clone()))
            })
            .collect()
    };
    // All at once, each briefly: one job's dead forward must not hold up
    // every page and every Open behind it.
    let mut asks = tokio::task::JoinSet::new();
    for (jid, port, token) in held {
        asks.spawn(async move {
            let status =
                tokio::time::timeout(Duration::from_secs(4), cluster::host_status(port, &token))
                    .await;
            (jid, status)
        });
    }
    while let Some(done) = asks.join_next().await {
        if let Ok((jid, Ok(Ok(status)))) = done {
            cluster::apply_hosting(ov, &jid, &status);
        }
    }
}

/// The overview as a page gets it: no endpoints. A waiting job's start
/// estimate rides its row from the overview's own queue read (no per-job
/// scheduler question).
async fn page_overview(app: &AppHandle, alias: &str) -> Result<serde_json::Value, String> {
    let ov = live_overview(app, alias).await?;
    absorb(app, alias, &ov).await;
    serde_json::to_value(&ov).map_err(|e| e.to_string())
}

#[tauri::command]
pub(super) async fn cluster_overview(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
) -> Result<serde_json::Value, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    page_overview(&app, &alias).await
}

#[tauri::command]
pub(super) async fn cluster_facts(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    refresh: Option<bool>,
) -> Result<chimaera_core::cluster::ClusterFacts, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    cluster::facts(&alias, refresh.unwrap_or(false))
        .await
        .map_err(err)
}

#[tauri::command]
pub(super) async fn cluster_add_workspace(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    path: String,
    name: String,
) -> Result<chimaera_core::cluster::ClusterWorkspace, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    let ws = cluster::add_workspace(&alias, home(), &path, &name)
        .await
        .map_err(err)?;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(ws)
}

#[tauri::command]
pub(super) async fn cluster_remove_workspace(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_ws(&workspace_id)?;
    ensure_cluster(&app, &alias).await?;
    cluster::remove_workspace(&alias, home(), &workspace_id)
        .await
        .map_err(err)?;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// One folder's subfolders, for choosing a workspace (the folder picker).
#[tauri::command]
pub(super) async fn cluster_list_dir(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    path: String,
) -> Result<chimaera_core::cluster::DirListing, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    ensure_binary(&app, &alias, false).await?;
    cluster::list_dir(&alias, home(), &path).await.map_err(err)
}

#[derive(Default)]
struct ClusterBinary {
    ready: tokio::sync::Mutex<bool>,
}

impl ClusterBinary {
    /// A picker can request the next directory while the first is still
    /// copying. Keep the lock through verification and rename: executing
    /// chimaera.new while another upload writes it fails with ETXTBSY.
    async fn ensure(
        &self,
        recheck: bool,
        install: impl std::future::Future<Output = Result<(), String>>,
    ) -> Result<(), String> {
        let mut ready = self.ready.lock().await;
        if *ready && !recheck {
            return Ok(());
        }
        *ready = false;
        install.await?;
        *ready = true;
        Ok(())
    }
}

pub(super) async fn ensure_binary(
    app: &AppHandle,
    alias: &str,
    recheck: bool,
) -> Result<(), String> {
    let shell = app.state::<Shell>();
    let binary = lock(&shell.clusters)
        .entry(alias.to_string())
        .or_default()
        .binary
        .clone();
    // Boxed: the copy's future would otherwise sit, twice over, inside every
    // future that browses a folder or starts a job.
    binary
        .ensure(recheck, Box::pin(install_binary(app, alias)))
        .await
}

async fn install_binary(app: &AppHandle, alias: &str) -> Result<(), String> {
    let entry = {
        let alias = alias.to_string();
        with_hosts(move |hosts| Ok(hosts.get(&alias))).await?
    };
    let progress_app = app.clone();
    let progress_alias = alias.to_string();
    let reported = std::sync::atomic::AtomicBool::new(false);
    let installed = cluster::ensure_cluster_binary(
        alias,
        home(),
        entry.and_then(|e| e.binary).as_deref(),
        &|phase| {
            let label = match phase {
                chimaera_remote::Phase::Downloading { .. } => "downloading",
                chimaera_remote::Phase::Installing { .. } => "installing",
                _ => return,
            };
            reported.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = progress_app.emit(
                "connect-progress",
                json!({ "alias": progress_alias, "phase": label }),
            );
        },
    )
    .await;
    // A connect's progress line ends with its host-status; this one has none,
    // so it says it's over (or the Home row reads "installing…" for good).
    if reported.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = app.emit(
            "connect-progress",
            json!({ "alias": alias, "phase": "done" }),
        );
    }
    installed.map_err(err)
}

/// Submit a job (or hold it in the foreground) and translate the outcome for
/// the page. A refusal is an answer, not an error: its words are the
/// cluster's own, and what it teaches is remembered.
#[allow(clippy::too_many_arguments)] // one per start-sheet field
async fn submit_job(
    app: &AppHandle,
    alias: &str,
    name: Option<&str>,
    spec: &LaunchSpec,
    open: &[String],
    run_startup: &str,
    attached: bool,
    replaces: Option<&str>,
    save_as: Option<&str>,
) -> Result<serde_json::Value, String> {
    let spec = spec.clone().normalized();
    spec.validate()?;
    let (config, _) = cluster::read_config(alias, home()).await.map_err(err)?;
    let facts = cluster::facts(alias, false).await.map_err(err)?;
    ensure_binary(app, alias, false).await?;
    let req = JobStart {
        name,
        spec: &spec,
        open,
        run_startup,
        attached,
        replaces,
        facts: &facts,
    };
    let outcome = match cluster::start_job(alias, home(), &config, &req).await {
        Ok(outcome) => outcome,
        // The start may have run: read what it left instead of failing (a
        // job the page then offers to start again would be a duplicate).
        Err(e) if e.downcast_ref::<StartUnclear>().is_some() => {
            let unclear = e.downcast_ref::<StartUnclear>().expect("checked above");
            tracing::warn!(
                "{alias}: start of {} unclear: {}",
                unclear.job,
                unclear.message
            );
            let recovered = cluster::recover_start(alias, home(), &unclear.job).await;
            settle_unclear_start(recovered, unclear)?
        }
        Err(e) => {
            return match e.downcast_ref::<StartRefused>() {
                Some(refused) => {
                    if let Err(e) = cluster::learn_refusal(
                        alias,
                        home(),
                        spec.partition.as_deref(),
                        refused.kind,
                    )
                    .await
                    {
                        tracing::debug!("could not remember what {alias} refused: {e:#}");
                    }
                    Ok(json!({
                        "kind": "refused",
                        "message": refused.message,
                        "refusal": refused.kind,
                    }))
                }
                None => Err(err(e)),
            };
        }
    };
    if let Err(e) = cluster::remember_spec(alias, home(), &spec, save_as).await {
        tracing::debug!("could not remember the setup on {alias}: {e:#}");
    }
    let answer = match outcome {
        StartOutcome::Submitted { job, slurm_job_id } => {
            json!({ "kind": "submitted", "job": job, "slurm_job_id": slurm_job_id })
        }
        StartOutcome::Attached { job, job_name } => {
            let child =
                cluster::spawn_attached(alias, home(), &job, &spec, &job_name, facts.gpu_flag)
                    .await
                    .map_err(err)?;
            hold_attached(app, alias, &job, child);
            json!({ "kind": "attached", "job": job })
        }
    };
    {
        let shell = app.state::<Shell>();
        let mut clusters = lock(&shell.clusters);
        // Seen waiting from the start, so the ready notification fires.
        if let Some(job) = answer.get("job").and_then(|j| j.as_str()) {
            clusters
                .entry(alias.to_string())
                .or_default()
                .last_jobs
                .insert(job.to_string(), "waiting");
        }
    }
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    ensure_watcher(app, alias);
    Ok(answer)
}

/// What the page hears about a start whose outcome was unclear, from what
/// the job's folder says: a recorded job is a start like any other; nothing
/// submitted says so (starting again is safe); still unclear keeps the
/// original message, which points at the list (never a resubmit).
fn settle_unclear_start(
    recovered: anyhow::Result<Option<StartOutcome>>,
    unclear: &StartUnclear,
) -> Result<StartOutcome, String> {
    match recovered {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => Err(format!(
            "the job didn't reach the cluster ({}); nothing was submitted, so start it again",
            unclear.message
        )),
        Err(e) => {
            tracing::warn!("could not recover the start of {}: {e:#}", unclear.job);
            Err(unclear.message.clone())
        }
    }
}

/// Hold an attached job in the foreground for as long as this app runs (or
/// until the user stops it). Dropping the child — app quit included — ends
/// the job.
/// An attached job's hold: its ssh (`srun` in the foreground on the login
/// node). `stop` ends it from a running app; at quit, its pid does. Over the
/// relay transport the job is a stream on the host's one connection and has
/// no pid of its own: at quit that connection is closed instead.
pub(crate) struct Attached {
    stop: tokio::sync::oneshot::Sender<()>,
    pid: Option<u32>,
    /// A stream on the host's relay connection: closing it ends the job.
    on_relay: bool,
}

fn hold_attached(app: &AppHandle, alias: &str, jid: &str, mut child: chimaera_remote::RemoteChild) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let shell = app.state::<Shell>();
    let key = (alias.to_string(), jid.to_string());
    let held = Attached {
        stop: tx,
        pid: child.id(),
        on_relay: child.rides_relay_connection(),
    };
    if let Some(old) = lock(&shell.attached_jobs).insert(key.clone(), held) {
        let _ = old.stop.send(());
    }
    let app = app.clone();
    let alias = alias.to_string();
    let jid = jid.to_string();
    tauri::async_runtime::spawn(async move {
        let output = cluster::attached_output(&mut child, false);
        let ended_itself = tokio::select! {
            status = child.wait() => Some(status),
            _ = rx => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
        };
        let shell = app.state::<Shell>();
        lock(&shell.attached_jobs).remove(&key);
        // Ended on its own before it was ever seen running: it never got a
        // node — say why, in Slurm's words (a job that ran is the watcher's
        // to report).
        if let Some(status) = ended_itself {
            let never_ran = lock(&shell.clusters)
                .get(&alias)
                .and_then(|c| c.last_jobs.get(&jid).copied())
                .is_none_or(|s| s == "waiting");
            let lines: Vec<String> = output
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .cloned()
                .collect();
            tracing::warn!(%alias, job = %jid, ?status, "attached job ended: {}", lines.join(" | "));
            if never_ran {
                let why = lines
                    .iter()
                    .rev()
                    .find(|l| l.contains("error") || l.contains("srun"))
                    .or(lines.last())
                    .cloned()
                    .unwrap_or_else(|| "The connection to the cluster ended.".into());
                toast(
                    &alias,
                    &jid,
                    "nostart",
                    format!("Your job on {alias} didn't start"),
                    "",
                    why,
                );
            }
        }
        cluster::invalidate_queue(&alias);
        let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    });
}

/// Start a job. `open` lists the workspaces to open once it runs.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // the page's start sheet, one field each
pub(super) async fn cluster_start_job(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    spec: LaunchSpec,
    open: Vec<String>,
    run_startup: String,
    name: Option<String>,
    save_as: Option<String>,
    attached: bool,
) -> Result<serde_json::Value, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    for w in &open {
        valid_ws(w)?;
    }
    ensure_cluster(&app, &alias).await?;
    tracing::info!(
        "ipc: cluster_start_job {alias} (opens {}, attached: {attached})",
        open.len()
    );
    // A workspace opens in one job at a time: ones already open (or waiting
    // to) stay where they are.
    let ov = cluster::overview(&alias, home()).await.map_err(err)?;
    let open: Vec<String> = open
        .into_iter()
        .filter(|w| {
            ov.workspaces
                .iter()
                .any(|v| &v.id == w && v.state == "closed")
        })
        .collect();
    submit_job(
        &app,
        &alias,
        name.as_deref().or(save_as.as_deref()),
        &spec,
        &open,
        &run_startup,
        attached,
        None,
        save_as.as_deref(),
    )
    .await
}

/// Continue a running job in a new one: the same setup (or the one given),
/// the same workspaces. When the new job runs, its job-host stops this one
/// (every workspace saves its chats) and opens them; their windows follow.
#[tauri::command]
pub(super) async fn cluster_continue_job(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    job_id: Option<String>,
    workspace_id: Option<String>,
    spec: Option<LaunchSpec>,
    run_startup: Option<String>,
) -> Result<serde_json::Value, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    if let Some(j) = &job_id {
        valid_job(j)?;
    }
    if let Some(w) = &workspace_id {
        valid_ws(w)?;
    }
    ensure_cluster(&app, &alias).await?;
    let ov = cluster::overview(&alias, home()).await.map_err(err)?;
    // A workspace window names its workspace; the job is the one it's in.
    let job_id = match (job_id, workspace_id) {
        (Some(j), _) => j,
        (None, Some(w)) => ov
            .workspaces
            .iter()
            .find(|v| v.id == w && v.state == "open")
            .and_then(|v| v.job.clone())
            .ok_or("this workspace isn't open in a running job")?,
        (None, None) => return Err("which job?".into()),
    };
    tracing::info!("ipc: cluster_continue_job {alias} {job_id}");
    let job = ov
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or("unknown job")?
        .clone();
    if job.state != "running" {
        return Err(format!("{} isn't running", job.name));
    }
    if job.attached {
        return Err(format!(
            "{} stops when this app disconnects; start a new job when it ends",
            job.name
        ));
    }
    if let Some(next) = ov
        .jobs
        .iter()
        .find(|j| j.state != "ended" && j.replaces.as_deref() == Some(job_id.as_str()))
    {
        return Err(format!(
            "{} already continues in a new job ({})",
            job.name, next.name
        ));
    }
    let open: Vec<String> = ov
        .workspaces
        .iter()
        .filter(|w| w.job.as_deref() == Some(job_id.as_str()) && w.state == "open")
        .map(|w| w.id.clone())
        .collect();
    let spec = spec.unwrap_or_else(|| job.spec.clone());
    let startup = run_startup.unwrap_or_else(|| job.startup.clone());
    submit_job(
        &app,
        &alias,
        Some(&job.name),
        &spec,
        &open,
        &startup,
        false,
        Some(&job_id),
        None,
    )
    .await
}

#[tauri::command]
pub(super) async fn cluster_stop_job(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'_, Shell>,
    alias: String,
    job_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_job(&job_id)?;
    ensure_cluster(&app, &alias).await?;
    tracing::info!("ipc: cluster_stop_job {alias} {job_id}");
    let ov = cluster::overview(&alias, home()).await.map_err(err)?;
    let record = ov.records.get(&job_id).ok_or("unknown job")?;
    cluster::stop_job(&alias, home(), record)
        .await
        .map_err(err)?;
    if let Some(held) = lock(&state.attached_jobs).remove(&(alias.clone(), job_id.clone())) {
        let _ = held.stop.send(());
    }
    // The windows learn at once (the next overview would, a minute later).
    // An attached job's record has no Slurm id; the live view (or what the
    // app last saw) does, and its windows are keyed by it.
    let slurm = record
        .slurm_job_id
        .clone()
        .or_else(|| {
            ov.jobs
                .iter()
                .find(|j| j.id == job_id)
                .and_then(|j| j.slurm_job_id.clone())
        })
        .or_else(|| {
            lock(&state.clusters)
                .get(&alias)
                .and_then(|c| c.slurm_ids.get(&job_id).cloned())
        })
        .unwrap_or_default();
    let keys: Vec<String> = {
        let mut clusters = lock(&state.clusters);
        let c = clusters.entry(alias.clone()).or_default();
        c.last_jobs.insert(job_id.clone(), "ended");
        let wids: Vec<String> = c
            .last_ws
            .iter()
            .filter(|(_, j)| **j == job_id)
            .map(|(w, _)| w.clone())
            .collect();
        for w in &wids {
            c.last_ws.remove(w);
            c.endpoints.remove(w);
        }
        c.hosts.remove(&job_id);
        wids.iter().map(|w| ws_key(&alias, &slurm, w)).collect()
    };
    for key in keys {
        end_tunnel(&app, key, "stopped").await;
    }
    end_tunnel(&app, host_key(&alias, &job_id), "stopped").await;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// Forget an ended job (its line on the page).
#[tauri::command]
pub(super) async fn cluster_dismiss_job(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    job_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_job(&job_id)?;
    ensure_cluster(&app, &alias).await?;
    let ov = cluster::overview(&alias, home()).await.map_err(err)?;
    if let Some(j) = ov.jobs.iter().find(|j| j.id == job_id) {
        if j.state != "ended" {
            return Err(format!("{} is still {}", j.name, j.state));
        }
    }
    cluster::dismiss_job(&alias, home(), &job_id)
        .await
        .map_err(err)?;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// Reuse or build the forward to a running job's job-host.
async fn host_port(app: &AppHandle, alias: &str, jid: &str) -> Result<(u16, String), String> {
    let shell = app.state::<Shell>();
    let endpoint = {
        let clusters = lock(&shell.clusters);
        clusters.get(alias).and_then(|c| c.hosts.get(jid).cloned())
    };
    let endpoint = match endpoint {
        Some(e) => e,
        None => {
            let ov = live_overview(app, alias).await?;
            absorb(app, alias, &ov).await;
            ov.hosts
                .get(jid)
                .cloned()
                .ok_or("that job isn't running yet")?
        }
    };
    host_forward(app, alias, jid, &endpoint).await
}

/// Reuse or build the forward to job-host at `endpoint` (no overview read).
async fn host_forward(
    app: &AppHandle,
    alias: &str,
    jid: &str,
    endpoint: &cluster::HostEndpoint,
) -> Result<(u16, String), String> {
    let shell = app.state::<Shell>();
    let key = host_key(alias, jid);
    let existing = {
        let tunnels = shell.compute_tunnels.lock().await;
        tunnels.get(&key).map(|t| t.local_port)
    };
    if let Some(port) = existing {
        if chimaera_remote::http_alive_authed(port, &endpoint.token).await {
            return Ok((port, endpoint.token.clone()));
        }
        if let Some(t) = shell.compute_tunnels.lock().await.remove(&key) {
            t.close().await;
        }
    }
    let tunnel = chimaera_remote::connect_compute_node(
        alias,
        &endpoint.node,
        &endpoint.slurm_job_id,
        endpoint.port,
        &endpoint.token,
    )
    .await
    .map_err(err)?;
    let port = tunnel.local_port;
    shell.compute_tunnels.lock().await.insert(key, tunnel);
    Ok((port, endpoint.token.clone()))
}

/// Ask job `jid` to open workspace `wid` and wait (bounded) until it's open.
/// Where it listens comes from job-host itself, never the shared filesystem
/// (a new manifest can take a minute to show on the login node).
async fn open_in_job(
    app: &AppHandle,
    alias: &str,
    jid: &str,
    wid: &str,
) -> Result<cluster::Endpoint, String> {
    let (port, token) = host_port(app, alias, jid).await?;
    match cluster::host_open(port, &token, wid).await.map_err(err)? {
        HostOpen::Opened(_) => {}
        HostOpen::Held(_) => {
            return Err("It's open in another job — move it from there instead".into())
        }
        HostOpen::Refused(why) => return Err(why),
    }
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    let started = Instant::now();
    loop {
        let status = cluster::host_status(port, &token).await.map_err(err)?;
        if let Some(endpoint) = cluster::endpoint_from(&status, jid, wid) {
            return Ok(endpoint);
        }
        match status.workspaces.iter().find(|w| w.id == wid) {
            Some(w) if w.state == HostedState::Failed => {
                return Err(format!(
                    "It didn't start:\n{}",
                    w.detail.lines().last().unwrap_or(&w.detail)
                ))
            }
            None => return Err("It closed while opening".into()),
            _ => {}
        }
        if started.elapsed() > Duration::from_secs(300) {
            return Err("It's taking too long to open — try again in a moment".into());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Reuse or build the forward to an open workspace's chimaera and open (or
/// raise) its window.
async fn open_ws_window(
    app: &AppHandle,
    alias: &str,
    wid: &str,
    endpoint: &cluster::Endpoint,
    name: &str,
) -> Result<(), String> {
    let shell = app.state::<Shell>();
    let key = ws_key(alias, &endpoint.slurm_job_id, wid);
    let existing = {
        let tunnels = shell.compute_tunnels.lock().await;
        tunnels.get(&key).map(|t| (t.local_port, t.token.clone()))
    };
    if let Some((port, token)) = existing {
        if !chimaera_remote::http_alive_authed(port, &token).await {
            let tunnel = shell.compute_tunnels.lock().await.remove(&key);
            if let Some(tunnel) = tunnel {
                tunnel.close().await;
            }
        }
    }
    if shell.compute_tunnels.lock().await.get(&key).is_none() {
        {
            let mut connecting = lock(&shell.compute_connecting);
            if !connecting.insert(key.clone()) {
                return Err(format!("already connecting to {name} — hold on"));
            }
        }
        let built = chimaera_remote::connect_compute_node(
            alias,
            &endpoint.node,
            &endpoint.slurm_job_id,
            endpoint.port,
            &endpoint.token,
        )
        .await
        .map_err(err);
        let result = match built {
            Ok(tunnel) => {
                shell
                    .compute_tunnels
                    .lock()
                    .await
                    .insert(key.clone(), tunnel);
                Ok(())
            }
            Err(e) => Err(e),
        };
        lock(&shell.compute_connecting).remove(&key);
        result?;
    }
    // Straight into the workspace (`ws=`): its chimaera registered it under
    // the cluster's id before it listened. Without it the window lands on
    // that chimaera's own one-workspace home.
    let (url, node, local_port) = {
        let tunnels = shell.compute_tunnels.lock().await;
        let t = tunnels
            .get(&key)
            .ok_or_else(|| format!("{name} disconnected while connecting"))?;
        (
            format!("{}&ws={wid}&cws={wid}", t.url()),
            t.node.clone(),
            t.local_port,
        )
    };
    authorize_scope_origin(app, Some(&key), local_port)
        .map_err(|e| format!("could not authorize {key}'s daemon origin: {e}"))?;
    let raised = super::commands::find_by_alias(&shell.windows, &key)
        .and_then(|label| app.get_webview_window(&label));
    match raised {
        Some(win) => {
            win.set_focus()
                .map_err(|e| format!("could not focus window: {e}"))?;
        }
        None => {
            let mut record = WindowRecord::new(Some(alias.to_string()), None);
            record.compute = Some(ComputeScope {
                job_id: endpoint.slurm_job_id.clone(),
                node: node.clone(),
            });
            let title = format!("{name} — {alias}");
            open_compute_window(app, &url, &title, &record, &key)
                .map_err(|e| format!("could not open window: {e}"))?;
        }
    }
    lock(&shell.unhealthy_tunnels).remove(&key);
    {
        let mut clusters = lock(&shell.clusters);
        let c = clusters.entry(alias.to_string()).or_default();
        c.last_ws.insert(wid.to_string(), endpoint.job.clone());
        c.opened_at.insert(wid.to_string(), Instant::now());
    }
    // The token rides only to this key's own windows (Home gets the public
    // copy): a workspace reopened in place has a new one, and its window
    // re-homes onto it.
    emit_host_status(
        app,
        HostStatus {
            alias: key,
            status: "connected",
            local_port: Some(local_port),
            token: Some(endpoint.token.clone()),
            error: None,
            reason: None,
            build: None,
            node: None,
        },
    );
    Ok(())
}

/// Open a workspace's window: where it's open, else in job `job_id` (the
/// page decides which — none, one, or a choice). A workspace waiting to open
/// in a job that hasn't started says so.
#[tauri::command]
pub(super) async fn cluster_open(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: String,
    job_id: Option<String>,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_ws(&workspace_id)?;
    if let Some(j) = &job_id {
        valid_job(j)?;
    }
    ensure_cluster(&app, &alias).await?;
    tracing::info!("ipc: cluster_open {alias} {workspace_id} in {job_id:?}");
    // Always a fresh read: a cached endpoint may name an earlier job.
    let ov = live_overview(&app, &alias).await?;
    absorb(&app, &alias, &ov).await;
    let view = ov
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .ok_or("unknown workspace")?
        .clone();
    // Already opening in a running job: wait for that one.
    let job_id = match (view.opening, &view.job) {
        (true, Some(j)) => Some(j.clone()),
        _ => job_id,
    };
    let endpoint = match (view.state, ov.endpoints.get(&workspace_id), job_id) {
        ("open", Some(e), _) => e.clone(),
        ("queued", _, _) if !view.opening => {
            return Err(format!("{} opens when its job starts", view.name));
        }
        (_, _, Some(jid)) => open_in_job(&app, &alias, &jid, &workspace_id).await?,
        (_, _, None) => return Err(format!("{} isn't open in a job", view.name)),
    };
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    open_ws_window(&app, &alias, &workspace_id, &endpoint, &view.name).await
}

/// Close a workspace in its job (its chimaera saves the chats and exits).
#[tauri::command]
pub(super) async fn cluster_close(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_ws(&workspace_id)?;
    ensure_cluster(&app, &alias).await?;
    tracing::info!("ipc: cluster_close {alias} {workspace_id}");
    let ov = live_overview(&app, &alias).await?;
    let view = ov
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .ok_or("unknown workspace")?;
    let jid = view
        .job
        .clone()
        .filter(|_| view.state == "open")
        .ok_or_else(|| format!("{} isn't open in a job", view.name))?;
    let slurm = ov
        .endpoints
        .get(&workspace_id)
        .map(|e| e.slurm_job_id.clone());
    let (port, token) = host_port(&app, &alias, &jid).await?;
    cluster::host_close(port, &token, &workspace_id)
        .await
        .map_err(err)?;
    if let Some(slurm) = slurm {
        {
            let shell = app.state::<Shell>();
            let mut clusters = lock(&shell.clusters);
            if let Some(c) = clusters.get_mut(&alias) {
                c.last_ws.remove(&workspace_id);
                c.endpoints.remove(&workspace_id);
            }
        }
        end_tunnel(&app, ws_key(&alias, &slurm, &workspace_id), "closed").await;
    }
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// Move an open workspace to another running job: close it there (its
/// chimaera saves the chats), open it here; its window follows.
#[tauri::command]
pub(super) async fn cluster_move(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: String,
    job_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_ws(&workspace_id)?;
    valid_job(&job_id)?;
    ensure_cluster(&app, &alias).await?;
    tracing::info!("ipc: cluster_move {alias} {workspace_id} → {job_id}");
    let ov = live_overview(&app, &alias).await?;
    absorb(&app, &alias, &ov).await;
    let view = ov
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .ok_or("unknown workspace")?
        .clone();
    let old = ov.endpoints.get(&workspace_id).cloned();
    let from = view.job.clone().filter(|_| view.state == "open");
    if from.as_deref() == Some(job_id.as_str()) {
        return Ok(());
    }
    // Its window waits (and follows) instead of reading "closed" while the
    // workspace is between jobs.
    let shell = app.state::<Shell>();
    lock(&shell.clusters)
        .entry(alias.clone())
        .or_default()
        .moving
        .insert(workspace_id.clone());
    let moved = async {
        if let Some(from) = &from {
            let (port, token) = host_port(&app, &alias, from).await?;
            cluster::host_close(port, &token, &workspace_id)
                .await
                .map_err(err)?;
        }
        let _ = app.emit("cluster-changed", json!({ "alias": alias }));
        let endpoint = open_in_job(&app, &alias, &job_id, &workspace_id).await?;
        let ov = live_overview(&app, &alias).await?;
        Ok::<_, String>((ov, endpoint))
    }
    .await;
    if let Some(c) = lock(&shell.clusters).get_mut(&alias) {
        c.moving.remove(&workspace_id);
    }
    let (ov, endpoint) = match moved {
        Ok(done) => done,
        Err(e) => {
            // Its window learns where it stands from a fresh look.
            if let Ok(ov) = live_overview(&app, &alias).await {
                absorb(&app, &alias, &ov).await;
            }
            let _ = app.emit("cluster-changed", json!({ "alias": alias }));
            return Err(e);
        }
    };
    // Its window (if any) follows; the old key's tunnel goes.
    if let Some(old) = old {
        follow_move(&app, &alias, &workspace_id, &old.slurm_job_id, &endpoint).await;
    }
    absorb(&app, &alias, &ov).await;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// Update a job window's chimaera in place, reached through `connect_host`
/// with the window's tunnel key: this build onto the cluster, then the
/// workspace closed and reopened in the same job. job-host starts each
/// workspace from the binary's path, so the reopen runs this build; the job
/// keeps running. Its windows re-home themselves: the `connected` that
/// `open_ws_window` sends them carries the new chimaera's token, and the page
/// navigates through its own gate (unsaved edits, the build reload). Returns
/// the new forward's local port.
pub(super) async fn update_job_workspace(
    app: &AppHandle,
    alias: &str,
    key: &str,
) -> Result<u16, String> {
    ensure_cluster(app, alias).await?;
    tracing::info!("ipc: update {key} in its job");
    let shell = app.state::<Shell>();
    // One at a time per window key: a second update (another of its windows)
    // or the window's own reconnect mid-restart would close or race the
    // reopen; theirs say "hold on" and the `connected` below heals them.
    if !lock(&shell.compute_connecting).insert(key.to_string()) {
        return Err("it's already updating or reconnecting — hold on".into());
    }
    let restarted = restart_in_job(app, alias, key).await;
    lock(&shell.compute_connecting).remove(key);
    let (wid, endpoint, name) = restarted?;
    // The old forward reaches a chimaera that exited.
    let stale = shell.compute_tunnels.lock().await.remove(key);
    if let Some(t) = stale {
        t.close().await;
    }
    open_ws_window(app, alias, &wid, &endpoint, &name).await?;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    let port = shell
        .compute_tunnels
        .lock()
        .await
        .get(key)
        .map(|t| t.local_port)
        .ok_or_else(|| format!("{name} disconnected while reopening"))?;
    Ok(port)
}

/// Close and reopen the workspace behind `key` in its job, on this build:
/// its id, its new endpoint and its name.
async fn restart_in_job(
    app: &AppHandle,
    alias: &str,
    key: &str,
) -> Result<(String, cluster::Endpoint, String), String> {
    let ov = live_overview(app, alias).await?;
    absorb(app, alias, &ov).await;
    let (wid, old) = ov
        .endpoints
        .iter()
        .find(|(wid, e)| ws_key(alias, &e.slurm_job_id, wid) == key)
        .map(|(wid, e)| (wid.clone(), e.clone()))
        .ok_or("this workspace isn't open in a running job any more")?;
    let name = ov
        .workspaces
        .iter()
        .find(|w| w.id == wid)
        .map_or_else(|| "workspace".to_string(), |w| w.name.clone());
    let shell = app.state::<Shell>();
    // Asked for, so checked again: another app or a CLI deploy may have
    // replaced the cluster's binary since this run's check. Before anything
    // closes, so a failed install leaves it running as it was.
    ensure_binary(app, alias, true).await?;
    // Taken as opening while it restarts: a cluster read in between must not
    // tell its window it closed (that latches the page as ended).
    lock(&shell.clusters)
        .entry(alias.to_string())
        .or_default()
        .opened_at
        .insert(wid.clone(), Instant::now());
    let reopened = async {
        let (port, token) = host_port(app, alias, &old.job).await?;
        cluster::host_close(port, &token, &wid).await.map_err(err)?;
        // An open while job-host still holds the slot is refused as closing.
        let started = Instant::now();
        while cluster::host_status(port, &token)
            .await
            .map_err(err)?
            .workspaces
            .iter()
            .any(|w| w.id == wid && w.state == HostedState::Closing)
        {
            if started.elapsed() > Duration::from_secs(60) {
                return Err(format!("{name} is taking too long to close"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        open_in_job(app, alias, &old.job, &wid).await
    }
    .await;
    match reopened {
        Ok(endpoint) => Ok((wid, endpoint, name)),
        Err(e) => {
            // Its window learns where it stands from a fresh look.
            if let Some(c) = lock(&shell.clusters).get_mut(alias) {
                c.opened_at.remove(&wid);
            }
            if let Ok(ov) = live_overview(app, alias).await {
                absorb(app, alias, &ov).await;
            }
            let _ = app.emit("cluster-changed", json!({ "alias": alias }));
            Err(e)
        }
    }
}

/// Open a workspace when a job that is still waiting starts: added to that
/// job's start list (its job-host opens it at start; this app makes sure
/// once it runs).
#[tauri::command]
pub(super) async fn cluster_queue_open(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: String,
    job_id: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    valid_ws(&workspace_id)?;
    valid_job(&job_id)?;
    ensure_cluster(&app, &alias).await?;
    tracing::info!("ipc: cluster_queue_open {alias} {workspace_id} when {job_id} starts");
    let ov = live_overview(&app, &alias).await?;
    let view = ov
        .workspaces
        .iter()
        .find(|w| w.id == workspace_id)
        .ok_or("unknown workspace")?;
    if view.state != "closed" {
        return Err(format!("{} is already open or opening in a job", view.name));
    }
    let job = ov
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or("unknown job")?;
    if job.stopping {
        return Err(format!("{} is stopping — choose another job", job.name));
    }
    if job.state == "running" || job.state == "ended" {
        return Err(format!(
            "{} is {} — open it there instead",
            job.name, job.state
        ));
    }
    let record = ov.records.get(&job_id).ok_or("unknown job")?;
    cluster::queue_open(&alias, home(), record, &workspace_id)
        .await
        .map_err(err)?;
    lock(&app.state::<Shell>().clusters)
        .entry(alias.clone())
        .or_default()
        .queued_opens
        .insert((job_id, workspace_id));
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

/// Set the cluster's (`workspace_id: None`) or one workspace's startup
/// commands — the cluster's Environment settings, edited from here.
#[tauri::command]
pub(super) async fn cluster_set_startup(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    workspace_id: Option<String>,
    text: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    if let Some(id) = &workspace_id {
        valid_ws(id)?;
    }
    ensure_cluster(&app, &alias).await?;
    cluster::set_startup(&alias, home(), workspace_id.as_deref(), &text)
        .await
        .map_err(err)?;
    let _ = app.emit("cluster-changed", json!({ "alias": alias }));
    Ok(())
}

#[tauri::command]
pub(super) async fn cluster_forget_setup(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    name: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    cluster::forget_setup(&alias, home(), &name)
        .await
        .map_err(err)
}
#[tauri::command]
pub(super) async fn cluster_set_agent_rules(
    window: tauri::WebviewWindow,
    app: AppHandle,
    alias: String,
    rules: chimaera_core::cluster::AgentRules,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    ensure_cluster(&app, &alias).await?;
    cluster::set_agent_rules(&alias, home(), &rules)
        .await
        .map_err(err)
}

#[tauri::command]
pub(super) async fn cluster_set_login_serve(
    window: tauri::WebviewWindow,
    state: State<'_, Shell>,
    alias: String,
    on: bool,
) -> Result<HostState, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    tracing::info!("ipc: cluster_set_login_serve {alias} {on}");
    let owned = alias.clone();
    let entry = with_hosts(move |hosts| hosts.set_login_serve(&owned, on)).await?;
    lock(&state.host_entries).insert(alias.clone(), entry.clone());
    let info = lock(&state.clusters)
        .get(&alias)
        .and_then(|c| c.info.clone());
    Ok(state_for(&entry, "disconnected", None).with_cluster(&entry, info.as_ref()))
}

/// Say a host is not a cluster after all (`on`), or is one again. Not a
/// cluster: it connects like any remote, its row loses the cluster page, and
/// a daemon started there doesn't tell its agents they're on a login node.
#[tauri::command]
pub(super) async fn set_not_cluster(
    window: tauri::WebviewWindow,
    state: State<'_, Shell>,
    alias: String,
    on: bool,
) -> Result<HostState, String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    tracing::info!("ipc: set_not_cluster {alias} {on}");
    let owned = alias.clone();
    let entry = with_hosts(move |hosts| hosts.set_not_cluster(&owned, on)).await?;
    lock(&state.host_entries).insert(alias.clone(), entry.clone());
    let info = lock(&state.clusters)
        .get(&alias)
        .and_then(|c| c.info.clone());
    Ok(state_for(&entry, "disconnected", None).with_cluster(&entry, info.as_ref()))
}

/// SIGTERM a daemon an earlier connect left on the cluster's login node
/// (never -9: it may still be saving sessions).
#[tauri::command]
pub(super) async fn cluster_stop_login_daemon(
    window: tauri::WebviewWindow,
    state: State<'_, Shell>,
    alias: String,
) -> Result<(), String> {
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    tracing::info!("ipc: cluster_stop_login_daemon {alias}");
    if let Some((manifest, true)) = chimaera_remote::locate_daemon(&alias, home())
        .await
        .map_err(err)?
    {
        chimaera_remote::stop_remote(&alias, manifest.pid)
            .await
            .map_err(err)?;
    }
    if let Some(c) = lock(&state.clusters).get_mut(&alias) {
        if let Some(info) = &mut c.info {
            info.login_daemon = None;
        }
    }
    Ok(())
}

/// A blocking JSON request to the LOCAL daemon (bounded).
fn local_api(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, String> {
    super::daemon_api(port, token, method, path, body, Duration::from_secs(20))
}

/// Where the login-node terminals' hidden workspace is rooted: an empty
/// folder of the app's own, so nothing ever scans a real one for it.
fn terminals_dir() -> std::path::PathBuf {
    chimaera_core::data_dir().join("cluster-terminals")
}

/// The local daemon's hidden workspace for login-node terminals (created if
/// needed): never listed on Home or anywhere else, and its sessions never
/// come back after a daemon restart.
fn terminals_workspace(port: u16, token: &str) -> Result<String, String> {
    let dir = terminals_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let v = local_api(
        port,
        token,
        "POST",
        "/api/v1/workspaces",
        json!({ "root": chimaera_core::paths::wire_path(&dir), "hidden": true }),
    )?;
    v.get("id")
        .and_then(|i| i.as_str())
        .map(str::to_string)
        .ok_or_else(|| "the local daemon returned no workspace id".to_string())
}

/// Open a terminal-only window with an interactive `ssh <alias>` on the
/// cluster's login node — the user's own session over the app's connection.
/// The session lives in the hidden terminals workspace and only as long as
/// its window: closing the window ends it ([`terminal_window_closed`]), the
/// window is never restored, and one a crash left behind is ended at the
/// next launch ([`sweep_terminals`]).
#[tauri::command]
pub(super) async fn cluster_open_terminal(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'_, Shell>,
    alias: String,
) -> Result<(), String> {
    let alias = chimaera_remote::hosts::normalize_alias(&alias).map_err(err)?;
    super::require_target(window.app_handle(), window.label(), Some(&alias))?;
    tracing::info!("ipc: cluster_open_terminal {alias}");
    let (port, token) = {
        let local = lock(&state.local);
        (local.port, local.token.clone())
    };
    let name = format!("{alias} · login node");
    let session = terminal_session(&terminal_argv(&alias).await?, &name);
    let (ws, session) = {
        let token = token.clone();
        tokio::task::spawn_blocking(move || {
            let ws = terminals_workspace(port, &token)?;
            let v = local_api(
                port,
                &token,
                "POST",
                "/api/v1/sessions",
                with_workspace(session, &ws),
            )?;
            let session = v
                .get("id")
                .and_then(|i| i.as_str())
                .map(str::to_string)
                .ok_or("the local daemon returned no session id")?;
            Ok::<_, String>((ws, session))
        })
        .await
        .map_err(|e| e.to_string())??
    };
    let mut record = WindowRecord::new(None, Some(ws.clone()));
    record.width = Some(900.0);
    record.height = Some(580.0);
    let appearance = lock(&state.appearance).get(None);
    let url = super::restore::daemon_window_url(
        port,
        &token,
        &record.id,
        None,
        None,
        super::restore::WindowUrlKind::Workbench,
        appearance.as_ref(),
    )
    .map_err(|e| e.to_string())?;
    let url = format!("{url}&term={}", urlencoding::encode(&session));
    // Detached: never the target of an "open this workspace" raise, and no
    // Home duty. The tray names it before the page could.
    let mut scope = super::WindowScope::new_detached(None, Some(ws), record.id.clone());
    scope.label = name.clone();
    lock(&state.terminal_windows).insert(record.id.clone(), session.clone());
    if let Err(e) = super::restore::open_shell_window(&app, &url, &name, &record, scope) {
        lock(&state.terminal_windows).remove(&record.id);
        end_terminal_session(port, token, session);
        return Err(format!("could not open window: {e}"));
    }
    // Never restored: its session ends with the window.
    lock(&state.registry).remove(&record.id);
    Ok(())
}

/// End one login-node terminal session (its ssh) on the local daemon.
fn end_terminal_session(port: u16, token: String, session: String) {
    let path = format!("/api/v1/sessions/{}", urlencoding::encode(&session));
    if let Err(e) = local_api(port, &token, "DELETE", &path, json!(null)) {
        tracing::warn!("could not end login-node terminal {session}: {e}");
    }
}

/// A window closed: if it was a login-node terminal, end its session — it
/// exists only for that window. Inline while the app quits (a spawned thread
/// would die with the process), on a thread otherwise.
pub(crate) fn terminal_window_closed(app: &AppHandle, stable_id: &str, quitting: bool) {
    let shell = app.state::<Shell>();
    let Some(session) = lock(&shell.terminal_windows).remove(stable_id) else {
        return;
    };
    let (port, token) = {
        let local = lock(&shell.local);
        (local.port, local.token.clone())
    };
    if quitting {
        end_terminal_session(port, token, session);
    } else {
        std::thread::spawn(move || end_terminal_session(port, token, session));
    }
}

/// The app is exiting: end every attached job, inline. Its ssh is this
/// process's child, and the task that would end it never runs again — left
/// alone it outlives the app and holds the job (and its `srun` on the login
/// node) to the time limit, though the page promised it stops when the app
/// disconnects. Ending ssh hangs up the remote session, which ends `srun` and
/// the job with it.
pub(crate) fn end_attached_jobs(app: &AppHandle) {
    let shell = app.state::<Shell>();
    let held: Vec<((String, String), Attached)> = lock(&shell.attached_jobs).drain().collect();
    for ((alias, _), a) in held {
        // A job held over the relay: closing the host's connection makes
        // the relay hang the job up, as ending its ssh does below.
        if a.on_relay {
            chimaera_remote::transport::disconnect(&alias);
        }
        #[cfg(unix)]
        if let Some(pid) = a.pid.and_then(|p| i32::try_from(p).ok()) {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        // No signal reaches a console-less child on Windows; ending ssh
        // still hangs up the remote session.
        #[cfg(windows)]
        if let Some(pid) = a.pid {
            chimaera_core::proc::kill_pid(pid);
        }
        let _ = a.stop.send(());
    }
}

/// The app is exiting: end every open login-node terminal, inline.
pub(crate) fn end_all_terminals(app: &AppHandle) {
    let shell = app.state::<Shell>();
    let sessions: Vec<String> = lock(&shell.terminal_windows)
        .drain()
        .map(|(_, s)| s)
        .collect();
    if sessions.is_empty() {
        return;
    }
    let (port, token) = {
        let local = lock(&shell.local);
        (local.port, local.token.clone())
    };
    for session in sessions {
        end_terminal_session(port, token.clone(), session);
    }
}

/// The program a login-node terminal runs. Over the relay transport (always
/// on Windows) it is this app's own terminal bridge, carried by the host's
/// relay connection, so it asks for no sign-in of its own
/// (`chimaera_remote::terminal_bridge`). Otherwise, or when the host's
/// chimaera predates terminals, it is `ssh -t <alias>`: over a ControlMaster
/// that rides the master and asks nothing either; over Direct it is a login
/// of its own, its prompts in the terminal.
async fn terminal_argv(alias: &str) -> Result<Vec<String>, String> {
    use chimaera_remote::{terminal_bridge, transport, TransportKind};
    let ssh = || chimaera_remote::interactive_ssh_argv(alias);
    if chimaera_remote::transport_kind(alias) != TransportKind::Relay {
        return Ok(ssh());
    }
    // Raises the connection when there is none: the one sign-in, in the
    // app's askpass window, that every later terminal rides.
    if !transport::relay_has_terminals(alias).await.map_err(err)? {
        tracing::info!(
            "the relay on {alias} predates terminals; its login-node terminal signs in itself"
        );
        return Ok(ssh());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let Some(mut argv) = bridge_argv(&exe) else {
        tracing::warn!(
            "the app's path {} cannot be run through cmd.exe; the login-node terminal signs in itself",
            exe.display()
        );
        return Ok(ssh());
    };
    let host = alias.to_string();
    let ticket = terminal_bridge::serve(move |size| async move {
        transport::terminal(&host, size)
            .await
            .map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| format!("could not open the terminal: {e}"))?;
    argv.extend(ticket.args());
    Ok(argv)
}

/// How a session starts the bridge, `exe` being this app: the exe itself on
/// macOS and Linux. On Windows the release build is a GUI-subsystem exe,
/// which gets no console when the daemon starts it on a ConPTY; `cmd.exe`
/// does, waits for it, and the bridge attaches to cmd's console. `cmd /c`
/// keeps the quotes around a program path with spaces only when that path
/// holds none of `&<>()@^|` (and expands `%` and, with delayed expansion,
/// `!`), so such a path gets `None`: the caller falls back to ssh.
fn bridge_argv(exe: &std::path::Path) -> Option<Vec<String>> {
    let exe = exe.to_str()?.to_string();
    if !cfg!(windows) {
        return Some(vec![exe]);
    }
    if exe.contains(['&', '<', '>', '(', ')', '@', '^', '|', '%', '!', '"']) {
        return None;
    }
    #[cfg(windows)]
    let cmd = chimaera_core::win::system_dir()
        .join("cmd.exe")
        .to_str()
        .map_or_else(|| "cmd.exe".to_string(), str::to_string);
    #[cfg(not(windows))]
    let cmd = "cmd.exe".to_string();
    Some(vec![cmd, "/d".into(), "/c".into(), exe])
}

/// The session a login-node terminal asks the local daemon for: `argv` (an
/// ssh, or the terminal bridge) in a terminal, named `name`. On Unix the user's shell starts
/// first and its last startup line replaces it with the ssh, so the ssh has
/// what their profile sets (an agent's socket, a PATH). Windows sessions
/// source no startup text, so there the ssh is the session's own program.
fn terminal_session(argv: &[String], name: &str) -> serde_json::Value {
    if cfg!(windows) {
        return json!({ "kind": "shell", "name": name, "argv": argv });
    }
    let prelude = format!(
        "exec {}",
        argv.iter()
            .map(|a| chimaera_core::slurm::sh_quote(a))
            .collect::<Vec<_>>()
            .join(" ")
    );
    json!({ "kind": "shell", "name": name, "prelude": prelude })
}

fn with_workspace(mut session: serde_json::Value, ws: &str) -> serde_json::Value {
    session["workspace_id"] = json!(ws);
    session
}

/// At launch, end login-node terminal sessions a crash or force quit left
/// without a window (their windows are never restored, so every live one is
/// an orphan). Nothing when no terminal was ever opened here.
pub(crate) fn sweep_terminals(port: u16, token: String) {
    if !terminals_dir().is_dir() {
        return;
    }
    let ws = match terminals_workspace(port, &token) {
        Ok(ws) => ws,
        Err(e) => {
            tracing::warn!("login-node terminal sweep skipped: {e}");
            return;
        }
    };
    let sessions = match local_api(port, &token, "GET", "/api/v1/sessions", json!(null)) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("login-node terminal sweep skipped: {e}");
            return;
        }
    };
    for s in sessions.as_array().into_iter().flatten() {
        if s.get("workspace_id").and_then(|w| w.as_str()) != Some(ws.as_str())
            || s.get("alive").and_then(|a| a.as_bool()) != Some(true)
        {
            continue;
        }
        if let Some(id) = s.get("id").and_then(|i| i.as_str()) {
            tracing::info!("ending login-node terminal {id} left without a window");
            end_terminal_session(port, token.clone(), id.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn overlapping_browses_install_once_and_a_failed_update_allows_retry() {
        let binary = ClusterBinary::default();
        let copies = std::cell::Cell::new(0);
        let copy = || async {
            copies.set(copies.get() + 1);
            tokio::task::yield_now().await;
            Ok(())
        };
        let (first, second) =
            tokio::join!(binary.ensure(false, copy()), binary.ensure(false, copy()));
        first.unwrap();
        second.unwrap();
        assert_eq!(copies.get(), 1);

        let failed = binary
            .ensure(true, async { Err("copy failed".into()) })
            .await;
        assert_eq!(failed.unwrap_err(), "copy failed");
        binary.ensure(false, copy()).await.unwrap();
        assert_eq!(copies.get(), 2);
    }

    /// The bridge is this exe; on Windows through `cmd.exe /c`, and only for
    /// a path `cmd` keeps whole.
    #[test]
    fn a_terminal_bridge_runs_this_exe_and_through_cmd_on_windows() {
        let plain = std::path::Path::new(if cfg!(windows) {
            r"C:\Users\A User\AppData\Local\chimaera\chimaera.exe"
        } else {
            "/Applications/chimaera.app/Contents/MacOS/chimaera"
        });
        let argv = bridge_argv(plain).unwrap();
        assert_eq!(argv.last().unwrap(), plain.to_str().unwrap());
        if cfg!(windows) {
            assert!(
                argv[0].to_ascii_lowercase().ends_with("cmd.exe"),
                "{argv:?}"
            );
            assert_eq!(&argv[1..3], ["/d", "/c"]);
            for odd in [
                r"C:\Program Files (x86)\chimaera\chimaera.exe",
                r"C:\Users\R&D\chimaera.exe",
                r"C:\Users\50%\chimaera.exe",
            ] {
                assert_eq!(bridge_argv(std::path::Path::new(odd)), None, "{odd}");
            }
        } else {
            assert_eq!(argv.len(), 1);
        }
    }

    /// Windows sessions source no startup text, so a terminal's ssh must be
    /// the session's program there; elsewhere the user's shell becomes it.
    #[test]
    fn a_login_node_terminal_runs_ssh_on_every_platform() {
        let argv = vec!["ssh".to_string(), "-t".to_string(), "it's".to_string()];
        let session = with_workspace(terminal_session(&argv, "a · login node"), "w-1");
        assert_eq!(session["workspace_id"], "w-1");
        assert_eq!(session["kind"], "shell");
        assert_eq!(session["name"], "a · login node");
        if cfg!(windows) {
            assert_eq!(session["argv"], json!(["ssh", "-t", "it's"]));
            assert!(session.get("prelude").is_none());
        } else {
            let prelude = session["prelude"].as_str().unwrap();
            assert!(prelude.starts_with("exec "), "{prelude}");
            assert!(prelude.contains("-t"), "{prelude}");
            assert!(
                !prelude.contains(" it's"),
                "the words are quoted: {prelude}"
            );
            assert!(session.get("argv").is_none());
        }
    }

    #[test]
    fn an_unclear_start_never_reads_as_a_failure_to_retry_blindly() {
        let unclear = StartUnclear {
            job: "j1".into(),
            message: "couldn't tell whether it took the job".into(),
        };
        let submitted = StartOutcome::Submitted {
            job: "j1".into(),
            slurm_job_id: "12345".into(),
        };
        match settle_unclear_start(Ok(Some(submitted)), &unclear) {
            Ok(StartOutcome::Submitted { slurm_job_id, .. }) => assert_eq!(slurm_job_id, "12345"),
            _ => panic!("a recorded job is a start"),
        }
        let none = settle_unclear_start(Ok(None), &unclear).unwrap_err();
        assert!(none.contains("start it again"), "{none}");
        let still = settle_unclear_start(Err(anyhow::anyhow!("ssh failed")), &unclear).unwrap_err();
        assert_eq!(
            still, unclear.message,
            "still unclear never invites a retry"
        );
    }

    #[test]
    fn accounting_is_asked_again_after_the_floor_until_it_settles() {
        let start = Instant::now();
        assert!(may_ask_end(None, start), "the first ended sighting asks");
        let mut ask = EndAsk {
            tries: 1,
            last: Some(start),
            settled: false,
        };
        assert!(!may_ask_end(Some(&ask), start + Duration::from_secs(5)));
        assert!(
            may_ask_end(Some(&ask), start + cluster::SQUEUE_FLOOR),
            "an unsettled answer is asked again once the floor passed"
        );
        ask.tries = END_ASK_TRIES;
        assert!(!may_ask_end(Some(&ask), start + Duration::from_secs(3600)));
        ask.tries = 2;
        ask.settled = true;
        assert!(!may_ask_end(Some(&ask), start + Duration::from_secs(3600)));
    }

    #[test]
    fn a_notice_says_the_time_actually_left() {
        assert_eq!(left_words(59 * 60_000 + 1), "1 hour");
        assert_eq!(left_words(29 * 60_000), "29 minutes");
        assert_eq!(left_words(9 * 60_000 + 30_000), "10 minutes");
        assert_eq!(left_words(40_000), "1 minute");
        assert_eq!(left_words(0), "1 minute");
    }
}
