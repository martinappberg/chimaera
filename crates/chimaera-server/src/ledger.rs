//! Durable session ledger + boot resurrection.
//!
//! PTY sessions are daemon-owned child processes: any daemon restart —
//! update, crash, `chimaera kill` — necessarily ends them. What makes that
//! survivable is this module: a small `sessions.json` under the data dir,
//! continuously reconciled from live state, that records each session's
//! *semantic* identity (workspace, cwd, agent kind, claude conversation id,
//! pinned name) rather than its process. On boot the daemon resurrects from
//! it: shells respawn at their last cwd, claude agents respawn with
//! `--resume`, and non-resumable agents retire honestly into Recents instead
//! of vanishing (docs/design/README.md: "cold-restart → re-attach every session via
//! --resume with preserved cwd").
//!
//! Session ids are preserved across the restart. That single property is
//! what lets every persisted layout tab, linked-terminal edge, and open
//! window rebind without any client-side migration.
//!
//! The ledger deliberately stores no argv: resurrection rebuilds commands
//! through the same spawn path as POST /sessions, so hook URLs, shims, and
//! themes always match the *new* daemon, never the dead one.
//!
//! A ledger this daemon could not read (an I/O error, not an absent file)
//! is never written over: writes hold from construction until a boot read
//! lands, and while the file stays unreadable every reconcile tick retries
//! it. Once it reads, the previous daemon's agents retire into Recents (the
//! `restoreSessions: false` path — nothing respawns mid-session) and writes
//! resume. If it is still held at a graceful stop, the fallback is to retire
//! this daemon's live agent sessions into Recents, so nothing vanishes even
//! though the ledger can't carry them to the successor.
//!
//! A stop that lands during restore never costs an entry. The boot entries
//! restore has not settled yet (resurrected, retired or dropped) stay
//! pending: restore stops at the next entry, the stop's write waits for it
//! (`FLUSH_RESTORE_WAIT`, 5 s), then writes the live sessions plus every pending entry
//! verbatim, deduped by id and by native resume handle (`merge_pending`).
//! A crash meanwhile leaves the old file, since nothing writes before
//! restore ends.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::agents::AgentKind;
use crate::AppState;
use chimaera_agent::model::SessionUi;

/// One live session, as much of it as can be rebuilt after a restart.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LedgerEntry {
    pub(crate) id: String,
    pub(crate) workspace_id: String,
    /// Last polled cwd (shells) or spawn cwd (agents).
    pub(crate) cwd: PathBuf,
    /// User-pinned display name (`SessionInfo::renamed`), when set.
    pub(crate) pinned_name: Option<String>,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    /// The scheme the session was themed for at spawn.
    pub(crate) theme: String,
    /// Original creation time (unix secs), so a resurrected session keeps its
    /// age across a restart instead of resetting to "now". 0 = unknown (an
    /// older ledger, or a session that predates the field) — the resurrection
    /// path then lets the fresh spawn stamp now, as before.
    pub(crate) created_at: u64,
    /// The program a plain terminal ran, restored as it was. `None` for
    /// agents and for an older ledger (the terminal then starts the shell
    /// `terminal.shell` names).
    pub(crate) shell: Option<String>,
    /// `None` = plain shell.
    pub(crate) agent: Option<LedgerAgent>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LedgerAgent {
    pub(crate) kind: AgentKind,
    /// Claude conversation id (`--resume <id>`), when known. A recorded id
    /// is a CLAIM, not a promise: claude 2.1.204 interactive sessions do
    /// not persist their transcripts (verified 2026-07-07 — print mode
    /// does; 2.1.19x did), and `--resume` against a conversation with no
    /// transcript dies with "No conversation found". Restore verifies the
    /// transcript on disk before resuming.
    pub(crate) resume: Option<String>,
    /// The transcript path claude's hooks reported, when any — the exact
    /// file `--resume` needs to exist.
    pub(crate) transcript: Option<PathBuf>,
    /// Current display title — carried onto the successor session (or a
    /// Recents row) so the conversation stays recognizable either way.
    pub(crate) title: String,
    /// Which surface the session last ran as: `Term` = a PTY TUI, `Chat` = the
    /// structured chat driver. Chat sessions resurrect as chat (and retire into
    /// Recents as chat); TUI agents as a PTY. Additive — an older ledger without
    /// the field defaults to `Term`, matching the pre-chat-resurrection behavior.
    pub(crate) ui: SessionUi,
    /// The chat model in use, so a resurrected chat re-selects it. `None` for a
    /// TUI agent (the model is the CLI's own concern there).
    pub(crate) model: Option<String>,
    /// What the chat's live process held that dies with it — the bridge,
    /// ultracode, background work, a running turn — so resurrection can
    /// re-establish or report it. `None` for a TUI agent and for an older
    /// ledger (resurrection then falls back to the at-start settings).
    pub(crate) carryover: Option<chimaera_agent::Carryover>,
    /// Where the conversation sits among threads, so a restart keeps a
    /// thread under its parent. Additive: an older ledger has none.
    pub(crate) lineage: crate::agent_state::Lineage,
    /// A chat that was asleep (no agent process) when this was written. It
    /// comes back asleep whatever the sleep settings say: a chat the user
    /// put to sleep stays so. Additive: an older ledger reads `false`.
    pub(crate) asleep: bool,
}

/// What the previous daemon left behind.
#[derive(Clone, Debug, Default)]
pub(crate) struct BootLedger {
    pub(crate) sessions: Vec<LedgerEntry>,
    /// terminal session id -> agent session id (linked terminals).
    pub(crate) links: HashMap<String, String>,
    /// Unix seconds of the last reconcile — the honest `last_active` for
    /// entries that retire into Recents at boot.
    pub(crate) written_at: u64,
}

impl LedgerEntry {
    fn to_json(&self) -> serde_json::Value {
        json!({
            "id": self.id,
            "workspace_id": self.workspace_id,
            "cwd": self.cwd,
            "pinned_name": self.pinned_name,
            "cols": self.cols,
            "rows": self.rows,
            "theme": self.theme,
            "created_at": self.created_at,
            "shell": self.shell,
            "agent": self.agent.as_ref().map(|a| json!({
                "kind": a.kind.as_str(),
                "resume": a.resume,
                "transcript": a.transcript,
                "title": a.title,
                "ui": a.ui,
                "model": a.model,
                "carryover": a.carryover,
                "lineage": a.lineage.to_json(),
                "asleep": a.asleep,
            })),
        })
    }

    fn from_json(value: &serde_json::Value) -> Option<LedgerEntry> {
        let agent = match value.get("agent") {
            None | Some(serde_json::Value::Null) => None,
            Some(a) => Some(LedgerAgent {
                kind: AgentKind::parse(a.get("kind")?.as_str()?)?,
                resume: a.get("resume").and_then(|r| r.as_str()).map(str::to_string),
                transcript: a
                    .get("transcript")
                    .and_then(|t| t.as_str())
                    .map(PathBuf::from),
                title: a.get("title")?.as_str()?.to_string(),
                // Additive: an older ledger has no "ui" — default Term.
                ui: a
                    .get("ui")
                    .and_then(|u| serde_json::from_value::<SessionUi>(u.clone()).ok())
                    .unwrap_or(SessionUi::Term),
                model: a.get("model").and_then(|m| m.as_str()).map(str::to_string),
                // Additive and load-tolerant: absent, null or malformed = None.
                carryover: a
                    .get("carryover")
                    .filter(|c| !c.is_null())
                    .and_then(|c| serde_json::from_value(c.clone()).ok()),
                lineage: crate::agent_state::Lineage::from_json(a.get("lineage")),
                asleep: a
                    .get("asleep")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            }),
        };
        Some(LedgerEntry {
            id: value.get("id")?.as_str()?.to_string(),
            workspace_id: value.get("workspace_id")?.as_str()?.to_string(),
            cwd: PathBuf::from(value.get("cwd")?.as_str()?),
            pinned_name: value
                .get("pinned_name")
                .and_then(|n| n.as_str())
                .map(str::to_string),
            cols: value.get("cols")?.as_u64()? as u16,
            rows: value.get("rows")?.as_u64()? as u16,
            theme: value
                .get("theme")
                .and_then(|t| t.as_str())
                .unwrap_or("dark")
                .to_string(),
            // Additive: an older ledger has no "created_at" — 0 means "unknown".
            created_at: value
                .get("created_at")
                .and_then(|c| c.as_u64())
                .unwrap_or(0),
            // Additive: an older ledger has no "shell".
            shell: value
                .get("shell")
                .and_then(|s| s.as_str())
                .map(str::to_string),
            agent,
        })
    }
}

/// Read cap for `sessions.json`. The ledger has no session-count cap of its
/// own; an entry is two paths, a title, a model and a carryover (bounded by
/// the drivers' task caps) — a few KiB, ~20 KiB at the very worst — so
/// 16 MiB is the open sessions of hundreds of windows at their largest. A
/// bigger file is corruption, not a ledger: it boots empty and the next
/// write replaces it.
pub(crate) const MAX_LEDGER_BYTES: usize = 16 * 1024 * 1024;

/// The store's file name, for its log lines.
const LEDGER_FILE: &str = "sessions.json";

/// The on-disk ledger. One writer (the reconcile loop); writes are atomic
/// (tmp + rename) and skipped when nothing changed, so an idle daemon costs
/// zero I/O.
pub(crate) struct LedgerStore {
    path: PathBuf,
    /// Serialized body of the last write, for change detection.
    last_written: Option<String>,
    /// Writes wait: set from construction until the boot read lands, and
    /// kept while the file can't be read (the previous daemon's sessions
    /// are still in it). See the module doc.
    hold: crate::persist::Hold,
    /// The boot read has landed (whatever it found): from here on a held
    /// ledger is this store's to retry, not the boot path's.
    booted: bool,
    /// The boot entries restore has not settled yet, and the boot links.
    /// Every write while it is set carries them (see `merge_pending`).
    pending: Option<BootLedger>,
    /// Bound Mastermind chats held back while `mastermind.enabled` is off:
    /// never respawned, but carried by every write (and their journals kept,
    /// `dormant_ids`) so turning the Mastermind on brings them back
    /// (`mastermind_switched`). Unlike `pending`, they never hold back the
    /// journal budget.
    dormant: Vec<LedgerEntry>,
    /// Sessions being parked: their driver is stopping on purpose, and the
    /// chat exit path must neither retire them into Recents nor unbind them
    /// (`chat::handle_chat_exit` asks [`take_parking`]).
    parking: std::collections::HashSet<String>,
    /// Runs after each boot entry's restore outcome (tests).
    restore_step: Option<crate::persist::Hook>,
}

impl LedgerStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        LedgerStore {
            path,
            last_written: None,
            hold: crate::persist::Hold::new(true),
            booted: false,
            pending: None,
            dormant: Vec::new(),
            parking: std::collections::HashSet::new(),
            restore_step: None,
        }
    }

    /// Read what the previous daemon left, as `run` does at boot
    /// (blocking): a missing, oversized or corrupt file is an empty ledger;
    /// an unreadable one an empty ledger that keeps the writes held.
    #[cfg(test)]
    pub(crate) fn load_boot(&mut self) -> BootLedger {
        match read_boot(&self.path) {
            Ok(boot) => {
                self.landed(&boot);
                boot
            }
            Err(err) => {
                self.booted(Some(&err));
                BootLedger::default()
            }
        }
    }

    /// Run `hook` after each boot entry's restore outcome.
    #[cfg(test)]
    pub(crate) fn set_restore_step_for_tests(&mut self, hook: crate::persist::Hook) {
        self.restore_step = Some(hook);
    }

    /// The boot read landed and read `boot`: writes resume, and until
    /// restore settles them its entries are pending. One call, so no write
    /// can slip between the release and the pending set.
    fn landed(&mut self, boot: &BootLedger) {
        self.booted(None);
        self.pending = (!boot.sessions.is_empty()).then(|| boot.clone());
    }

    /// Restore is done with `id`: it is live, in Recents, or dropped.
    fn settle(&mut self, id: &str) {
        if let Some(pending) = &mut self.pending {
            pending.sessions.retain(|entry| entry.id != id);
            if pending.sessions.is_empty() {
                self.pending = None;
            }
        }
    }

    /// Whether writes are held (tests).
    #[cfg(test)]
    pub(crate) fn is_held(&self) -> bool {
        self.hold.is_held()
    }

    /// The boot read landed: writes resume unless it was unreadable (why).
    fn booted(&mut self, unreadable: Option<&dyn std::fmt::Display>) {
        self.booted = true;
        match unreadable {
            Some(reason) => self.hold.note(&self.path, LEDGER_FILE, reason),
            None => self.hold.release(&self.path, LEDGER_FILE),
        }
    }

    /// Persist the snapshot if it differs from the last write. `written_at`
    /// is excluded from the comparison (it would make every snapshot
    /// "changed") and stamped only when a real write happens.
    pub(crate) fn write_if_changed(
        &mut self,
        entries: &[LedgerEntry],
        links: &HashMap<String, String>,
    ) {
        // BTreeMap orders the links so an unchanged snapshot compares equal.
        let links: std::collections::BTreeMap<&String, &String> = links.iter().collect();
        let body = json!({
            "sessions": entries.iter().map(LedgerEntry::to_json).collect::<Vec<_>>(),
            "links": links,
        })
        .to_string();
        if self.last_written.as_deref() == Some(body.as_str()) {
            return;
        }
        if self.hold.is_held() {
            return;
        }
        if let Err(err) = self.save(&body) {
            tracing::error!(%err, "failed to persist session ledger");
            return;
        }
        self.last_written = Some(body);
    }

    fn save(&self, body: &str) -> anyhow::Result<()> {
        let full = {
            let mut value: serde_json::Value = serde_json::from_str(body)?;
            value["v"] = json!(1);
            value["written_at"] = json!(unix_now());
            value.to_string()
        };
        crate::persist::atomic_write_json(&self.path, full)
    }
}

/// The previous daemon's ledger at `path`, or why the file that is there
/// can't be read (blocking: the boot runs it on the blocking pool). The
/// store's hold logs that, once; a retry every tick must not.
fn read_boot(path: &std::path::Path) -> Result<BootLedger, std::io::Error> {
    let contents = match crate::persist::read_bounded(path, MAX_LEDGER_BYTES) {
        crate::persist::Bounded::Ok(c) => c,
        crate::persist::Bounded::Missing => return Ok(BootLedger::default()),
        crate::persist::Bounded::TooLarge => {
            tracing::warn!(path = %path.display(), "session ledger exceeds {MAX_LEDGER_BYTES} bytes; starting empty");
            return Ok(BootLedger::default());
        }
        crate::persist::Bounded::Io(err) => return Err(err),
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&contents) else {
        tracing::warn!(path = %path.display(), "corrupt session ledger; starting empty");
        return Ok(BootLedger::default());
    };
    let sessions = value
        .get("sessions")
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(LedgerEntry::from_json).collect())
        .unwrap_or_default();
    let links = value
        .get("links")
        .and_then(|l| l.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let boot = BootLedger {
        sessions,
        links,
        written_at: value
            .get("written_at")
            .and_then(|w| w.as_u64())
            .unwrap_or(0),
    };
    Ok(boot)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Reconcile tick: the fallback when no change notification fires.
const RECONCILE_TICK: Duration = Duration::from_secs(5);
/// Minimum gap between writes: cwd polls and title updates churn, and the
/// ledger lives on a (possibly NFS) home directory.
const WRITE_DEBOUNCE: Duration = Duration::from_secs(2);
/// How long a stop's last write waits for the restore entry in flight. It
/// must stay well inside every caller's stop budget (the app's local stop
/// and the remote stop script each give up after ~10 s, and the rest of the
/// stop follows this): a stop that outlasts it reports a failure while the
/// daemon exits moments later, leaving the app on a dead port. Not the
/// snapshot gate's `RESTORE_WAIT_CAP`. Past it the entry stays pending.
pub(crate) const FLUSH_RESTORE_WAIT: Duration = Duration::from_secs(5);

/// Own the ledger for the daemon's lifetime: consume what the previous
/// daemon left (resurrect / retire), then keep `sessions.json` reconciled
/// with live truth until shutdown.
pub(crate) async fn run(state: Arc<AppState>) {
    // Boot data must be read (and acted on) before the reconcile loop's
    // first write replaces it with the current — initially empty — truth.
    // Off the reactor: `~/.chimaera` may be on NFS. Until this read lands
    // the store is held, so a graceful stop meanwhile writes nothing over
    // the file (see `final_flush`).
    let path = crate::lock(&state.ledger).path.clone();
    let read = tokio::task::spawn_blocking(move || read_boot(&path)).await;
    let boot = match read {
        Ok(Ok(boot)) => {
            crate::lock(&state.ledger).landed(&boot);
            boot
        }
        Ok(Err(err)) => {
            crate::lock(&state.ledger).booted(Some(&err));
            BootLedger::default()
        }
        // A read that never finished says nothing about the file: hold.
        Err(err) => {
            crate::lock(&state.ledger).booted(Some(&err));
            BootLedger::default()
        }
    };
    consume_boot(&state, boot).await;
    loop {
        tokio::select! {
            _ = state.changes.notified() => {}
            _ = tokio::time::sleep(RECONCILE_TICK) => {}
        }
        let writable = retry_held(&state).await;
        let (entries, links) = snapshot_with_pending(&state);
        // Once the daemon is stopping, the graceful stop owns the last write
        // (lifecycle's final flush) and then ends the chat drivers politely.
        // A snapshot taken from here on could see those deliberately ended
        // chats as dead and drop them — they would never resurrect. The check
        // follows the snapshot: `stopping` is set before any driver is ended,
        // so a snapshot taken while it was clear still saw them alive.
        if state.stopping.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if writable {
            crate::lock(&state.ledger).write_if_changed(&entries, &links);
        }
        tokio::time::sleep(WRITE_DEBOUNCE).await;
    }
}

/// A held ledger, read again (off the reactor) once the boot read has
/// landed. When it reads now, the previous daemon's agents retire into
/// Recents — never dropped, never respawned mid-session — and the hold
/// lifts. Returns whether writes may go ahead.
async fn retry_held(state: &Arc<AppState>) -> bool {
    let path = {
        let ledger = crate::lock(&state.ledger);
        if !ledger.hold.is_held() {
            return true;
        }
        if !ledger.booted {
            return false; // the boot path owns that read
        }
        ledger.path.clone()
    };
    match tokio::task::spawn_blocking(move || read_boot(&path)).await {
        Ok(Ok(old)) => {
            let state2 = state.clone();
            let retired = tokio::task::spawn_blocking(move || {
                let retired = old
                    .sessions
                    .iter()
                    .filter(|entry| retire_to_recents(&state2, entry, old.written_at))
                    .count();
                if retired > 0 {
                    state2
                        .recents_epoch
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                retired
            })
            .await
            .unwrap_or(0);
            let mut ledger = crate::lock(&state.ledger);
            let path = ledger.path.clone();
            ledger.hold.release(&path, LEDGER_FILE);
            if retired > 0 {
                tracing::info!(retired, "the previous daemon's agents retired to Recents");
            }
            true
        }
        Ok(Err(err)) => {
            let mut ledger = crate::lock(&state.ledger);
            let path = ledger.path.clone();
            ledger.hold.note(&path, LEDGER_FILE, err);
            false
        }
        Err(err) => {
            let mut ledger = crate::lock(&state.ledger);
            let path = ledger.path.clone();
            ledger.hold.note(&path, LEDGER_FILE, err);
            false
        }
    }
}

/// The graceful stop's last write. A held ledger is retried first; one that
/// still can't be written (unreadable, or the boot read never landed) is
/// left as it is, and this daemon's live agent sessions retire into Recents
/// instead — the fallback that keeps them findable when the ledger can't
/// carry them to the successor (see the module doc).
///
/// A restore under way stops at its next entry (it checks `stopping`); the
/// wait lets the entry in flight land first, so the live chats the stop
/// ends next include it and nothing respawns after them. Past
/// `FLUSH_RESTORE_WAIT` it is still pending, and written verbatim.
pub(crate) async fn final_flush(state: &Arc<AppState>) {
    if crate::lock(&state.ledger).booted {
        let mut restored = state.restored.subscribe();
        let _ = tokio::time::timeout(FLUSH_RESTORE_WAIT, restored.wait_for(|done| *done)).await;
    }
    let writable = retry_held(state).await;
    let (entries, links) = snapshot_with_pending(state);
    if writable {
        crate::lock(&state.ledger).write_if_changed(&entries, &links);
        return;
    }
    let state2 = state.clone();
    let now = unix_now();
    let retired = tokio::task::spawn_blocking(move || {
        entries
            .iter()
            .filter(|entry| retire_to_recents(&state2, entry, now))
            .count()
    })
    .await
    .unwrap_or(0);
    tracing::warn!(
        retired,
        "session ledger not written at stop (unreadable); live agent sessions retired to Recents"
    );
}

/// Derive the ledger from live state. Only chimaera-spawned user sessions
/// qualify: install sessions (runtimes) are transient by design, and a
/// session without a workspace mapping could not be respawned anywhere.
/// Also called once at graceful shutdown for the final flush.
pub(crate) fn snapshot(state: &AppState) -> (Vec<LedgerEntry>, HashMap<String, String>) {
    let infos = state.sessions.list();
    // Chat-mode sessions live in a SEPARATE registry (`state.chat`), not the PTY
    // roster above. Snapshot them too — otherwise a restart resurrects terminals
    // but silently drops every chat.
    let chats = state.chat.list();
    // Each chat's process state, read BEFORE the four state locks below:
    // `carryover` takes the chat registry's own locks, which have no business
    // nesting inside ours.
    let carries: HashMap<String, chimaera_agent::Carryover> = chats
        .iter()
        .filter(|c| c.alive)
        .filter_map(|c| Some((c.id.clone(), state.chat.carryover(&c.id)?)))
        .collect();
    // Live ids across BOTH surfaces: the theme map is pruned to these, and a
    // session id belongs to at most one surface at a time.
    let live_ids: std::collections::HashSet<String> = infos
        .iter()
        .map(|i| i.id.clone())
        .chain(chats.iter().map(|c| c.id.clone()))
        .collect();
    // The theme map has no other reaper: prune it to live sessions here.
    crate::lock(&state.session_themes).retain(|id, _| live_ids.contains(id));
    crate::lock(&state.session_shells).retain(|id, _| live_ids.contains(id));

    // A hidden workspace's sessions (the app's login-node terminal) live only
    // as long as their window: a restart must not bring one back as a plain
    // local shell. Read before — never nested in — the locks below.
    let hidden = crate::lock(&state.workspaces).hidden_ids();
    let workspaces = crate::lock(&state.session_workspaces);
    let agents = crate::lock(&state.agents);
    let cwds = crate::lock(&state.current_cwds);
    let themes = crate::lock(&state.session_themes);
    let shells = crate::lock(&state.session_shells);

    let mut entries: Vec<LedgerEntry> = infos
        .iter()
        .filter(|info| info.alive)
        .filter_map(|info| {
            let workspace_id = workspaces.get(&info.id)?.clone();
            if hidden.contains(&workspace_id) {
                return None;
            }
            let agent = agents.get(&info.id).map(|record| LedgerAgent {
                kind: record.kind,
                resume: record.resume_id().or_else(|| record.resumed_from.clone()),
                transcript: record.transcript_path.clone(),
                title: record.display_name(info.title.as_deref()),
                ui: SessionUi::Term,
                model: None,
                carryover: None,
                lineage: record.lineage.clone(),
                asleep: false,
            });
            Some(LedgerEntry {
                id: info.id.clone(),
                workspace_id,
                cwd: cwds
                    .get(&info.id)
                    .cloned()
                    .unwrap_or_else(|| info.cwd.clone()),
                pinned_name: info.renamed.then(|| info.name.clone()),
                cols: info.cols,
                rows: info.rows,
                theme: themes
                    .get(&info.id)
                    .cloned()
                    .unwrap_or_else(|| "dark".into()),
                created_at: info.created_at,
                shell: agent
                    .is_none()
                    .then(|| shells.get(&info.id).cloned())
                    .flatten(),
                agent,
            })
        })
        .collect();

    // Chat sessions: same identity model, but the resume handle is the driver's
    // OWN native session/thread id (ChatInfo::native_session_id), the surface is
    // `Chat`, and there is no PTY grid (defaults). Dedup by id against the PTY
    // entries above (a mid-view-switch could momentarily list both; the PTY wins
    // — a live terminal is the current truth).
    let pty_ids: std::collections::HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let chat_entries: Vec<LedgerEntry> = chats
        .iter()
        .filter(|c| c.alive && !pty_ids.contains(c.id.as_str()))
        .filter_map(|c| {
            let workspace_id = workspaces.get(&c.id)?.clone();
            if hidden.contains(&workspace_id) {
                return None;
            }
            let kind = AgentKind::parse(c.agent.as_str())?;
            let record = agents.get(&c.id);
            let title = record
                .map(|r| r.display_name(None))
                .unwrap_or_else(|| kind.as_str().to_string());
            Some(LedgerEntry {
                id: c.id.clone(),
                workspace_id,
                cwd: cwds.get(&c.id).cloned().unwrap_or_else(|| c.cwd.clone()),
                pinned_name: record.and_then(|r| r.custom_title.clone()),
                cols: 120,
                rows: 40,
                theme: themes.get(&c.id).cloned().unwrap_or_else(|| "dark".into()),
                created_at: c.created_at_ms / 1000,
                shell: None,
                agent: Some(LedgerAgent {
                    kind,
                    // A resumed claude reports its id only with its first
                    // turn's system/init; until then the handle is the one
                    // it was resumed from (2.1.283+ keeps it). Without this
                    // a chat restored twice with no turn between forgot
                    // its conversation (observed live while fixing #271).
                    resume: c
                        .native_session_id
                        .clone()
                        .filter(|id| !id.is_empty())
                        .or_else(|| record.and_then(|r| r.resumed_from.clone())),
                    // What claude's hooks report it is writing — after an
                    // `EnterWorktree` that is the worktree's project dir, not
                    // the one this chat's cwd derives (option 3 of #271).
                    transcript: record.and_then(|r| r.transcript_path.clone()),
                    title,
                    ui: SessionUi::Chat,
                    model: c.model.clone(),
                    carryover: carries.get(&c.id).cloned(),
                    lineage: record.map(|r| r.lineage.clone()).unwrap_or_default(),
                    asleep: c.asleep,
                }),
            })
        })
        .collect();
    drop(pty_ids);
    entries.extend(chat_entries);

    let links = crate::lock(&state.links)
        .iter()
        .filter(|(t, a)| live_ids.contains(t.as_str()) && live_ids.contains(a.as_str()))
        .map(|(t, a)| (t.clone(), a.clone()))
        .collect();
    (entries, links)
}

/// `snapshot`, plus the boot entries restore has not settled. Pending is
/// read first: an entry is live before it settles, so it can be in both
/// (deduped by id) but never in neither.
/// What the next ledger write would hold (the Mastermind boot tests).
#[cfg(test)]
pub(crate) fn snapshot_for_tests(state: &AppState) -> (Vec<LedgerEntry>, HashMap<String, String>) {
    snapshot_with_pending(state)
}

fn snapshot_with_pending(state: &AppState) -> (Vec<LedgerEntry>, HashMap<String, String>) {
    forget_unbound_dormant(state, None);
    let (pending, dormant) = {
        let ledger = crate::lock(&state.ledger);
        (ledger.pending.clone(), ledger.dormant.clone())
    };
    let (mut entries, links) = snapshot_pending_only(state, pending);
    for entry in dormant {
        if !entries.iter().any(|e| e.id == entry.id) {
            entries.push(entry);
        }
    }
    (entries, links)
}

fn snapshot_pending_only(
    state: &AppState,
    pending: Option<BootLedger>,
) -> (Vec<LedgerEntry>, HashMap<String, String>) {
    let (entries, links) = snapshot(state);
    merge_pending(entries, links, pending.as_ref())
}

/// The live sessions plus the pending boot entries. A live row wins by id;
/// a pending row is also skipped when a live row resumes the same native
/// conversation (the user reopened it from Recents under a new id). A boot
/// link survives when both its endpoints are in the result.
///
/// A row in both landed while the stop was under way, and its process ran
/// nothing yet (the pick-up is skipped once stopping): until its first
/// event its carryover is the default, so the pending one is what it still
/// owes the successor (the bridge, the cut-off work).
fn merge_pending(
    mut entries: Vec<LedgerEntry>,
    mut links: HashMap<String, String>,
    pending: Option<&BootLedger>,
) -> (Vec<LedgerEntry>, HashMap<String, String>) {
    let Some(pending) = pending else {
        return (entries, links);
    };
    let live = entries.len();
    for old in &pending.sessions {
        if let Some(row) = entries[..live].iter_mut().find(|e| e.id == old.id) {
            if let (Some(agent), Some(was)) = (row.agent.as_mut(), old.agent.as_ref()) {
                let fresh = agent
                    .carryover
                    .as_ref()
                    .is_none_or(|c| *c == chimaera_agent::Carryover::default());
                if fresh && was.carryover.is_some() {
                    agent.carryover = was.carryover.clone();
                }
            }
            continue;
        }
        let reopened = old.agent.as_ref().is_some_and(|was| {
            was.resume.is_some()
                && entries[..live].iter().any(|e| {
                    e.agent
                        .as_ref()
                        .is_some_and(|a| a.kind == was.kind && a.resume == was.resume)
                })
        });
        if !reopened {
            entries.push(old.clone());
        }
    }
    let ids: std::collections::HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    for (terminal, agent) in &pending.links {
        if ids.contains(terminal.as_str()) && ids.contains(agent.as_str()) {
            links
                .entry(terminal.clone())
                .or_insert_with(|| agent.clone());
        }
    }
    (entries, links)
}

/// Restore the boot ledger, then release what waited on it: the held-back
/// sessions snapshots, and the chat-journal budget, which cannot run earlier —
/// until a ledgered chat respawns it is live nowhere, yet its journal is what
/// it resumes from.
pub(crate) async fn consume_boot(state: &Arc<AppState>, boot: BootLedger) {
    restore(state, boot).await;
    // Serving started concurrently; sessions snapshots held back by
    // `wait_restored` may flow now that the roster is whole. A stop waits
    // on it too (`final_flush`).
    state.restored.send_replace(true);
    // A stop left entries pending: chats live nowhere whose journals the
    // next boot resumes from, so the budget waits for that boot.
    if crate::lock(&state.ledger).pending.is_some() {
        return;
    }
    crate::chat::prune_journals(state, None).await;
}

/// The error `respawn` returns when the daemon began stopping before the
/// spawn: the entry stays pending (nothing retires, nothing spawns).
#[derive(Debug)]
pub(crate) struct RestoreStopped;

impl std::fmt::Display for RestoreStopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the daemon is stopping")
    }
}

impl std::error::Error for RestoreStopped {}

fn stopping(state: &AppState) -> bool {
    state.stopping.load(std::sync::atomic::Ordering::Relaxed)
}

/// Act on what the previous daemon left: resurrect what can come back
/// faithfully, retire the rest into Recents. Never silent — the log says
/// what happened to every entry.
pub(crate) async fn restore(state: &Arc<AppState>, boot: BootLedger) {
    if boot.sessions.is_empty() {
        return;
    }
    // Restored agents' settings name this build's own copy, not the path
    // another build can replace: the pin runs in the background from the
    // same moment, so its first attempt is waited for, for a bounded time.
    crate::agent_hook::pin::first_outcome(crate::agent_hook::pin::RESTORE_WAITS).await;
    // `daemon.restoreSessions` off = retire agents into Recents (their
    // conversations must still be findable) and let shells go.
    let restore = crate::lock(&state.settings).restore_sessions();
    let mut respawned = 0usize;
    let mut retired = 0usize;
    // One patient look for the agents about to come back, started now and
    // awaited at the first agent: a login shell that is slow right after a
    // restart (everything starts at once, or an rc tool is waiting on its own
    // lock) must not retire every chat through a 6 s check each.
    let mut warm = {
        let mut kinds = Vec::new();
        for entry in &boot.sessions {
            let Some(agent) = &entry.agent else { continue };
            let known = crate::lock(&state.workspaces)
                .get(&entry.workspace_id)
                .is_some();
            if matches!(plan_restore(entry, restore, known), RestorePlan::Respawn)
                && !kinds.contains(&agent.kind)
            {
                kinds.push(agent.kind);
            }
        }
        (!kinds.is_empty()).then(|| {
            let state = state.clone();
            tokio::spawn(async move { crate::launcher::warm_for_restore(&state, kinds).await })
        })
    };
    // The kinds that look could not be asked about, once it has been awaited.
    let mut unanswered: Vec<AgentKind> = Vec::new();
    for (done, entry) in boot.sessions.iter().enumerate() {
        // The rest stay pending: the stop's write carries them to the next
        // boot verbatim, and nothing spawns after the stop ends the chats.
        if stopping(state) {
            tracing::info!(
                left = boot.sessions.len() - done,
                "daemon stopping mid-restore; the rest wait for the next boot"
            );
            break;
        }
        let workspace = crate::lock(&state.workspaces).get(&entry.workspace_id);
        let plan = plan_restore(entry, restore, workspace.is_some());
        // A workspace's bound Mastermind, while the Mastermind is off: kept
        // dormant (its entry, its binding, its journal), never respawned —
        // hidden, it could still run its loops and goal where nobody sees
        // or stops them.
        // A bound Mastermind's respawn runs under the switch lock, deciding
        // on the setting as it reads then; a switch landing meanwhile waits
        // and then sees the session (`mastermind_switched`).
        let bound_mastermind = matches!(plan, RestorePlan::Respawn)
            && workspace
                .as_ref()
                .is_some_and(|w| bound_as_mastermind(w, &entry.id));
        let _switching = if bound_mastermind {
            Some(SWITCHING.lock().await)
        } else {
            None
        };
        let dormant = bound_mastermind
            && workspace
                .as_ref()
                .is_some_and(|w| is_dormant_mastermind(state, w, entry));
        let settled = match plan {
            RestorePlan::Respawn if dormant => {
                tracing::info!(session = %entry.id,
                    "kai is off (mastermind.enabled); its session waits, unspawned");
                park(state, entry.clone());
                true
            }
            RestorePlan::Respawn => {
                let workspace = workspace.expect("plan requires a workspace");
                if entry.agent.is_some() {
                    if let Some(warm) = warm.take() {
                        unanswered = warm.await.unwrap_or_default();
                    }
                }
                // The shell did not answer for this agent within the restore
                // budget: asking again per session would be a 6 s shell each,
                // with the roster held back meanwhile, for the same outcome.
                let asked = match &entry.agent {
                    Some(agent) if unanswered.contains(&agent.kind) => Err(anyhow::anyhow!(
                        "the login shell did not answer for {} within the restore budget",
                        agent.kind.as_str()
                    )),
                    _ => respawn(state, entry, workspace).await,
                };
                match asked {
                    // Landed as the stop began: kept pending as well, so the
                    // stop's write keeps what its process owes (`merge_pending`).
                    Ok(()) => {
                        respawned += 1;
                        // Switched off while it was spawning: park it now.
                        if bound_mastermind && !crate::workspaces::mastermind_enabled(state) {
                            park_one(state, &entry.id, Some(entry));
                        }
                        !stopping(state)
                    }
                    Err(err) if err.is::<RestoreStopped>() => false,
                    Err(err) if err.is::<crate::chat::MastermindMcpUnavailable>() => {
                        tracing::info!(session = %entry.id, %err, "kai parked");
                        park(state, entry.clone());
                        true
                    }
                    Err(err) => {
                        tracing::warn!(session = %entry.id, %err, "resurrection failed");
                        if retire_off_reactor(state, entry, boot.written_at).await {
                            retired += 1;
                        }
                        true
                    }
                }
            }
            RestorePlan::Retire => {
                if retire_off_reactor(state, entry, boot.written_at).await {
                    retired += 1;
                }
                true
            }
            RestorePlan::Drop => true,
        };
        let step = {
            let mut ledger = crate::lock(&state.ledger);
            if settled {
                ledger.settle(&entry.id);
            }
            ledger.restore_step.clone()
        };
        crate::persist::run_hook(step.as_ref());
    }
    // Linked-terminal edges survive only when both endpoints did.
    {
        let live: std::collections::HashSet<String> =
            state.sessions.list().into_iter().map(|i| i.id).collect();
        let mut links = crate::lock(&state.links);
        for (terminal, agent) in &boot.links {
            if live.contains(terminal) && live.contains(agent) {
                links.insert(terminal.clone(), agent.clone());
            }
        }
    }
    if retired > 0 {
        state
            .recents_epoch
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if respawned > 0 || retired > 0 {
        tracing::info!(
            respawned,
            retired,
            of = boot.sessions.len(),
            "restored sessions from the ledger"
        );
        state.changes.notify_waiters();
    }
}

/// Whether `entry` is `workspace`'s bound Mastermind chat while the
/// Mastermind is off.
fn is_dormant_mastermind(
    state: &AppState,
    workspace: &crate::workspaces::Workspace,
    entry: &LedgerEntry,
) -> bool {
    !crate::workspaces::mastermind_enabled(state)
        && entry
            .agent
            .as_ref()
            .is_some_and(|a| a.ui == SessionUi::Chat)
        && workspace
            .mastermind
            .as_ref()
            .is_some_and(|m| m.session_id == entry.id)
}

/// Hold `entry` dormant (one row per id).
fn park(state: &AppState, entry: LedgerEntry) {
    let mut ledger = crate::lock(&state.ledger);
    ledger.dormant.retain(|e| e.id != entry.id);
    ledger.dormant.push(entry);
}

/// The ids held dormant: their journals stay out of the prune.
pub(crate) fn dormant_ids(state: &AppState) -> Vec<String> {
    crate::lock(&state.ledger)
        .dormant
        .iter()
        .map(|e| e.id.clone())
        .collect()
}

/// Release `id`'s parking mark: its exit is handled.
pub(crate) fn take_parking(state: &AppState, id: &str) {
    crate::lock(&state.ledger).parking.remove(id);
}

/// Whether `id` is being parked (its exit not handled yet).
pub(crate) fn is_parking(state: &AppState, id: &str) -> bool {
    parking(state, id)
}

fn parking(state: &AppState, id: &str) -> bool {
    crate::lock(&state.ledger).parking.contains(id)
}

/// Every change of the Mastermind's running state — a switch's park or
/// wake, a boot restore's respawn of a bound Mastermind — runs under this
/// one lock, so a quick off/on/off converges on the setting as it ends up.
static SWITCHING: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(Default::default);

/// How long a wake waits for a parked session's exit to be handled.
const PARKED_EXIT_WAIT: Duration = Duration::from_secs(15);

/// Forget every parking mark: the daemon is stopping, so no parked exit
/// will be handled (`handle_chat_exit` returns early), and a mark must not
/// outlive the process it was about. The dormant entries themselves are
/// carried by the stop's ledger write.
pub(crate) fn clear_parking(state: &AppState) {
    crate::lock(&state.ledger).parking.clear();
}

/// `mastermind.enabled` changed (a settings PUT or a hand-edit). Runs on
/// the runtime, off the settings path that noticed it, under
/// [`SWITCHING`], acting on the setting as it reads THEN: off parks every
/// live bound Mastermind chat (its ledger entry dormant, its binding kept,
/// its driver stopped); on respawns every dormant entry still bound.
pub(crate) fn mastermind_switched(state: &Arc<AppState>, before: bool, after: bool) {
    if before == after {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let state = state.clone();
    rt.spawn(async move {
        let _switching = SWITCHING.lock().await;
        if crate::workspaces::mastermind_enabled(&state) {
            wake_dormant(&state).await;
        } else {
            park_live(&state);
        }
    });
}

/// The workspaces' bound Mastermind ids.
fn bound_masterminds(state: &AppState) -> Vec<(String, String)> {
    crate::lock(&state.workspaces)
        .mastermind_bindings()
        .into_iter()
        .collect()
}

/// Park the live session `sid`: its ledger entry (from the live snapshot,
/// else `known`) goes dormant, then its driver stops. Without an entry to
/// keep it is left running (a stop would lose it). Caller holds
/// [`SWITCHING`].
fn park_one(state: &AppState, sid: &str, known: Option<&LedgerEntry>) {
    if parking(state, sid) {
        return;
    }
    let entry = snapshot(state)
        .0
        .into_iter()
        .find(|e| e.id == sid)
        .or_else(|| known.cloned());
    let Some(entry) = entry else {
        tracing::warn!(session = %sid, "kai's session to park has no ledger entry; left running");
        return;
    };
    park(state, entry);
    crate::lock(&state.ledger).parking.insert(sid.to_string());
    if state.chat.kill(sid) {
        tracing::info!(session = %sid,
            "the Mastermind is off; its session stopped and waits, unspawned");
    } else if state.chat.is_asleep(sid) {
        // Asleep: no process to stop and no exit to wait for.
        crate::chat::settle_parked(state, sid);
        tracing::info!(session = %sid,
            "the Mastermind is off; its sleeping session waits, unspawned");
    } else {
        crate::lock(&state.ledger).parking.remove(sid);
    }
    state.changes.notify_waiters();
}

/// Park every live bound Mastermind. Caller holds [`SWITCHING`].
fn park_live(state: &Arc<AppState>) {
    if stopping(state) {
        return;
    }
    for (_, sid) in bound_masterminds(state) {
        if state.chat.get(&sid).is_some_and(|c| c.alive) {
            park_one(state, &sid, None);
        }
    }
}

/// Respawn every dormant entry still bound. An entry leaves the dormant
/// list only once its session is back (never in between: the ledger would
/// drop it), a parked session's pending exit is waited out first, and a
/// setting that went off meanwhile parks it again. Caller holds
/// [`SWITCHING`].
async fn wake_dormant(state: &Arc<AppState>) {
    forget_unbound_dormant(state, None);
    let dormant = crate::lock(&state.ledger).dormant.clone();
    for entry in dormant {
        if stopping(state) || !crate::workspaces::mastermind_enabled(state) {
            break;
        }
        let workspace = crate::lock(&state.workspaces).get(&entry.workspace_id);
        let Some(workspace) = workspace.filter(|w| bound_as_mastermind(w, &entry.id)) else {
            continue;
        };
        // Parked a moment ago: its exit removes the old identity, so the
        // respawn must come after it.
        let deadline = tokio::time::Instant::now() + PARKED_EXIT_WAIT;
        while parking(state, &entry.id) || state.chat.contains(&entry.id) {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if parking(state, &entry.id) || state.chat.contains(&entry.id) {
            tracing::warn!(session = %entry.id,
                "kai's previous process has not exited; it waits for the next switch");
            continue;
        }
        match respawn(state, &entry, workspace).await {
            Ok(()) => {
                crate::lock(&state.ledger)
                    .dormant
                    .retain(|e| e.id != entry.id);
                if !crate::workspaces::mastermind_enabled(state) {
                    park_one(state, &entry.id, Some(&entry));
                }
            }
            Err(err) => tracing::warn!(session = %entry.id, %err,
                "kai was switched on but its session did not come back; it waits for the next boot"),
        }
    }
    state.changes.notify_waiters();
}

/// Whether `workspace` binds `sid` as its Mastermind.
fn bound_as_mastermind(workspace: &crate::workspaces::Workspace, sid: &str) -> bool {
    workspace
        .mastermind
        .as_ref()
        .is_some_and(|m| m.session_id == sid)
}

/// Drop every dormant entry whose workspace no longer binds it (re-bound,
/// unbound or removed): at the next boot it would otherwise respawn as an
/// ordinary visible chat. Called on every ledger write, by the binding
/// routes and by workspace removal. A workspace with a binding change in
/// flight (`mastermind_switching`: a PUT spawning its successor, which may
/// still roll back) keeps its entry, unless it is `settled`, the workspace
/// whose change the caller itself has just completed.
pub(crate) fn forget_unbound_dormant(state: &AppState, settled: Option<&str>) {
    let dormant = crate::lock(&state.ledger).dormant.clone();
    if dormant.is_empty() {
        return;
    }
    let in_flight = crate::lock(&state.mastermind_switching).clone();
    let keep: std::collections::HashSet<String> = {
        let workspaces = crate::lock(&state.workspaces);
        dormant
            .iter()
            .filter(|e| {
                (in_flight.contains(&e.workspace_id) && settled != Some(e.workspace_id.as_str()))
                    || workspaces
                        .get(&e.workspace_id)
                        .is_some_and(|w| bound_as_mastermind(&w, &e.id))
            })
            .map(|e| e.id.clone())
            .collect()
    };
    crate::lock(&state.ledger)
        .dormant
        .retain(|e| keep.contains(&e.id));
}

#[derive(Debug, PartialEq)]
enum RestorePlan {
    Respawn,
    Retire,
    Drop,
}

/// Pure restore policy, split out for tests: shells and claude respawn
/// (claude resumes its conversation; a claude that never got a transcript
/// has nothing to lose and boots fresh). An Antigravity terminal respawns
/// with `agy --conversation <id>` when the ledger knows its id: agy's
/// statusLine reports the conversation it is on, including after an
/// in-TUI `/resume` or `/new` (`AgentKind::terminal_reports_conversation`).
/// A Codex TUI reports nothing, so any id the ledger holds for it is only
/// the one it started from; respawning that while pretending continuity
/// would be a lie, so that entry retires into Recents instead.
///
/// A **chat** session respawns for BOTH agents: the chat drivers resume
/// in-band (claude `--resume`, codex `thread/resume`) and the on-disk journal
/// replays regardless, so a chat always comes back as a chat when restore is
/// on. The transcript-existence check that gates a claude resume lives in
/// `chat::resurrect_chat` (a fresh boot is the honest fallback there).
fn plan_restore(entry: &LedgerEntry, restore_enabled: bool, workspace_exists: bool) -> RestorePlan {
    match &entry.agent {
        None if restore_enabled && workspace_exists => RestorePlan::Respawn,
        None => RestorePlan::Drop,
        Some(agent) if agent.ui == SessionUi::Chat => {
            if restore_enabled && workspace_exists {
                RestorePlan::Respawn
            } else {
                RestorePlan::Retire
            }
        }
        Some(agent) => {
            let resumable = agent.kind == AgentKind::Claude
                || (agent.kind.terminal_resume()
                    && agent.kind.terminal_reports_conversation()
                    && agent.resume.is_some());
            if restore_enabled && workspace_exists && resumable {
                RestorePlan::Respawn
            } else {
                RestorePlan::Retire
            }
        }
    }
}

/// The resume id to actually pass, verified against disk through the one
/// shared lookup (`claude_store`): the recorded transcript path, the
/// session's own cwd's store location, then the workspace root's (`root`;
/// the cwd may be a worktree that is gone now). A conversation whose
/// transcript does not exist gets `None` — resuming it would only produce an
/// instantly-dead "No conversation found" pane. (Claude 2.1.204 interactive
/// sessions persist no transcript, so this is a normal case, not a
/// corruption case.) Blocking.
fn resolve_resume(
    claude_projects_dir: &std::path::Path,
    entry: &LedgerEntry,
    root: Option<&std::path::Path>,
) -> Option<String> {
    let agent = entry.agent.as_ref()?;
    let id = agent.resume.as_deref()?;
    let recorded: Vec<PathBuf> = agent.transcript.iter().cloned().collect();
    let cwds: Vec<PathBuf> = std::iter::once(entry.cwd.clone())
        .chain(root.map(std::path::Path::to_path_buf))
        .collect();
    crate::claude_store::find_blocking(claude_projects_dir, id, &recorded, &cwds)
        .map(|_| id.to_string())
}

async fn respawn(
    state: &Arc<AppState>,
    entry: &LedgerEntry,
    workspace: crate::workspaces::Workspace,
) -> anyhow::Result<()> {
    // Chat sessions resurrect through the chat spawn path (regenerate the
    // per-session settings/mcp files against THIS daemon, resume the native
    // conversation, reuse the existing on-disk journal) — a wholly different
    // recipe from the PTY path below.
    if entry
        .agent
        .as_ref()
        .is_some_and(|a| a.ui == SessionUi::Chat)
    {
        return crate::chat::resurrect_chat(state, entry, workspace).await;
    }
    // A cwd deleted while the daemon was down falls back to the workspace
    // root — a shell somewhere beats no shell.
    let cwd = if entry.cwd.is_dir() {
        entry.cwd.clone()
    } else {
        workspace.root.clone()
    };
    let mut title_hint = None;
    let kind = match &entry.agent {
        None => crate::spawn::SpawnKind::Shell,
        Some(agent) => {
            // Claude's id needs its transcript on disk; the others keep
            // conversations in their own store by id and resume it as given.
            let resume = if agent.kind == AgentKind::Claude {
                let store = state.claude_projects_dir.clone();
                let entry = entry.clone();
                let root = workspace.root.clone();
                tokio::task::spawn_blocking(move || resolve_resume(&store, &entry, Some(&root)))
                    .await
                    .ok()
                    .flatten()
            } else {
                agent.resume.clone()
            };
            if resume.is_none() && agent.resume.is_some() {
                tracing::info!(session = %entry.id,
                    "conversation transcript is gone; respawning fresh instead of --resume");
            }
            // Whether resuming or starting over, the successor keeps the old
            // display title until claude re-titles it — the rail row must
            // not reset to a bare "claude".
            title_hint = Some(agent.title.clone());
            crate::spawn::SpawnKind::Agent {
                kind: agent.kind,
                model: None,
                resume,
            }
        }
    };
    let spec = crate::spawn::SpawnSpec {
        workspace,
        id: Some(entry.id.clone()),
        name: entry.pinned_name.clone(),
        cwd: Some(cwd),
        cols: Some(entry.cols),
        rows: Some(entry.rows),
        theme: entry.theme.clone(),
        title_hint,
        // Launch text isn't persisted: a resurrected session re-runs the
        // durable prelude scopes (host ⊕ workspace) only.
        prelude: None,
        shell: entry.shell.clone(),
        kind,
        started_by: crate::history::StartedBy::Restart,
        lineage: entry
            .agent
            .as_ref()
            .map(|a| a.lineage.clone())
            .unwrap_or_default(),
    };
    if stopping(state) {
        return Err(RestoreStopped.into());
    }
    match crate::spawn::spawn_session(state, spec).await {
        Ok(_) => Ok(()),
        Err(crate::spawn::SpawnFailure::AgentUnavailable(msg)) => anyhow::bail!("{msg}"),
        Err(crate::spawn::SpawnFailure::Internal(err)) => Err(err),
    }
}

/// `retire_to_recents` on the blocking pool: the Recents write and the
/// transcript lookup are file I/O on a possibly-NFS home.
async fn retire_off_reactor(state: &Arc<AppState>, entry: &LedgerEntry, last_active: u64) -> bool {
    let (state, entry) = (state.clone(), entry.clone());
    tokio::task::spawn_blocking(move || retire_to_recents(&state, &entry, last_active))
        .await
        .unwrap_or(false)
}

/// Remember a non-resurrectable agent conversation in its workspace's
/// Recents, honoring `retire()`'s rules (untitled claude boots carry
/// nothing recognizable and are skipped). Returns whether a row landed.
/// Blocking.
fn retire_to_recents(state: &Arc<AppState>, entry: &LedgerEntry, last_active: u64) -> bool {
    // Not coming back under this id: the files its agent ran with go (on the
    // blocking pool, like every caller of this).
    crate::agents::remove_session_files(&state.runtime_dir(), &entry.id);
    let Some(agent) = &entry.agent else {
        return false; // shells have no conversation to remember
    };
    let title = entry
        .pinned_name
        .clone()
        .unwrap_or_else(|| agent.title.clone());
    if agent.kind == AgentKind::Claude && title == agent.kind.as_str() {
        return false;
    }
    let is_chat = agent.ui == SessionUi::Chat;
    let root = crate::lock(&state.workspaces)
        .get(&entry.workspace_id)
        .map(|w| w.root);
    let recent = crate::recents::RecentEntry {
        kind: agent.kind,
        title,
        // Only promise resumption the handle can actually deliver. The other
        // agents resume by id from their own store (no transcript file to
        // check), so their native id passes straight through; claude (chat or
        // TUI) needs the transcript on disk (`resolve_resume`), else the row
        // honestly starts fresh (existing UI rule).
        resume: if agent.kind != AgentKind::Claude {
            agent.resume.clone()
        } else {
            resolve_resume(&state.claude_projects_dir, entry, root.as_deref())
        },
        supersedes: Vec::new(),
        last_active: if last_active > 0 {
            last_active
        } else {
            unix_now()
        },
        // Reopen in the surface it last ran as, so a chat reopens as chat.
        ui: Some(if is_chat {
            SessionUi::Chat
        } else {
            SessionUi::Term
        }),
        transcript: agent.transcript.clone(),
        cwd: (root.as_ref() != Some(&entry.cwd)).then(|| entry.cwd.clone()),
        origin: Some(agent.lineage.origin_of(&entry.id).to_string()),
        parent: agent.lineage.parent.clone(),
    };
    crate::lock(&state.recents).push(&entry.workspace_id, recent, None);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_entry() -> LedgerEntry {
        LedgerEntry {
            id: "s-1".into(),
            workspace_id: "w1".into(),
            cwd: PathBuf::from("/tmp"),
            pinned_name: None,
            cols: 120,
            rows: 40,
            theme: "dark".into(),
            created_at: 1_700_000_000,
            shell: Some("/bin/zsh".into()),
            agent: None,
        }
    }

    fn agent_entry(kind: AgentKind, resume: Option<&str>) -> LedgerEntry {
        LedgerEntry {
            agent: Some(LedgerAgent {
                kind,
                resume: resume.map(str::to_string),
                transcript: None,
                title: "fix the tests".into(),
                ui: SessionUi::Term,
                model: None,
                carryover: None,
                lineage: Default::default(),
                asleep: false,
            }),
            ..shell_entry()
        }
    }

    /// A chat-surface agent entry (resurrects as chat).
    fn chat_entry(kind: AgentKind, resume: Option<&str>) -> LedgerEntry {
        let mut e = agent_entry(kind, resume);
        e.agent.as_mut().unwrap().ui = SessionUi::Chat;
        e
    }

    /// `--resume` is only passed when the conversation's transcript exists —
    /// at the hook-recorded path or the conventional store location. Claude
    /// 2.1.204 interactive sessions write no transcript, so a missing file
    /// is the NORMAL case, and resuming it would spawn an instantly-dead
    /// "No conversation found" pane.
    #[test]
    fn resume_requires_a_transcript_on_disk() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-resume-test-{}",
            std::process::id()
        ));
        let store = dir.join("projects");
        let cwd = dir.join("ws");
        std::fs::create_dir_all(&cwd).unwrap();

        let mut entry = agent_entry(AgentKind::Claude, Some("conv-1"));
        entry.cwd = cwd.clone();

        // No transcript anywhere: no resume.
        assert_eq!(resolve_resume(&store, &entry, None), None);

        // The conventional store location for this cwd counts.
        let derived_dir = store.join(crate::launcher::encode_cwd(&cwd));
        std::fs::create_dir_all(&derived_dir).unwrap();
        std::fs::write(derived_dir.join("conv-1.jsonl"), "{}\n").unwrap();
        assert_eq!(
            resolve_resume(&store, &entry, None),
            Some("conv-1".to_string())
        );
        std::fs::remove_file(derived_dir.join("conv-1.jsonl")).unwrap();

        // The hook-recorded path counts wherever claude filed it in the
        // store (an agent that entered a worktree moved it there).
        let moved_dir = store.join("-elsewhere--claude-worktrees-x");
        std::fs::create_dir_all(&moved_dir).unwrap();
        let recorded = moved_dir.join("conv-1.jsonl");
        std::fs::write(&recorded, "{}\n").unwrap();
        entry.agent.as_mut().unwrap().transcript = Some(recorded.clone());
        assert_eq!(
            resolve_resume(&store, &entry, None),
            Some("conv-1".to_string())
        );
        std::fs::remove_file(&recorded).unwrap();
        entry.agent.as_mut().unwrap().transcript = None;

        // A worktree cwd that is gone: the root's store location still counts.
        let root = dir.join("root");
        entry.cwd = dir.join("gone-worktree");
        let root_dir = store.join(crate::launcher::encode_cwd(&root));
        std::fs::create_dir_all(&root_dir).unwrap();
        std::fs::write(root_dir.join("conv-1.jsonl"), "{}\n").unwrap();
        assert_eq!(resolve_resume(&store, &entry, None), None);
        assert_eq!(
            resolve_resume(&store, &entry, Some(&root)),
            Some("conv-1".to_string())
        );

        // Shells and resume-less agents never resolve.
        assert_eq!(resolve_resume(&store, &shell_entry(), Some(&root)), None);
        assert_eq!(
            resolve_resume(&store, &agent_entry(AgentKind::Claude, None), Some(&root)),
            None
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restore_policy() {
        // Shells and claude respawn; other agents retire unless their id is known.
        assert_eq!(
            plan_restore(&shell_entry(), true, true),
            RestorePlan::Respawn
        );
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Claude, Some("abc")), true, true),
            RestorePlan::Respawn
        );
        // Claude without a transcript still respawns — nothing to lose.
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Claude, None), true, true),
            RestorePlan::Respawn
        );
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Codex, None), true, true),
            RestorePlan::Retire
        );
        // A Codex TUI never confirms its thread: an id held for it may be
        // stale, so it still retires.
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Codex, Some("thread-1")), true, true),
            RestorePlan::Retire
        );
        // agy's statusLine reports its conversation: it comes back by id.
        assert_eq!(
            plan_restore(
                &agent_entry(AgentKind::Antigravity, Some("conv-1")),
                true,
                true
            ),
            RestorePlan::Respawn
        );
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Antigravity, None), true, true),
            RestorePlan::Retire
        );
        // Grok's terminal takes no id: its entry retires even with one.
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Grok, Some("g-1")), true, true),
            RestorePlan::Retire
        );
        // Chat sessions respawn for BOTH agents (both chat drivers resume
        // in-band; the journal replays regardless) — unlike the TUI codex above.
        assert_eq!(
            plan_restore(&chat_entry(AgentKind::Claude, Some("abc")), true, true),
            RestorePlan::Respawn
        );
        assert_eq!(
            plan_restore(&chat_entry(AgentKind::Codex, Some("thread-1")), true, true),
            RestorePlan::Respawn
        );
        // Chat with restore disabled retires (reopen still replays the journal).
        assert_eq!(
            plan_restore(&chat_entry(AgentKind::Codex, Some("thread-1")), false, true),
            RestorePlan::Retire
        );
        // Restore disabled: conversations must still be findable, shells go.
        assert_eq!(plan_restore(&shell_entry(), false, true), RestorePlan::Drop);
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Claude, Some("abc")), false, true),
            RestorePlan::Retire
        );
        // Workspace unregistered while the daemon was down: nowhere to spawn,
        // but the conversation is still worth remembering.
        assert_eq!(plan_restore(&shell_entry(), true, false), RestorePlan::Drop);
        assert_eq!(
            plan_restore(&agent_entry(AgentKind::Claude, Some("abc")), true, false),
            RestorePlan::Retire
        );
    }

    /// A stop's write: live rows win by id, a pending row the user reopened
    /// under a new id (same agent, same native resume) is not written twice,
    /// the rest carry over verbatim, and a boot link needs both endpoints.
    #[test]
    fn pending_merge_dedupes_by_id_and_native_resume() {
        let with_id = |mut e: LedgerEntry, id: &str| {
            e.id = id.into();
            e
        };
        let carry = chimaera_agent::Carryover {
            remote_control: true,
            turn_in_flight: true,
            ..Default::default()
        };
        let mut live_a = with_id(chat_entry(AgentKind::Claude, Some("conv-a")), "a");
        live_a.cwd = PathBuf::from("/live");
        let mut old_a = with_id(chat_entry(AgentKind::Claude, Some("conv-a")), "a");
        old_a.agent.as_mut().unwrap().carryover = Some(carry.clone());
        let live_c = with_id(chat_entry(AgentKind::Codex, Some("t-1")), "c");
        let old_b = with_id(chat_entry(AgentKind::Codex, Some("t-1")), "b");
        // Same resume handle, other agent: a different conversation.
        let old_d = with_id(chat_entry(AgentKind::Claude, Some("t-1")), "d");
        let old_s = with_id(shell_entry(), "s");
        let live_links: HashMap<String, String> = [("c".into(), "a".into())].into();
        let pending = BootLedger {
            sessions: vec![old_a, old_b, old_d.clone(), old_s.clone()],
            links: [
                ("s".to_string(), "d".to_string()),
                ("x".to_string(), "a".to_string()),
                ("s2".to_string(), "b".to_string()),
            ]
            .into(),
            written_at: 7,
        };

        let (entries, links) = merge_pending(
            vec![live_a.clone(), live_c.clone()],
            live_links.clone(),
            Some(&pending),
        );
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "d", "s"]);
        // The live row, with the carryover its fresh process still owes.
        let mut expect_a = live_a.clone();
        expect_a.agent.as_mut().unwrap().carryover = Some(carry.clone());
        assert_eq!(entries[0], expect_a);
        assert_eq!(entries[1], live_c);
        assert_eq!((&entries[2], &entries[3]), (&old_d, &old_s));
        let expect_links: HashMap<String, String> =
            [("c".into(), "a".into()), ("s".into(), "d".into())].into();
        assert_eq!(links, expect_links);

        // A live row whose process has reported state keeps its own.
        let mut busy_a = live_a.clone();
        let own = chimaera_agent::Carryover {
            ultracode: true,
            ..Default::default()
        };
        busy_a.agent.as_mut().unwrap().carryover = Some(own.clone());
        let (entries, _) = merge_pending(vec![busy_a], HashMap::new(), Some(&pending));
        assert_eq!(entries[0].agent.as_ref().unwrap().carryover, Some(own));

        // Nothing pending: the live snapshot as it is.
        let (entries, links) = merge_pending(vec![live_a.clone()], live_links.clone(), None);
        assert_eq!((entries, links), (vec![live_a], live_links));
    }

    #[test]
    fn every_chat_provider_keeps_its_surface_and_resume_handle_across_restart() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-provider-ledger-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.json");
        let mut store = LedgerStore::new(path.clone());
        store.load_boot(); // the boot read lands: writes may go ahead
        let entries: Vec<_> = AgentKind::ALL
            .into_iter()
            .map(|kind| {
                let mut entry = chat_entry(kind, Some("native-session"));
                entry.id = kind.as_str().into();
                entry
            })
            .collect();
        store.write_if_changed(&entries, &HashMap::new());
        let loaded = LedgerStore::new(path).load_boot();
        assert_eq!(loaded.sessions, entries);
        for entry in loaded.sessions {
            assert_eq!(plan_restore(&entry, true, true), RestorePlan::Respawn);
            assert_eq!(plan_restore(&entry, false, true), RestorePlan::Retire);
            assert_eq!(entry.agent.unwrap().ui, SessionUi::Chat);
        }
    }

    #[test]
    fn ledger_round_trips_through_disk() {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-ledger-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sessions.json");
        let mut store = LedgerStore::new(path.clone());
        store.load_boot(); // the boot read lands: writes may go ahead

        let mut chat = chat_entry(AgentKind::Claude, Some("conv-2"));
        chat.id = "s-3".into();
        // A reopened conversation that is a thread: both ids survive.
        chat.agent.as_mut().unwrap().lineage = crate::agent_state::Lineage {
            origin: Some("s-first".into()),
            parent: Some("s-1".into()),
            rank: Some(3),
            proposed: true,
        };
        chat.agent.as_mut().unwrap().asleep = true;
        chat.agent.as_mut().unwrap().carryover = Some(chimaera_agent::Carryover {
            remote_control: true,
            ultracode: true,
            turn_in_flight: true,
            background: vec![chimaera_agent::CarriedTask {
                id: "bg-1".into(),
                task_type: "local_bash".into(),
                description: "Watch the CI run".into(),
                workflow_name: None,
                monitor: true,
            }],
            pickup_at_ms: 1_790_000_000_000,
            wakeup: Some(chimaera_agent::model::ScheduledWakeup {
                at_ms: 1_790_000_060_000,
                scheduled_at_ms: 1_790_000_000_000,
                reason: "Check the deploy".into(),
                prompt: "/loop check the deploy".into(),
            }),
            jobs: vec![chimaera_agent::model::ScheduledJob {
                id: "f2143f41".into(),
                cron: "*/10 * * * *".into(),
                schedule: "Every 10 minutes".into(),
                prompt: "post the error rate".into(),
                recurring: true,
                next_at_ms: Some(1_790_000_600_000),
                created_at_ms: 1_790_000_000_000,
                expires_at_ms: None,
            }],
            goal: Some(chimaera_agent::CarriedGoal {
                objective: "all api tests pass".into(),
                status: "active".into(),
                set_at_ms: 1_790_000_000_000,
            }),
        });
        let entries = vec![
            shell_entry(),
            LedgerEntry {
                pinned_name: Some("data wrangling".into()),
                ..agent_entry(AgentKind::Claude, Some("conv-1"))
            },
            chat,
        ];
        let links: HashMap<String, String> = [("s-1".to_string(), "s-2".to_string())].into();
        store.write_if_changed(&entries, &links);

        let boot = LedgerStore::new(path.clone()).load_boot();
        // Full-struct equality → created_at (1_700_000_000 on shell_entry)
        // survived the disk round-trip, so a resurrected session keeps its age.
        assert_eq!(boot.sessions, entries);
        assert_eq!(boot.links.get("s-1").map(String::as_str), Some("s-2"));
        assert!(boot.written_at > 0);

        // Additive: an OLDER ledger with no "created_at" loads as 0 (unknown),
        // so resurrection falls back to stamping now — never a panic.
        std::fs::write(
            &path,
            r#"{"sessions":[{"id":"s-old","workspace_id":"w1","cwd":"/tmp","cols":80,"rows":24,"theme":"dark","agent":null}],"links":{}}"#,
        )
        .unwrap();
        let old = LedgerStore::new(path.clone()).load_boot();
        assert_eq!(old.sessions.len(), 1);
        assert_eq!(old.sessions[0].created_at, 0);
        assert_eq!(
            old.sessions[0].shell, None,
            "an older ledger names no shell"
        );

        // An older chat entry without "carryover" (or a malformed one) loads
        // as None, which resurrection reads as "fall back to the settings".
        std::fs::write(
            &path,
            r#"{"sessions":[{"id":"c-old","workspace_id":"w1","cwd":"/tmp","cols":80,"rows":24,"theme":"dark","agent":{"kind":"claude","title":"t","ui":"chat"}},{"id":"c-bad","workspace_id":"w1","cwd":"/tmp","cols":80,"rows":24,"theme":"dark","agent":{"kind":"claude","title":"t","ui":"chat","carryover":{"background":"nope"}}}],"links":{}}"#,
        )
        .unwrap();
        let old = LedgerStore::new(path.clone()).load_boot();
        assert_eq!(old.sessions.len(), 2);
        assert!(old
            .sessions
            .iter()
            .all(|e| e.agent.as_ref().unwrap().carryover.is_none()));
        // Nor does it say the chat was asleep.
        assert!(old
            .sessions
            .iter()
            .all(|e| !e.agent.as_ref().unwrap().asleep));

        // Unchanged snapshots skip the write (mtime stays put).
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        store.write_if_changed(&entries, &links);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime);

        // A missing or corrupt file is an empty ledger, never an error.
        std::fs::write(&path, "not json").unwrap();
        assert!(LedgerStore::new(path.clone())
            .load_boot()
            .sessions
            .is_empty());
        std::fs::remove_file(&path).unwrap();
        assert!(LedgerStore::new(path).load_boot().sessions.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }
}
