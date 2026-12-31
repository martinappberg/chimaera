//! Hermetic driver + registry tests against the scripted `fake-claude`
//! binary — the full pipeline (spawn → handshake → mapping → journal →
//! broadcast → hooks) with no network, auth, or billing. Protocol drift
//! against the REAL binaries is covered separately by `just chat-smoke`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;

use chimaera_agent::claude::ClaudeAdapter;
use chimaera_agent::driver::SpawnSpec;
use chimaera_agent::journal::SeqEvent;
use chimaera_agent::model::{
    AgentCommand, AgentEvent, BackgroundTask, ContentBlock, RemoteControlState, ScheduledJob,
    ToolContent, ToolStatus, UserMessageState,
};
use chimaera_agent::{ChatManager, CommandQueueFull, EventHook, ExitHook, RETAINED_SENDS_MAX};

const FAKE: &str = env!("CARGO_BIN_EXE_fake-claude");
/// Ceiling per wait. Every wait here is condition-driven, so this only bounds
/// how long a broken run takes to fail; generous for a loaded, parallel CI run.
const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    manager: Arc<ChatManager>,
    exits: mpsc::UnboundedReceiver<String>,
    cwd: PathBuf,
}

fn fixture() -> Fixture {
    // Removed when the test's thread ends, so after its runtime has shut
    // down: a `TempDir` in the fixture went first, and the manager's
    // fire-and-forget index and prefs writes then made the folder again.
    static FIXTURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let cwd = chimaera_core::test_support::temp_path(format!(
        "chimaera-agent-test-{}-{}",
        std::process::id(),
        FIXTURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&cwd).expect("create the fixture's folder");
    let (exit_tx, exits) = mpsc::unbounded_channel();
    let on_event: EventHook = Box::new(|_, _| {});
    let on_exit: ExitHook = Box::new(move |id, exit| {
        let _ = exit_tx.send(format!("{id}:{exit:?}"));
    });
    let manager = Arc::new(ChatManager::new(cwd.join("chat"), on_event, on_exit));
    Fixture {
        manager,
        exits,
        cwd,
    }
}

fn spec(id: &str, cwd: &Path, mode: &str) -> SpawnSpec {
    SpawnSpec::new(
        id,
        vec![FAKE.to_string(), mode.to_string()],
        cwd.to_path_buf(),
    )
}

/// Drain live events until the predicate matches; panics on timeout.
async fn wait_for(
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    seen: &mut Vec<Arc<SeqEvent>>,
    what: &str,
    pred: impl Fn(&AgentEvent) -> bool,
) -> Arc<SeqEvent> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let entry = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {what}; saw {seen:#?}"))
            .expect("broadcast closed");
        seen.push(Arc::clone(&entry));
        if pred(&entry.ev) {
            return entry;
        }
    }
}

/// `seen` with the attach overlap removed: `attach` subscribes to `live`
/// before snapshotting `replay`, so the live tail may re-deliver events the
/// replay already holds (the documented "dedupe by seq" contract). First
/// occurrence wins and arrival order is kept, so a genuinely reordered event
/// survives for the ordering assertions to catch instead of vanishing.
fn dedup_by_seq(seen: &[Arc<SeqEvent>]) -> Vec<&Arc<SeqEvent>> {
    let mut taken = std::collections::HashSet::new();
    seen.iter().filter(|e| taken.insert(e.seq)).collect()
}

/// A turn's surfaced prose so far: its `MessageChunk`s concatenated in
/// arrival order. How many chunks the deltas land in is timing-dependent (see
/// `AgentEvent::MessageChunk`), so tests assert on the concatenation, never on
/// one chunk's text. Not supersede-aware: it fails loudly rather than gluing
/// prose across a `MessagesSuperseded` the client would have dropped.
fn prose(seen: &[Arc<SeqEvent>], turn: &str) -> String {
    let mut out = String::new();
    for e in dedup_by_seq(seen) {
        match &e.ev {
            AgentEvent::MessageChunk { turn_id, text } if turn_id == turn => out.push_str(text),
            AgentEvent::MessagesSuperseded => {
                panic!(
                    "prose() is not supersede-aware; MessagesSuperseded at seq {}",
                    e.seq
                )
            }
            _ => {}
        }
    }
    out
}

#[tokio::test]
async fn full_turn_with_permission_allow_and_gap_replay() {
    let fx = fixture();
    let info = fx
        .manager
        .spawn(&ClaudeAdapter, spec("s-1", &fx.cwd, "normal"))
        .expect("spawn");
    assert!(info.alive);
    assert_eq!(info.agent, "claude");

    let att = fx.manager.attach("s-1", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;

    // Handshake Init arrives without any user input (watchdog contract).
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }

    fx.manager
        .command(
            "s-1",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "run it".into(),
                }],
            },
        )
        .await
        .expect("send");

    wait_for(
        &mut rx,
        &mut seen,
        "UserMessage",
        |ev| matches!(ev, AgentEvent::UserMessage { text, .. } if text == "run it"),
    )
    .await;
    let started = wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;
    let AgentEvent::TurnStarted { turn_id: turn } = &started.ev else {
        unreachable!()
    };
    // Second Init carries the native session id from system/init.
    wait_for(&mut rx, &mut seen, "Init with native id", |ev| {
        matches!(ev, AgentEvent::Init { native_session_id, .. } if native_session_id == "fake-native-1")
    })
    .await;
    // "hel"/"lo" may surface as one chunk or two (see `AgentEvent::MessageChunk`;
    // a loaded CI runner split them). What IS pinned is the order: the driver
    // flushes the turn's prose before it emits the tool_use's ToolCall, so once
    // the ToolCall is here the prose is complete.
    wait_for(
        &mut rx,
        &mut seen,
        "ToolCall",
        |ev| matches!(ev, AgentEvent::ToolCall { id, .. } if id == "tu-1"),
    )
    .await;
    assert_eq!(
        prose(&seen, turn),
        "hello",
        "streamed deltas coalesce losslessly ahead of the tool call; saw {seen:#?}"
    );
    let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    assert!(
        fx.manager.get("s-1").unwrap().pending_permission,
        "info tracks the outstanding permission"
    );

    fx.manager
        .command(
            "s-1",
            AgentCommand::Permission {
                request_id: match &permission.ev {
                    AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
                    _ => unreachable!(),
                },
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");

    wait_for(&mut rx, &mut seen, "PermissionResolved", |ev| {
        matches!(ev, AgentEvent::PermissionResolved { .. })
    })
    .await;
    wait_for(&mut rx, &mut seen, "ToolCallUpdate completed", |ev| {
        matches!(
            ev,
            AgentEvent::ToolCallUpdate { id, status: ToolStatus::Completed, .. } if id == "tu-1"
        )
    })
    .await;
    let completed = wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    match &completed.ev {
        AgentEvent::TurnCompleted { usage, .. } => {
            assert_eq!(usage.cost_usd, Some(0.01));
            assert_eq!(usage.output_tokens, 5);
        }
        _ => unreachable!(),
    }
    assert!(!fx.manager.get("s-1").unwrap().pending_permission);
    // The assistant frame repeats the streamed text as a `text` block; the
    // driver must not surface it a second time.
    assert_eq!(
        prose(&seen, turn),
        "hello",
        "a turn's prose surfaces exactly once; saw {seen:#?}"
    );

    // After the attach-overlap dedupe, what a client saw must BE the journal:
    // contiguous from seq 1 (this attach started at 0), no reorder, no gap.
    // (A running-max filter would make this vacuous — it hides reorders.)
    let seqs: Vec<u64> = dedup_by_seq(&seen).iter().map(|e| e.seq).collect();
    assert_eq!(seqs.first(), Some(&1), "stream starts at seq 1: {seen:#?}");
    for pair in seqs.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "reordered or gapped: {seen:#?}");
    }

    // Gap replay: a reconnect with last_seq = permission's seq must get
    // exactly the tail, starting right after it.
    let gap = fx.manager.attach("s-1", permission.seq).expect("reattach");
    assert_eq!(gap.replay.first().expect("tail").seq, permission.seq + 1);
    assert!(gap
        .replay
        .iter()
        .any(|e| matches!(e.ev, AgentEvent::TurnCompleted { .. })));

    // Native id landed in the resume index. The write is fire-and-forget (it
    // must never stall the pump), so poll for it rather than assume it's synchronous.
    let mut recorded = None;
    for _ in 0..100 {
        recorded = fx.manager.index().lookup("fake-native-1");
        if recorded.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert_eq!(recorded.as_deref(), Some("s-1"));
}

/// `post_turn_summary` maps to `SessionStatus` and folds latest-wins into
/// `ChatInfo`: each turn's summary supersedes the last, and a NEW turn
/// clears the needs-action flag while the status line stays as context.
#[tokio::test]
async fn post_turn_summary_folds_latest_wins_session_status() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-st", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-st", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;

    // The fake's first summary carries the live-observed EMPTY needs_action
    // string (= nothing needed); the second a non-empty one — both
    // truthiness mappings covered.
    for (expected, expect_action) in [
        ("turn 1 reviewed, awaiting your look", false),
        ("turn 2 reviewed, awaiting your look", true),
    ] {
        send_text(&fx, "s-st", "run it").await;
        let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
            matches!(ev, AgentEvent::PermissionRequest { .. })
        })
        .await;
        fx.manager
            .command(
                "s-st",
                AgentCommand::Permission {
                    request_id: match &permission.ev {
                        AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
                        _ => unreachable!(),
                    },
                    option_id: "allow_once".into(),
                    destination: None,
                    feedback: None,
                },
            )
            .await
            .expect("permission");
        // The summary rides AFTER the result frame (live order) — the
        // TurnCompleted-then-SessionStatus sequence consumers rely on to
        // land attention state on top of the turn's own transition.
        wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
            matches!(ev, AgentEvent::TurnCompleted { .. })
        })
        .await;
        let status = wait_for(&mut rx, &mut seen, "SessionStatus", |ev| {
            matches!(ev, AgentEvent::SessionStatus { .. })
        })
        .await;
        match &status.ev {
            AgentEvent::SessionStatus {
                category,
                detail,
                needs_action,
            } => {
                assert_eq!(category.as_deref(), Some("review_ready"));
                assert_eq!(detail, expected);
                assert_eq!(*needs_action, expect_action, "string truthiness maps");
            }
            _ => unreachable!(),
        }
        let info = fx.manager.get("s-st").expect("info");
        assert_eq!(info.status_detail.as_deref(), Some(expected));
        assert_eq!(info.status_category.as_deref(), Some("review_ready"));
        assert_eq!(info.status_needs_action, expect_action);
    }

    // A new turn means the user acted: the flag clears, the line stays.
    send_text(&fx, "s-st", "one more").await;
    wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;
    let info = fx.manager.get("s-st").expect("info");
    assert!(!info.status_needs_action, "TurnStarted clears needs_action");
    assert_eq!(
        info.status_detail.as_deref(),
        Some("turn 2 reviewed, awaiting your look"),
        "the status line survives as context until superseded"
    );
}

/// A new driver process must neutralize background state left at the journal
/// tail by an old process that could not drain (SIGKILL / power loss).
#[tokio::test]
async fn spawn_neutralizes_stale_background_set_in_reused_journal() {
    let fx = fixture();
    fx.manager
        .seed_journal(
            "s-bg-restart",
            &[AgentEvent::BackgroundTasks {
                tasks: vec![BackgroundTask {
                    id: "dead-bg".into(),
                    task_type: "local_agent".into(),
                    description: "wait for smoke test to finish".into(),
                    status: "running".into(),
                    started_at_ms: 1,
                    workflow_name: None,
                    agents: Vec::new(),
                    agents_total: 0,
                    agents_done: 0,
                    monitor: false,
                    ambient: false,
                    model: None,
                    tool_use_id: None,
                }],
                closed: Vec::new(),
            }],
        )
        .expect("seed crash-tailed journal");

    // A daemon crash cannot run drain_pending. Resurrecting the same session
    // id therefore reuses the stale journal, but starts a new driver process
    // whose honest background set is empty.
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-bg-restart", &fx.cwd, "normal"))
        .expect("respawn");
    // The old client already applied seq 1 before the crash. Its reconnect
    // asks only for the gap, which the newly-opened journal serves from its
    // in-memory ring (the same path a real live pane takes).
    let att = fx.manager.attach("s-bg-restart", 1).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let reset =
        match seen.iter().find(|e| {
            matches!(
                e.ev,
                AgentEvent::BackgroundTasks { ref tasks, .. } if tasks.is_empty()
            )
        }) {
            Some(entry) => Arc::clone(entry),
            None => wait_for(
                &mut rx,
                &mut seen,
                "process-start background reset",
                |ev| matches!(ev, AgentEvent::BackgroundTasks { tasks, .. } if tasks.is_empty()),
            )
            .await,
        };
    let init = match seen
        .iter()
        .find(|e| matches!(e.ev, AgentEvent::Init { .. }))
    {
        Some(entry) => Arc::clone(entry),
        None => {
            wait_for(&mut rx, &mut seen, "Init after reset", |ev| {
                matches!(ev, AgentEvent::Init { .. })
            })
            .await
        }
    };
    assert!(
        reset.seq < init.seq,
        "the lifecycle reset must precede every new-driver event"
    );

    let replay = fx.manager.attach("s-bg-restart", 1).expect("replay").replay;
    let last_set = replay.iter().rev().find_map(|entry| match &entry.ev {
        AgentEvent::BackgroundTasks { tasks, closed } => Some((tasks, closed)),
        _ => None,
    });
    let (tasks, closed) = last_set.expect("background level-set in replay");
    assert!(tasks.is_empty(), "the dead task must not survive replay");
    assert!(
        closed.is_empty(),
        "a process boundary is not a fabricated task verdict"
    );
}

/// A message still waiting when the daemon died hard (no teardown to drop
/// it) lived in that process's queue: the respawned driver never minted its
/// id, so nothing it does can settle it, and its bubble would read "next
/// step" forever on an idle chat. The new process settles it "not
/// delivered" before any event of its own; a message already settled stays
/// as it was.
#[tokio::test]
async fn spawn_settles_waiting_sends_a_dead_process_stranded() {
    let fx = fixture();
    let echo = |id: &str| AgentEvent::UserMessage {
        text: format!("message {id}"),
        attachments: 0,
        attachment_paths: Vec::new(),
        id: Some(id.into()),
        queued: true,
        after_turn: false,
        origin: None,
    };
    fx.manager
        .seed_journal(
            "s-stranded",
            &[
                AgentEvent::TurnStarted {
                    turn_id: "t1".into(),
                },
                echo("read-before"),
                echo("stranded"),
                AgentEvent::UserMessageUpdate {
                    id: "read-before".into(),
                    state: UserMessageState::Sent,
                },
            ],
        )
        .expect("seed crash-tailed journal");

    fx.manager
        .spawn(&ClaudeAdapter, spec("s-stranded", &fx.cwd, "normal"))
        .expect("respawn");
    // Off the runtime: a cursor the ring cannot serve reads the file behind
    // a blocking writer barrier (see the respawn test below).
    let attach = |from: u64| {
        let manager = Arc::clone(&fx.manager);
        tokio::task::spawn_blocking(move || manager.attach("s-stranded", from))
    };
    let att = attach(0).await.expect("attach task").expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    let seen = dedup_by_seq(&seen);
    let updates: Vec<(&str, UserMessageState, u64)> = seen
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::UserMessageUpdate { id, state } => Some((id.as_str(), *state, e.seq)),
            _ => None,
        })
        .collect();
    let init = seen
        .iter()
        .find(|e| matches!(e.ev, AgentEvent::Init { .. }))
        .expect("init")
        .seq;
    let settled: Vec<_> = updates
        .iter()
        .filter(|(id, ..)| *id == "stranded")
        .collect();
    assert_eq!(settled.len(), 1, "{updates:?}");
    assert_eq!(settled[0].1, UserMessageState::Dropped);
    assert!(settled[0].2 < init, "settled before the new driver speaks");
    assert_eq!(
        updates
            .iter()
            .filter(|(id, ..)| *id == "read-before")
            .count(),
        1,
        "a message already read is left alone: {updates:?}"
    );

    // Its own respawn finds nothing left to settle.
    assert!(fx.manager.kill("s-stranded"));
    let mut seen_live = Vec::new();
    let exited = wait_for(&mut rx, &mut seen_live, "exit", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    fx.manager.remove("s-stranded");
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-stranded", &fx.cwd, "normal"))
        .expect("second respawn");
    let att = attach(exited.seq)
        .await
        .expect("attach task")
        .expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "second Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e.ev, AgentEvent::UserMessageUpdate { .. })),
        "{seen:#?}"
    );
}

/// A daemon-authored event (`annotate`) takes its seq on the pump like any
/// driver event: journaled, broadcast, and replayed on reconnect. A dead
/// session refuses it.
#[tokio::test]
async fn annotate_journals_a_daemon_event_in_seq_order() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-annotate", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-annotate", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    let message = AgentEvent::agent_message(
        12,
        "s-other",
        "loader refactor",
        Some("codex"),
        "the loader returns Result now",
        false,
        false,
        None,
    );
    fx.manager
        .annotate("s-annotate", message.clone())
        .expect("annotate a live session");
    let entry = wait_for(&mut rx, &mut seen, "the annotation", |ev| {
        matches!(ev, AgentEvent::AgentMessage { .. })
    })
    .await;
    assert_eq!(entry.ev, message);
    let head = seen.iter().map(|e| e.seq).max().unwrap();
    assert_eq!(entry.seq, head, "it took the next seq");
    let replay = fx.manager.attach("s-annotate", 0).expect("replay").replay;
    assert!(replay.iter().any(|e| e.ev == message));
    assert!(fx.manager.annotate("s-missing", message).is_err());
}

/// Background work is CROSS-TURN: a task started mid-turn is still in the live
/// set after the turn ends, and a second turn adds to it rather than replacing
/// it. That outliving is what every "still working off-screen" cue is gated on
/// (the dashboard card's pulsing dot, the rail glyph's muted breathing) — if
/// the set emptied at the turn boundary they would all read "finished".
#[tokio::test]
async fn background_tasks_outlive_their_turn_and_accumulate() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-bg", &fx.cwd, "background"))
        .expect("spawn");
    let att = fx.manager.attach("s-bg", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;

    // Each turn backgrounds one task, then ends — so after turn N the set
    // holds N running tasks with the turn itself idle.
    for expected in 1..=2usize {
        send_text(&fx, "s-bg", "background this").await;
        let ev = wait_for(
            &mut rx,
            &mut seen,
            "BackgroundTasks",
            |ev| matches!(ev, AgentEvent::BackgroundTasks { tasks, .. } if tasks.len() == expected),
        )
        .await;
        match &ev.ev {
            AgentEvent::BackgroundTasks { tasks, .. } => {
                assert!(
                    tasks.iter().all(|t| t.status == "running"),
                    "the level-set carries only live work: {tasks:#?}"
                );
                assert_eq!(tasks[0].task_type, "local_bash", "the background lane");
            }
            _ => unreachable!(),
        }
        wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
            matches!(ev, AgentEvent::TurnCompleted { .. })
        })
        .await;
    }

    // The set survived BOTH turn boundaries — nothing after TurnCompleted
    // shrank it back.
    let last = seen
        .iter()
        .rev()
        .find_map(|e| match &e.ev {
            AgentEvent::BackgroundTasks { tasks, .. } => Some(tasks.clone()),
            _ => None,
        })
        .expect("a background set");
    assert_eq!(last.len(), 2, "turn two ADDED to the set: {last:#?}");

    // And the pump folded that level-set to a COUNT on ChatInfo — the whole
    // point of the fold: readable without attaching a socket, which is how
    // the session row (and so the rail) learns about off-screen work at all.
    let info = fx.manager.get("s-bg").expect("info");
    assert_eq!(info.background_running, 2);

    // The tasks were the CLI's children — they die with it, and the row must
    // say so. (Either mechanism satisfies this: claude's teardown journals an
    // empty level-set, and the pump zeroes on Exited for drivers that don't.
    // The row-level guarantee is what matters here, not which one fired.)
    assert!(fx.manager.kill("s-bg"));
    wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    let info = fx.manager.get("s-bg").expect("info");
    assert_eq!(info.background_running, 0, "an exit clears the count");
    assert!(!info.alive);
}

/// A self-paced `/loop` end to end (fake-claude `loop`, live 2.1.300
/// frames): the first turn leaves a pending wakeup and an interval job on
/// the session row, the wakeup fires as a turn no message opened and that
/// turn is named by its reason, and the last tick stops the loop.
#[tokio::test]
async fn a_loop_wakeup_fires_as_a_named_turn_and_the_row_knows_whats_next() {
    let fx = fixture();
    let mut loop_spec = spec("s-loop", &fx.cwd, "loop");
    loop_spec.env = vec![
        ("FAKE_LOOP_DELAY_MS".into(), "400".into()),
        ("FAKE_LOOP_TICKS".into(), "2".into()),
    ];
    fx.manager.spawn(&ClaudeAdapter, loop_spec).expect("spawn");
    let att = fx.manager.attach("s-loop", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;

    send_text(&fx, "s-loop", "/loop check the staging deploy").await;
    wait_for(
        &mut rx,
        &mut seen,
        "the job",
        |ev| matches!(ev, AgentEvent::Schedule { wakeup: Some(_), jobs } if jobs.len() == 1),
    )
    .await;
    wait_for(&mut rx, &mut seen, "first turn end", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    let next = fx
        .manager
        .get("s-loop")
        .expect("info")
        .next_wake
        .expect("next wake");
    assert_eq!(next.count, 2, "the wakeup and the job");
    assert_eq!(next.label, "Checking whether the staging deploy finished");

    let cause = wait_for(&mut rx, &mut seen, "a woken turn", |ev| {
        matches!(ev, AgentEvent::TurnCause { .. })
    })
    .await;
    let AgentEvent::TurnCause { kind, detail, .. } = &cause.ev else {
        unreachable!()
    };
    assert_eq!(kind, "wakeup");
    assert_eq!(
        detail.as_deref(),
        Some("Checking whether the staging deploy finished")
    );
    // Right behind its TurnStarted, with no user message between.
    let order: Vec<_> = dedup_by_seq(&seen).into_iter().map(|e| &e.ev).collect();
    let at = order
        .iter()
        .position(|ev| matches!(ev, AgentEvent::TurnCause { .. }))
        .unwrap();
    assert!(matches!(order[at - 1], AgentEvent::TurnStarted { .. }));

    // The second (last) tick stops the wakeup; the job stays.
    wait_for(&mut rx, &mut seen, "the second woken turn", |ev| {
        matches!(ev, AgentEvent::TurnCause { .. })
    })
    .await;
    wait_for(&mut rx, &mut seen, "its end", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    let next = fx
        .manager
        .get("s-loop")
        .expect("info")
        .next_wake
        .expect("the job");
    assert_eq!(
        (next.count, next.label.as_str()),
        (1, "post the error-rate graph")
    );
}

/// A resume that left a background shell unfinished: claude runs its own
/// notice as a turn before it reads the first message, and that turn's
/// `result` arrives between the message's `queued` and `started` frames. The
/// turn the send opened stays open and takes the answer. Ending it on that
/// result left the answer in a second turn with no user message, which the
/// UI labels "Resumed on its own".
#[tokio::test]
async fn a_result_before_the_first_message_is_read_leaves_its_turn_open() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-notice", &fx.cwd, "resume-notice"))
        .expect("spawn");
    let att = fx.manager.attach("s-notice", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    let turns = |seen: &[Arc<SeqEvent>]| -> Vec<String> {
        dedup_by_seq(seen)
            .into_iter()
            .filter_map(|e| match &e.ev {
                AgentEvent::UserMessage { .. } => Some("user".to_string()),
                AgentEvent::TurnStarted { turn_id } => Some(format!("start {turn_id}")),
                AgentEvent::TurnCompleted { turn_id, .. } => Some(format!("done {turn_id}")),
                AgentEvent::TurnAborted { turn_id, .. } => Some(format!("aborted {turn_id}")),
                _ => None,
            })
            .collect()
    };

    send_text(&fx, "s-notice", "which file did I first ask you to read?").await;
    let done = wait_for(
        &mut rx,
        &mut seen,
        "the answer's turn end",
        |ev| matches!(ev, AgentEvent::TurnCompleted { usage, .. } if usage.output_tokens == 9),
    )
    .await;
    assert_eq!(turns(&seen), ["user", "start t1", "done t1"]);
    assert_eq!(prose(&seen, "t1"), "You first asked me to read notes.md.");
    let AgentEvent::TurnCompleted { usage, .. } = &done.ev else {
        unreachable!()
    };
    assert_eq!(
        usage.cost_usd,
        Some(0.43),
        "the answer's result, not the notice's"
    );

    // The next message is an ordinary turn of its own.
    send_text(&fx, "s-notice", "thanks").await;
    wait_for(
        &mut rx,
        &mut seen,
        "the second turn end",
        |ev| matches!(ev, AgentEvent::TurnCompleted { turn_id, .. } if turn_id == "t2"),
    )
    .await;
    assert_eq!(
        turns(&seen),
        ["user", "start t1", "done t1", "user", "start t2", "done t2"]
    );
}

/// Claude's `--resume` keeps a conversation's jobs (and goal) but no
/// wakeup: a respawn that resumes starts from what the journal last said
/// about them; a fresh conversation in the same journal starts with none.
#[tokio::test]
async fn a_resumed_respawn_keeps_its_jobs_and_a_fresh_one_does_not() {
    let fx = fixture();
    let mut first = spec("s-re", &fx.cwd, "loop");
    first.env = vec![("FAKE_LOOP_TICKS".into(), "0".into())];
    fx.manager.spawn(&ClaudeAdapter, first).expect("spawn");
    let att = fx.manager.attach("s-re", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    send_text(&fx, "s-re", "/loop check the deploy").await;
    wait_for(
        &mut rx,
        &mut seen,
        "the job",
        |ev| matches!(ev, AgentEvent::Schedule { jobs, .. } if jobs.len() == 1),
    )
    .await;
    wait_for(&mut rx, &mut seen, "turn end", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;

    for (resumes, jobs) in [(true, 1usize), (false, 0)] {
        assert!(fx.manager.kill("s-re"));
        let exited = wait_for(&mut rx, &mut seen, "exit", |ev| {
            matches!(ev, AgentEvent::Exited { .. })
        })
        .await;
        fx.manager.remove("s-re");
        let mut again = spec("s-re", &fx.cwd, "loop");
        again.resumes = resumes;
        fx.manager.spawn(&ClaudeAdapter, again).expect("respawn");
        // From the exit on. Usually the ring still covers that cursor, but
        // the respawn's first journal entries race this attach: once they
        // push the ring's front past `exited.seq`, `replay_from` reads the
        // file and drains the writer with a blocking barrier — legal only off
        // the runtime, which is why the daemon's `/ws/chat` handler wraps
        // `attach` in `spawn_blocking` (seen once in CI as "Cannot block the
        // current thread from within a runtime").
        let att = {
            let manager = Arc::clone(&fx.manager);
            let from = exited.seq;
            tokio::task::spawn_blocking(move || manager.attach("s-re", from))
                .await
                .expect("attach task")
                .expect("attach")
        };
        seen = att.replay.clone();
        rx = att.live;
        let first = match seen
            .iter()
            .find(|e| matches!(e.ev, AgentEvent::Schedule { .. }))
        {
            Some(e) => Arc::clone(e),
            None => {
                wait_for(&mut rx, &mut seen, "the spawn's schedule", |ev| {
                    matches!(ev, AgentEvent::Schedule { .. })
                })
                .await
            }
        };
        let AgentEvent::Schedule {
            wakeup,
            jobs: carried,
        } = &first.ev
        else {
            unreachable!()
        };
        assert!(wakeup.is_none(), "a wakeup never survives");
        assert_eq!(carried.len(), jobs, "resumes={resumes}");
        // The respawn continued the conversation's journal: its first event
        // follows the exit directly, and nothing was renumbered over lines
        // the previous process's writer still had in flight (the seq is the
        // contract; a second Journal on the same file would have collided).
        wait_for(&mut rx, &mut seen, "the respawn's init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
        let seqs: Vec<u64> = dedup_by_seq(&seen).iter().map(|e| e.seq).collect();
        assert_eq!(
            seqs[0],
            exited.seq + 1,
            "resumes={resumes}: replay starts after the exit"
        );
        assert!(
            seqs.windows(2).all(|w| w[1] == w[0] + 1),
            "resumes={resumes}: gap-free, monotonic seq across the respawn: {seqs:?}"
        );
    }
}

/// A resumed respawn's row starts with the open items and plan brief its
/// journal last held; a respawn that starts a NEW conversation in the same
/// journal (no resume) journals their end, so a later resume does not bring
/// the old conversation's notes back.
#[tokio::test]
async fn a_fresh_conversation_ends_the_old_open_items_and_plan() {
    use chimaera_agent::model::{OpenItem, PlanEntry, PlanStatus};
    let fx = fixture();
    let id = "s-notes";
    fx.manager
        .spawn(&ClaudeAdapter, spec(id, &fx.cwd, "normal"))
        .expect("spawn");
    let item = OpenItem {
        id: "a".into(),
        question: "Which?".into(),
        why: "w".into(),
        pick: "p".into(),
        because: "b".into(),
        options: Vec::new(),
        raised_ms: 1,
        updated_ms: 1,
    };
    fx.manager
        .annotate(
            id,
            AgentEvent::OpenItems {
                items: vec![item.clone()],
                closed: Vec::new(),
            },
        )
        .unwrap();
    fx.manager
        .annotate(
            id,
            AgentEvent::Plan {
                entries: vec![PlanEntry {
                    content: "Fit".into(),
                    status: PlanStatus::InProgress,
                    ..PlanEntry::default()
                }],
            },
        )
        .unwrap();
    let until = |what: &'static str, done: Box<dyn Fn(&chimaera_agent::ChatInfo) -> bool>| {
        let manager = Arc::clone(&fx.manager);
        async move {
            let deadline = tokio::time::Instant::now() + WAIT;
            loop {
                if manager.get(id).is_some_and(|i| done(&i)) {
                    return;
                }
                assert!(tokio::time::Instant::now() < deadline, "{what}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    until(
        "folded",
        Box::new(|i| !i.open_items.is_empty() && i.plan.is_some()),
    )
    .await;
    let respawn = |resumes: bool| {
        let manager = Arc::clone(&fx.manager);
        let cwd = fx.cwd.clone();
        async move {
            assert!(manager.kill(id));
            let deadline = tokio::time::Instant::now() + WAIT;
            while manager.get(id).is_some_and(|i| i.alive) {
                assert!(tokio::time::Instant::now() < deadline, "exit");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            manager.remove(id);
            let mut again = spec(id, &cwd, "normal");
            again.resumes = resumes;
            manager.spawn(&ClaudeAdapter, again).expect("respawn")
        }
    };
    // A resume is seeded with both.
    let info = respawn(true).await;
    assert_eq!(info.open_items, vec![item]);
    assert!(info.plan.is_some());
    // A fresh conversation starts with neither and journals their end...
    let info = respawn(false).await;
    assert!(info.open_items.is_empty() && info.plan.is_none());
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let replay = {
            let manager = Arc::clone(&fx.manager);
            tokio::task::spawn_blocking(move || manager.attach(id, 0))
                .await
                .expect("attach task")
                .expect("attach")
                .replay
        };
        let last_items = replay.iter().rev().find_map(|e| match &e.ev {
            AgentEvent::OpenItems { items, .. } => Some(items.len()),
            _ => None,
        });
        let last_plan = replay.iter().rev().find_map(|e| match &e.ev {
            AgentEvent::Plan { entries } => Some(entries.len()),
            _ => None,
        });
        if last_items == Some(0) && last_plan == Some(0) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{last_items:?} {last_plan:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // ...so the next resume does not bring the old ones back.
    let info = respawn(true).await;
    assert!(
        info.open_items.is_empty() && info.plan.is_none(),
        "{info:?}"
    );
    fx.manager.kill(id);
}

/// The 2.1.281 transcript surfaces end to end (fake-claude `showcase`):
/// narration journals as PROSE, tool batches get their labels, a subagent
/// closes with exactly one finished line (report + footprint) and a clean
/// row, a Monitor lane is marked as a watch, and background closes speak the
/// CLI's own sentences — while an agent's close never doubles as a
/// background notice.
#[tokio::test]
async fn showcase_turn_maps_every_transcript_surface() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-show", &fx.cwd, "showcase"))
        .expect("spawn");
    let att = fx.manager.attach("s-show", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    send_text(&fx, "s-show", "survey the workspace").await;
    // The monitor's close is the last frame the fake emits.
    wait_for(&mut rx, &mut seen, "the monitor close", |ev| {
        matches!(ev, AgentEvent::BackgroundTasks { closed, .. }
            if closed.iter().any(|c| c.id == "mon-1"))
    })
    .await;
    let events: Vec<&AgentEvent> = seen.iter().map(|e| &e.ev).collect();

    let prose: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::MessageChunk { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let thought: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ThoughtChunk { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        prose.contains("I'm handing the size check to a helper agent"),
        "narration is prose: {prose:?}"
    );
    assert!(
        !thought.contains("helper agent"),
        "…and never thought: {thought:?}"
    );
    assert!(
        thought.contains("listing the workspace first"),
        "reasoning stays thought"
    );

    let labels: Vec<(&str, &[String])> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolSummary { summary, tool_ids } => {
                Some((summary.as_str(), tool_ids.as_slice()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(labels.len(), 3, "one label per batch: {labels:?}");
    assert_eq!(labels[2].1, ["tu-bg".to_string(), "tu-mon".to_string()]);

    let finished: Vec<&AgentEvent> = events
        .iter()
        .copied()
        .filter(|e| matches!(e, AgentEvent::SubagentFinished { .. }))
        .collect();
    match finished.as_slice() {
        [AgentEvent::SubagentFinished {
            id,
            label,
            status,
            result,
            stats,
        }] => {
            assert_eq!(id.as_deref(), Some("tu-agent"));
            assert_eq!(label, "Measure file sizes");
            assert_eq!(status, "completed");
            assert!(result
                .as_deref()
                .is_some_and(|r| r.starts_with("Both files are 6 bytes")));
            assert_eq!(stats.as_deref(), Some("2 tools · 12.3k tokens · 4s"));
        }
        other => panic!("exactly one finished line: {other:#?}"),
    }
    let agent_row = events.iter().rev().find_map(|e| match e {
        AgentEvent::ToolCallUpdate {
            id,
            content: Some(ToolContent::Output { text, .. }),
            ..
        } if id == "tu-agent" => Some(text.clone()),
        _ => None,
    });
    assert_eq!(
        agent_row.as_deref(),
        Some(
            "Both files are 6 bytes:\n\n| file | bytes |\n|---|---|\n| a.txt | 6 |\n| b.txt | 6 |"
        ),
        "the row shows the report, not the hand-back scaffolding"
    );

    let monitor_marked = events.iter().any(|e| {
        matches!(e, AgentEvent::BackgroundTasks { tasks, .. }
            if tasks.iter().any(|t| t.id == "mon-1" && t.monitor)
                && tasks.iter().any(|t| t.id == "bg-1" && !t.monitor))
    });
    assert!(
        monitor_marked,
        "the Monitor lane is a watch, the Bash lane a job"
    );
    let closes: Vec<(String, Option<String>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::BackgroundTasks { closed, .. } => Some(closed),
            _ => None,
        })
        .flatten()
        .map(|c| (c.id.clone(), c.summary.clone()))
        .collect();
    assert_eq!(
        closes,
        [
            (
                "bg-1".to_string(),
                Some("Background command \"Warm the cache\" completed (exit code 0)".to_string())
            ),
            (
                "mon-1".to_string(),
                Some("Monitor \"Watch the build log\" stream ended".to_string())
            ),
        ],
        "background closes only — the agent's close is its finished line"
    );
    assert!(fx.manager.kill("s-show"));
}

#[tokio::test]
async fn permission_deny_marks_tool_failed() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-2", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-2", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    fx.manager
        .command(
            "s-2",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: "go".into() }],
            },
        )
        .await
        .expect("send");
    let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    fx.manager
        .command(
            "s-2",
            AgentCommand::Permission {
                request_id: match &permission.ev {
                    AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
                    _ => unreachable!(),
                },
                option_id: "reject_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("deny");

    wait_for(&mut rx, &mut seen, "ToolCallUpdate failed", |ev| {
        matches!(
            ev,
            AgentEvent::ToolCallUpdate {
                status: ToolStatus::Failed,
                ..
            }
        )
    })
    .await;
    // The deny sends interrupt:true, which aborts the turn on the real CLI —
    // the hermetic fake now mirrors that (is_error result → TurnAborted),
    // instead of the TurnCompleted the old success-result deny produced.
    wait_for(&mut rx, &mut seen, "TurnAborted", |ev| {
        matches!(ev, AgentEvent::TurnAborted { .. })
    })
    .await;
}

/// Fold a turn's thought stream the way a client does: chunks append, and a
/// `ThoughtRetracted` cuts that many UTF-16 units off the end.
fn folded_thought(events: &[&AgentEvent]) -> String {
    let mut units: Vec<u16> = Vec::new();
    for e in events {
        match e {
            AgentEvent::ThoughtChunk { text, .. } => units.extend(text.encode_utf16()),
            AgentEvent::ThoughtRetracted { utf16_len, .. } => {
                units.truncate(units.len().saturating_sub(*utf16_len));
            }
            _ => {}
        }
    }
    String::from_utf16(&units)
        .expect("utf16")
        .trim_end()
        .to_string()
}

/// A narration block longer than the driver's hold streams as thought before
/// its signature says it is prose (the commands the user must run were in
/// one). Wherever the per-block assistant frame lands — before the stop,
/// after it, or never — the journal ends with the whole block as PROSE and
/// a retraction that takes it back out of the thought stream, so a replay
/// renders what the live view did.
#[tokio::test]
async fn long_narration_that_streamed_as_thought_becomes_prose() {
    for frame_at in ["before", "after", "none"] {
        let fx = fixture();
        let id = format!("s-narr-{frame_at}");
        let mut spec = spec(&id, &fx.cwd, "narration");
        spec.env
            .push(("FAKE_NARRATION_FRAME".into(), frame_at.into()));
        fx.manager.spawn(&ClaudeAdapter, spec).expect("spawn");
        let att = fx.manager.attach(&id, 0).expect("attach");
        let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
        let mut rx = att.live;
        send_text(&fx, &id, "upload the results").await;
        wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
            matches!(ev, AgentEvent::TurnCompleted { .. })
        })
        .await;

        // The replayed journal, not the live tail: what a reconnect folds.
        let replay = fx.manager.attach(&id, 0).expect("re-attach").replay;
        let events: Vec<&AgentEvent> = replay.iter().map(|e| &e.ev).collect();
        let turn = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::TurnStarted { turn_id } => Some(turn_id.clone()),
                _ => None,
            })
            .expect("turn");
        let prose = prose(&replay, &turn);
        let thought = folded_thought(&events);
        assert!(
            prose.contains("fake-cloud auth login --no-browser")
                && prose.contains("fake-cloud storage cp"),
            "{frame_at}: the commands are prose: {:?}",
            &prose[..prose.len().min(300)]
        );
        assert_eq!(
            prose.matches("fake-cloud auth login").count(),
            1,
            "{frame_at}: said once"
        );
        assert!(
            prose.ends_with("Waiting for you to sign in."),
            "{frame_at}: the reply follows"
        );
        assert!(
            !thought.contains("fake-cloud"),
            "{frame_at}: nothing of it stays a thought: {thought:?}"
        );
        assert_eq!(
            thought, "The user needs to sign in before anything can upload.",
            "{frame_at}: reasoning stays thought"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ThoughtRetracted { .. })),
            "{frame_at}: the hold released it, so it was retracted"
        );
    }
}

/// Send a text message into a session.
async fn send_text(fx: &Fixture, id: &str, text: &str) {
    fx.manager
        .command(
            id,
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: text.into() }],
            },
        )
        .await
        .expect("send");
}

/// Drive a session to the mid-turn point (permission outstanding), then send
/// a second message that the CLI queues. Returns the queued message's
/// delivery id and the outstanding permission's request id.
async fn queue_second_send(
    fx: &Fixture,
    id: &str,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    seen: &mut Vec<Arc<SeqEvent>>,
) -> (String, String) {
    send_text(fx, id, "first").await;
    let permission = wait_for(rx, seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    let request_id = match &permission.ev {
        AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };

    // Turn one is mid-flight: this send queues on the (fake) CLI and must
    // echo as queued with a delivery id.
    send_text(fx, id, "second").await;
    let queued = wait_for(
        rx,
        seen,
        "queued UserMessage",
        |ev| matches!(ev, AgentEvent::UserMessage { text, queued: true, .. } if text == "second"),
    )
    .await;
    let queued_id = match &queued.ev {
        AgentEvent::UserMessage { id: Some(id), .. } => id.clone(),
        _ => unreachable!(),
    };
    (queued_id, request_id)
}

/// A mid-turn send echoes queued and is HELD; when the running turn's result
/// lands it resolves `sent` (in one step) and is only then written to the CLI,
/// where it runs as its own follow-up turn. The journal replays the pair (one
/// message, one update) so a reducer renders one bubble in its final state.
#[tokio::test]
async fn queued_send_resolves_sent_and_replays_once() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-q1", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-q1", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let (queued_id, request_id) = queue_second_send(&fx, "s-q1", &mut rx, &mut seen).await;

    fx.manager
        .command(
            "s-q1",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");

    // Turn one finishes; the held message resolves sent AND is flushed to the
    // CLI now (never mid-turn), opening its own follow-up turn t2.
    wait_for(
        &mut rx,
        &mut seen,
        "TurnCompleted",
        |ev| matches!(ev, AgentEvent::TurnCompleted { turn_id, .. } if turn_id == "t1"),
    )
    .await;
    wait_for(
        &mut rx,
        &mut seen,
        "UserMessageUpdate sent",
        |ev| matches!(ev, AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued_id),
    )
    .await;
    wait_for(
        &mut rx,
        &mut seen,
        "queued turn's TurnStarted",
        |ev| matches!(ev, AgentEvent::TurnStarted { turn_id } if turn_id == "t2"),
    )
    .await;
    // t2 is a real turn (the flushed message ran fresh): it makes its own tool
    // call and asks permission. Answer it so the turn completes.
    let t2_perm = wait_for(&mut rx, &mut seen, "t2 PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    let t2_request_id = match &t2_perm.ev {
        AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };
    fx.manager
        .command(
            "s-q1",
            AgentCommand::Permission {
                request_id: t2_request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("t2 permission");
    wait_for(
        &mut rx,
        &mut seen,
        "queued turn's TurnCompleted",
        |ev| matches!(ev, AgentEvent::TurnCompleted { turn_id, .. } if turn_id == "t2"),
    )
    .await;

    // Journal replay carries the queued echo + its resolution exactly once:
    // a reducer folding it renders one bubble in its final `sent` state.
    let replay = fx.manager.attach("s-q1", 0).expect("replay").replay;
    let echoes = replay
        .iter()
        .filter(|e| matches!(&e.ev, AgentEvent::UserMessage { text, .. } if text == "second"))
        .count();
    assert_eq!(echoes, 1, "queued-then-sent appears exactly once");
    let updates: Vec<_> = replay
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::UserMessageUpdate { id, state } if *id == queued_id => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(updates, vec![UserMessageState::Sent]);
}

/// The daemon-side guarantee (the "tab hidden" case): a queued send is flushed
/// and resolved `sent` even with NO client attached. The flush fires off the
/// CLI's turn-end result INSIDE the driver — never on a UI event or client
/// timer — so detaching every client after queuing cannot stall it. Queue a
/// message, DROP the only receiver (the tab closes), answer the turn purely
/// through the manager (no attachment needed), then re-attach and confirm the
/// journal recorded the delivery.
#[tokio::test]
async fn queued_send_flushes_with_no_client_attached() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-hidden", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-hidden", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let (queued_id, request_id) = queue_second_send(&fx, "s-hidden", &mut rx, &mut seen).await;

    // The tab goes away: drop the only client receiver. The daemon session and
    // its driver keep running — windows are just views onto the daemon.
    drop(rx);

    // Answer turn one purely through the manager — no attachment required. Its
    // result lands in the driver and flushes the held send server-side.
    fx.manager
        .command(
            "s-hidden",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");

    // Poll the journal (re-attach) until the held send resolves `sent` — proof
    // the flush was journaled with nobody listening.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let replay = fx.manager.attach("s-hidden", 0).expect("replay").replay;
        let sent = replay.iter().any(|e| {
            matches!(&e.ev,
                AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued_id)
        });
        if sent {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "held send never resolved sent with no client attached"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    fx.manager.kill("s-hidden");
}

/// A user interrupt aborts ONLY the running turn (structurally marked
/// `interrupted`) — the queued message SURVIVES the stop: it flushes right
/// after the abort, runs as its own turn, and replays in its `sent` state.
#[tokio::test]
async fn interrupt_classifies_user_stop_and_queue_still_delivers() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-q2", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-q2", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let (queued_id, _) = queue_second_send(&fx, "s-q2", &mut rx, &mut seen).await;

    fx.manager
        .command("s-q2", AgentCommand::Interrupt)
        .await
        .expect("interrupt");

    // The abort is a quiet user stop, not a failure — the fake omits the
    // result string, so this proves the structural flag, not a string
    // heuristic.
    let aborted = wait_for(&mut rx, &mut seen, "TurnAborted", |ev| {
        matches!(ev, AgentEvent::TurnAborted { .. })
    })
    .await;
    match &aborted.ev {
        AgentEvent::TurnAborted {
            interrupted,
            reason,
            ..
        } => {
            assert!(interrupted, "user stop carries the structural flag");
            assert_eq!(reason, "interrupted");
        }
        _ => unreachable!(),
    }
    // The stop ended only that turn: the held message flushes `sent`…
    wait_for(
        &mut rx,
        &mut seen,
        "UserMessageUpdate sent",
        |ev| matches!(ev, AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued_id),
    )
    .await;
    // …and runs as its own turn against the (fake) CLI. Answer its
    // permission so the session settles idle.
    let perm = wait_for(
        &mut rx,
        &mut seen,
        "flushed turn's PermissionRequest",
        |ev| matches!(ev, AgentEvent::PermissionRequest { .. }),
    )
    .await;
    let request_id = match &perm.ev {
        AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };
    fx.manager
        .command(
            "s-q2",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");
    wait_for(&mut rx, &mut seen, "flushed turn's TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;

    // Replay: the queued message is echoed exactly once and ends `sent` —
    // never dropped — and the user-stop classification survives.
    let replay = fx.manager.attach("s-q2", 0).expect("replay").replay;
    let echoes = replay
        .iter()
        .filter(|e| matches!(&e.ev, AgentEvent::UserMessage { text, .. } if text == "second"))
        .count();
    assert_eq!(echoes, 1);
    let updates: Vec<_> = replay
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::UserMessageUpdate { id, state } if *id == queued_id => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(updates, vec![UserMessageState::Sent]);
    assert!(
        replay.iter().any(|e| matches!(
            &e.ev,
            AgentEvent::TurnAborted {
                interrupted: true,
                ..
            }
        )),
        "the user-stop classification survives replay"
    );
    // Every opened turn ended — the stop left nothing dangling.
    let (opened, ended) = turn_balance(&replay);
    assert_eq!(opened, ended, "no turn left stuck running: {replay:#?}");
}

/// Opened vs ended turns in a journal — a session is idle only when they
/// balance (every TurnStarted has a matching TurnCompleted/TurnAborted). A
/// dangling open turn is exactly the "stuck running" state.
fn turn_balance(replay: &[Arc<SeqEvent>]) -> (usize, usize) {
    let opened = replay
        .iter()
        .filter(|e| matches!(e.ev, AgentEvent::TurnStarted { .. }))
        .count();
    let ended = replay
        .iter()
        .filter(|e| {
            matches!(
                e.ev,
                AgentEvent::TurnCompleted { .. } | AgentEvent::TurnAborted { .. }
            )
        })
        .count();
    (opened, ended)
}

/// The user's real scenario: SEVERAL messages queued behind a running turn.
/// Each is HELD, then flushed together when the turn ends — every one resolves
/// `sent` exactly once (none stranded "queued"/"not delivered"), and the whole
/// journal balances (every opened turn ends). This is the regression the
/// hold-until-flush model exists to kill: the old eager-dump + FIFO-pop guess
/// could strand a middle message and mint a phantom turn.
#[tokio::test]
async fn several_held_sends_all_resolve_sent_and_none_strand() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-co", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-co", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    // Turn one parks on a permission…
    send_text(&fx, "s-co", "first").await;
    let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    let request_id = match &permission.ev {
        AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };
    // …while TWO messages queue behind it (both HELD, never dumped mid-turn).
    let mut queued_ids = Vec::new();
    for text in ["second", "third"] {
        send_text(&fx, "s-co", text).await;
        let ev = wait_for(
            &mut rx,
            &mut seen,
            "queued UserMessage",
            |ev| matches!(ev, AgentEvent::UserMessage { text: t, queued: true, .. } if t == text),
        )
        .await;
        match &ev.ev {
            AgentEvent::UserMessage { id: Some(id), .. } => queued_ids.push(id.clone()),
            _ => unreachable!(),
        }
    }

    // Allow turn one: it completes, then BOTH held sends flush — resolving sent
    // and running as their own turns (the CLI queues the second behind the
    // first). Answer each turn's permission so the session settles idle.
    fx.manager
        .command(
            "s-co",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");

    // Two flushed turns follow (t2, t3); each makes a tool call and asks — allow
    // both. (A generous cap: we answer every permission we see until the last
    // send is sent and both follow-up turns have ended.)
    let mut answered = 0;
    let mut sent = std::collections::HashSet::new();
    let mut ended_after_t1 = 0;
    while sent.len() < queued_ids.len() || ended_after_t1 < 2 {
        let ev = wait_for(&mut rx, &mut seen, "flush progress", |ev| {
            matches!(
                ev,
                AgentEvent::PermissionRequest { .. }
                    | AgentEvent::UserMessageUpdate {
                        state: UserMessageState::Sent,
                        ..
                    }
                    | AgentEvent::TurnCompleted { .. }
            )
        })
        .await;
        match &ev.ev {
            AgentEvent::PermissionRequest { request_id, .. } => {
                answered += 1;
                assert!(answered <= 8, "runaway permission loop");
                fx.manager
                    .command(
                        "s-co",
                        AgentCommand::Permission {
                            request_id: request_id.clone(),
                            option_id: "allow_once".into(),
                            destination: None,
                            feedback: None,
                        },
                    )
                    .await
                    .expect("permission");
            }
            AgentEvent::UserMessageUpdate {
                id,
                state: UserMessageState::Sent,
            } => {
                sent.insert(id.clone());
            }
            AgentEvent::TurnCompleted { turn_id, .. } if turn_id != "t1" => {
                ended_after_t1 += 1;
            }
            _ => {}
        }
    }

    let replay = fx.manager.attach("s-co", 0).expect("replay").replay;
    // Every queued message resolved `sent` exactly once — none stranded, none
    // dropped, none resolved twice.
    for id in &queued_ids {
        let states: Vec<_> = replay
            .iter()
            .filter_map(|e| match &e.ev {
                AgentEvent::UserMessageUpdate { id: uid, state } if uid == id => Some(*state),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![UserMessageState::Sent],
            "held message {id} resolves sent exactly once"
        );
    }
    // The journal balances: no dangling open turn (no "stuck running").
    let (opened, ended) = turn_balance(&replay);
    assert_eq!(
        opened, ended,
        "opened turns must equal ended turns (idle): {replay:#?}"
    );
}

/// The interrupt watchdog recovers a wedged turn: the fake opens a turn, never
/// ends it, and acks the interrupt with NO result. Without the watchdog the
/// session would stay "running" forever; with it, a `TurnAborted{interrupted}`
/// lands once the grace expires — the user's escape hatch.
#[tokio::test]
async fn interrupt_recovers_a_hung_turn_via_watchdog() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-hang", &fx.cwd, "hang"))
        .expect("spawn");
    let att = fx.manager.attach("s-hang", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    send_text(&fx, "s-hang", "go").await;
    // The turn opens and streams content, then hangs (no result ever).
    wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;

    fx.manager
        .command("s-hang", AgentCommand::Interrupt)
        .await
        .expect("interrupt");

    // The CLI (fake) acks the interrupt but sends no result — the watchdog is
    // the only thing that can end the turn. It fires after the grace (~1.5s).
    let aborted = wait_for(&mut rx, &mut seen, "watchdog TurnAborted", |ev| {
        matches!(ev, AgentEvent::TurnAborted { .. })
    })
    .await;
    match &aborted.ev {
        AgentEvent::TurnAborted { interrupted, .. } => {
            assert!(interrupted, "the watchdog abort is a structural user stop");
        }
        _ => unreachable!(),
    }

    // The recovered session is idle: opened turns balance ended turns.
    let replay = fx.manager.attach("s-hang", 0).expect("replay").replay;
    let (opened, ended) = turn_balance(&replay);
    assert_eq!(
        (opened, ended),
        (1, 1),
        "the hung turn is closed exactly once: {:#?}",
        replay
    );
}

/// The smallest send ingress accepts (an empty one is refused).
fn tiny_send() -> AgentCommand {
    AgentCommand::Send {
        blocks: vec![ContentBlock::Text { text: "x".into() }],
    }
}

#[tokio::test]
async fn repeated_valid_sends_hit_the_shared_retained_queue_budget() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-budget", &fx.cwd, "hang"))
        .expect("spawn");
    let att = fx.manager.attach("s-budget", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    send_text(&fx, "s-budget", "hold this turn open").await;
    wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;

    // One-character sends are individually valid and consume essentially no payload
    // bytes. They exercise the item dimension that prevents an authenticated
    // client growing either driver's pending VecDeque without bound.
    for _ in 0..RETAINED_SENDS_MAX {
        fx.manager
            .command("s-budget", tiny_send())
            .await
            .expect("send within retained-item budget");
    }
    let err = fx
        .manager
        .command("s-budget", tiny_send())
        .await
        .expect_err("one more retained send must be refused");
    assert!(
        err.downcast_ref::<CommandQueueFull>().is_some(),
        "refusal stays distinguishable from driver death: {err:#}"
    );
    assert!(fx.manager.kill("s-budget"));
}

/// Feature 2 — cancelling a still-held message un-queues it: the driver emits
/// `Cancelled` (not sent/dropped) with no CLI round-trip (the message was never
/// written), and it resolves exactly once as cancelled on replay.
#[tokio::test]
async fn cancel_queued_removes_a_still_queued_message() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-cx", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-cx", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let (queued_id, request_id) = queue_second_send(&fx, "s-cx", &mut rx, &mut seen).await;

    // Pull the queued message back BEFORE the running turn finishes.
    fx.manager
        .command(
            "s-cx",
            AgentCommand::CancelQueued {
                id: queued_id.clone(),
            },
        )
        .await
        .expect("cancel");
    wait_for(
        &mut rx,
        &mut seen,
        "UserMessageUpdate cancelled",
        |ev| matches!(ev, AgentEvent::UserMessageUpdate { id, state: UserMessageState::Cancelled } if *id == queued_id),
    )
    .await;

    // Finish turn one. The cancelled message was held, so cancelling simply
    // dropped it before the flush — it is never written to the CLI, no
    // follow-up turn runs for it, and no `sent` ever lands for that id.
    fx.manager
        .command(
            "s-cx",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");
    wait_for(
        &mut rx,
        &mut seen,
        "turn one TurnCompleted",
        |ev| matches!(ev, AgentEvent::TurnCompleted { turn_id, .. } if turn_id == "t1"),
    )
    .await;

    // Replay: the cancelled message is echoed once and resolves ONLY cancelled
    // (a reducer folds the pair to nothing — the bubble vanishes).
    let replay = fx.manager.attach("s-cx", 0).expect("replay").replay;
    let echoes = replay
        .iter()
        .filter(|e| matches!(&e.ev, AgentEvent::UserMessage { text, .. } if text == "second"))
        .count();
    assert_eq!(echoes, 1, "the cancelled message is echoed exactly once");
    let updates: Vec<_> = replay
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::UserMessageUpdate { id, state } if *id == queued_id => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        updates,
        vec![UserMessageState::Cancelled],
        "a cancelled message resolves cancelled, never sent/dropped"
    );
    // No phantom turn ran for the un-queued message.
    assert!(
        !replay
            .iter()
            .any(|e| matches!(&e.ev, AgentEvent::TurnStarted { turn_id } if turn_id == "t2")),
        "the un-queued message opened no turn"
    );
}

/// Feature 2 — cancelling a message that already resolved emits the tombstone
/// `Cancelled`. For an already-`sent` id the reducer no-ops (the delivered
/// message stays in the transcript, live and on replay — `sent` precedes the
/// tombstone in seq order); the same event is what dismisses a dropped
/// "not delivered" bubble.
#[tokio::test]
async fn cancel_queued_after_delivery_is_a_reducer_noop_tombstone() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-cn", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-cn", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let (queued_id, request_id) = queue_second_send(&fx, "s-cn", &mut rx, &mut seen).await;

    // Let turn one finish so the queued message flushes `sent` (delivered).
    fx.manager
        .command(
            "s-cn",
            AgentCommand::Permission {
                request_id,
                option_id: "allow_once".into(),
                destination: None,
                feedback: None,
            },
        )
        .await
        .expect("permission");
    wait_for(
        &mut rx,
        &mut seen,
        "UserMessageUpdate sent",
        |ev| matches!(ev, AgentEvent::UserMessageUpdate { id, state: UserMessageState::Sent } if *id == queued_id),
    )
    .await;

    // Now cancel it — too late to matter: the tombstone `Cancelled` lands
    // AFTER the `sent` in seq order, so a reducer folding the journal keeps
    // the delivered message.
    fx.manager
        .command(
            "s-cn",
            AgentCommand::CancelQueued {
                id: queued_id.clone(),
            },
        )
        .await
        .expect("cancel");
    wait_for(
        &mut rx,
        &mut seen,
        "tombstone Cancelled",
        |ev| matches!(ev, AgentEvent::UserMessageUpdate { id, state: UserMessageState::Cancelled } if *id == queued_id),
    )
    .await;

    let replay = fx.manager.attach("s-cn", 0).expect("replay").replay;
    let updates: Vec<_> = replay
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::UserMessageUpdate { id, state } if *id == queued_id => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        updates,
        vec![UserMessageState::Sent, UserMessageState::Cancelled],
        "sent precedes the tombstone on replay, so the delivery wins"
    );
}

#[tokio::test]
async fn permission_deny_with_feedback_continues_turn() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-2f", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-2f", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    fx.manager
        .command(
            "s-2f",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: "go".into() }],
            },
        )
        .await
        .expect("send");
    let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    fx.manager
        .command(
            "s-2f",
            AgentCommand::Permission {
                request_id: match &permission.ev {
                    AgentEvent::PermissionRequest { request_id, .. } => request_id.clone(),
                    _ => unreachable!(),
                },
                option_id: "reject_once".into(),
                destination: None,
                feedback: Some("try a dry run first".into()),
            },
        )
        .await
        .expect("deny with feedback");

    // The reason the model received is journaled as a user message…
    wait_for(
        &mut rx,
        &mut seen,
        "UserMessage feedback",
        |ev| matches!(ev, AgentEvent::UserMessage { text, .. } if text == "try a dry run first"),
    )
    .await;
    wait_for(&mut rx, &mut seen, "ToolCallUpdate failed", |ev| {
        matches!(
            ev,
            AgentEvent::ToolCallUpdate {
                status: ToolStatus::Failed,
                ..
            }
        )
    })
    .await;
    // …and interrupt:false keeps the turn alive to a normal completion
    // (the bare deny's TurnAborted path must NOT fire).
    let completed = wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e.ev, AgentEvent::TurnAborted { .. })),
        "feedback denial must not abort: {seen:#?}"
    );
    assert!(completed.seq > permission.seq);
}

#[tokio::test]
async fn startup_hooks_are_visible_before_init_and_replay_without_private_output() {
    let fx = fixture();
    let release = fx.cwd.join("release-startup-hooks");
    let mut launch = spec("hooks", &fx.cwd, "startup-hooks");
    launch.env.push((
        "FAKE_STARTUP_HOOK_RELEASE".into(),
        release.to_string_lossy().into_owned(),
    ));
    fx.manager.spawn(&ClaudeAdapter, launch).unwrap();
    let mut attached = fx.manager.attach("hooks", 0).unwrap();
    let mut seen = attached.replay.clone();
    let is_hook_progress = |ev: &AgentEvent| matches!(ev, AgentEvent::StartupProgress { detail } if detail == "Running startup hooks…");
    if !seen.iter().any(|entry| is_hook_progress(&entry.ev)) {
        wait_for(
            &mut attached.live,
            &mut seen,
            "startup hooks",
            is_hook_progress,
        )
        .await;
    }
    assert!(
        fx.manager.is_unused_startup("hooks"),
        "progress alone must not retain an unused failed chat"
    );
    assert!(!seen
        .iter()
        .any(|entry| matches!(entry.ev, AgentEvent::Init { .. })));
    // Release only after the pre-Init assertions: no scheduler-speed assumption.
    std::fs::write(&release, b"").unwrap();
    wait_for(&mut attached.live, &mut seen, "init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    let replay = fx.manager.attach("hooks", 0).unwrap().replay;
    let phases: Vec<_> = replay
        .iter()
        .filter_map(|entry| match &entry.ev {
            AgentEvent::StartupProgress { detail } => Some(detail.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        [
            "Waiting for agent initialization…",
            "Running startup hooks…",
            "Loading agent settings and tools…"
        ]
    );
    assert!(!serde_json::to_string(
        &replay
            .iter()
            .map(|entry| entry.as_ref())
            .collect::<Vec<_>>()
    )
    .unwrap()
    .contains("private hook context"));
    fx.manager.kill("hooks");
}

#[tokio::test]
async fn closing_during_startup_cancels_every_provider_without_a_failure() {
    use chimaera_agent::driver::AgentAdapter;
    let adapters: [&dyn AgentAdapter; 4] = [
        &ClaudeAdapter,
        &chimaera_agent::codex::CodexAdapter,
        &chimaera_agent::acp::ANTIGRAVITY,
        &chimaera_agent::acp::GROK,
    ];
    for adapter in adapters {
        let mut fx = fixture();
        let mut launch = spec("closing", &fx.cwd, "silent");
        launch.initial_model = Some("chosen-before-start".into());
        let info = fx.manager.spawn(adapter, launch).expect("spawn");
        assert_eq!(info.model.as_deref(), Some("chosen-before-start"));
        let mut attached = fx.manager.attach("closing", 0).unwrap();
        let mut seen = attached.replay;
        if !seen
            .iter()
            .any(|entry| matches!(entry.ev, AgentEvent::StartupProgress { .. }))
        {
            wait_for(&mut attached.live, &mut seen, "startup", |ev| {
                matches!(ev, AgentEvent::StartupProgress { .. })
            })
            .await;
        }
        assert!(fx.manager.is_unused_startup("closing"));
        assert!(fx.manager.kill("closing"));
        let exit = tokio::time::timeout(Duration::from_secs(5), fx.exits.recv())
            .await
            .expect("close must not wait for startup timeout")
            .unwrap();
        assert_eq!(exit, "closing:Killed");
        let attached = fx.manager.attach("closing", 0).unwrap();
        assert!(!attached
            .replay
            .iter()
            .any(|entry| matches!(entry.ev, AgentEvent::Error { .. })));
    }
}

#[tokio::test]
async fn handshake_failure_is_classified_for_startup_cleanup() {
    let mut fx = fixture();
    let mut spec = spec("s-3", &fx.cwd, "silent");
    spec.handshake_timeout = Duration::from_millis(300);
    fx.manager.spawn(&ClaudeAdapter, spec).expect("spawn");

    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(
        exit.starts_with("s-3:HandshakeFailed"),
        "expected handshake failure, got {exit}"
    );
    assert!(!fx.manager.get("s-3").unwrap().alive);
}

#[tokio::test]
async fn spawn_crash_reports_handshake_failure_with_stderr() {
    let mut fx = fixture();
    let mut spec = spec("s-4", &fx.cwd, "die");
    spec.handshake_timeout = Duration::from_secs(5);
    fx.manager.spawn(&ClaudeAdapter, spec).expect("spawn");

    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(
        exit.starts_with("s-4:HandshakeFailed"),
        "expected handshake failure, got {exit}"
    );
}

/// The journaled face of a startup failure: a fatal `Error` (with the reason)
/// followed by `Exited`. Returns the Error message for content asserts.
fn journaled_startup_failure(replay: &[Arc<SeqEvent>]) -> String {
    let error_at = replay
        .iter()
        .position(|e| matches!(&e.ev, AgentEvent::Error { fatal: true, .. }))
        .unwrap_or_else(|| panic!("no fatal Error journaled; got {replay:#?}"));
    assert!(
        replay[error_at + 1..]
            .iter()
            .any(|e| matches!(e.ev, AgentEvent::Exited { .. })),
        "no Exited after the fatal Error; got {replay:#?}"
    );
    match &replay[error_at].ev {
        AgentEvent::Error { message, .. } => message.clone(),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn handshake_death_journals_a_visible_startup_failure() {
    // `die` exits before answering the handshake — previously nothing reached
    // the journal and an attached pane just showed "agent exited".
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-6", &fx.cwd, "die"))
        .expect("spawn");
    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(exit.starts_with("s-6:HandshakeFailed"), "got {exit}");

    // The failure is journaled, so replay (a reattach) renders it.
    let att = fx.manager.attach("s-6", 0).expect("attach");
    let message = journaled_startup_failure(&att.replay);
    assert!(
        message.contains("claude failed to start"),
        "message names the agent and the failure: {message}"
    );
}

#[tokio::test]
async fn spawn_failure_journals_a_visible_startup_failure() {
    // argv[0] does not exist: the earliest possible death (JsonlChild::spawn
    // errors before there is a child at all).
    let mut fx = fixture();
    fx.manager
        .spawn(
            &ClaudeAdapter,
            SpawnSpec::new(
                "s-7",
                vec!["/nonexistent/chimaera-fake-agent".to_string()],
                fx.cwd.clone(),
            ),
        )
        .expect("spawn");
    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(exit.starts_with("s-7:HandshakeFailed"), "got {exit}");

    let att = fx.manager.attach("s-7", 0).expect("attach");
    let message = journaled_startup_failure(&att.replay);
    assert!(message.contains("spawn failed"), "got {message}");
}

#[tokio::test]
async fn exit_right_after_handshake_is_failure_at_birth_with_stderr() {
    // Handshake succeeds, then the child dies (the post-update codex mode).
    // Previously classified Clean and silently retired, stderr discarded.
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-8", &fx.cwd, "die-after-handshake"))
        .expect("spawn");
    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(
        exit.starts_with("s-8:HandshakeFailed"),
        "an exit-at-birth must classify as a startup failure, got {exit}"
    );
    assert!(
        exit.contains("kaboom"),
        "the stderr diagnostic must be preserved on the exit: {exit}"
    );

    let att = fx.manager.attach("s-8", 0).expect("attach");
    let message = journaled_startup_failure(&att.replay);
    assert!(
        message.contains("kaboom"),
        "the stderr diagnostic must reach the journal: {message}"
    );
}

/// A binary whose server-probed `--version` differs from the driver's tested
/// pin is warn-not-block, and the warning is a DAEMON LOG LINE only: the
/// session lives, the version is journaled on Init so a later misbehavior is
/// already diagnosed, and NO drift chatter reaches the user-facing event
/// stream (unparsed frames already degrade visibly on their own). Neither
/// wire protocol carries a reliable version, so the value rides
/// `SpawnSpec::agent_version`.
#[tokio::test]
async fn version_drift_is_nonfatal_and_never_reaches_the_stream() {
    let fx = fixture();
    let mut spec = spec("s-9", &fx.cwd, "normal");
    spec.agent_version = Some("9.9.9-fake (Claude Code)".into());
    fx.manager.spawn(&ClaudeAdapter, spec).expect("spawn");

    let att = fx.manager.attach("s-9", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    let init = wait_for(&mut rx, &mut seen, "Init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    match &init.ev {
        AgentEvent::Init { agent_version, .. } => assert_eq!(
            agent_version.as_deref(),
            Some("9.9.9-fake (Claude Code)"),
            "the probed version is journaled on Init"
        ),
        _ => unreachable!(),
    }

    // The drift warning (when raised) would land right after Init — strictly
    // before the Send's UserMessage. A UserMessage with no preceding drift
    // Notice proves none reached the stream.
    fx.manager
        .command(
            "s-9",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: "go".into() }],
            },
        )
        .await
        .expect("send");
    wait_for(&mut rx, &mut seen, "UserMessage", |ev| {
        matches!(ev, AgentEvent::UserMessage { .. })
    })
    .await;

    assert!(
        !seen.iter().any(
            |e| matches!(&e.ev, AgentEvent::Notice { text } if text.contains("verified against"))
        ),
        "version drift must never surface in the event stream; saw {seen:#?}"
    );
    // Warn, don't block: the drift never kills the session.
    assert!(
        fx.manager.get("s-9").unwrap().alive,
        "version drift must not kill the session"
    );
}

#[tokio::test]
async fn answered_question_carries_answers_and_replays() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-q1", &fx.cwd, "question"))
        .expect("spawn");
    let att = fx.manager.attach("s-q1", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    fx.manager
        .command(
            "s-q1",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "pick one".into(),
                }],
            },
        )
        .await
        .expect("send");
    let request = wait_for(&mut rx, &mut seen, "QuestionRequest", |ev| {
        matches!(ev, AgentEvent::QuestionRequest { .. })
    })
    .await;
    let request_id = match &request.ev {
        AgentEvent::QuestionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };
    assert!(
        fx.manager.get("s-q1").unwrap().pending_permission,
        "a pending question flags the session as waiting on a human"
    );

    let mut answers = std::collections::HashMap::new();
    answers.insert("Which database?".to_string(), vec!["SQLite".to_string()]);
    fx.manager
        .command(
            "s-q1",
            AgentCommand::Answer {
                request_id,
                answers,
            },
        )
        .await
        .expect("answer");

    let resolved = wait_for(&mut rx, &mut seen, "QuestionResolved", |ev| {
        matches!(ev, AgentEvent::QuestionResolved { .. })
    })
    .await;
    match &resolved.ev {
        AgentEvent::QuestionResolved { answers, .. } => {
            assert_eq!(
                answers.get("Which database?"),
                Some(&vec!["SQLite".to_string()]),
                "the chosen labels are journaled on the resolution"
            );
        }
        _ => unreachable!(),
    }
    wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    assert!(!fx.manager.get("s-q1").unwrap().pending_permission);

    // Replay from zero rebuilds the SAME history: the question AND its
    // answers — a reconnecting client renders the answered card from this.
    let replay = fx.manager.attach("s-q1", 0).expect("reattach").replay;
    let req_at = replay
        .iter()
        .position(|e| matches!(e.ev, AgentEvent::QuestionRequest { .. }))
        .expect("request replayed");
    let res_at = replay
        .iter()
        .position(|e| {
            matches!(
                &e.ev,
                AgentEvent::QuestionResolved { answers, .. }
                    if answers.get("Which database?") == Some(&vec!["SQLite".to_string()])
            )
        })
        .expect("resolution with answers replayed");
    assert!(req_at < res_at);
}

#[tokio::test]
async fn pending_ask_resolves_on_driver_death_and_dead_answer_is_definitive() {
    // The reconnect-stranding scenario end-to-end: ask pending → driver
    // dies → the journal must self-heal (drained resolution before Exited);
    // then a respawned driver answering the OLD id must produce a definitive
    // outcome (resolution + notice), never a silent drop.
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-q2", &fx.cwd, "question"))
        .expect("spawn");
    let att = fx.manager.attach("s-q2", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    fx.manager
        .command(
            "s-q2",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "pick one".into(),
                }],
            },
        )
        .await
        .expect("send");
    let request = wait_for(&mut rx, &mut seen, "QuestionRequest", |ev| {
        matches!(ev, AgentEvent::QuestionRequest { .. })
    })
    .await;
    let stale_id = match &request.ev {
        AgentEvent::QuestionRequest { request_id, .. } => request_id.clone(),
        _ => unreachable!(),
    };

    // Driver death drains the pending ask into the journal BEFORE Exited, so
    // no replay of this journal ever ends on a dangling ask.
    assert!(fx.manager.kill("s-q2"));
    let resolved = wait_for(&mut rx, &mut seen, "drained QuestionResolved", |ev| {
        matches!(
            ev,
            AgentEvent::QuestionResolved { request_id, answers }
                if *request_id == stale_id && answers.is_empty()
        )
    })
    .await;
    let exited = wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    assert!(
        resolved.seq < exited.seq,
        "resolution journals before the exit marker"
    );
    let info = fx.manager.get("s-q2").unwrap();
    assert!(!info.alive);
    assert!(
        !info.pending_permission,
        "driver death must clear the waiting-on-human flag"
    );
    let _ = tokio::time::timeout(WAIT, fx.exits.recv()).await;

    // Respawn under the same id (same journal — the view-toggle/resume
    // path): the new driver never issued the old ask.
    assert!(fx.manager.remove("s-q2").is_some());
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-q2", &fx.cwd, "question"))
        .expect("respawn");
    let att = fx.manager.attach("s-q2", exited.seq).expect("reattach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "respawn Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }

    // Answering the dead ask: definitive outcome, not a swallow.
    let mut answers = std::collections::HashMap::new();
    answers.insert("Which database?".to_string(), vec!["SQLite".to_string()]);
    fx.manager
        .command(
            "s-q2",
            AgentCommand::Answer {
                request_id: stale_id.clone(),
                answers,
            },
        )
        .await
        .expect("answer stale");
    wait_for(&mut rx, &mut seen, "stale-answer QuestionResolved", |ev| {
        matches!(
            ev,
            AgentEvent::QuestionResolved { request_id, answers }
                if *request_id == stale_id && answers.is_empty()
        )
    })
    .await;
    wait_for(
        &mut rx,
        &mut seen,
        "stale-answer Notice",
        |ev| matches!(ev, AgentEvent::Notice { text } if text.contains("no longer active")),
    )
    .await;
}

#[tokio::test]
async fn kill_ends_driver_and_emits_exited() {
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-5", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-5", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;

    assert!(fx.manager.kill("s-5"));
    wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    let exit = tokio::time::timeout(WAIT, fx.exits.recv())
        .await
        .expect("exit hook fired")
        .expect("channel open");
    assert!(exit.starts_with("s-5:Killed"), "got {exit}");
    assert!(!fx.manager.get("s-5").unwrap().alive);

    assert!(fx.manager.remove("s-5").is_some());
    assert!(!fx.manager.contains("s-5"));
}

#[tokio::test]
async fn stale_attach_reports_the_clamped_replay_cursor() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-stale", &fx.cwd, "normal"))
        .expect("spawn");

    // Simulate a warm browser store reconnecting after its on-disk journal
    // was pruned/recreated. The server sends `head` so the store resets, and
    // must also dedupe future live events from the same effective cursor used
    // for replay (0), even when the replay happens to be empty at this instant.
    let att = fx.manager.attach("s-stale", u64::MAX).expect("attach");
    assert_eq!(att.replay_from, 0);
    assert!(att.head_seq < u64::MAX);

    assert!(fx.manager.kill("s-stale"));
}

/// Set a file's mtime to `secs_ago` seconds in the past.
fn backdate(path: &Path, secs_ago: u64) {
    let mtime = std::time::SystemTime::now() - Duration::from_secs(secs_ago);
    // Write access: Windows refuses to set times through a read-only handle.
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open to backdate")
        .set_times(std::fs::FileTimes::new().set_modified(mtime))
        .expect("set mtime");
}

/// Highest seq in a journal file (0 when empty / missing).
fn file_head(path: &Path) -> u64 {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<SeqEvent>(l).ok())
        .map(|e| e.seq)
        .max()
        .unwrap_or(0)
}

/// Chats outlive the daemon now (ledger resurrection), so an idle-but-live
/// session's journal is routinely the OLDEST file in the dir. The budget
/// prune must evict history around it, never the journal a reconnect's gap
/// replay (and the next restart's resurrection) reads from.
#[tokio::test]
async fn journal_prune_never_evicts_a_live_session() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-idle", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-idle", 0).expect("attach");
    let mut seen = att.replay.clone();
    let mut rx = att.live;
    wait_for(&mut rx, &mut seen, "Init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;

    // Let the writer settle so the backdated mtime below sticks: the file
    // holds everything the session has journaled so far.
    let dir = fx.manager.journal_dir().clone();
    let live = dir.join("s-idle.jsonl");
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let head = fx
            .manager
            .attach("s-idle", u64::MAX)
            .expect("head")
            .head_seq;
        if head > 0 && file_head(&live) == head {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "journal never caught up"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Idle for a day: older than every history journal below.
    backdate(&live, 86_400);

    let budget = chimaera_agent::journal::DIR_MAX_FILES;
    for i in 0..budget + 5 {
        let path = dir.join(format!("h-{i:03}.jsonl"));
        std::fs::write(&path, b"{\"seq\":1,\"ts\":0}\n").expect("seed history");
        // Oldest history = lowest index, all newer than the live journal.
        backdate(&path, 3_600 - i as u64);
    }

    fx.manager
        .prune_journal_dir(std::collections::HashSet::new());

    assert!(live.exists(), "the live session's journal was pruned");
    // mtime only moves forward, so still being a day old now means it was the
    // oldest file when the prune ran — a late driver write would otherwise
    // make this test pass vacuously.
    let age = std::fs::metadata(&live)
        .and_then(|m| m.modified())
        .map(|t| t.elapsed().unwrap_or_default())
        .expect("live mtime");
    assert!(
        age >= Duration::from_secs(80_000),
        "precondition: the live journal was the oldest"
    );
    let remaining: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .flatten()
        .map(|e| e.file_name().into_string().expect("utf-8 name"))
        .filter(|n| n.ends_with(".jsonl"))
        .collect();
    assert_eq!(remaining.len(), budget, "the budget still holds");
    assert!(
        !remaining.iter().any(|n| n == "h-000.jsonl"),
        "history is still evicted oldest-first"
    );
    let newest = format!("h-{:03}.jsonl", budget + 4);
    assert!(remaining.contains(&newest), "newest kept");

    assert!(fx.manager.kill("s-idle"));
}

/// Remote Control end to end through the registry: the toggle command rides
/// the command channel, the fake's live-shaped round-trip (ready → ack →
/// connected) journals the level-set states, a fresh attach replays them,
/// and the disable acks Off.
#[tokio::test]
async fn remote_control_toggle_journals_state_and_replays() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-rc", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-rc", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    let init = wait_for(&mut rx, &mut seen, "Init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    match &init.ev {
        AgentEvent::Init {
            remote_control_available,
            current_mode,
            ..
        } => {
            assert!(remote_control_available, "the fake offers the bridge");
            assert_eq!(
                current_mode.as_deref(),
                Some("default"),
                "seeded at the handshake"
            );
        }
        _ => unreachable!(),
    }

    fx.manager
        .command(
            "s-rc",
            AgentCommand::SetRemoteControl {
                enabled: true,
                name: Some("chimaera test".into()),
            },
        )
        .await
        .expect("enable");
    let connected = wait_for(&mut rx, &mut seen, "RemoteControl connected", |ev| {
        matches!(
            ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connected,
                ..
            }
        )
    })
    .await;
    match &connected.ev {
        AgentEvent::RemoteControl {
            session_url, name, ..
        } => {
            assert_eq!(
                session_url.as_deref(),
                Some("https://claude.ai/code/session_fake01")
            );
            assert_eq!(name.as_deref(), Some("chimaera · chimaera test"));
        }
        _ => unreachable!(),
    }
    // The per-turn system/init (the fake emits one per turn, like the CLI
    // after the first prompt) must carry the live bridge as a snapshot —
    // consumers reset on Init, and a repeated Init must not blank it.
    send_text(&fx, "s-rc", "hello").await;
    let reinit = wait_for(&mut rx, &mut seen, "Init after enable", |ev| {
        matches!(
            ev,
            AgentEvent::Init {
                remote_control: Some(_),
                ..
            }
        )
    })
    .await;
    match &reinit.ev {
        AgentEvent::Init {
            remote_control: Some(rc),
            ..
        } => {
            assert_eq!(rc.state, RemoteControlState::Connected);
            assert_eq!(
                rc.session_url.as_deref(),
                Some("https://claude.ai/code/session_fake01")
            );
        }
        _ => unreachable!(),
    }
    assert_eq!(
        fx.manager
            .get("s-rc")
            .expect("info")
            .remote_control_url
            .as_deref(),
        Some("https://claude.ai/code/session_fake01"),
        "the rail link survives the repeated Init"
    );
    // Let the fake's canned turn (a permission ask) settle so the disable
    // below lands on an idle driver.
    let permission = wait_for(&mut rx, &mut seen, "PermissionRequest", |ev| {
        matches!(ev, AgentEvent::PermissionRequest { .. })
    })
    .await;
    if let AgentEvent::PermissionRequest { request_id, .. } = &permission.ev {
        fx.manager
            .command(
                "s-rc",
                AgentCommand::Permission {
                    request_id: request_id.clone(),
                    option_id: "allow_once".into(),
                    destination: None,
                    feedback: None,
                },
            )
            .await
            .expect("permission");
    }
    wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    // The journal carries the whole ladder: Connecting (optimistic), Connecting
    // + link (ack), Connected (bridge frame).
    let states: Vec<RemoteControlState> = seen
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::RemoteControl { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        [
            RemoteControlState::Connecting,
            RemoteControlState::Connecting,
            RemoteControlState::Connected
        ]
    );

    // A late attach replays the same ladder — the state is journal truth.
    let late = fx.manager.attach("s-rc", 0).expect("attach");
    let replayed: Vec<RemoteControlState> = late
        .replay
        .iter()
        .filter_map(|e| match &e.ev {
            AgentEvent::RemoteControl { state, .. } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(replayed, states);

    fx.manager
        .command(
            "s-rc",
            AgentCommand::SetRemoteControl {
                enabled: false,
                name: None,
            },
        )
        .await
        .expect("disable");
    wait_for(&mut rx, &mut seen, "RemoteControl off", |ev| {
        matches!(
            ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Off,
                ..
            }
        )
    })
    .await;
    assert!(fx.manager.kill("s-rc"));
}

/// A refused enable (the fake speaks the CLI's own "claude.ai subscriptions"
/// sentence) lands as an Error state carrying that sentence — a chip can show
/// it — and a kill afterwards journals no phantom Off.
#[tokio::test]
async fn refused_remote_control_is_an_error_state() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-rcx", &fx.cwd, "rc-refuse"))
        .expect("spawn");
    let att = fx.manager.attach("s-rcx", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    fx.manager
        .command(
            "s-rcx",
            AgentCommand::SetRemoteControl {
                enabled: true,
                name: None,
            },
        )
        .await
        .expect("enable");
    let err = wait_for(&mut rx, &mut seen, "RemoteControl error", |ev| {
        matches!(
            ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Error,
                ..
            }
        )
    })
    .await;
    match &err.ev {
        AgentEvent::RemoteControl { detail, .. } => {
            assert!(detail
                .as_deref()
                .is_some_and(|d| d.contains("claude.ai subscriptions")));
        }
        _ => unreachable!(),
    }
    assert!(fx.manager.kill("s-rcx"));
    wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    assert!(
        !seen.iter().any(|e| matches!(
            &e.ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Off,
                ..
            }
        )),
        "nothing was live, so teardown journals no Off"
    );
}

/// `SpawnSpec.remote_control` turns the bridge on right after the handshake
/// (the embedder's standing choice) — and says why not where the CLI does not
/// offer it.
#[tokio::test]
async fn remote_control_at_start_enables_after_the_handshake() {
    let fx = fixture();
    let mut s = spec("s-rca", &fx.cwd, "normal");
    s.remote_control = Some("chimaera at-start".into());
    fx.manager.spawn(&ClaudeAdapter, s).expect("spawn");
    let att = fx.manager.attach("s-rca", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    let connected = wait_for(&mut rx, &mut seen, "RemoteControl connected", |ev| {
        matches!(
            ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connected,
                ..
            }
        )
    })
    .await;
    assert!(matches!(
        &connected.ev,
        AgentEvent::RemoteControl { name: Some(n), .. } if n == "chimaera · chimaera at-start"
    ));
    assert!(fx.manager.kill("s-rca"));

    let fx2 = fixture();
    let mut s = spec("s-rcu", &fx2.cwd, "rc-unavailable");
    s.remote_control = Some("chimaera at-start".into());
    fx2.manager.spawn(&ClaudeAdapter, s).expect("spawn");
    let att = fx2.manager.attach("s-rcu", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    wait_for(
        &mut rx,
        &mut seen,
        "not offered notice",
        |ev| matches!(ev, AgentEvent::Notice { text } if text.contains("not offered")),
    )
    .await;
    assert!(fx2.manager.kill("s-rcu"));
}

/// A reopened conversation's auto-compact pick rides the generated
/// `--settings` file (the server writes it; the driver applies nothing), so
/// the first read-back already shows it and is not a pick. The native id the
/// spawn reports inherits it (a fork's or rewind's new id), and a pick made
/// in the chat is what the conversation keeps.
#[tokio::test]
async fn auto_compact_pick_rides_the_settings_file_and_follows_the_native_id() {
    let fx = fixture();
    let settings = fx.cwd.join("session-settings.json");
    std::fs::write(&settings, r#"{"autoCompactEnabled": false}"#).expect("settings");
    let mut s = spec("s-autocompact", &fx.cwd, "normal");
    s.argv
        .extend(["--settings".to_string(), settings.display().to_string()]);
    s.conversation_auto_compact = Some(false);
    fx.manager.spawn(&ClaudeAdapter, s).expect("spawn");
    let att = fx.manager.attach("s-autocompact", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    wait_for(&mut rx, &mut seen, "the file's auto-compact off", |ev| {
        matches!(
            ev,
            AgentEvent::AutoCompact {
                enabled: false,
                picked: None,
                ..
            }
        )
    })
    .await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e.ev, AgentEvent::AutoCompact { enabled: true, .. })),
        "no On before the carried Off: {seen:#?}"
    );
    fx.manager
        .command(
            "s-autocompact",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text { text: "hi".into() }],
            },
        )
        .await
        .expect("send");
    wait_for(&mut rx, &mut seen, "Init with the native id", |ev| {
        matches!(ev, AgentEvent::Init { native_session_id, .. } if !native_session_id.is_empty())
    })
    .await;
    let deadline = std::time::Instant::now() + WAIT;
    while fx.manager.index().settings("fake-native-1").auto_compact != Some(false) {
        assert!(
            std::time::Instant::now() < deadline,
            "the carried pick never landed under the reported native id"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fx.manager
        .command(
            "s-autocompact",
            AgentCommand::SetAutoCompact { enabled: true },
        )
        .await
        .expect("command");
    wait_for(&mut rx, &mut seen, "picked auto-compact on", |ev| {
        matches!(
            ev,
            AgentEvent::AutoCompact {
                enabled: true,
                picked: Some(true),
                ..
            }
        )
    })
    .await;
    let deadline = std::time::Instant::now() + WAIT;
    while fx.manager.index().settings("fake-native-1").auto_compact != Some(true) {
        assert!(
            std::time::Instant::now() < deadline,
            "the pick never landed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(fx.manager.kill("s-autocompact"));
}

/// What a daemon restart would cut off is readable off the live session
/// (the ledger snapshots it): the bridge, ultracode, background work, a
/// running turn. The resurrection side round-trips too — ultracode comes
/// back through the handshake without reading as a pick, and a daemon-sent
/// message journals with its origin.
#[tokio::test]
async fn carryover_reports_process_state_and_ultracode_restores() {
    let fx = fixture();
    let mut s = spec("s-carry", &fx.cwd, "background");
    s.remote_control = Some("carry".into());
    s.initial_ultracode = true;
    fx.manager.spawn(&ClaudeAdapter, s).expect("spawn");
    let att = fx.manager.attach("s-carry", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    wait_for(&mut rx, &mut seen, "ultracode read-back", |ev| {
        matches!(
            ev,
            AgentEvent::EffortState {
                ultracode: true,
                chosen: false,
                ..
            }
        )
    })
    .await;
    // The bridge and the ultracode read-back race after the handshake.
    let connected = |ev: &AgentEvent| {
        matches!(
            ev,
            AgentEvent::RemoteControl {
                state: RemoteControlState::Connected,
                ..
            }
        )
    };
    if !seen.iter().any(|e| connected(&e.ev)) {
        wait_for(&mut rx, &mut seen, "RemoteControl connected", connected).await;
    }

    fx.manager
        .command_as(
            "s-carry",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "pick your work back up".into(),
                }],
            },
            Some(chimaera_agent::model::ORIGIN_RESTART),
        )
        .await
        .expect("send");
    wait_for(&mut rx, &mut seen, "tagged echo", |ev| {
        matches!(
            ev,
            AgentEvent::UserMessage { origin: Some(o), .. } if o == "restart"
        )
    })
    .await;
    wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;
    wait_for(
        &mut rx,
        &mut seen,
        "BackgroundTasks",
        |ev| matches!(ev, AgentEvent::BackgroundTasks { tasks, .. } if tasks.len() == 1),
    )
    .await;
    wait_for(&mut rx, &mut seen, "TurnCompleted", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;

    let carry = fx.manager.carryover("s-carry").expect("live session");
    assert!(carry.remote_control, "{carry:?}");
    assert!(carry.ultracode, "{carry:?}");
    assert!(!carry.turn_in_flight, "the turn ended: {carry:?}");
    assert_eq!(carry.background.len(), 1, "{carry:?}");
    assert_eq!(carry.background[0].task_type, "local_bash");
    assert!(carry.interrupted_work());

    assert!(fx.manager.kill("s-carry"));
    wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    assert_eq!(
        fx.manager.carryover("s-carry"),
        Some(chimaera_agent::Carryover::default()),
        "nothing outlives the process"
    );
}

/// A user's model pick is remembered per agent kind (the daemon's prefs) so
/// the next chat of that kind starts with it; a reroute (reason present) is
/// not a pick and must not overwrite it. The store is durable: a fresh
/// manager on the same journal dir reads it back.
#[tokio::test]
async fn model_pick_is_remembered_per_agent_kind() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-pref", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-pref", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    assert_eq!(fx.manager.prefs("claude").model, None);
    fx.manager
        .command(
            "s-pref",
            AgentCommand::SetModel {
                model_id: "sonnet".into(),
            },
        )
        .await
        .expect("set_model");
    wait_for(
        &mut rx,
        &mut seen,
        "ModelSwitched",
        |ev| matches!(ev, AgentEvent::ModelSwitched { to, .. } if to == "sonnet"),
    )
    .await;
    // The write is detached onto a blocking worker (memory is updated first,
    // the atomic rename lands a moment later): poll BOTH the live store and
    // a fresh manager on the same dir — durability across a restart is the
    // point.
    let dir = fx.manager.journal_dir().to_path_buf();
    let reload = || {
        let (exit_tx, _exits) = mpsc::unbounded_channel::<String>();
        ChatManager::new(
            dir.clone(),
            Box::new(|_, _| {}),
            Box::new(move |id, exit| {
                let _ = exit_tx.send(format!("{id}:{exit:?}"));
            }),
        )
    };
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let live = fx.manager.prefs("claude").model;
        let durable = reload().prefs("claude").model;
        if live.as_deref() == Some("sonnet") && durable.as_deref() == Some("sonnet") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "pref never recorded: live={live:?} durable={durable:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(reload().prefs("codex").model, None);
    // A mode pick is remembered too (its ack carries chosen:true).
    fx.manager
        .command(
            "s-pref",
            AgentCommand::SetMode {
                mode_id: "acceptEdits".into(),
            },
        )
        .await
        .expect("set_mode");
    wait_for(&mut rx, &mut seen, "ModeChanged", |ev| {
        matches!(ev, AgentEvent::ModeChanged { mode_id, chosen: true } if mode_id == "acceptEdits")
    })
    .await;
    let deadline = std::time::Instant::now() + WAIT;
    while reload().prefs("claude").mode.as_deref() != Some("acceptEdits") {
        assert!(
            std::time::Instant::now() < deadline,
            "mode pref never recorded"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The spawn's bootstrap effort read-back is NOT a pick: nothing recorded.
    assert_eq!(reload().prefs("claude").effort, None);
    assert!(fx.manager.kill("s-pref"));

    // The next spawn replays the remembered mode through the handshake; that
    // ModeChanged is not a pick (chosen:false) — it must not re-record.
    let mut replay = spec("s-pref2", &fx.cwd, "normal");
    replay.initial_mode = Some("plan".into());
    fx.manager.spawn(&ClaudeAdapter, replay).expect("spawn");
    let att = fx.manager.attach("s-pref2", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    wait_for(
        &mut rx,
        &mut seen,
        "replayed ModeChanged",
        |ev| matches!(ev, AgentEvent::ModeChanged { mode_id, chosen: false } if mode_id == "plan"),
    )
    .await;
    assert!(
        !seen
            .iter()
            .any(|e| matches!(&e.ev, AgentEvent::ModeChanged { chosen: true, .. })),
        "the handshake replay must not read as a pick"
    );
    assert_eq!(
        reload().prefs("claude").mode.as_deref(),
        Some("acceptEdits")
    );
    assert!(fx.manager.kill("s-pref2"));
}

/// The journal index carries what each native conversation last ran with —
/// model and mode from Init, then every change — so a reopen (resume /
/// rewind / fork / resurrection) can start from it instead of the prefs.
#[tokio::test]
async fn conversation_settings_are_indexed_per_native_id() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-own", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-own", 0).expect("attach");
    let mut seen: Vec<Arc<SeqEvent>> = att.replay.clone();
    let mut rx = att.live;
    // The handshake's first snapshot carries no native id yet; the first
    // turn's system/init re-emits Init with it, and that is the row the
    // index keys (a resume handle only exists once a conversation does).
    fx.manager
        .command(
            "s-own",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "run it".into(),
                }],
            },
        )
        .await
        .expect("send");
    let init = wait_for(&mut rx, &mut seen, "Init with a native id", |ev| {
        matches!(ev, AgentEvent::Init { native_session_id, .. } if !native_session_id.is_empty())
    })
    .await;
    let AgentEvent::Init {
        native_session_id,
        model,
        current_mode,
        ..
    } = &init.ev
    else {
        unreachable!()
    };
    let native = native_session_id.clone();
    let deadline = std::time::Instant::now() + WAIT;
    while fx.manager.index().settings(&native).model != *model
        || fx.manager.index().settings(&native).mode != *current_mode
    {
        assert!(
            std::time::Instant::now() < deadline,
            "Init settings never indexed: index={:?} init model={model:?} mode={current_mode:?}",
            fx.manager.index().settings(&native)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    fx.manager
        .command(
            "s-own",
            AgentCommand::SetMode {
                mode_id: "plan".into(),
            },
        )
        .await
        .expect("set_mode");
    wait_for(
        &mut rx,
        &mut seen,
        "ModeChanged",
        |ev| matches!(ev, AgentEvent::ModeChanged { mode_id, .. } if mode_id == "plan"),
    )
    .await;
    let deadline = std::time::Instant::now() + WAIT;
    while fx.manager.index().settings(&native).mode.as_deref() != Some("plan") {
        assert!(
            std::time::Instant::now() < deadline,
            "mode change never indexed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The other settings survived the mode write.
    assert_eq!(fx.manager.index().settings(&native).model, *model);
    assert!(fx.manager.kill("s-own"));
}

#[tokio::test]
async fn elicitation_replays_without_persisting_the_submitted_values() {
    use chimaera_agent::elicitation::ElicitationAction;
    let f = fixture();
    f.manager
        .spawn(&ClaudeAdapter, spec("elicit", &f.cwd, "elicitation"))
        .expect("spawn");
    let mut rx = f.manager.attach("elicit", 0).unwrap().live;
    let mut seen = Vec::new();
    f.manager
        .command(
            "elicit",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "form".into(),
                }],
            },
        )
        .await
        .unwrap();
    wait_for(&mut rx, &mut seen, "MCP form", |event| {
        matches!(event, AgentEvent::ElicitationRequest { .. })
    })
    .await;
    let replay = f.manager.attach("elicit", 0).unwrap();
    assert!(replay
        .replay
        .iter()
        .any(|event| matches!(event.ev, AgentEvent::ElicitationRequest { .. })));
    f.manager
        .annotate(
            "elicit",
            AgentEvent::ElicitationRequest {
                request_id: "second".into(),
                server: "fixture".into(),
                message: "second ask".into(),
                elicitation: chimaera_agent::elicitation::Elicitation::parse(
                    "url",
                    &serde_json::Value::Null,
                    Some("https://example.com"),
                ),
            },
        )
        .unwrap();
    wait_for(&mut rx, &mut seen, "second MCP ask", |event| matches!(event, AgentEvent::ElicitationRequest { request_id, .. } if request_id == "second")).await;
    f.manager.command("elicit", AgentCommand::Elicitation { request_id: "req-elicit".into(), action: ElicitationAction::Accept, content: serde_json::json!({"name":"private-input-marker","count":0,"enabled":false,"profile":{"owner":"private-owner"}}) }).await.unwrap();
    wait_for(&mut rx, &mut seen, "MCP decision", |event| matches!(event, AgentEvent::ElicitationResolved { action, .. } if action == "accept")).await;
    assert!(
        f.manager.get("elicit").unwrap().pending_permission,
        "one unresolved request still needs attention"
    );
    f.manager
        .annotate(
            "elicit",
            AgentEvent::ElicitationResolved {
                request_id: "second".into(),
                action: "cancel".into(),
            },
        )
        .unwrap();
    wait_for(&mut rx, &mut seen, "second MCP decision", |event| matches!(event, AgentEvent::ElicitationResolved { request_id, .. } if request_id == "second")).await;
    assert!(!f.manager.get("elicit").unwrap().pending_permission);
    let replay = f.manager.attach("elicit", 0).unwrap();
    assert!(!serde_json::to_string(
        &replay
            .replay
            .iter()
            .map(|event| &**event)
            .collect::<Vec<_>>()
    )
    .unwrap()
    .contains("private-input-marker"));
    assert!(f.manager.kill("elicit"));
}

/// A held spawn says why it waits and starts no agent until its gate opens;
/// a refused gate ends the startup with the embedder's words, and a chat
/// closed while it waits ends at once.
#[tokio::test]
async fn a_start_gate_holds_the_agent_until_its_folder_is_ready() {
    use chimaera_agent::driver::StartGate;
    let mut fx = fixture();
    let gated = |id: &str, fx: &Fixture| {
        let (open, ready) = tokio::sync::watch::channel(None);
        let mut held = spec(id, &fx.cwd, "normal");
        held.start_gate = Some(StartGate {
            waiting: "Setting up worktree…".to_string(),
            ready,
        });
        fx.manager.spawn(&ClaudeAdapter, held).expect("spawn");
        open
    };
    let waiting = |ev: &AgentEvent| matches!(ev, AgentEvent::StartupProgress { detail } if detail == "Setting up worktree…");

    let open = gated("g-open", &fx);
    let att = fx.manager.attach("g-open", 0).expect("attach");
    let (mut live, mut seen) = (att.live, att.replay);
    if !seen.iter().any(|e| waiting(&e.ev)) {
        wait_for(&mut live, &mut seen, "the waiting line", waiting).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let held = fx.manager.attach("g-open", 0).expect("attach").replay;
    assert!(
        !held.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })),
        "no agent before the gate opens: {held:#?}"
    );
    open.send(Some(Ok(()))).expect("driver holds the gate");
    wait_for(&mut live, &mut seen, "Init", |ev| {
        matches!(ev, AgentEvent::Init { .. })
    })
    .await;
    assert!(fx.manager.kill("g-open"));
    let exit = tokio::time::timeout(WAIT, fx.exits.recv()).await.unwrap();
    assert_eq!(exit.as_deref(), Some("g-open:Killed"));

    let refuse = gated("g-refused", &fx);
    let mut live = fx.manager.attach("g-refused", 0).expect("attach").live;
    refuse
        .send(Some(Err(
            "Couldn't set up this chat's worktree: cut short".into()
        )))
        .expect("driver holds the gate");
    let mut seen = Vec::new();
    wait_for(&mut live, &mut seen, "the refusal", |ev| {
        matches!(ev, AgentEvent::Error { message, fatal: true, .. } if message.contains("cut short"))
    })
    .await;
    let exit = tokio::time::timeout(WAIT, fx.exits.recv()).await.unwrap();
    assert!(
        exit.as_deref()
            .is_some_and(|e| e.starts_with("g-refused:HandshakeFailed")),
        "{exit:?}"
    );

    let open = gated("g-closed", &fx);
    assert!(fx.manager.kill("g-closed"));
    let exit = tokio::time::timeout(Duration::from_secs(5), fx.exits.recv())
        .await
        .expect("closing never waits for the gate");
    assert_eq!(exit.as_deref(), Some("g-closed:Killed"));
    assert!(
        open.send(Some(Ok(()))).is_err(),
        "a closed chat holds no gate, which is how the embedder knows to undo its folder"
    );
}

/// An idle session's process is stopped and the session stays: the same
/// attachment sees the sleep as `Asleep` (never `Exited`), the next send is
/// held, asks for a process, and reaches the resumed one first, in seq order.
#[tokio::test]
async fn an_idle_session_sleeps_and_its_next_send_wakes_it() {
    let mut fx = fixture();
    let (wake_tx, mut wakes) = mpsc::unbounded_channel();
    fx.manager.on_wake(Box::new(move |id| {
        let _ = wake_tx.send(id.to_string());
    }));
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-z", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-z", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    assert_eq!(
        fx.manager.busy("s-z").map(|b| b.0),
        Some("it is still starting")
    );
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    assert_eq!(fx.manager.busy("s-z"), None);

    fx.manager.sleep("s-z").await.expect("sleep");
    wait_for(&mut rx, &mut seen, "Asleep", |ev| {
        matches!(ev, AgentEvent::Asleep)
    })
    .await;
    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-z:Slept"));
    assert!(!seen
        .iter()
        .any(|e| matches!(e.ev, AgentEvent::Exited { .. })));
    let info = fx.manager.get("s-z").expect("still registered");
    assert!(info.alive && info.asleep);
    assert_eq!(
        fx.manager.sleep("s-z").await.map_err(|b| b.0),
        Err("it is not running")
    );
    assert!(!fx.manager.kill("s-z"), "no process to stop");

    send_text(&fx, "s-z", "run it").await;
    assert_eq!(wakes.recv().await.as_deref(), Some("s-z"));
    let mut again = spec("s-z", &fx.cwd, "normal");
    again.resumes = true;
    let info = fx.manager.spawn(&ClaudeAdapter, again).expect("wake");
    assert!(info.alive && !info.asleep);
    wait_for(
        &mut rx,
        &mut seen,
        "the held send",
        |ev| matches!(ev, AgentEvent::UserMessage { text, .. } if text == "run it"),
    )
    .await;
    wait_for(&mut rx, &mut seen, "TurnStarted", |ev| {
        matches!(ev, AgentEvent::TurnStarted { .. })
    })
    .await;
    let seqs: Vec<u64> = dedup_by_seq(&seen).iter().map(|e| e.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "seq order: {seqs:?}");
    assert_eq!(fx.manager.busy("s-z").map(|b| b.0), Some("it is working"));
    assert!(fx.manager.sleep("s-z").await.is_err());
    assert!(fx.manager.kill("s-z"));
}

/// A message sent while the sleep's stop is still running is not lost: the
/// session already reads as asleep, the message is held, and it asks for a
/// process. The carryover a restart would write is the one taken at the
/// sleep.
#[tokio::test]
async fn a_send_during_the_stop_is_held_and_asks_for_a_wake() {
    let mut fx = fixture();
    let (wake_tx, mut wakes) = mpsc::unbounded_channel();
    fx.manager.on_wake(Box::new(move |id| {
        let _ = wake_tx.send(id.to_string());
    }));
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-race", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-race", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    fx.manager.sleep("s-race").await.expect("sleep");
    // No await between the sleep and these: the old process is still going.
    let info = fx.manager.get("s-race").expect("registered");
    assert!(info.alive && info.asleep && !info.has_process());
    assert!(fx.manager.carryover("s-race").is_some());
    // A wake that gives up while the stop runs ends nothing.
    assert!(!fx.manager.fail_wake("s-race", "too slow".into()).await);
    assert!(fx.manager.get("s-race").is_some_and(|info| info.alive));
    send_text(&fx, "s-race", "right away").await;
    assert_eq!(wakes.recv().await.as_deref(), Some("s-race"));

    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-race:Slept"));
    assert!(fx.manager.is_asleep("s-race") && !fx.manager.is_stopping("s-race"));
    let mut again = spec("s-race", &fx.cwd, "normal");
    again.resumes = true;
    fx.manager.spawn(&ClaudeAdapter, again).expect("wake");
    wait_for(
        &mut rx,
        &mut seen,
        "the held send",
        |ev| matches!(ev, AgentEvent::UserMessage { text, .. } if text == "right away"),
    )
    .await;
    assert!(fx.manager.kill("s-race"));
}

/// A sleeping session replaced under its id (a view switch, a rewind) gives
/// up what it held, once, for the successor; a failed wake ends it.
#[tokio::test]
async fn a_sleeping_session_hands_over_what_it_held() {
    let mut fx = fixture();
    fx.manager.on_wake(Box::new(|_| {}));
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-held", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-held", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    assert!(fx.manager.take_held("s-held").is_empty(), "a live session");
    fx.manager.sleep("s-held").await.expect("sleep");
    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-held:Slept"));
    send_text(&fx, "s-held", "for the next one").await;
    let held = fx.manager.take_held("s-held");
    assert!(
        matches!(held.as_slice(), [(AgentCommand::Send { .. }, None)]),
        "held: {held:?}"
    );
    assert!(fx.manager.take_held("s-held").is_empty());
    assert!(fx.manager.annotations_settled("s-held"));
    // Retired: nothing more is held by a session nobody will wake.
    assert!(fx.manager.get("s-held").is_some_and(|info| !info.alive));
    let late = fx
        .manager
        .command(
            "s-held",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "too late".into(),
                }],
            },
        )
        .await;
    assert!(late.is_err(), "a retired session refuses commands");
    assert!(!fx.manager.fail_wake("s-held", "gone".into()).await);
}

/// A wake that cannot start a process ends the sleeping session, once.
#[tokio::test]
async fn a_failed_wake_ends_the_session_once() {
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-fail", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-fail", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    fx.manager.sleep("s-fail").await.expect("sleep");
    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-fail:Slept"));
    assert!(fx.manager.fail_wake("s-fail", "no binary".into()).await);
    assert!(fx.manager.get("s-fail").is_some_and(|info| !info.alive));
    assert!(!fx.manager.fail_wake("s-fail", "again".into()).await);
}

/// A session that will resume itself is never put to sleep: a job fires
/// only while its process runs.
#[tokio::test]
async fn a_session_with_scheduled_work_does_not_sleep() {
    let fx = fixture();
    let mut first = spec("s-job", &fx.cwd, "loop");
    first.env = vec![("FAKE_LOOP_TICKS".into(), "0".into())];
    fx.manager.spawn(&ClaudeAdapter, first).expect("spawn");
    let att = fx.manager.attach("s-job", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    send_text(&fx, "s-job", "/loop check the deploy").await;
    wait_for(&mut rx, &mut seen, "turn end", |ev| {
        matches!(ev, AgentEvent::TurnCompleted { .. })
    })
    .await;
    assert_eq!(
        fx.manager.sleep("s-job").await.map_err(|b| b.0),
        Err("it has scheduled work")
    );
    assert!(fx
        .manager
        .get("s-job")
        .is_some_and(|i| i.alive && !i.asleep));
    assert!(fx.manager.kill("s-job"));
}

/// Journals `ev` on "s-w" and waits until the session has folded it.
async fn journal(
    fx: &Fixture,
    rx: &mut tokio::sync::broadcast::Receiver<Arc<SeqEvent>>,
    seen: &mut Vec<Arc<SeqEvent>>,
    ev: AgentEvent,
) {
    fx.manager.annotate("s-w", ev.clone()).expect("annotate");
    wait_for(rx, seen, "the journaled event", |got| *got == ev).await;
}

/// A turn that answered and waits for a scheduled run (`agy acp`, Pass 92)
/// is not work in progress, and its schedule is what keeps the process.
#[tokio::test]
async fn a_waiting_turn_stays_awake_for_its_schedule_only() {
    let fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-w", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-w", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    let waiting = |waiting| AgentEvent::TurnWaiting {
        turn_id: "t".into(),
        waiting,
    };
    let schedule = |jobs| AgentEvent::Schedule { wakeup: None, jobs };
    let job = ScheduledJob {
        id: "call".into(),
        cron: "15 */2 * * *".into(),
        schedule: "Every 2 hours at :15".into(),
        prompt: "check".into(),
        recurring: true,
        next_at_ms: Some(1),
        created_at_ms: 1,
        expires_at_ms: None,
    };
    let busy = || fx.manager.busy("s-w").map(|b| b.0);
    journal(
        &fx,
        &mut rx,
        &mut seen,
        AgentEvent::TurnStarted {
            turn_id: "t".into(),
        },
    )
    .await;
    journal(&fx, &mut rx, &mut seen, schedule(vec![job])).await;
    assert_eq!(busy(), Some("it is working"));
    journal(&fx, &mut rx, &mut seen, waiting(true)).await;
    assert_eq!(
        fx.manager.sleep("s-w").await.map_err(|b| b.0),
        Err("it has scheduled work")
    );
    assert!(fx.manager.get("s-w").expect("info").next_wake.is_some());
    journal(&fx, &mut rx, &mut seen, waiting(false)).await;
    assert_eq!(busy(), Some("it is working"));
    journal(&fx, &mut rx, &mut seen, waiting(true)).await;
    journal(&fx, &mut rx, &mut seen, schedule(Vec::new())).await;
    assert_eq!(busy(), None);
    assert!(fx.manager.kill("s-w"));
}

/// A wake that cannot start a process ends the session visibly: the reason
/// is journaled as a fatal error and later commands are refused.
#[tokio::test]
async fn a_failed_wake_ends_the_session_with_its_reason() {
    let mut fx = fixture();
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-f", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-f", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    fx.manager.sleep("s-f").await.expect("sleep");
    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-f:Slept"));
    send_text(&fx, "s-f", "hello").await;
    fx.manager
        .fail_wake("s-f", "the agent could not be started".into())
        .await;
    wait_for(
        &mut rx,
        &mut seen,
        "the fatal error",
        |ev| matches!(ev, AgentEvent::Error { fatal: true, message, .. } if message.contains("could not be started")),
    )
    .await;
    wait_for(&mut rx, &mut seen, "Exited", |ev| {
        matches!(ev, AgentEvent::Exited { .. })
    })
    .await;
    let info = fx.manager.get("s-f").expect("kept, dead");
    assert!(!info.alive && !info.asleep);
    let refused = fx
        .manager
        .command(
            "s-f",
            AgentCommand::Send {
                blocks: vec![ContentBlock::Text {
                    text: "again".into(),
                }],
            },
        )
        .await;
    assert!(refused.is_err());
}

/// A setting sent to a sleeping session waits for its next process without
/// starting one (a client re-sends its settings whenever it connects), and
/// an answer to something only a running process had is dropped.
#[tokio::test]
async fn a_setting_does_not_wake_a_sleeping_session() {
    let mut fx = fixture();
    let (wake_tx, mut wakes) = mpsc::unbounded_channel();
    fx.manager.on_wake(Box::new(move |id| {
        let _ = wake_tx.send(id.to_string());
    }));
    fx.manager
        .spawn(&ClaudeAdapter, spec("s-set", &fx.cwd, "normal"))
        .expect("spawn");
    let att = fx.manager.attach("s-set", 0).expect("attach");
    let (mut seen, mut rx) = (att.replay.clone(), att.live);
    if !seen.iter().any(|e| matches!(e.ev, AgentEvent::Init { .. })) {
        wait_for(&mut rx, &mut seen, "Init", |ev| {
            matches!(ev, AgentEvent::Init { .. })
        })
        .await;
    }
    fx.manager.sleep("s-set").await.expect("sleep");
    assert_eq!(fx.exits.recv().await.as_deref(), Some("s-set:Slept"));
    for cmd in [
        AgentCommand::SetThinking { enabled: true },
        AgentCommand::SetThinking { enabled: false },
        AgentCommand::Interrupt,
    ] {
        fx.manager.command("s-set", cmd).await.expect("accepted");
    }
    assert!(wakes.try_recv().is_err(), "nothing asked for a process");
    assert!(fx.manager.get("s-set").is_some_and(|i| i.asleep));
    send_text(&fx, "s-set", "hello").await;
    assert_eq!(wakes.recv().await.as_deref(), Some("s-set"));
    assert!(fx.manager.kill("s-set") || fx.manager.remove("s-set").is_some());
}
