//! Per-session durable event journal + in-memory replay ring.
//!
//! One append-only, size-capped JSONL file per chat session under
//! `<data>/chat/` (the repo's durable-state rule: JSONL, capped, never
//! SQLite), plus a bounded in-memory ring that serves the common
//! attach-with-recent-last_seq case without touching disk. Sequence numbers
//! are assigned once, before fan-out, so the journal, the live broadcast,
//! and every client agree on them — this is the seq-replay contract from
//! docs/design/README.md's transport section, realized for structured streams.
//!
//! Disk writes happen on a dedicated writer thread fed over a bounded tokio
//! channel: `~/.chimaera` may be NFS on an HPC login node, and a hung write
//! must stall the one agent (async backpressure — [`Journal::append`] yields,
//! never parks a runtime worker) rather than grow memory or freeze the pump.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::model::AgentEvent;

/// Journal file cap; on overflow the file is compacted down to
/// [`JournalCaps::compact_target`] at a turn boundary.
const FILE_CAP: u64 = 4 * 1024 * 1024;
const COMPACT_TARGET: u64 = 2 * 1024 * 1024;
/// Ring bounds: the cheap replay path for reconnects.
const RING_MAX_ENTRIES: usize = 1024;
const RING_MAX_BYTES: usize = 1024 * 1024;
/// No single journal line may exceed this; oversized events are replaced
/// (they would blow the ring/replay budgets downstream).
const MAX_ENTRY_BYTES: usize = 256 * 1024;
/// Writer-queue depth. Small enough that pending-but-unwritten entries are
/// always still in the ring (entries ≤ queue cap < ring cap), so replay
/// never has a hole; deep enough to ride out normal fs latency.
const WRITE_QUEUE_DEPTH: usize = 256;

/// Directory budgets, enforced by [`prune_dir`] once boot restore settles and
/// again on every chat spawn.
pub const DIR_MAX_BYTES: u64 = 100 * 1024 * 1024;
pub const DIR_MAX_FILES: usize = 200;

#[derive(Clone, Copy, Debug)]
pub struct JournalCaps {
    pub file_cap: u64,
    pub compact_target: u64,
    pub ring_max_entries: usize,
    pub ring_max_bytes: usize,
}

impl Default for JournalCaps {
    fn default() -> Self {
        Self {
            file_cap: FILE_CAP,
            compact_target: COMPACT_TARGET,
            ring_max_entries: RING_MAX_ENTRIES,
            ring_max_bytes: RING_MAX_BYTES,
        }
    }
}

/// One journaled event: the unit of replay and of the live broadcast.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SeqEvent {
    pub seq: u64,
    pub ts: u64,
    pub ev: AgentEvent,
}

enum WriteOp {
    Line(Vec<u8>),
    /// Drain barrier: ack once everything before it hit the file.
    Sync(oneshot::Sender<()>),
}

struct RingState {
    ring: VecDeque<(Arc<SeqEvent>, usize)>,
    ring_bytes: usize,
    next_seq: u64,
    /// What resumes the agent on its own, as the file ended when opened and
    /// folded with every `Goal` / `Schedule` appended since (see
    /// [`Journal::reopened`]). Kept here, under the one lock `append` already
    /// takes, so a respawn never has to read the file for it.
    latest: Reopened,
}

pub struct Journal {
    path: PathBuf,
    state: Mutex<RingState>,
    /// `Option` so [`Drop`] can close the channel (drop the sender) *before*
    /// joining the writer — otherwise the writer's `blocking_recv` never
    /// returns and the join hangs.
    tx: Option<mpsc::Sender<WriteOp>>,
    /// Joined on drop so no writer thread outlives its `Journal`; a stale
    /// writer still draining to the same file would collide seqs with
    /// [`append_marker`], which reopens it.
    writer: Option<std::thread::JoinHandle<()>>,
    /// Highest seq the writer thread has accounted for (written or
    /// deliberately dropped); ring eviction never drops an entry the file
    /// doesn't have yet, and this must keep advancing even when writes fail
    /// so eviction stays enabled (bounded memory beats a durable line the
    /// disk already refused).
    written_seq: Arc<AtomicU64>,
    caps: JournalCaps,
}

/// See [`Journal::reopened`].
#[derive(Clone, Debug, Default)]
pub struct Reopened {
    pub goal: Option<crate::model::GoalState>,
    pub jobs: Vec<crate::model::ScheduledJob>,
    /// The last task list's brief and the last open items, what a resumed
    /// chat's row starts with. Kept across `Exited`: a daemon stop journals
    /// one, and the restart's resume continues the same conversation. Reset
    /// by `Forked` (the copied prefix is the parent's) and by the empty
    /// level-sets a fresh, non-resumed spawn journals (`ChatManager::spawn`).
    pub plan: Option<crate::PlanBrief>,
    pub open_items: Vec<crate::model::OpenItem>,
    /// Waiting user messages (a `queued` echo) no `UserMessageUpdate` has
    /// settled yet, oldest first. A driver's teardown settles its own, so
    /// any left when a new process starts were stranded by a process that
    /// died without one (a hard daemon stop). The newest
    /// [`WAITING_CAP`] are kept: one process never holds more.
    pub waiting: VecDeque<String>,
}

/// Bound on [`Reopened::waiting`]: the manager refuses a send past this many
/// undelivered ones, so a single process never strands more.
pub const WAITING_CAP: usize = crate::RETAINED_SENDS_MAX;

impl Reopened {
    fn fold(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::Goal { goal, .. } => self.goal = goal.clone(),
            AgentEvent::Schedule { jobs, .. } => self.jobs = jobs.clone(),
            AgentEvent::Plan { entries } => self.plan = crate::PlanBrief::of(entries),
            AgentEvent::OpenItems { items, .. } => self.open_items = items.clone(),
            // A fork's copied prefix is its parent's conversation: the
            // task list and the notes on it are the parent's, not the fork's.
            AgentEvent::Forked { .. } => {
                self.plan = None;
                self.open_items.clear();
            }
            AgentEvent::UserMessage {
                id: Some(id),
                queued: true,
                ..
            } => {
                if !self.waiting.contains(id) {
                    if self.waiting.len() >= WAITING_CAP {
                        self.waiting.pop_front();
                    }
                    self.waiting.push_back(id.clone());
                }
            }
            AgentEvent::UserMessageUpdate { id, .. } => self.waiting.retain(|w| w != id),
            _ => {}
        }
    }
}

impl Journal {
    /// The goal and session jobs this journal holds NOW: what the file said
    /// when it was opened, folded with every `Goal` / `Schedule` appended
    /// since. A respawn of the same conversation starts from it (claude's
    /// `--resume` keeps both), and it must not depend on the writer thread
    /// having flushed: `ChatManager::spawn` reads it off the still-live
    /// journal of the process that just exited.
    pub fn reopened(&self) -> Reopened {
        self.state
            .lock()
            .expect("journal state lock")
            .latest
            .clone()
    }

    pub fn open(dir: &Path, session_id: &str) -> Result<Self> {
        Self::open_with(dir, session_id, JournalCaps::default())
    }

    pub fn open_with(dir: &Path, session_id: &str, caps: JournalCaps) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let path = dir.join(format!("{session_id}.jsonl"));

        // Resume seq continuity across daemon restarts: the next seq picks up
        // after whatever the existing file ends with. Read as bytes and track
        // the offset just past the last newline-terminated, parseable line —
        // a SIGKILL mid-write can leave a torn tail (partial line, or one that
        // splits a multi-byte char), and gluing the next append onto it would
        // lose an event or silently reset numbering. Truncate the tail so the
        // next write starts on a clean boundary.
        let mut last_seq = 0u64;
        let mut size = 0u64;
        let mut reopened = Reopened::default();
        if let Ok(bytes) = fs::read(&path) {
            size = bytes.len() as u64;
            let mut line_start = 0usize;
            let mut good_end = 0u64;
            for (i, b) in bytes.iter().enumerate() {
                if *b == b'\n' {
                    if let Ok(entry) = serde_json::from_slice::<SeqEvent>(&bytes[line_start..i]) {
                        last_seq = last_seq.max(entry.seq);
                        good_end = (i + 1) as u64;
                        reopened.fold(&entry.ev);
                    }
                    line_start = i + 1;
                }
            }
            if good_end < size {
                if let Ok(f) = fs::OpenOptions::new().write(true).open(&path) {
                    if f.set_len(good_end).is_ok() {
                        tracing::warn!(
                            path = %path.display(),
                            dropped = size - good_end,
                            "trimmed torn journal tail after crash"
                        );
                        size = good_end;
                    }
                }
            }
        }

        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("open {}", path.display()))?;

        let (tx, rx) = mpsc::channel::<WriteOp>(WRITE_QUEUE_DEPTH);
        let written_seq = Arc::new(AtomicU64::new(last_seq));
        let writer = WriterThread {
            file,
            path: path.clone(),
            size,
            caps,
            written_seq: Arc::clone(&written_seq),
        };
        let handle = std::thread::Builder::new()
            .name(format!("journal-{session_id}"))
            .spawn(move || writer.run(rx))
            .context("spawn journal writer thread")?;

        Ok(Self {
            path,
            state: Mutex::new(RingState {
                ring: VecDeque::new(),
                ring_bytes: 0,
                next_seq: last_seq + 1,
                latest: reopened,
            }),
            tx: Some(tx),
            writer: Some(handle),
            written_seq,
            caps,
        })
    }

    /// Assign the next seq, journal the event, and return it for broadcast.
    /// Awaits (yields the runtime worker) only if the writer queue is full (fs
    /// stalled) — deliberate async backpressure toward the one agent instead
    /// of unbounded buffering or a parked executor thread.
    pub async fn append(&self, ev: AgentEvent) -> Arc<SeqEvent> {
        let (entry, line) = {
            let mut state = self.state.lock().expect("journal state lock");
            let seq = state.next_seq;
            state.next_seq += 1;
            let ts = now_ms();

            let mut entry = Arc::new(SeqEvent { seq, ts, ev });
            let mut line = serde_json::to_vec(&*entry).expect("AgentEvent serializes");
            if line.len() > MAX_ENTRY_BYTES {
                let bytes = line.len();
                if let Some(shortened) = shortened_user_message(&entry.ev, seq, ts) {
                    tracing::warn!(
                        seq,
                        bytes,
                        "journal entry exceeded size cap; user message cut"
                    );
                    (entry, line) = shortened;
                } else {
                    tracing::warn!(seq, bytes, "journal entry exceeded size cap; replaced");
                    entry = Arc::new(SeqEvent {
                        seq,
                        ts,
                        ev: AgentEvent::Error {
                            message: format!(
                                "event exceeded the {MAX_ENTRY_BYTES}-byte journal cap"
                            ),
                            fatal: false,
                            sign_in: false,
                        },
                    });
                    line = serde_json::to_vec(&*entry).expect("Error event serializes");
                }
            }
            line.push(b'\n');
            debug_assert_eq!(
                parse_seq(&line),
                Some(seq),
                "seq must be the first serialized key for the write-path scan"
            );
            // The entry as journaled (an oversized Schedule became an Error
            // marker above, and the file will say so too).
            state.latest.fold(&entry.ev);

            let line_len = line.len();
            state.ring.push_back((Arc::clone(&entry), line_len));
            state.ring_bytes += line_len;
            let written = self.written_seq.load(Ordering::Acquire);
            while (state.ring.len() > self.caps.ring_max_entries
                || state.ring_bytes > self.caps.ring_max_bytes)
                && state.ring.front().is_some_and(|(e, _)| e.seq <= written)
            {
                if let Some((_, len)) = state.ring.pop_front() {
                    state.ring_bytes -= len;
                }
            }
            (entry, line)
        };

        // A send error means the writer thread died (disk gone); the session
        // keeps streaming from the ring rather than dying with the disk.
        if let Some(tx) = &self.tx {
            if tx.send(WriteOp::Line(line)).await.is_err() {
                tracing::error!(path = %self.path.display(), "journal writer gone; entries now memory-only");
            }
        }
        entry
    }

    pub fn last_seq(&self) -> u64 {
        self.state.lock().expect("journal state lock").next_seq - 1
    }

    /// Everything after `last_seq`, oldest first. Serves from the ring when
    /// it covers the gap; otherwise drains the writer and reads the file
    /// (bounded by the file cap). Blocking — callers on the async side wrap
    /// this in `spawn_blocking`.
    pub fn replay_from(&self, last_seq: u64) -> Result<Vec<Arc<SeqEvent>>> {
        {
            let state = self.state.lock().expect("journal state lock");
            let ring_covers = match state.ring.front() {
                Some((front, _)) => front.seq <= last_seq + 1,
                None => state.next_seq == last_seq + 1,
            };
            if ring_covers {
                return Ok(state
                    .ring
                    .iter()
                    .filter(|(e, _)| e.seq > last_seq)
                    .map(|(e, _)| Arc::clone(e))
                    .collect());
            }
        }

        // Ring can't serve: barrier-drain the writer so the file is current,
        // then merge file contents with anything appended meanwhile. Retry the
        // merge if the ring's front is still ahead of the file's max: an event
        // could have been persisted-then-evicted during the unlocked file read,
        // leaving a gap in neither source. The retry re-reads the now-larger
        // file; bounded because each pass advances file_max.
        for _ in 0..4 {
            self.sync();
            let content = fs::read_to_string(&self.path)
                .with_context(|| format!("read {}", self.path.display()))?;
            let mut events: Vec<Arc<SeqEvent>> = Vec::new();
            for line in content.lines() {
                match serde_json::from_str::<SeqEvent>(line) {
                    Ok(entry) if entry.seq > last_seq => events.push(Arc::new(entry)),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(%err, "skipping corrupt journal line"),
                }
            }
            let file_max = events.last().map(|e| e.seq).unwrap_or(last_seq);
            let state = self.state.lock().expect("journal state lock");
            let ring_front = state.ring.front().map(|(e, _)| e.seq);
            if ring_front.is_some_and(|front| front > file_max + 1) {
                // Gap between file and ring; drop the lock and re-read.
                continue;
            }
            events.extend(
                state
                    .ring
                    .iter()
                    .filter(|(e, _)| e.seq > file_max)
                    .map(|(e, _)| Arc::clone(e)),
            );
            return Ok(events);
        }
        // Extremely unlikely (four failed re-reads): fall back to the ring's
        // full contents after last_seq rather than returning a known gap.
        let state = self.state.lock().expect("journal state lock");
        Ok(state
            .ring
            .iter()
            .filter(|(e, _)| e.seq > last_seq)
            .map(|(e, _)| Arc::clone(e))
            .collect())
    }

    /// Block until the writer thread has flushed everything queued so far.
    /// Callers on the async side wrap `replay_from` (which calls this) in
    /// `spawn_blocking`; use [`Journal::sync_async`] from an async context.
    pub fn sync(&self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if let Some(tx) = &self.tx {
            if tx.blocking_send(WriteOp::Sync(ack_tx)).is_ok() {
                let _ = ack_rx.blocking_recv();
            }
        }
    }

    /// Async drain barrier, for the pump task (see [`Journal::sync`]).
    pub async fn sync_async(&self) {
        let (ack_tx, ack_rx) = oneshot::channel();
        if let Some(tx) = &self.tx {
            if tx.send(WriteOp::Sync(ack_tx)).await.is_ok() {
                let _ = ack_rx.await;
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Close the channel (drop the sender) so the writer's blocking_recv
        // returns, then join it — no writer thread may outlive its Journal, or
        // it would still be draining to a file that append_marker reopens.
        self.tx = None;
        if let Some(handle) = self.writer.take() {
            let _ = handle.join();
        }
    }
}

struct WriterThread {
    file: fs::File,
    path: PathBuf,
    size: u64,
    caps: JournalCaps,
    written_seq: Arc<AtomicU64>,
}

impl WriterThread {
    fn run(mut self, mut rx: mpsc::Receiver<WriteOp>) {
        while let Some(op) = rx.blocking_recv() {
            match op {
                WriteOp::Line(line) => {
                    let seq = parse_seq(&line);
                    match self.file.write_all(&line) {
                        Ok(()) => self.size += line.len() as u64,
                        Err(err) => {
                            tracing::error!(%err, path = %self.path.display(), "journal write failed");
                            // Terminate any partial write with a newline so the
                            // next line can't glue onto a torn record.
                            let _ = self.file.write_all(b"\n");
                        }
                    }
                    // Advance written_seq even on failure: it gates ring
                    // eviction, and a frozen value under a persistent write
                    // error (quota, dead mount) would grow the ring without
                    // bound. A durable line the disk refused is not worth the
                    // memory on a shared login node.
                    if let Some(seq) = seq {
                        self.written_seq.store(seq, Ordering::Release);
                    }
                    if self.size > self.caps.file_cap {
                        if let Err(err) = self.compact() {
                            tracing::error!(%err, path = %self.path.display(), "journal compaction failed");
                        }
                    }
                }
                WriteOp::Sync(ack) => {
                    let _ = self.file.flush();
                    let _ = ack.send(());
                }
            }
        }
    }

    /// Rewrite the file keeping the newest ~compact_target bytes, cut at a
    /// turn boundary when one exists, with a `Truncated` head marker so
    /// replaying clients know history was dropped (the agent's own
    /// transcript remains the full source of truth).
    fn compact(&mut self) -> Result<()> {
        let content = fs::read_to_string(&self.path)?;
        let lines: Vec<&str> = content.lines().collect();
        if lines.len() < 2 {
            return Ok(());
        }

        // Walk from the end until we've accumulated the target budget…
        let mut kept_bytes = 0u64;
        let mut cut = lines.len();
        while cut > 0 && kept_bytes < self.caps.compact_target {
            cut -= 1;
            kept_bytes += lines[cut].len() as u64 + 1;
        }
        // …then prefer the next turn boundary at or after the cut, so a
        // transcript never resumes mid-turn. Parse each candidate rather than
        // substring-matching "turn_started" — that needle also appears inside
        // message/tool text that quotes the protocol, which would cut mid-turn.
        let boundary = lines[cut..]
            .iter()
            .position(|l| {
                serde_json::from_str::<SeqEvent>(l)
                    .map(|e| matches!(e.ev, AgentEvent::TurnStarted { .. }))
                    .unwrap_or(false)
            })
            .map(|off| cut + off);
        let cut = boundary.unwrap_or(cut).min(lines.len() - 1);
        if cut == 0 {
            return Ok(());
        }

        // Seq of the first kept line (walk forward past any corrupt line so
        // the marker abuts real history instead of defaulting to a bogus seq).
        let first_kept_seq = lines[cut..]
            .iter()
            .find_map(|l| serde_json::from_str::<SeqEvent>(l).ok().map(|e| e.seq))
            .unwrap_or(1);
        let marker = SeqEvent {
            seq: first_kept_seq.saturating_sub(1),
            ts: now_ms(),
            ev: AgentEvent::Truncated,
        };

        let tmp = self.path.with_extension("jsonl.tmp");
        {
            let mut out = fs::File::create(&tmp)?;
            let mut buf = serde_json::to_vec(&marker)?;
            buf.push(b'\n');
            for line in &lines[cut..] {
                buf.extend_from_slice(line.as_bytes());
                buf.push(b'\n');
            }
            out.write_all(&buf)?;
            self.size = buf.len() as u64;
        }
        fs::rename(&tmp, &self.path)?;
        self.file = fs::OpenOptions::new().append(true).open(&self.path)?;
        Ok(())
    }
}

/// A user's message too long for one journal line, cut to fit instead of
/// replaced. A send near the text limit, or a shorter one full of characters
/// JSON escapes six to one, serializes past the line cap; an `Error` in its
/// place would erase the user's own message from the transcript and drop its
/// delivery id, so the later `UserMessageUpdate` for it resolves nothing.
/// Every field but the text is kept (all small and bounded); the text keeps
/// its head and tail around the marker tool output uses. `None` for any other
/// event.
fn shortened_user_message(ev: &AgentEvent, seq: u64, ts: u64) -> Option<(Arc<SeqEvent>, Vec<u8>)> {
    let AgentEvent::UserMessage { text, .. } = ev else {
        return None;
    };
    // The serialized size depends on how the kept text escapes: halve what
    // is kept until the line fits. Bounded: the text is at most the command
    // limit, so this is a handful of rounds.
    let mut keep = MAX_ENTRY_BYTES / 2;
    loop {
        let mut shortened = ev.clone();
        if let AgentEvent::UserMessage { text: kept, .. } = &mut shortened {
            *kept = crate::model::cap_head_tail(text, keep / 2, keep / 2).0;
        }
        let entry = Arc::new(SeqEvent {
            seq,
            ts,
            ev: shortened,
        });
        let line = serde_json::to_vec(&*entry).expect("AgentEvent serializes");
        if line.len() <= MAX_ENTRY_BYTES {
            return Some((entry, line));
        }
        if keep == 0 {
            return None;
        }
        keep /= 2;
    }
}

/// Cheap seq extraction from a serialized line (`{"seq":N,…`) — avoids a
/// full parse on the write hot path.
fn parse_seq(line: &[u8]) -> Option<u64> {
    let s = std::str::from_utf8(line).ok()?;
    let rest = s.strip_prefix("{\"seq\":")?;
    let end = rest.find([',', '}'])?;
    rest[..end].parse().ok()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Maps an agent's native session handle (claude session id / codex thread
/// id) to the chimaera session whose journal holds that conversation, so a
/// resume seeds chat history. Small, capped, atomically rewritten.
#[derive(Default)]
pub struct JournalIndex {
    path: PathBuf,
    entries: Mutex<Vec<IndexEntry>>,
    /// Serialize mutate+snapshot+rename as one transaction. Init and its
    /// initial EffortState are persisted on separate blocking workers; without
    /// this guard an older snapshot can win the rename race after newer state.
    persist_lock: Mutex<()>,
}

#[derive(Clone, Serialize, Deserialize)]
struct IndexEntry {
    native_id: String,
    session_id: String,
    ts: u64,
    /// Last authoritative effort read-back for this native conversation.
    /// Codex rollout history records turn contexts but app-server resume does
    /// not rehydrate the setting, so this small side-index must carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    /// The model and permission mode the conversation last ran with, for the
    /// same reason: a reopen (resume, rewind, fork, post-restart
    /// resurrection) must come back as it was, and neither agent rehydrates
    /// them from its own history. Additive: older rows simply lack them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    /// The user's own per-chat auto-compact pick (claude's session flag);
    /// absent = the daemon's setting decides. Only picks are recorded, and
    /// a fork or rewind branch inherits its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_compact: Option<bool>,
}

/// What a native conversation last ran with. A reopened chat starts from
/// these; the per-agent [`AgentPrefs`] only seed what a chat does not carry
/// itself (a brand-new one, or a setting recorded before this index knew it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    /// The user's own auto-compact pick (claude), which the server writes
    /// into a reopened session's generated `--settings` file. `None` = the
    /// daemon's `agents.autoCompact` decides.
    pub auto_compact: Option<bool>,
}

const INDEX_MAX_ENTRIES: usize = 200;

impl JournalIndex {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("index.json");
        let entries = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            entries: Mutex::new(entries),
            persist_lock: Mutex::new(()),
        }
    }

    pub fn record(&self, native_id: &str, session_id: &str) {
        self.upsert(native_id, session_id, |_| {});
    }

    /// Re-key the conversation's row at the tail (most recent last), carrying
    /// the settings it already held through `apply`. One atomic rewrite.
    fn upsert(&self, native_id: &str, session_id: &str, apply: impl FnOnce(&mut IndexEntry)) {
        let _persist = self.persist_lock.lock().expect("index persist lock");
        let mut entries = self.entries.lock().expect("index lock");
        let previous = entries.iter().rev().find(|e| e.native_id == native_id);
        let mut entry = IndexEntry {
            native_id: native_id.to_string(),
            session_id: session_id.to_string(),
            ts: now_ms(),
            effort: previous.and_then(|e| e.effort.clone()),
            model: previous.and_then(|e| e.model.clone()),
            mode: previous.and_then(|e| e.mode.clone()),
            auto_compact: previous.and_then(|e| e.auto_compact),
        };
        apply(&mut entry);
        entries.retain(|e| e.native_id != native_id);
        entries.push(entry);
        if entries.len() > INDEX_MAX_ENTRIES {
            let excess = entries.len() - INDEX_MAX_ENTRIES;
            entries.drain(..excess);
        }
        let snapshot = entries.clone();
        drop(entries);
        if let Err(err) = save_atomic(&self.path, &snapshot) {
            tracing::warn!(%err, "failed to save journal index");
        }
    }

    /// Record what the conversation now runs with. Values are picker ids,
    /// bounded like every selector on the wire; an over-long one is dropped
    /// rather than stored. Blocking fs — call from a blocking worker.
    pub fn record_settings(
        &self,
        native_id: &str,
        session_id: &str,
        apply: impl FnOnce(&mut ConversationSettings),
    ) {
        self.upsert(native_id, session_id, |entry| {
            let mut settings = ConversationSettings {
                model: entry.model.take(),
                effort: entry.effort.take(),
                mode: entry.mode.take(),
                auto_compact: entry.auto_compact,
            };
            apply(&mut settings);
            let bounded = |value: Option<String>| {
                value.filter(|v| !v.is_empty() && v.len() <= crate::model::COMMAND_SELECTOR_MAX)
            };
            entry.model = bounded(settings.model).filter(|m| crate::model::is_real_model(m));
            entry.effort = bounded(settings.effort);
            entry.mode = bounded(settings.mode);
            entry.auto_compact = settings.auto_compact;
        });
    }

    /// The conversation's last known settings (all `None` for an unknown id).
    pub fn settings(&self, native_id: &str) -> ConversationSettings {
        self.entries
            .lock()
            .expect("index lock")
            .iter()
            .rev()
            .find(|e| e.native_id == native_id)
            .map(|e| ConversationSettings {
                model: e.model.clone().filter(|m| crate::model::is_real_model(m)),
                effort: e.effort.clone(),
                mode: e.mode.clone(),
                auto_compact: e.auto_compact,
            })
            .unwrap_or_default()
    }

    pub fn lookup(&self, native_id: &str) -> Option<String> {
        self.entries
            .lock()
            .expect("index lock")
            .iter()
            .rev()
            .find(|e| e.native_id == native_id)
            .map(|e| e.session_id.clone())
    }

    /// Persist the latest parent-thread effort beside its resume mapping.
    /// Upsert rather than update-only: Init and EffortState are detached onto
    /// blocking workers and may reach this lock in either order.
    pub fn record_effort(&self, native_id: &str, session_id: &str, effort: Option<String>) {
        self.record_settings(native_id, session_id, |s| s.effort = effort);
    }

    pub fn effort(&self, native_id: &str) -> Option<String> {
        self.entries
            .lock()
            .expect("index lock")
            .iter()
            .rev()
            .find(|e| e.native_id == native_id)
            .and_then(|e| e.effort.clone())
    }

    /// Return the indexed effort, or migrate a pre-effort index entry from
    /// its bounded Chimaera journal. This is a blocking, one-time upgrade path;
    /// callers must run it on a blocking worker. Successful recovery is
    /// immediately indexed for this native conversation only.
    pub fn effort_or_recover(&self, native_id: &str) -> Option<String> {
        let session_id = {
            let entries = self.entries.lock().expect("index lock");
            let entry = entries
                .iter()
                .rev()
                .find(|entry| entry.native_id == native_id)?;
            if entry.effort.is_some() {
                return entry.effort.clone();
            }
            entry.session_id.clone()
        };
        let journal_path = self.path.parent()?.join(format!("{session_id}.jsonl"));
        let content = fs::read_to_string(&journal_path).ok()?;
        let effort = recover_selected_effort(&content)?;
        tracing::info!(%native_id, %session_id, %effort, "recovered Codex effort from journal");
        self.record_effort(native_id, &session_id, Some(effort.clone()));
        Some(effort)
    }
}

/// The last model / reasoning effort a user chose on an agent kind — what a
/// NEW chat of that kind starts with (the official TUIs remember the same
/// pair; chimaera's in-session picks are session-scoped on both wires, so it
/// has to remember them itself). Keyed by agent kind (`claude` / `codex`),
/// not by conversation: that is `IndexEntry.effort`'s job.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The last permission/approval mode picked (a `ModeInfo.id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default)]
    pub ts: u64,
}

/// Durable, tiny (one row per agent kind), atomically rewritten — the same
/// discipline as [`JournalIndex`], in `prefs.json` beside it.
#[derive(Default)]
pub struct AgentPrefsStore {
    path: PathBuf,
    prefs: Mutex<std::collections::HashMap<String, AgentPrefs>>,
    persist_lock: Mutex<()>,
}

impl AgentPrefsStore {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("prefs.json");
        let prefs = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            prefs: Mutex::new(prefs),
            persist_lock: Mutex::new(()),
        }
    }

    pub fn get(&self, agent: &str) -> AgentPrefs {
        let mut prefs = self
            .prefs
            .lock()
            .expect("prefs lock")
            .get(agent)
            .cloned()
            .unwrap_or_default();
        prefs.model = prefs.model.filter(|m| crate::model::is_real_model(m));
        // A no-prompt mode belongs to the conversation that picked it, never
        // to the default a fresh chat opens with (#527).
        prefs.mode = prefs.mode.filter(|m| !crate::model::is_no_prompt_mode(m));
        prefs
    }

    /// Remember a user-chosen model (the picker value the agent accepts).
    /// Blocking fs — call from a blocking worker.
    pub fn record_model(&self, agent: &str, model: &str) {
        if crate::model::is_real_model(model) {
            self.update(agent, |p| p.model = Some(model.to_string()));
        }
    }

    /// Remember the effort the user picked for the agent kind. Blocking fs.
    pub fn record_effort(&self, agent: &str, effort: &str) {
        self.update(agent, |p| p.effort = Some(effort.to_string()));
    }

    /// Remember the permission/approval mode the user picked. Blocking fs.
    /// No-prompt modes are conversation-only (#527) and are never stored here.
    pub fn record_mode(&self, agent: &str, mode: &str) {
        if !crate::model::is_no_prompt_mode(mode) {
            self.update(agent, |p| p.mode = Some(mode.to_string()));
        }
    }

    fn update(&self, agent: &str, apply: impl FnOnce(&mut AgentPrefs)) {
        // Values are picker ids, bounded like every selector on the wire;
        // the map itself is bounded by the agent-kind vocabulary.
        if agent.is_empty() || agent.len() > 32 {
            return;
        }
        let _persist = self.persist_lock.lock().expect("prefs persist lock");
        let snapshot = {
            let mut prefs = self.prefs.lock().expect("prefs lock");
            // Validate on a candidate first: a refused value must leave the
            // remembered one untouched, in memory and on disk.
            let mut candidate = prefs.get(agent).cloned().unwrap_or_default();
            apply(&mut candidate);
            let valid = |v: &Option<String>| {
                v.as_deref()
                    .is_none_or(|s| !s.is_empty() && s.len() <= crate::model::COMMAND_SELECTOR_MAX)
            };
            if !valid(&candidate.model) || !valid(&candidate.effort) || !valid(&candidate.mode) {
                return;
            }
            candidate.ts = now_ms();
            prefs.insert(agent.to_string(), candidate);
            prefs.clone()
        };
        let write = || -> Result<()> {
            if let Some(dir) = self.path.parent() {
                fs::create_dir_all(dir)?;
            }
            let tmp = self.path.with_extension("json.tmp");
            fs::write(&tmp, serde_json::to_vec_pretty(&snapshot)?)?;
            fs::rename(&tmp, &self.path)?;
            Ok(())
        };
        if let Err(err) = write() {
            tracing::warn!(%err, "failed to save agent prefs");
        }
    }
}

/// Recover the user's last pre-index selection while ignoring each process
/// handshake's bootstrap read-back. The latter is precisely the bad `low`
/// event old app-server resumes appended after an `Init`; later EffortState
/// events in the same process lifetime came from real settings changes.
fn recover_selected_effort(content: &str) -> Option<String> {
    let mut awaiting_bootstrap_effort = false;
    let mut selected = None;
    for entry in content
        .lines()
        .filter_map(|line| serde_json::from_str::<SeqEvent>(line).ok())
    {
        match entry.ev {
            AgentEvent::Init { .. } => awaiting_bootstrap_effort = true,
            AgentEvent::EffortState { .. } if awaiting_bootstrap_effort => {
                awaiting_bootstrap_effort = false;
                // This state describes process startup, not a user choice.
            }
            AgentEvent::EffortState { effort, .. } => {
                selected = effort.filter(|value| value.len() <= crate::model::COMMAND_SELECTOR_MAX);
            }
            _ => {}
        }
    }
    selected
}

fn save_atomic(path: &Path, entries: &[IndexEntry]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(entries)?)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Append one event to a session's journal while NO live Journal owns the
/// file (the view toggle stamps ModeSwitch markers between the old process
/// stopping and the new one spawning). Seq continuity comes from the same
/// scan `open` does; the throwaway writer thread drains before return. The
/// caller must first ensure the previous live Journal has been dropped (its
/// writer joined) so the seq scan sees a settled file.
pub async fn append_marker(dir: &Path, session_id: &str, ev: AgentEvent) -> Result<()> {
    let journal = Journal::open(dir, session_id)?;
    journal.append(ev).await;
    journal.sync_async().await;
    Ok(())
}

/// Seed a not-yet-live session's journal from a pre-built event history —
/// used to import an agent's own transcript (a TUI-originated or pre-chimaera
/// conversation the native-id index never saw) when a resume has no chimaera
/// journal to copy. Writes valid `SeqEvent` JSONL with monotonic, gap-free seq
/// from 1 (`seq` the first key), so the resumed driver's [`Journal::open`]
/// resumes numbering after it and `attach` replays the whole conversation
/// before the fresh `Init`. Blocking fs: call from a blocking context.
///
/// `create_new` refuses to clobber an existing journal — the caller owns the
/// fresh-target guarantee, and never seeding over a live session's file is the
/// same invariant the copy-seed path enforces. Oversized events are cut or
/// replaced exactly as [`Journal::append`] does (a user message is cut to
/// fit, anything else becomes an `Error` marker) so the ring and replay
/// budgets downstream still hold. Paths are put in wire form
/// ([`crate::model::wire_paths`]), as the live pump does.
pub fn seed_journal(dir: &Path, session_id: &str, events: &[AgentEvent]) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let path = dir.join(format!("{session_id}.jsonl"));
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    struct PartialSeed<'a> {
        path: &'a Path,
        armed: bool,
    }
    impl Drop for PartialSeed<'_> {
        fn drop(&mut self) {
            if self.armed {
                let _ = fs::remove_file(self.path);
            }
        }
    }
    // Armed only after create_new succeeds, so an AlreadyExists error can
    // never delete somebody else's journal. Any later write/serialize error
    // (or unwind) removes the incomplete JSONL before the caller returns.
    let mut partial = PartialSeed {
        path: &path,
        armed: true,
    };
    let mut writer = std::io::BufWriter::new(file);
    let ts = now_ms();
    for (i, ev) in events.iter().enumerate() {
        let seq = i as u64 + 1;
        let mut ev = ev.clone();
        // A seeded history replays beside live rows the pump normalized.
        crate::model::wire_paths(&mut ev);
        let mut entry = SeqEvent { seq, ts, ev };
        let mut line = serde_json::to_vec(&entry)?;
        if line.len() > MAX_ENTRY_BYTES {
            if let Some((_, shortened)) = shortened_user_message(&entry.ev, seq, ts) {
                line = shortened;
            } else {
                entry.ev = AgentEvent::Error {
                    message: format!("event exceeded the {MAX_ENTRY_BYTES}-byte journal cap"),
                    fatal: false,
                    sign_in: false,
                };
                line = serde_json::to_vec(&entry)?;
            }
        }
        line.push(b'\n');
        debug_assert_eq!(
            parse_seq(&line),
            Some(seq),
            "seq must be the first serialized key for the write-path scan"
        );
        writer.write_all(&line)?;
    }
    writer.flush()?;
    partial.armed = false;
    Ok(())
}

/// Enforce the chat-dir budget: the oldest-mtime journals go first, except
/// the sessions in `keep`. Chats outlive the daemon (ledger resurrection), so
/// an idle live session's journal is routinely the oldest file here — and it
/// is what that session's gap replay and its next resurrection read from.
/// Kept journals still count toward the budget, so history is evicted to make
/// room for them; if they alone exceed it, every history journal goes and
/// pruning stops short of the kept ones rather than cut into a journal in use.
pub fn prune_dir(
    dir: &Path,
    max_bytes: u64,
    max_files: usize,
    keep: &HashSet<String>,
) -> Result<()> {
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            if let Ok(meta) = entry.metadata() {
                files.push((path, meta.len(), meta.modified().unwrap_or(UNIX_EPOCH)));
            }
        }
    }
    files.sort_by_key(|(_, _, mtime)| *mtime);

    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    let mut count = files.len();
    for (path, size, _) in &files {
        if total <= max_bytes && count <= max_files {
            break;
        }
        let kept = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|id| keep.contains(id));
        if kept {
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => {}
            // A concurrent prune (every spawn runs one) already freed it;
            // not counting it would evict an extra history journal.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => continue,
        }
        total -= size;
        count -= 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{GoalState, ScheduledJob, Usage};

    /// A session job and an active goal, for the reopen tests.
    fn job(id: &str) -> ScheduledJob {
        ScheduledJob {
            id: id.into(),
            cron: "*/10 * * * *".into(),
            schedule: String::new(),
            prompt: "p".into(),
            recurring: true,
            next_at_ms: None,
            created_at_ms: 1,
            expires_at_ms: None,
        }
    }

    fn goal(objective: &str) -> AgentEvent {
        AgentEvent::Goal {
            goal: Some(GoalState {
                objective: objective.into(),
                status: "active".into(),
                ..Default::default()
            }),
            ended: None,
        }
    }

    fn msg(text: &str) -> AgentEvent {
        AgentEvent::MessageChunk {
            turn_id: "t1".into(),
            text: text.into(),
        }
    }

    /// `replay_from` may drain the writer via the blocking `sync()`, which
    /// must not run on a tokio worker; production wraps it in `spawn_blocking`.
    /// A scoped thread reproduces that off-runtime context for the tests.
    fn blocking_replay(journal: &Journal, from: u64) -> Vec<Arc<SeqEvent>> {
        std::thread::scope(|s| {
            s.spawn(|| journal.replay_from(from).unwrap())
                .join()
                .unwrap()
        })
    }

    /// A reopened journal remembers the last goal and session jobs, the
    /// latest of each winning — what a claude respawn starts from.
    #[tokio::test]
    async fn reopening_remembers_the_last_goal_and_jobs() {
        let dir = tempfile::tempdir().unwrap();
        {
            let journal = Journal::open(dir.path(), "s-re").unwrap();
            journal.append(goal("old")).await;
            journal
                .append(AgentEvent::Schedule {
                    wakeup: None,
                    jobs: vec![job("a"), job("b")],
                })
                .await;
            journal.append(goal("new")).await;
            journal
                .append(AgentEvent::Schedule {
                    wakeup: None,
                    jobs: vec![job("b")],
                })
                .await;
            journal.sync_async().await;
        }
        let reopened = Journal::open(dir.path(), "s-re").unwrap();
        assert_eq!(reopened.reopened().goal.as_ref().unwrap().objective, "new");
        assert_eq!(reopened.reopened().jobs.len(), 1);
        assert_eq!(reopened.reopened().jobs[0].id, "b");
    }

    /// A reopened journal remembers the last task list's brief and the last
    /// open items, past the `Exited` a daemon stop journals: what a resumed
    /// chat's row is seeded with.
    #[tokio::test]
    async fn reopening_remembers_the_plan_brief_and_open_items() {
        use crate::model::{OpenItem, PlanEntry, PlanStatus};
        let dir = tempfile::tempdir().unwrap();
        let item = OpenItem {
            id: "x".into(),
            question: "q".into(),
            why: "w".into(),
            pick: "p".into(),
            because: "b".into(),
            options: vec![crate::model::OpenOption {
                name: "o".into(),
                note: Some("n".into()),
            }],
            raised_ms: 5,
            updated_ms: 7,
        };
        {
            let journal = Journal::open(dir.path(), "s-plan").unwrap();
            journal
                .append(AgentEvent::Plan {
                    entries: vec![PlanEntry {
                        content: "Step".into(),
                        status: PlanStatus::InProgress,
                        ..PlanEntry::default()
                    }],
                })
                .await;
            journal
                .append(AgentEvent::OpenItems {
                    items: vec![item.clone()],
                    closed: Vec::new(),
                })
                .await;
            journal.append(AgentEvent::Exited { status: None }).await;
            journal.sync_async().await;
        }
        let reopened = Journal::open(dir.path(), "s-plan").unwrap().reopened();
        assert_eq!(
            reopened.plan,
            Some(crate::PlanBrief {
                done: 0,
                total: 1,
                current: Some("Step".into()),
                next: None,
                steps: vec![crate::PlanStep {
                    text: "Step".into(),
                    status: PlanStatus::InProgress,
                }],
            })
        );
        assert_eq!(reopened.open_items, vec![item]);

        // A fork's copied prefix is its parent's: the marker ends both.
        let journal = Journal::open(dir.path(), "s-plan").unwrap();
        journal
            .append(AgentEvent::Forked {
                source_agent: "claude".into(),
                source_seq: 3,
                native: true,
            })
            .await;
        let forked = journal.reopened();
        assert!(forked.plan.is_none() && forked.open_items.is_empty());
    }

    /// A reopened journal knows which waiting messages nothing settled, in
    /// send order, and an update appended later settles one.
    #[tokio::test]
    async fn reopening_remembers_unsettled_waiting_messages() {
        let echo = |id: &str, queued: bool| AgentEvent::UserMessage {
            text: id.into(),
            attachments: 0,
            attachment_paths: Vec::new(),
            id: Some(id.into()),
            queued,
            after_turn: false,
            origin: None,
        };
        let dir = tempfile::tempdir().unwrap();
        {
            let journal = Journal::open(dir.path(), "s-wait").unwrap();
            journal.append(echo("fresh", false)).await;
            journal.append(echo("a", true)).await;
            journal.append(echo("b", true)).await;
            journal.append(echo("c", true)).await;
            journal
                .append(AgentEvent::UserMessageUpdate {
                    id: "b".into(),
                    state: crate::model::UserMessageState::Sent,
                })
                .await;
            journal.sync_async().await;
        }
        let reopened = Journal::open(dir.path(), "s-wait").unwrap();
        assert_eq!(reopened.reopened().waiting, ["a", "c"]);
        reopened
            .append(AgentEvent::UserMessageUpdate {
                id: "a".into(),
                state: crate::model::UserMessageState::Dropped,
            })
            .await;
        assert_eq!(reopened.reopened().waiting, ["c"]);
    }

    /// The live journal answers `reopened()` from memory the moment an
    /// event is appended, whether or not the writer thread has flushed it:
    /// a same-id respawn reads it off the previous process's journal.
    #[tokio::test]
    async fn reopened_tracks_appends_before_the_writer_flushes() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path(), "s-live").unwrap();
        assert!(journal.reopened().jobs.is_empty());
        journal
            .append(AgentEvent::Schedule {
                wakeup: None,
                jobs: vec![job("a"), job("b")],
            })
            .await;
        journal.append(goal("now")).await;
        // No sync: the file may hold nothing yet.
        let live = journal.reopened();
        assert_eq!(
            live.jobs.iter().map(|j| j.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(live.goal.as_ref().unwrap().objective, "now");
        journal
            .append(AgentEvent::Schedule {
                wakeup: None,
                jobs: Vec::new(),
            })
            .await;
        assert!(journal.reopened().jobs.is_empty());
        assert_eq!(journal.reopened().goal.as_ref().unwrap().objective, "now");
    }

    #[tokio::test]
    async fn seq_is_monotonic_and_replay_serves_from_ring() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path(), "s-test").unwrap();

        let first = journal.append(msg("one")).await;
        let second = journal.append(msg("two")).await;
        assert_eq!(first.seq, 1);
        assert_eq!(second.seq, 2);

        let all = journal.replay_from(0).unwrap();
        assert_eq!(all.len(), 2);
        let gap = journal.replay_from(1).unwrap();
        assert_eq!(gap.len(), 1);
        assert_eq!(gap[0].seq, 2);
        assert!(journal.replay_from(2).unwrap().is_empty());
    }

    #[tokio::test]
    async fn replay_falls_back_to_file_when_ring_evicted() {
        let dir = tempfile::tempdir().unwrap();
        let caps = JournalCaps {
            ring_max_entries: 4,
            ring_max_bytes: 1024 * 1024,
            ..Default::default()
        };
        let journal = Journal::open_with(dir.path(), "s-test", caps).unwrap();
        for i in 0..20 {
            journal.append(msg(&format!("m{i}"))).await;
        }
        // Ring only holds the newest few; a from-zero replay must still
        // return the full history via the file.
        let all = blocking_replay(&journal, 0);
        assert_eq!(all.len(), 20);
        assert_eq!(all.first().unwrap().seq, 1);
        assert_eq!(all.last().unwrap().seq, 20);
        // And stays strictly ordered with no duplicates.
        for pair in all.windows(2) {
            assert_eq!(pair[1].seq, pair[0].seq + 1);
        }
    }

    /// A send at the text limit whose characters escape six to one serializes
    /// to several times the line cap. Its echo must still be journaled as the
    /// user's message, with its delivery id and every other field.
    #[tokio::test]
    async fn an_oversize_user_message_is_cut_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        // Control characters, quotes and backslashes: the worst escaping.
        let unit = "\u{1}\"\\\u{7f}é";
        let mut text = String::from("START ");
        while text.len() + unit.len() + 4 <= crate::model::COMMAND_TEXT_TOTAL_MAX {
            text.push_str(unit);
        }
        text.push_str(" END");
        let sent = AgentEvent::UserMessage {
            text: text.clone(),
            attachments: 2,
            attachment_paths: vec!["/uploads/a.png".into(), "/uploads/b.png".into()],
            id: Some("u-large".into()),
            queued: true,
            after_turn: true,
            origin: None,
        };
        assert!(serde_json::to_vec(&sent).unwrap().len() > 2 * MAX_ENTRY_BYTES);
        {
            let journal = Journal::open(dir.path(), "s").unwrap();
            let entry = journal.append(sent).await;
            assert!(serde_json::to_vec(&*entry).unwrap().len() <= MAX_ENTRY_BYTES);
            let AgentEvent::UserMessage {
                text: kept,
                attachments,
                attachment_paths,
                id,
                queued,
                after_turn,
                origin,
            } = &entry.ev
            else {
                panic!("replaced by {:?}", entry.ev);
            };
            assert_eq!(id.as_deref(), Some("u-large"));
            assert_eq!((*attachments, attachment_paths.len()), (2, 2));
            assert!(*queued && *after_turn && origin.is_none());
            assert!(
                kept.starts_with("START ") && kept.ends_with(" END"),
                "head and tail kept"
            );
            assert!(kept.contains("bytes omitted"), "and says what was cut");
            assert!(kept.len() < text.len());
            // An ordinary long message is untouched.
            let plain = journal
                .append(AgentEvent::UserMessage {
                    text: "x".repeat(200 * 1024),
                    attachments: 0,
                    attachment_paths: Vec::new(),
                    id: Some("u-plain".into()),
                    queued: false,
                    after_turn: false,
                    origin: None,
                })
                .await;
            assert!(
                matches!(&plain.ev, AgentEvent::UserMessage { text, .. } if text.len() == 200 * 1024)
            );
            journal.sync_async().await;
        }
        // The file holds the cut message, not an error, on replay.
        let journal = Journal::open(dir.path(), "s").unwrap();
        let events = blocking_replay(&journal, 0);
        assert!(matches!(
            &events[0].ev,
            AgentEvent::UserMessage { id: Some(id), .. } if id == "u-large"
        ));
    }

    #[tokio::test]
    async fn reopen_resumes_seq_numbering() {
        let dir = tempfile::tempdir().unwrap();
        {
            let journal = Journal::open(dir.path(), "s-test").unwrap();
            journal.append(msg("one")).await;
            journal.append(msg("two")).await;
            journal.sync_async().await;
        }
        let journal = Journal::open(dir.path(), "s-test").unwrap();
        let next = journal.append(msg("three")).await;
        assert_eq!(next.seq, 3);
        let all = blocking_replay(&journal, 0);
        assert_eq!(all.len(), 3);
    }

    /// A crash-torn final line (no trailing newline, or one that splits a
    /// multi-byte char) must be trimmed on reopen so the next append lands on
    /// a clean boundary and seq numbering is preserved.
    #[tokio::test]
    async fn reopen_repairs_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = {
            let journal = Journal::open(dir.path(), "s-test").unwrap();
            journal.append(msg("one")).await;
            journal.append(msg("two")).await;
            journal.sync_async().await;
            journal.path().to_path_buf()
        };
        // Simulate a SIGKILL mid-write: a partial, newline-less, non-parseable
        // tail appended after the last good line.
        {
            let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
            f.write_all(b"{\"seq\":3,\"ts\":170").unwrap();
        }
        let journal = Journal::open(dir.path(), "s-test").unwrap();
        // Numbering resumes at 3, not restarted at 1, and the torn line is gone.
        let next = journal.append(msg("three")).await;
        assert_eq!(next.seq, 3);
        let all = blocking_replay(&journal, 0);
        assert_eq!(all.len(), 3, "torn tail trimmed, no glued/duplicate lines");
        for pair in all.windows(2) {
            assert_eq!(pair[1].seq, pair[0].seq + 1);
        }
    }

    #[tokio::test]
    async fn compaction_truncates_at_turn_boundary_with_marker() {
        let dir = tempfile::tempdir().unwrap();
        let caps = JournalCaps {
            file_cap: 8 * 1024,
            compact_target: 3 * 1024,
            ..Default::default()
        };
        let journal = Journal::open_with(dir.path(), "s-test", caps).unwrap();

        // Several turns of chunky events to push past the file cap. One chunk
        // quotes the protocol needle to prove the boundary is parse-based, not
        // substring-based.
        for turn in 0..8 {
            journal
                .append(AgentEvent::TurnStarted {
                    turn_id: format!("turn{turn}"),
                })
                .await;
            journal
                .append(msg("discussing \"turn_started\" frames"))
                .await;
            for _ in 0..4 {
                journal.append(msg(&"x".repeat(400))).await;
            }
            journal
                .append(AgentEvent::TurnCompleted {
                    turn_id: format!("turn{turn}"),
                    usage: Usage::default(),
                })
                .await;
        }
        journal.sync_async().await;

        let content = fs::read_to_string(journal.path()).unwrap();
        let first: SeqEvent = serde_json::from_str(content.lines().next().unwrap()).unwrap();
        assert_eq!(first.ev, AgentEvent::Truncated, "head marker present");
        let second: SeqEvent = serde_json::from_str(content.lines().nth(1).unwrap()).unwrap();
        assert!(
            matches!(second.ev, AgentEvent::TurnStarted { .. }),
            "history resumes at a turn boundary, got {:?}",
            second.ev
        );
        assert_eq!(second.seq, first.seq + 1, "marker seq abuts kept history");
        assert!((content.len() as u64) < 8 * 1024, "file shrank below cap");
    }

    #[tokio::test]
    async fn oversized_event_is_replaced_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let journal = Journal::open(dir.path(), "s-test").unwrap();
        journal.append(msg(&"x".repeat(MAX_ENTRY_BYTES + 1))).await;
        let all = journal.replay_from(0).unwrap();
        assert_eq!(all.len(), 1);
        match &all[0].ev {
            AgentEvent::Error { message, fatal, .. } => {
                assert!(message.contains("cap"));
                assert!(!fatal);
            }
            other => panic!("expected Error replacement, got {other:?}"),
        }
    }

    /// The transcript-import seam: a seeded file must carry monotonic, gap-free
    /// seq from 1 (seq the first key), and a later `Journal::open` must resume
    /// numbering after it so a resumed session's replay is continuous.
    #[tokio::test]
    async fn seed_journal_then_open_resumes_seq() {
        let dir = tempfile::tempdir().unwrap();
        let seeded = vec![
            AgentEvent::UserMessage {
                text: "hi".into(),
                attachments: 0,
                attachment_paths: Vec::new(),
                id: None,
                queued: false,
                after_turn: false,
                origin: None,
            },
            AgentEvent::TurnStarted {
                turn_id: "t1".into(),
            },
            AgentEvent::MessageChunk {
                turn_id: "t1".into(),
                text: "hello".into(),
            },
            AgentEvent::TurnCompleted {
                turn_id: "t1".into(),
                usage: Usage::default(),
            },
        ];
        seed_journal(dir.path(), "s-seed", &seeded).unwrap();

        // On-disk shape: seq 1..=N in order, `seq` the first serialized key.
        let content = fs::read_to_string(dir.path().join("s-seed.jsonl")).unwrap();
        for (i, line) in content.lines().enumerate() {
            assert!(line.starts_with("{\"seq\":"), "seq must be first: {line}");
            let entry: SeqEvent = serde_json::from_str(line).unwrap();
            assert_eq!(entry.seq, i as u64 + 1, "monotonic, gap-free from 1");
        }

        // A live Journal continues after the seed rather than restarting.
        let journal = Journal::open(dir.path(), "s-seed").unwrap();
        let next = journal.append(msg("live-after-seed")).await;
        assert_eq!(next.seq, seeded.len() as u64 + 1);
        let all = blocking_replay(&journal, 0);
        assert_eq!(all.len(), seeded.len() + 1);
        assert_eq!(all[0].ev, seeded[0]);

        // Never clobbers an existing journal.
        let before = fs::read(dir.path().join("s-seed.jsonl")).unwrap();
        assert!(seed_journal(dir.path(), "s-seed", &seeded).is_err());
        assert_eq!(fs::read(dir.path().join("s-seed.jsonl")).unwrap(), before);
    }

    /// A seeded history (an imported transcript, a fork's copy) replays
    /// beside rows the live pump normalized, so it is normalized the same way.
    #[cfg(windows)]
    #[test]
    fn a_seeded_journal_carries_wire_paths() {
        let dir = tempfile::tempdir().unwrap();
        let call = |location: &str| AgentEvent::ToolCall {
            id: "t1".into(),
            kind: crate::model::ToolKind::Edit,
            title: "Edit".into(),
            locations: vec![location.into()],
            status: crate::model::ToolStatus::Completed,
            cross_turn: false,
            command: None,
        };
        seed_journal(dir.path(), "s-wire", &[call(r"C:\work\x.rs")]).unwrap();
        let journal = Journal::open(dir.path(), "s-wire").unwrap();
        let all = blocking_replay(&journal, 0);
        assert_eq!(all[0].ev, call("C:/work/x.rs"));
    }

    #[test]
    fn old_synthetic_models_are_not_reused_for_resume_or_new_chats() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("index.json"),
            r#"[{"native_id":"old","session_id":"s-1","ts":1,"model":"<synthetic>"}]"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("prefs.json"),
            r#"{"claude":{"model":"<synthetic>","ts":1}}"#,
        )
        .unwrap();
        let index = JournalIndex::load(dir.path());
        assert_eq!(index.lookup("old").as_deref(), Some("s-1"));
        assert_eq!(index.settings("old").model, None);
        let prefs = AgentPrefsStore::load(dir.path());
        assert_eq!(prefs.get("claude").model, None);
        prefs.record_model("claude", "sonnet");
        prefs.record_model("claude", "<synthetic>");
        assert_eq!(prefs.get("claude").model.as_deref(), Some("sonnet"));
    }

    #[test]
    fn index_records_looks_up_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let index = JournalIndex::load(dir.path());
        index.record("native-a", "s-1");
        index.record("native-b", "s-2");
        index.record_effort("native-a", "s-1", Some("xhigh".into()));
        index.record("native-a", "s-3"); // re-record moves, not duplicates
        assert_eq!(index.lookup("native-a").as_deref(), Some("s-3"));
        assert_eq!(index.effort("native-a").as_deref(), Some("xhigh"));
        assert_eq!(index.lookup("native-b").as_deref(), Some("s-2"));
        assert_eq!(index.lookup("native-zzz"), None);

        // Persisted: a fresh load sees the same entries.
        let reloaded = JournalIndex::load(dir.path());
        assert_eq!(reloaded.lookup("native-a").as_deref(), Some("s-3"));
        assert_eq!(reloaded.effort("native-a").as_deref(), Some("xhigh"));

        // The inverse detached-write order also converges: an effort upsert
        // can create the row before Init records the native/session mapping.
        index.record_effort("native-race", "s-race", Some("high".into()));
        index.record("native-race", "s-race");
        assert_eq!(index.effort("native-race").as_deref(), Some("high"));

        // Effort is conversation-local: reopening or changing one thread
        // cannot alter any other thread's persisted value.
        index.record_effort("native-a", "s-3", Some("xhigh".into()));
        assert_eq!(index.effort("native-race").as_deref(), Some("high"));
        index.record_effort("native-a", "s-3", Some("medium".into()));
        assert_eq!(index.effort("native-a").as_deref(), Some("medium"));
        assert_eq!(index.effort("native-race").as_deref(), Some("high"));

        for i in 0..(INDEX_MAX_ENTRIES + 50) {
            index.record(&format!("n{i}"), "s-x");
        }
        let entries = index.entries.lock().unwrap();
        assert!(entries.len() <= INDEX_MAX_ENTRIES);
    }

    /// A per-chat auto-compact pick survives the other settings' writes, a
    /// resume re-key and a reload; an unknown conversation has none.
    #[test]
    fn index_keeps_a_conversations_auto_compact_pick() {
        let dir = tempfile::tempdir().unwrap();
        let index = JournalIndex::load(dir.path());
        assert_eq!(index.settings("native-a").auto_compact, None);
        index.record("native-a", "s-1");
        index.record_settings("native-a", "s-1", |s| s.auto_compact = Some(false));
        index.record_effort("native-a", "s-1", Some("high".into()));
        index.record("native-a", "s-2");
        assert_eq!(index.settings("native-a").auto_compact, Some(false));
        assert_eq!(index.effort("native-a").as_deref(), Some("high"));
        let reloaded = JournalIndex::load(dir.path());
        assert_eq!(reloaded.settings("native-a").auto_compact, Some(false));
        assert_eq!(reloaded.settings("native-b").auto_compact, None);
    }

    /// A reopened conversation comes back with its own model/effort/mode: the
    /// row carries all three, each write keeps the others, the Init re-key
    /// keeps them too, and an over-long value is dropped rather than stored.
    #[test]
    fn index_carries_a_conversations_own_settings() {
        let dir = tempfile::tempdir().unwrap();
        let index = JournalIndex::load(dir.path());
        assert_eq!(index.settings("native-a"), ConversationSettings::default());
        index.record("native-a", "s-1");
        index.record_settings("native-a", "s-1", |s| s.model = Some("sonnet".into()));
        index.record_settings("native-a", "s-1", |s| s.mode = Some("acceptEdits".into()));
        index.record_effort("native-a", "s-1", Some("high".into()));
        index.record("native-a", "s-2"); // a resume re-keys the session, not the settings
        assert_eq!(
            index.settings("native-a"),
            ConversationSettings {
                model: Some("sonnet".into()),
                effort: Some("high".into()),
                mode: Some("acceptEdits".into()),
                auto_compact: None,
            }
        );
        assert_eq!(index.lookup("native-a").as_deref(), Some("s-2"));
        let reloaded = JournalIndex::load(dir.path());
        assert_eq!(reloaded.settings("native-a"), index.settings("native-a"));
        // Bounded like the wire: a giant id never lands in the row.
        let giant = "m".repeat(crate::model::COMMAND_SELECTOR_MAX + 1);
        index.record_settings("native-a", "s-2", |s| s.model = Some(giant));
        assert_eq!(index.settings("native-a").model, None);
        assert_eq!(
            index.settings("native-a").mode.as_deref(),
            Some("acceptEdits")
        );
    }

    #[test]
    fn pre_index_effort_recovery_ignores_process_bootstrap_resets() {
        let init = || AgentEvent::Init {
            native_session_id: "native-old".into(),
            model: Some("gpt-test".into()),
            modes: Vec::new(),
            current_mode: None,
            slash_commands: Vec::new(),
            models: Vec::new(),
            agent_version: None,
            remote_control_available: false,
            remote_control_auto_enable: false,
            remote_control: None,
        };
        let event = |seq, ev| serde_json::to_string(&SeqEvent { seq, ts: seq, ev }).unwrap();
        let content = [
            event(1, init()),
            event(
                2,
                AgentEvent::EffortState {
                    effort: Some("low".into()),
                    ultracode: false,
                    chosen: false,
                },
            ),
            event(
                3,
                AgentEvent::EffortState {
                    effort: Some("xhigh".into()),
                    ultracode: false,
                    chosen: false,
                },
            ),
            event(4, init()),
            event(
                5,
                AgentEvent::EffortState {
                    effort: Some("low".into()),
                    ultracode: false,
                    chosen: false,
                },
            ),
        ]
        .join("\n");

        assert_eq!(recover_selected_effort(&content).as_deref(), Some("xhigh"));

        let dir = tempfile::tempdir().unwrap();
        let index = JournalIndex::load(dir.path());
        index.record("native-old", "s-old");
        fs::write(dir.path().join("s-old.jsonl"), content).unwrap();
        assert_eq!(
            index.effort_or_recover("native-old").as_deref(),
            Some("xhigh")
        );
        let reloaded = JournalIndex::load(dir.path());
        assert_eq!(reloaded.effort("native-old").as_deref(), Some("xhigh"));
    }

    #[test]
    fn prune_dir_removes_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..6 {
            // Distinct mtimes, oldest = lowest index.
            backdated(dir.path(), &format!("s-{i}.jsonl"), 1000, 600 - i * 60);
        }

        let none = HashSet::new();
        prune_dir(dir.path(), 3500, 100, &none).unwrap();
        let remaining = names(dir.path());
        assert_eq!(remaining.len(), 3);
        assert!(remaining.contains(&"s-5.jsonl".to_string()), "newest kept");
        assert!(!remaining.contains(&"s-0.jsonl".to_string()), "oldest gone");

        prune_dir(dir.path(), u64::MAX, 1, &none).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().flatten().count(), 1);
    }

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect()
    }

    fn backdated(dir: &Path, name: &str, bytes: usize, secs_ago: u64) {
        let path = dir.join(name);
        fs::write(&path, vec![b'x'; bytes]).unwrap();
        let mtime = SystemTime::now() - std::time::Duration::from_secs(secs_ago);
        // Write access: Windows refuses to set times through a read-only handle.
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(mtime))
            .unwrap();
    }

    #[test]
    fn prune_dir_skips_kept_sessions_but_counts_them() {
        let dir = tempfile::tempdir().unwrap();
        // The kept journal is the OLDEST and the biggest: an idle live chat.
        backdated(dir.path(), "live.jsonl", 3000, 900);
        for i in 0..4 {
            backdated(dir.path(), &format!("h-{i}.jsonl"), 1000, 600 - i * 60);
        }
        let keep: HashSet<String> = ["live".to_string()].into();

        // 7000 bytes over a 5000 budget: history goes oldest-first around the
        // kept journal, which still counts toward the total.
        prune_dir(dir.path(), 5000, 100, &keep).unwrap();
        let remaining = names(dir.path());
        assert!(
            remaining.contains(&"live.jsonl".to_string()),
            "kept survives"
        );
        assert!(!remaining.contains(&"h-0.jsonl".to_string()), "oldest gone");
        assert!(
            !remaining.contains(&"h-1.jsonl".to_string()),
            "next oldest gone"
        );
        assert_eq!(remaining.len(), 3, "live + the two newest history");

        // A budget the kept journal alone busts: every history journal goes,
        // the kept one never does.
        prune_dir(dir.path(), 0, 0, &keep).unwrap();
        assert_eq!(names(dir.path()), vec!["live.jsonl".to_string()]);
    }
}

#[cfg(test)]
mod prefs_tests {
    use super::*;

    #[test]
    fn agent_prefs_round_trip_and_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentPrefsStore::load(dir.path());
        assert_eq!(store.get("claude"), AgentPrefs::default());
        store.record_model("claude", "opus[1m]");
        store.record_effort("claude", "xhigh");
        store.record_model("codex", "gpt-6-astra");
        store.record_mode("codex", "auto-review");
        // Reload from disk: the file is the truth.
        let again = AgentPrefsStore::load(dir.path());
        let claude = again.get("claude");
        assert_eq!(claude.model.as_deref(), Some("opus[1m]"));
        assert_eq!(claude.effort.as_deref(), Some("xhigh"));
        assert!(claude.ts > 0);
        assert_eq!(again.get("codex").effort, None);
        assert_eq!(again.get("codex").mode.as_deref(), Some("auto-review"));
        // An oversized value never lands (selector cap), the prior stays.
        again.record_model(
            "claude",
            &"x".repeat(crate::model::COMMAND_SELECTOR_MAX + 1),
        );
        assert_eq!(again.get("claude").model.as_deref(), Some("opus[1m]"));
    }

    #[test]
    fn no_prompt_modes_are_never_remembered_as_new_chat_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let store = AgentPrefsStore::load(dir.path());
        store.record_mode("codex", "auto");
        for bypass in [
            "full-access",
            "bypassPermissions",
            "always-approve",
            crate::model::ACP_BYPASS_MODE,
        ] {
            store.record_mode("codex", bypass);
            store.record_mode("claude", bypass);
            store.record_mode("agy", bypass);
        }
        let reloaded = AgentPrefsStore::load(dir.path());
        assert_eq!(reloaded.get("codex").mode.as_deref(), Some("auto"));
        assert_eq!(reloaded.get("claude").mode, None);
        assert_eq!(reloaded.get("agy").mode, None);

        // Even a legacy prefs.json carrying a no-prompt mode is filtered on read.
        std::fs::write(
            dir.path().join("prefs.json"),
            r#"{"codex":{"mode":"full-access","ts":1},"grok":{"mode":"always-approve","ts":1}}"#,
        )
        .unwrap();
        let legacy = AgentPrefsStore::load(dir.path());
        assert_eq!(legacy.get("codex").mode, None);
        assert_eq!(legacy.get("grok").mode, None);
    }
}
