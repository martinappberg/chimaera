import { describe, expect, it, vi } from "vitest";

import type { ChatSessionInfo, SeqEvent } from "./chatWs";
import { ChatStore, compactionNotice } from "./store.svelte";
import { chatSendBlocked } from "./sendBlocked";
import { toolSpanMs } from "./toolLabels";

/** Build a numbered event stream (seq assigned in order) and fold it through a
 *  fresh store — the reducer's only input, exactly as the wire delivers it. */
function fold(events: Record<string, unknown>[]): ChatStore {
  const store = new ChatStore();
  events.forEach((ev, i) => store.apply({ seq: i + 1, ts: i, ev } as SeqEvent));
  return store;
}

/** The scenario at the heart of the ordering bug: a message queued WHILE the
 *  agent is streaming a single response. The two prose deltas straddle the
 *  queued send and its checkpoint. */
const QUEUED_MID_TURN: Record<string, unknown>[] = [
  { type: "turn_started", turn_id: "t1" },
  { type: "message_chunk", turn_id: "t1", text: "hel" },
  // Queued mid-stream — must NOT land between the two prose deltas.
  { type: "user_message", text: "meanwhile do X", id: "q1", queued: true },
  { type: "checkpoint", user_message_id: "q1", preceding_uuid: "p0" },
  { type: "message_chunk", turn_id: "t1", text: "lo" },
  { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 2 } },
  // The turn drained; the queued message resolves sent.
  { type: "user_message_update", id: "q1", state: "sent" },
];

describe("native Mod render identities", () => {
  it("keeps distinct native assistant messages separate within one turn", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t" },
      { type: "message_identity", turn_id: "t", message_id: "m1" },
      { type: "message_chunk", turn_id: "t", text: "one" },
      { type: "message_chunk", turn_id: "t", text: " continued" },
      { type: "message_identity", turn_id: "t", message_id: "m2" },
      { type: "message_chunk", turn_id: "t", text: "two" },
      { type: "message_chunk", turn_id: "next", text: "old journal" },
    ]);
    const messages = store.blocks.filter((block) => block.kind === "message");
    expect(messages.map((block) => [block.text, block.nativeMessageId])).toEqual([["one continued", "m1"], ["two", "m2"], ["old journal", undefined]]);
  });
  it("retains exact native tool data without replacing core tool state", () => {
    const store = fold([
      { type: "tool_call", id: "tool", tool: "execute", title: "pwd", status: "in_progress" },
      { type: "tool_render_data", id: "tool", name: "Bash", input: { command: "pwd" } },
      { type: "tool_render_data", id: "tool", output: { stdout: "/tmp", stderr: "" } },
      { type: "tool_render_data", id: "absent", name: "Ignored" },
    ]);
    expect(store.blocks.find((block) => block.kind === "tool")).toMatchObject({ id: "tool", title: "pwd", nativeName: "Bash", nativeInput: { command: "pwd" }, nativeOutput: { stdout: "/tmp", stderr: "" } });
    expect(store.blocks.filter((block) => block.kind === "tool")).toHaveLength(1);
  });
  it("only marks the first prose block of one native reply as its opening", () => {
    const store = fold([
      { type: "message_identity", turn_id: "t", message_id: "m" },
      { type: "message_chunk", turn_id: "t", text: "first" },
      { type: "thought_chunk", turn_id: "t", text: "reason" },
      { type: "message_identity", turn_id: "t", message_id: "m" },
      { type: "message_chunk", turn_id: "t", text: "continued" },
    ]);
    expect(store.blocks.filter((block) => block.kind === "message").map((block) => block.nativeFirstOfReply)).toEqual([true, false]);
  });
});

describe("ChatStore block-boundary normalization", () => {
  it("strips driver separators that open a NEW block and drops whitespace-only chunks", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "before the thought" },
      { type: "thought_chunk", turn_id: "t1", text: "thinking" },
      // The drivers mark paragraph breaks at block boundaries; when a thought
      // (or tool card) split the same-kind stream, the break arrives at the
      // START of a fresh block and must not render/copy as leading blanks.
      { type: "message_chunk", turn_id: "t1", text: "\n\nafter the thought" },
      // A whitespace-only chunk must not mint a phantom empty bubble.
      { type: "thought_chunk", turn_id: "t1", text: "more thinking" },
      { type: "message_chunk", turn_id: "t1", text: "\n\n" },
    ]);
    const texts = store.blocks
      .filter((b) => b.kind === "message" || b.kind === "thought")
      .map((b) => ({ kind: b.kind, text: b.text }));
    expect(texts).toEqual([
      { kind: "message", text: "before the thought" },
      { kind: "thought", text: "thinking" },
      { kind: "message", text: "after the thought" },
      { kind: "thought", text: "more thinking" },
    ]);
  });

  it("keeps separators that CONTINUE a block verbatim", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "para one" },
      { type: "message_chunk", turn_id: "t1", text: "\n\npara two" },
    ]);
    const msg = store.blocks.find((b) => b.kind === "message");
    expect(msg?.text).toBe("para one\n\npara two");
  });
});

describe("a limit the agent reports as reached", () => {
  const REACHED = {
    type: "rate_limit",
    utilization: 100,
    label: "session limit",
    resets_at: "1795726433",
    limit_reached: true,
    windows: [
      { label: "session limit", utilization: 100, resets_at: "1795726433" },
      { label: "weekly limit", utilization: 41 },
    ],
  };
  const REFUSED_TURN: Record<string, unknown>[] = [
    { type: "user_message", text: "summarize the README", id: "u1" },
    { type: "turn_started", turn_id: "t1" },
    REACHED,
    { type: "turn_aborted", turn_id: "t1", reason: "the agent's own words" },
  ];

  it("is the chat's limit state until the agent says otherwise", () => {
    const store = fold(REFUSED_TURN);
    expect(store.rateLimit).toMatchObject({ limitReached: true, label: "session limit", resetsAt: "1795726433" });
    // The agent's words stay in the transcript as the turn's failure.
    expect(store.blocks.at(-1)).toMatchObject({ kind: "notice", tone: "error", text: "turn failed: the agent's own words" });
    // The next request that goes through reports the window as allowed.
    store.apply({ seq: 99, ts: 99, ev: { ...REACHED, utilization: 100, limit_reached: false } } as SeqEvent);
    expect(store.rateLimit?.limitReached).toBe(false);
  });

  it("survives the process ending and an ordinary restart of it", () => {
    // A view toggle or a relaunch on the same login: the account is the same.
    const store = fold([...REFUSED_TURN, { type: "exited" }, { type: "mode_switch", to: "chat" }, { type: "init" }]);
    expect(store.rateLimit?.limitReached).toBe(true);
    expect(store.blocks.at(-1)).toMatchObject({ kind: "notice", text: "continued in chat" });
  });

  it("is dropped when the chat starts again for a new sign-in", () => {
    const store = fold([
      ...REFUSED_TURN,
      { type: "exited" },
      { type: "mode_switch", to: "chat", sign_in: true },
      { type: "init" },
    ]);
    // Nothing of the old account's windows is shown as this login's.
    expect(store.rateLimit).toBeNull();
    expect(store.exited).toBeNull();
    expect(store.blocks.at(-1)).toMatchObject({ kind: "notice", tone: "info", text: "continued on the new sign-in" });
    // The new process reports its own account at its first request.
    store.apply({ seq: 50, ts: 50, ev: { type: "rate_limit", utilization: 7, label: "session limit" } } as SeqEvent);
    expect(store.rateLimit).toMatchObject({ limitReached: false, utilization: 7 });
  });

  it("returns when the new login is at its limit too", () => {
    const store = fold([...REFUSED_TURN, { type: "exited" }, { type: "mode_switch", to: "chat", sign_in: true }, { type: "init" }, ...REFUSED_TURN.map((ev) => (ev.id === "u1" ? { ...ev, id: "u2" } : ev))]);
    expect(store.rateLimit?.limitReached).toBe(true);
  });
});

describe("ChatStore transcript activity", () => {
  it("separates visible conversation changes from control telemetry", () => {
    const store = new ChatStore();
    store.apply({ seq: 1, ts: 1, ev: { type: "rate_limit", utilization: 12 } } as SeqEvent);
    store.apply({ seq: 2, ts: 2, ev: { type: "mode_changed", mode_id: "ask" } } as SeqEvent);
    expect(store.lastSeq).toBe(2);
    expect(store.transcriptVersion).toBe(0);

    store.apply({
      seq: 3,
      ts: 3,
      ev: { type: "message_chunk", turn_id: "t1", text: "visible" },
    } as SeqEvent);
    expect(store.transcriptVersion).toBe(1);

    const afterChunk = store.transcriptVersion;
    store.notice("local feedback", "info");
    expect(store.transcriptVersion).toBe(afterChunk + 1);
  });
});

describe("ChatStore context compaction", () => {
  it("keeps progress replay-safe and settles with the summarized token count", () => {
    const started = fold([
      { type: "turn_started", turn_id: "compact-1" },
      { type: "context_compaction", phase: "started" },
    ]);
    expect(started.running).toBe(true);
    expect(started.compacting).toBe(true);

    const events = [
      { type: "turn_started", turn_id: "compact-1" },
      { type: "context_compaction", phase: "started" },
      { type: "context_compaction", phase: "completed", pre_tokens: 168_000 },
      { type: "turn_completed", turn_id: "compact-1", usage: {} },
    ];
    const live = fold(events);
    const replay = fold(events);
    expect(live.compacting).toBe(false);
    expect(replay.blocks).toEqual(live.blocks);
    const notice = live.blocks.find(
      (b) => b.kind === "notice" && b.text.includes("tokens summarized"),
    );
    expect(notice).toMatchObject({ kind: "notice", tone: "info" });
    expect(notice?.kind === "notice" ? notice.text : "").toContain("168");
  });

  it("clears failed or terminally-incomplete progress without duplicating agent output", () => {
    const failed = fold([
      { type: "context_compaction", phase: "started" },
      { type: "context_compaction", phase: "failed" },
    ]);
    expect(failed.compacting).toBe(false);
    expect(failed.blocks).toEqual([]);

    const missingTerminalItem = fold([
      { type: "turn_started", turn_id: "compact-2" },
      { type: "context_compaction", phase: "started" },
      { type: "turn_aborted", turn_id: "compact-2", reason: "interrupted", interrupted: true },
    ]);
    expect(missingTerminalItem.compacting).toBe(false);
  });

  it("keeps a failed turn's reason on its notice, none for the bare fallback", () => {
    const notices = (reason: string) =>
      fold([
        { type: "turn_started", turn_id: "t1" },
        { type: "turn_aborted", turn_id: "t1", reason },
      ]).blocks.flatMap((b) => (b.kind === "notice" ? [{ text: b.text, tone: b.tone, reason: b.reason }] : []));
    expect(notices("API Error: 529 {}")).toEqual([
      { text: "turn failed: API Error: 529 {}", tone: "error", reason: "API Error: 529 {}" },
    ]);
    expect(notices("turn failed")).toEqual([{ text: "turn failed", tone: "error", reason: "" }]);
  });

  it("names the agent's own compaction and keeps a requested one plain", () => {
    const texts = (trigger: string | undefined) =>
      fold([
        { type: "context_compaction", phase: "started" },
        { type: "context_compaction", phase: "completed", pre_tokens: 27_506, trigger },
      ]).blocks.flatMap((b) => (b.kind === "notice" ? [b.text] : []));
    expect(texts("auto")).toEqual([`context auto-compacted · ${(27_506).toLocaleString()} tokens summarized`]);
    expect(texts("manual")).toEqual([`context compacted · ${(27_506).toLocaleString()} tokens summarized`]);
    expect(compactionNotice(undefined, "auto")).toBe("context auto-compacted");
    expect(compactionNotice(undefined, undefined)).toBe("context compacted");
  });

  it("keeps where the agent compacts, only while it says so", () => {
    const set = fold([
      { type: "context_usage", percentage: 3, total_tokens: 32_052, max_tokens: 1_000_000, auto_compact_at: 784_000 },
    ]);
    expect(set.contextCompactAt).toBe(784_000);
    const dropped = fold([
      { type: "context_usage", percentage: 3, total_tokens: 32_052, max_tokens: 1_000_000, auto_compact_at: 784_000 },
      { type: "context_usage", percentage: 4, total_tokens: 41_533, max_tokens: 1_000_000 },
    ]);
    expect(dropped.contextCompactAt).toBeNull();
    expect(fold([]).contextCompactAt).toBeNull();
  });

  it("marks checkpoints from before the latest compaction", () => {
    const store = fold([
      { type: "user_message", text: "one", id: "u1" },
      { type: "checkpoint", user_message_id: "u1", preceding_uuid: "a0" },
      { type: "context_compaction", phase: "started" },
      { type: "context_compaction", phase: "completed", pre_tokens: 45_244, trigger: "auto" },
      { type: "user_message", text: "two", id: "u2" },
      { type: "checkpoint", user_message_id: "u2", preceding_uuid: "a1" },
    ]);
    expect(store.lastCompactionSeq).toBe(4);
    const seqs = store.blocks.flatMap((b) => (b.kind === "user" && b.checkpoint ? [b.checkpoint.seq] : []));
    expect(seqs).toEqual([2, 6]);
    expect(fold([{ type: "context_compaction", phase: "failed" }]).lastCompactionSeq).toBe(0);
  });

  it("folds the auto-compact read-back latest-wins", () => {
    const store = fold([
      { type: "auto_compact", enabled: true },
      { type: "auto_compact", enabled: false, picked: false },
    ]);
    expect(store.autoCompact).toBe(false);
    expect(store.autoCompactDisabledBy).toBeNull();
    expect(fold([]).autoCompact).toBeNull();
  });

  it("keeps the environment variable that holds auto-compact off", () => {
    const held = fold([{ type: "auto_compact", enabled: false, disabled_by: "DISABLE_AUTO_COMPACT" }]);
    expect(held.autoCompact).toBe(false);
    expect(held.autoCompactDisabledBy).toBe("DISABLE_AUTO_COMPACT");
    const freed = fold([
      { type: "auto_compact", enabled: false, disabled_by: "DISABLE_COMPACT" },
      { type: "auto_compact", enabled: true },
    ]);
    expect(freed.autoCompactDisabledBy).toBeNull();
  });
});

describe("ChatStore pending-send ordering", () => {
  it("tracks exact portable boundaries and completed-turn native fork points", () => {
    const partial = fold([
      { type: "user_message", text: "question", id: "u1", queued: false },
      { type: "checkpoint", user_message_id: "u1", preceding_uuid: null },
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "ans" },
      { type: "message_chunk", turn_id: "t1", text: "wer" },
    ]);
    expect(partial.blocks[0]).toMatchObject({
      kind: "user",
      forkSeq: 2,
      checkpoint: { id: "u1" },
    });
    expect(partial.blocks[1]).toMatchObject({
      kind: "message",
      text: "answer",
      sentAtMs: 3,
      forkSeq: 5,
      nativeTurnComplete: false,
    });

    partial.apply({
      seq: 6,
      ts: 6,
      ev: { type: "turn_completed", turn_id: "t1", usage: {} },
    } as SeqEvent);
    expect(partial.blocks[1]).toMatchObject({
      forkSeq: 6,
      nativeTurnComplete: true,
      turnId: "t1",
    });

    partial.apply({
      seq: 7,
      ts: 7,
      ev: { type: "forked", source_agent: "codex", source_seq: 6, native: false },
    } as SeqEvent);
    expect(partial.blocks[0]).toMatchObject({ checkpoint: null });
    expect(partial.blocks[1]).toMatchObject({ nativeTurnComplete: false });
  });

  it("clears source-process telemetry at a portable fork marker", () => {
    const store = fold([
      {
        type: "init",
        model: "claude-source",
        current_mode: "source-mode",
        modes: [{ id: "source-mode", label: "Source" }],
        slash_commands: [{ name: "source-command" }],
        models: [{ id: "source-model", label: "Source model", efforts: ["high"] }],
      },
      { type: "effort_state", effort: "high", ultracode: true },
      { type: "context_usage", percentage: 72, total_tokens: 720, max_tokens: 1_000 },
      {
        type: "rate_limit",
        utilization: 81,
        label: "source weekly",
        resets_at: "tomorrow",
        limit_reached: false,
      },
      {
        type: "rewind_result",
        user_message_id: "u1",
        can_rewind: true,
        files_changed: ["source.txt"],
        applied: false,
      },
      { type: "mcp_servers", servers: [{ name: "source", status: "connected", tools: 3 }] },
      { type: "prompt_suggestion", text: "source suggestion" },
      {
        type: "plan",
        entries: [{ content: "source plan", status: "in_progress", id: "1" }],
      },
      { type: "error", message: "source process failed", fatal: true },
      { type: "forked", source_agent: "claude", source_seq: 9, native: false },
    ]);

    expect(store.model).toBeNull();
    expect(store.modes).toEqual([]);
    expect(store.currentMode).toBeNull();
    expect(store.slashCommands).toEqual([]);
    expect(store.models).toEqual([]);
    expect(store.effort).toBeNull();
    expect(store.ultracode).toBe(false);
    expect(store.contextPct).toBeNull();
    expect(store.contextTokens).toBeNull();
    expect(store.rateLimit).toBeNull();
    expect(store.rewind).toBeNull();
    expect(store.mcpServers).toBeNull();
    expect(store.promptSuggestion).toBeNull();
    expect(store.fatalError).toBeNull();
    expect(store.plan).toEqual([]);
    expect(store.exited).toBeNull();
    expect(store.degraded).toBe(false);
  });

  it("keeps a queued send out of the transcript until it is sent", () => {
    // Fold only up to just before the turn ends (the mid-stream window).
    const store = fold(QUEUED_MID_TURN.slice(0, 5));
    // The agent's message is a SINGLE unbroken block — not split by the queued
    // send (the old bug rendered [msg][user][msg]).
    const msgs = store.blocks.filter((b) => b.kind === "message");
    expect(msgs).toHaveLength(1);
    expect(msgs[0]).toMatchObject({ kind: "message", text: "hello" });
    // No user block is in the transcript yet — the queued send is in its own
    // stack, carrying the checkpoint anchor it was stamped with.
    expect(store.blocks.some((b) => b.kind === "user")).toBe(false);
    expect(store.pendingSends).toHaveLength(1);
    expect(store.pendingSends[0]).toMatchObject({
      id: "q1",
      text: "meanwhile do X",
      state: "queued",
      // No `after_turn` on the echo: read at the agent's next step.
      afterTurn: false,
      checkpoint: { id: "q1", preceding: "p0" },
    });
  });

  it("a next-step send joins the turn where the agent read it; an after-turn one waits", () => {
    const events: Record<string, unknown>[] = [
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "step one" },
      { type: "user_message", text: "also check the tests", id: "q1", queued: true },
      { type: "user_message", text: "then summarize", id: "q2", queued: true, after_turn: true },
      // The agent reads q1 at its next step — mid-turn, by design.
      { type: "user_message_update", id: "q1", state: "sent" },
      { type: "message_chunk", turn_id: "t1", text: "step two" },
      { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 2 } },
      { type: "user_message_update", id: "q2", state: "sent" },
    ];
    const midTurn = fold(events.slice(0, 6));
    expect(midTurn.pendingSends).toHaveLength(1);
    expect(midTurn.pendingSends[0]).toMatchObject({ id: "q2", state: "queued", afterTurn: true });
    expect(midTurn.blocks.map((b) => b.kind)).toEqual(["message", "user", "message"]);
    expect(midTurn.blocks[1]).toMatchObject({ kind: "user", id: "q1", text: "also check the tests" });

    const done = fold(events);
    expect(done.pendingSends).toHaveLength(0);
    // q1 sits at the step boundary it was read at; q2 after the whole turn.
    expect(done.blocks.map((b) => b.kind)).toEqual(["message", "user", "message", "turn_end", "user"]);
    expect(done.blocks[4]).toMatchObject({ kind: "user", id: "q2" });
    // Pure reducer: a replay of the same journal agrees exactly.
    const replay = fold(events);
    expect(replay.blocks).toEqual(done.blocks);
    expect(fold(events.slice(0, 6)).pendingSends).toEqual(midTurn.pendingSends);
  });

  it("appends a delivered send AFTER the full agent message, never splicing it", () => {
    const store = fold(QUEUED_MID_TURN);
    // Pending stack is now empty; the send moved into history.
    expect(store.pendingSends).toHaveLength(0);
    const kinds = store.blocks.map((b) => b.kind);
    // The single message, then the turn end, then the delivered user message —
    // the user bubble sits AFTER the whole agent response, not inside it.
    expect(kinds).toEqual(["message", "turn_end", "user"]);
    const msgIdx = kinds.indexOf("message");
    const userIdx = kinds.indexOf("user");
    expect(userIdx).toBeGreaterThan(msgIdx);
    // The message is whole and the checkpoint rode along into the block.
    expect(store.blocks[msgIdx]).toMatchObject({ text: "hello" });
    expect(store.blocks[userIdx]).toMatchObject({
      kind: "user",
      text: "meanwhile do X",
      id: "q1",
      checkpoint: { id: "q1", preceding: "p0" },
    });
  });

  it("replay rebuilds the identical transcript order", () => {
    // Two stores fed the SAME journaled events must agree — the pending→blocks
    // transition is pure reducer, so a reconnect/replay is byte-for-byte equal.
    const live = fold(QUEUED_MID_TURN);
    const replay = fold(QUEUED_MID_TURN);
    expect(replay.blocks).toEqual(live.blocks);
    expect(replay.pendingSends).toEqual(live.pendingSends);
    expect(replay.blocks.map((b) => b.kind)).toEqual(["message", "turn_end", "user"]);
  });

  it("a cancelled send vanishes from both the stack and the transcript", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "working" },
      { type: "user_message", text: "oops nvm", id: "q1", queued: true },
      { type: "checkpoint", user_message_id: "q1", preceding_uuid: "p0" },
      { type: "user_message_update", id: "q1", state: "cancelled" },
    ]);
    expect(store.pendingSends).toHaveLength(0);
    expect(store.blocks.some((b) => b.kind === "user")).toBe(false);
    // The agent's message is untouched (never split).
    expect(store.blocks.filter((b) => b.kind === "message")).toHaveLength(1);
  });

  it("an edit returns a withdrawn message's words to the view that asked, once", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: "first", id: "q1", queued: true },
      { type: "user_message", text: "second", id: "q2", queued: true, attachment_paths: ["/tmp/a.png"] },
      { type: "user_message", text: "third", id: "q3", queued: true },
    ]);
    const view = {};
    const other = {};
    store.requestEdit(["q1", "q2", "q3"], view);
    let seq = 100;
    const apply = (ev: Record<string, unknown>) => store.apply({ seq: seq++, ts: 0, ev } as SeqEvent);
    apply({ type: "user_message_update", id: "q1", state: "cancelled" });
    // Read before the withdrawal landed: sent, and never handed back.
    apply({ type: "user_message_update", id: "q2", state: "sent" });
    apply({ type: "user_message_update", id: "q3", state: "cancelled" });
    expect(store.takeEdited(other)).toEqual([]);
    const back = store.takeEdited(view);
    expect(back.map((b) => [b.id, b.text])).toEqual([
      ["q1", "first"],
      ["q3", "third"],
    ]);
    expect(store.takeEdited(view)).toEqual([]);
    expect(store.pendingSends).toHaveLength(0);
    expect(store.blocks.filter((b) => b.kind === "user")).toHaveLength(1);
  });

  it("a view that closes before the withdrawal lands hands its edit to the next view", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: "keep me", id: "q1", queued: true },
    ]);
    const closing = {};
    const next = {};
    store.requestEdit(["q1"], closing);
    store.releaseEdits(closing);
    store.apply({ seq: 50, ts: 0, ev: { type: "user_message_update", id: "q1", state: "cancelled" } } as SeqEvent);
    expect(store.takeEdited(next).map((b) => b.text)).toEqual(["keep me"]);
    expect(store.edited).toEqual([]);
  });

  it("a cancel nobody asked to edit returns nothing", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: "oops", id: "q1", queued: true },
      { type: "user_message_update", id: "q1", state: "cancelled" },
    ]);
    expect(store.edited).toEqual([]);
  });

  it("a dropped send stays in the stack as not-delivered, never in the transcript", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: "run this too", id: "q1", queued: true },
      { type: "turn_aborted", turn_id: "t1", reason: "interrupted", interrupted: true },
      { type: "user_message_update", id: "q1", state: "dropped" },
    ]);
    expect(store.blocks.some((b) => b.kind === "user")).toBe(false);
    expect(store.pendingSends).toHaveLength(1);
    expect(store.pendingSends[0]).toMatchObject({ id: "q1", state: "dropped" });
  });

  it("a stop delivers the queue after the abort: aborted turn, then the sent bubble", () => {
    // The driver's stop semantics: TurnAborted first, then the held send
    // flushes `sent` — the bubble lands AFTER the aborted turn, and later
    // response chunks open a fresh block (the abort is never spliced).
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "half an ans" },
      { type: "user_message", text: "queued during t1", id: "q1", queued: true },
      { type: "turn_aborted", turn_id: "t1", reason: "interrupted", interrupted: true },
      { type: "user_message_update", id: "q1", state: "sent" },
      { type: "turn_started", turn_id: "t2" },
      { type: "message_chunk", turn_id: "t2", text: "answering the queued one" },
    ]);
    expect(store.pendingSends).toHaveLength(0);
    // The abort renders its "stopped" notice, THEN the delivered bubble, then
    // its fresh answer — the queued send survives the stop, in order.
    expect(store.blocks.map((b) => b.kind)).toEqual(["message", "notice", "user", "message"]);
    expect(store.blocks[2]).toMatchObject({ kind: "user", id: "q1" });
  });

  it("image attachments keep their saved copies from the queue into the transcript", () => {
    const shot = "/home/u/.chimaera/uploads/s-1/image-ab12cd34.png";
    const store = fold([
      // A turn-opening send whose second image failed to save: one path, two images.
      { type: "user_message", text: "look", attachments: 2, attachment_paths: [shot], id: "u1" },
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: "", attachments: 1, attachment_paths: [shot], id: "q1", queued: true },
    ]);
    expect(store.blocks[0]).toMatchObject({ kind: "user", attachments: 2, attachmentPaths: [shot] });
    expect(store.pendingSends[0]).toMatchObject({ id: "q1", attachmentPaths: [shot] });
    store.apply({ seq: 4, ts: 4, ev: { type: "user_message_update", id: "q1", state: "sent" } } as SeqEvent);
    expect(store.blocks.at(-1)).toMatchObject({ kind: "user", id: "q1", attachmentPaths: [shot] });
    // An old journal (count only) carries no paths.
    const old = fold([{ type: "user_message", text: "old", attachments: 1 }]);
    expect(old.blocks[0]).toMatchObject({ attachments: 1, attachmentPaths: [] });
  });

  it("the ✕ tombstone dismisses a dropped bubble and no-ops for a delivered one", () => {
    // Dismiss: dropped → cancelled removes it from the stack (replay-stable).
    const dismissed = fold([
      { type: "user_message", text: "never made it", id: "q1", queued: true },
      { type: "user_message_update", id: "q1", state: "dropped" },
      { type: "user_message_update", id: "q1", state: "cancelled" },
    ]);
    expect(dismissed.pendingSends).toHaveLength(0);
    expect(dismissed.blocks.some((b) => b.kind === "user")).toBe(false);
    // No-op: sent → cancelled leaves the delivered message untouched (a late
    // ✕ click racing the flush can't un-say it).
    const delivered = fold([
      { type: "user_message", text: "made it", id: "q2", queued: true },
      { type: "user_message_update", id: "q2", state: "sent" },
      { type: "user_message_update", id: "q2", state: "cancelled" },
    ]);
    expect(delivered.pendingSends).toHaveLength(0);
    expect(delivered.blocks.filter((b) => b.kind === "user")).toHaveLength(1);
    expect(delivered.blocks[0]).toMatchObject({ kind: "user", id: "q2", text: "made it" });
  });

  it("a re-emitted call renames its row in place (an ACP update naming the MCP tool)", () => {
    // Cursor opens every MCP call as "MCP: tool" and names it on the update;
    // the driver re-emits the call, still in progress, then finishes it.
    const store = fold([
      { type: "tool_call", id: "m1", kind: "other", title: "MCP: tool", status: "pending" },
      { type: "tool_call", id: "m1", kind: "fetch", title: "chimaera: notify", status: "in_progress" },
      { type: "tool_call_update", id: "m1", status: "completed" },
      // A late re-emit never walks the finished row back.
      { type: "tool_call", id: "m1", kind: "fetch", title: "chimaera: notify", status: "in_progress" },
    ]);
    const tools = store.blocks.filter((b) => b.kind === "tool");
    expect(tools).toHaveLength(1);
    expect(tools[0]).toMatchObject({ tool: "fetch", title: "chimaera: notify", status: "completed" });

    // A live row re-emitted as another kind leaves the live-agents set.
    const agent = fold([
      { type: "tool_call", id: "a1", kind: "agent", title: "Task: probe", status: "in_progress" },
      { type: "tool_call", id: "a1", kind: "other", title: "probe", status: "in_progress" },
    ]);
    expect(agent.activeAgents).toHaveLength(0);
  });

  it("a codex-style allow (option 'accept') marks the tool allowed, never denied", () => {
    // The bug: codex allow ids are `accept*`, not `allow_*`, so the old
    // id-prefix check marked every ALLOWED codex command denied → "1 command
    // failed". The mapping now reads the resolved option's KIND.
    const store = fold([
      { type: "tool_call", id: "c1", kind: "execute", title: "sed -i …", status: "in_progress" },
      {
        type: "permission_request",
        request_id: "r1",
        tool_call_id: "c1",
        title: "Run command",
        options: [
          { id: "accept", label: "Allow", kind: "allow_once" },
          { id: "decline", label: "Deny", kind: "reject_once" },
        ],
      },
      { type: "permission_resolved", request_id: "r1", option_id: "accept" },
      { type: "tool_call_update", id: "c1", status: "completed" },
    ]);
    const tool = store.blocks.find((b) => b.kind === "tool");
    expect(tool).toMatchObject({ kind: "tool", allowed: true, denied: false, status: "completed" });
  });

  it("a deny (option 'decline') marks the tool denied, not allowed", () => {
    const store = fold([
      { type: "tool_call", id: "c1", kind: "execute", title: "rm -rf …", status: "in_progress" },
      {
        type: "permission_request",
        request_id: "r1",
        tool_call_id: "c1",
        title: "Run command",
        options: [
          { id: "accept", label: "Allow", kind: "allow_once" },
          { id: "decline", label: "Deny", kind: "reject_once" },
        ],
      },
      { type: "permission_resolved", request_id: "r1", option_id: "decline" },
    ]);
    const tool = store.blocks.find((b) => b.kind === "tool");
    expect(tool).toMatchObject({ kind: "tool", denied: true, allowed: false });
  });

  it("keeps a decision on the call's own row, with no line of its own", () => {
    const store = fold([
      { type: "tool_call", id: "c1", kind: "execute", title: "python3", status: "in_progress" },
      {
        type: "permission_request",
        request_id: "r1",
        tool_call_id: "c1",
        title: "python3",
        options: [
          { id: "always", label: "Allow Always (risky)", kind: "allow_always" },
          { id: "once", label: "Allow", kind: "allow_once" },
        ],
      },
      { type: "permission_resolved", request_id: "r1", option_id: "always" },
      { type: "tool_call", id: "c2", kind: "edit", title: "Edit a.py", status: "pending" },
      {
        type: "permission_request",
        request_id: "r2",
        tool_call_id: "c2",
        title: "Edit a.py",
        options: [{ id: "once", label: "Allow", kind: "allow_once" }],
      },
      { type: "permission_resolved", request_id: "r2", option_id: "cancelled" },
    ]);
    expect(store.blocks.some((b) => b.kind === "notice")).toBe(false);
    const [first, second] = store.blocks.filter((b) => b.kind === "tool");
    expect(first).toMatchObject({ allowed: true, decision: "always", decisionLabel: "Allow Always (risky)" });
    // Unanswered is not refused: no denial, so no failed badge on the run.
    expect(second).toMatchObject({ denied: false, decision: "lapsed" });
  });

  it("keeps a plan approval's own line even when its call drew a row", () => {
    const store = fold([
      { type: "tool_call", id: "plan", kind: "other", title: "ExitPlanMode", status: "pending" },
      {
        type: "permission_request",
        request_id: "r1",
        tool_call_id: "plan",
        title: "ExitPlanMode",
        plan: "## Plan",
        options: [{ id: "keep", label: "No, keep planning", kind: "reject_once" }],
      },
      { type: "permission_resolved", request_id: "r1", option_id: "keep" },
    ]);
    expect(store.blocks.find((b) => b.kind === "notice")).toMatchObject({
      text: "ExitPlanMode — No, keep planning",
    });
  });

  it("records a decision with no row as one line, however long the agent's title", () => {
    const store = fold([
      {
        type: "permission_request",
        request_id: "r1",
        title: "Execute `python3 -c '\nimport json\n… [982 bytes omitted] …\n",
        options: [{ id: "allow-once", label: "Yes, proceed", kind: "allow_once" }],
      },
      { type: "permission_resolved", request_id: "r1", option_id: "allow-once" },
    ]);
    expect(store.blocks.find((b) => b.kind === "notice")).toMatchObject({
      text: "Execute `python3 -c ' … — Yes, proceed",
    });
  });

  it("upserts repeated permission/question identities without duplicate keyed cards", () => {
    const store = fold([
      {
        type: "permission_request",
        request_id: "perm-1",
        title: "old title",
        options: [{ id: "allow", label: "Allow", kind: "allow_once" }],
      },
      {
        type: "permission_request",
        request_id: "perm-1",
        title: "current title",
        options: [
          { id: "allow", label: "Allow", kind: "allow_once" },
          { id: "allow", label: "Duplicate", kind: "allow_once" },
          { id: "deny", label: "Deny", kind: "reject_once" },
        ],
      },
      {
        type: "question_request",
        request_id: "ask-1",
        questions: [{ id: "scope", question: "Old?", options: [] }],
      },
      {
        type: "question_request",
        request_id: "ask-1",
        questions: [
          { id: "scope", question: "Current?", options: [] },
          { id: "scope", question: "Duplicate?", options: [] },
        ],
      },
    ]);

    expect(store.pending).toHaveLength(1);
    expect(store.pending[0]).toMatchObject({ requestId: "perm-1", title: "current title" });
    expect(store.pending[0].options.map((option) => option.id)).toEqual(["allow", "deny"]);
    expect(store.questions).toHaveLength(1);
    expect(store.questions[0].questions).toHaveLength(1);
    expect(store.questions[0].questions[0]).toMatchObject({ id: "scope", question: "Current?" });
    expect(store.blocks.filter((block) => block.kind === "question")).toHaveLength(1);
  });

  it("reconciles a tool whose completion update never arrived at turn end", () => {
    // The stuck-"running" bug: a big image Read's result frame blows the
    // transport's per-line cap and is dropped below the event layer, so the
    // tool_call_update never lands. When the turn completes, the row must not
    // keep spinning "in_progress" (its ToolGroup would never collapse).
    const events = [
      { type: "user_message", text: "review the figures", id: "u1", queued: false },
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "r1", kind: "read", title: "Read: fig.png", status: "in_progress" },
      // No tool_call_update for r1 — its result frame was dropped.
      { type: "message_chunk", turn_id: "t1", text: "looks good" },
      { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 2 } },
    ];
    const store = fold(events);
    const tool = store.blocks.find((b) => b.kind === "tool");
    expect(tool).toMatchObject({
      kind: "tool",
      id: "r1",
      status: "completed",
      streaming: false,
    });
    // Replay agrees — the reconciliation is a pure reducer over the journal.
    expect(fold(events).blocks).toEqual(store.blocks);
  });

  it("keeps a cross-turn Codex agent live after the parent turn", () => {
    const events = [
      { type: "turn_started", turn_id: "parent" },
      {
        type: "tool_call",
        id: "agent:sub-1",
        kind: "agent",
        title: "Agent: analyst",
        status: "in_progress",
        cross_turn: true,
      },
      { type: "turn_completed", turn_id: "parent", usage: {} },
      {
        type: "tool_call_update",
        id: "agent:sub-1",
        status: "in_progress",
        content: { kind: "output", text: "running tests" },
      },
    ];
    const store = fold(events);
    const live = store.blocks.find((b) => b.kind === "tool" && b.id === "agent:sub-1");
    expect(live).toMatchObject({ status: "in_progress", crossTurn: true });
    expect(live).toMatchObject({ content: { kind: "output", text: "running tests" } });

    store.apply({
      seq: events.length + 1,
      ts: events.length,
      ev: { type: "tool_call_update", id: "agent:sub-1", status: "completed" },
    } as SeqEvent);
    expect(live).toMatchObject({ status: "completed" });
  });

  it("closes a cross-turn Codex agent when a new driver process starts", () => {
    const store = fold([
      { type: "init", native_session_id: "old-process" },
      { type: "turn_started", turn_id: "parent" },
      {
        type: "tool_call",
        id: "agent:sub-1",
        kind: "agent",
        title: "Agent: analyst",
        status: "in_progress",
        cross_turn: true,
      },
      { type: "turn_completed", turn_id: "parent", usage: {} },
      // Every spawn emits this reset before Init, but it only owns the
      // background-task lane. The fresh Init owns stale tool-row cleanup.
      { type: "background_tasks", tasks: [] },
      { type: "init", native_session_id: "new-process" },
    ]);

    const stale = store.blocks.find((b) => b.kind === "tool" && b.id === "agent:sub-1");
    expect(stale).toMatchObject({ status: "completed", crossTurn: true });
  });

  it("reconciles a dangling tool when the driver dies with a fatal error", () => {
    // A fatal error is a terminal path like turn end: a kept-visible
    // ProtocolError session emits no `exited`, so a tool left in_progress must
    // not keep spinning.
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "r1", kind: "read", title: "Read: fig.png", status: "in_progress" },
      { type: "error", message: "driver protocol error", fatal: true },
    ]);
    const tool = store.blocks.find((b) => b.kind === "tool");
    expect(tool).toMatchObject({ kind: "tool", id: "r1", status: "completed" });
    expect(store.running).toBe(false);
  });

  it("a fresh driver init clears a fatal error banner", () => {
    // The daemon keeps a ProtocolError session registered with its fatal
    // error; a relaunched driver (`init`) makes the pane live and typable
    // again, so the red banner must not outlive the recovery.
    const recovered = fold([
      { type: "error", message: "driver protocol error", fatal: true },
      { type: "init", native_session_id: "relaunched" },
    ]);
    expect(recovered.fatalError).toBeNull();
    // Order keeps a still-dead driver honest: its fatal error follows its init.
    const dead = fold([
      { type: "init", native_session_id: "doomed" },
      { type: "error", message: "driver protocol error", fatal: true },
    ]);
    expect(dead.fatalError).toBe("driver protocol error");
  });

  it("a journal reset drops a socket-level fatal error with the transcript", () => {
    const store = fold([{ type: "turn_started", turn_id: "t1" }]);
    store.onFatalError("handshake failed");
    expect(store.fatalError).toBe("handshake failed");
    // head below our lastSeq: the journal was recreated server-side.
    store.onReady(
      {
        id: "s1",
        agent: "claude",
        alive: true,
        exit_status: null,
        native_session_id: null,
        model: null,
        current_mode: null,
        pending_permission: false,
      },
      0,
      0,
    );
    expect(store.fatalError).toBeNull();
  });

  it("a successful re-handshake clears a socket-level fatal but not a journal one", () => {
    const session = {
      id: "s1",
      agent: "claude",
      alive: true,
      exit_status: null,
      native_session_id: null,
      model: null,
      current_mode: null,
      pending_permission: false,
    };
    // chatPool recreates a fatal socket against the surviving store with
    // lastSeq intact: head ≥ lastSeq, so neither a reset nor a replayed init
    // runs — the `ready` itself is what disproves the handshake failure.
    const socketFatal = fold([{ type: "turn_started", turn_id: "t1" }]);
    socketFatal.onFatalError("handshake failed");
    socketFatal.onReady(session, 1, 1);
    expect(socketFatal.fatalError).toBeNull();
    // A journal fatal is the driver's death, not the socket's.
    const journalFatal = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "error", message: "driver protocol error", fatal: true },
    ]);
    journalFatal.onReady(session, 2, 2);
    expect(journalFatal.fatalError).toBe("driver protocol error");
  });

  it("moves the live epoch once a connection's replay reaches the head", () => {
    const session = {
      id: "s1",
      agent: "claude",
      alive: true,
      exit_status: null,
      native_session_id: null,
      model: null,
      current_mode: null,
      pending_permission: false,
    };
    const store = fold([{ type: "turn_started", turn_id: "t1" }]);
    const before = store.liveEpoch;
    // Caught up on arrival: the epoch moves at once.
    store.onReady(session, 1, 1);
    expect(store.liveEpoch).toBe(before + 1);
    // A reconnect with a gap: only once the gap has replayed.
    store.onDisconnected();
    store.onReady(session, 1, 3);
    expect(store.liveEpoch).toBe(before + 1);
    store.apply({ seq: 2, ts: 2, ev: { type: "turn_ended", turn_id: "t1" } } as SeqEvent);
    expect(store.liveEpoch).toBe(before + 1);
    store.apply({ seq: 3, ts: 3, ev: { type: "turn_started", turn_id: "t2" } } as SeqEvent);
    expect(store.liveEpoch).toBe(before + 2);
    // Live frames past the head never move it.
    store.apply({ seq: 4, ts: 4, ev: { type: "turn_ended", turn_id: "t2" } } as SeqEvent, true);
    expect(store.liveEpoch).toBe(before + 2);
  });

  it("is not caught up while a fork's copied history replays", () => {
    // The copied prefix carries the source agent's controls and init; a
    // setting pushed on their word mid-replay reached an Antigravity fork
    // as "This agent does not support that chat control".
    const session = {
      id: "s1",
      agent: "antigravity",
      alive: true,
      exit_status: null,
      native_session_id: null,
      model: null,
      current_mode: null,
      pending_permission: false,
    };
    const store = new ChatStore();
    expect(store.caughtUp).toBe(false);
    store.onReady(session, 0, 3);
    store.apply({ seq: 1, ts: 1, ev: { type: "init", model: "claude-x" } } as SeqEvent);
    store.apply({
      seq: 2,
      ts: 2,
      ev: { type: "capabilities", capabilities: { commands: ["send", "set_thinking"] } },
    } as SeqEvent);
    expect(store.capabilities?.commands).toContain("set_thinking");
    expect(store.caughtUp).toBe(false);
    store.apply({
      seq: 3,
      ts: 3,
      ev: { type: "forked", source_agent: "claude", source_seq: 2, native: false },
    } as SeqEvent);
    expect(store.caughtUp).toBe(true);
    expect(store.capabilities).toBeNull();
    store.onDisconnected();
    expect(store.caughtUp).toBe(false);
  });

  it("re-arms the thinking push on a fresh driver init", () => {
    // The pooled thinking preference must be re-pushed to each new driver
    // process (a fresh CLI defaults thinking off) — `init` resets the flag.
    const store = fold([{ type: "turn_started", turn_id: "t1" }]);
    store.markThinkingPushed();
    expect(store.thinkingPushed).toBe(true);
    store.markThinkingPending();
    expect(store.thinkingPushed).toBe(false);
    store.markThinkingPushed();
    store.apply({ seq: 99, ts: 99, ev: { type: "init", model: "claude-x" } } as SeqEvent);
    expect(store.thinkingPushed).toBe(false);
  });

  it("treats init as a complete catalog snapshot", () => {
    const store = fold([
      {
        type: "init",
        model: "old-model",
        current_mode: "old-mode",
        modes: [{ id: "old-mode", label: "Old" }],
        slash_commands: [{ name: "old-command" }],
        models: [{ id: "old-model", label: "Old model" }],
      },
      // Empty vectors/options are omitted by serde. They still mean the new
      // driver has no catalog/state, not "keep the previous process's".
      { type: "init", native_session_id: "new-driver" },
    ]);
    expect(store.model).toBeNull();
    expect(store.currentMode).toBeNull();
    expect(store.modes).toEqual([]);
    expect(store.slashCommands).toEqual([]);
    expect(store.models).toEqual([]);
  });

  it("keeps client-side notices under the transcript cap", () => {
    const store = new ChatStore();
    for (let i = 0; i < 2_100; i++) store.notice(`offline ${i}`, "error");
    // Crossed the hysteresis threshold once (at 2065 → trimmed back to the
    // cap), then grew the remaining 35 into the slack.
    expect(store.blocks).toHaveLength(2_035);
    expect(store.blocks[0]).toMatchObject({ kind: "notice", text: "earlier history trimmed" });
    expect(store.virtualTotal).toBe(2_100);
  });

  it("leaves an already-completed tool from a prior turn untouched on a later turn end", () => {
    // The scan stops at the previous turn_end, so reconciliation only closes
    // the CURRENT turn's dangling rows — it never rewrites settled history.
    const store = fold([
      { type: "tool_call", id: "a1", kind: "execute", title: "ls", status: "in_progress" },
      { type: "tool_call_update", id: "a1", status: "failed" },
      { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 1 } },
      { type: "turn_started", turn_id: "t2" },
      { type: "tool_call", id: "b1", kind: "read", title: "Read: x.png", status: "in_progress" },
      { type: "turn_completed", turn_id: "t2", usage: { output_tokens: 1 } },
    ]);
    const a1 = store.blocks.find((b) => b.kind === "tool" && b.id === "a1");
    const b1 = store.blocks.find((b) => b.kind === "tool" && b.id === "b1");
    expect(a1).toMatchObject({ status: "failed" }); // prior turn's outcome preserved
    expect(b1).toMatchObject({ status: "completed" }); // this turn's dangling row closed
  });

  it("a fresh (turn-opening) send goes straight into the transcript", () => {
    const store = fold([
      { type: "user_message", text: "hi", id: "u1", queued: false },
      { type: "checkpoint", user_message_id: "u1", preceding_uuid: null },
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "hello" },
    ]);
    expect(store.pendingSends).toHaveLength(0);
    expect(store.blocks.map((b) => b.kind)).toEqual(["user", "message"]);
    expect(store.blocks[0]).toMatchObject({
      kind: "user",
      text: "hi",
      id: "u1",
      checkpoint: { id: "u1", preceding: null },
    });
  });

  it("a late in_progress update never walks a finished tool back to running", () => {
    // The driver's per-turn map wipe makes this unreachable today; the guard
    // keeps it that way once cross-turn background tasks start streaming.
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "a1", kind: "agent", title: "Task: probe", status: "in_progress" },
      { type: "tool_call_update", id: "a1", status: "completed" },
      {
        type: "tool_call_update",
        id: "a1",
        status: "in_progress",
        content: { kind: "output", text: "straggler line" },
      },
    ]);
    const a1 = store.blocks.find((b) => b.kind === "tool" && b.id === "a1");
    // Status holds; the straggler's content still lands.
    expect(a1).toMatchObject({ status: "completed" });
    expect(a1).toMatchObject({ content: { kind: "output", text: "straggler line" } });
  });

  it("a late output delta enriches a finished tool without reviving its cursor", () => {
    const store = fold([
      { type: "tool_call", id: "a1", kind: "execute", title: "build", status: "in_progress" },
      { type: "tool_output_delta", id: "a1", text: "first\n" },
      { type: "tool_call_update", id: "a1", status: "completed" },
      { type: "tool_output_delta", id: "a1", text: "late\n" },
    ]);
    const tool = store.blocks.find((b) => b.kind === "tool" && b.id === "a1");
    expect(tool).toMatchObject({
      status: "completed",
      streaming: false,
      content: { kind: "output", text: "first\nlate\n" },
    });
  });

  it("a journal reset clears the plan and turn state with the transcript", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "plan", entries: [{ content: "step 1", status: "in_progress" }] },
    ]);
    expect(store.plan).toHaveLength(1);
    expect(store.running).toBe(true);
    // The journal was pruned/recreated server-side: head below our lastSeq.
    store.onReady(
      {
        id: "s1",
        agent: "claude",
        alive: true,
        exit_status: null,
        native_session_id: null,
        model: null,
        current_mode: null,
        pending_permission: false,
      },
      0,
      0,
    );
    expect(store.blocks).toHaveLength(0);
    expect(store.plan).toHaveLength(0);
    expect(store.running).toBe(false);
    expect(store.activity).toBeNull();
  });

  it("holds initial rendering until replay reaches the advertised journal head", () => {
    const store = new ChatStore();
    const session = {
      id: "s1",
      agent: "claude",
      alive: true,
      exit_status: null,
      native_session_id: null,
      model: null,
      current_mode: null,
      pending_permission: false,
    };
    store.onReady(session, 0, 3);
    expect(store.hydrating).toBe(true);

    store.apply({ seq: 1, ts: 1, ev: { type: "user_message", text: "oldest" } } as SeqEvent);
    store.apply({ seq: 2, ts: 2, ev: { type: "message_chunk", turn_id: "t1", text: "middle" } } as SeqEvent);
    expect(store.hydrating).toBe(true);

    // A reconnect partway through keeps the partial transcript gated.
    store.onReady(session, 2, 3);
    expect(store.hydrating).toBe(true);
    store.apply({ seq: 3, ts: 3, ev: { type: "turn_completed", turn_id: "t1", usage: {} } } as SeqEvent);
    expect(store.hydrating).toBe(false);
  });

  it("preserves Codex question auto-resolution deadlines across replay", () => {
    const events = [
      {
        type: "question_request",
        request_id: "codex-91",
        expires_at_ms: 1_800_000_000_000,
        questions: [{ id: "scope", question: "Which scope?", options: [] }],
      },
    ];
    const live = fold(events);
    const replay = fold(events);
    expect(live.questions[0]).toMatchObject({
      requestId: "codex-91",
      expiresAtMs: 1_800_000_000_000,
    });
    expect(replay.questions).toEqual(live.questions);

    const oldJournal = fold([
      {
        type: "question_request",
        request_id: "codex-92",
        questions: [{ id: "scope", question: "Which scope?" }],
      },
    ]);
    expect(oldJournal.questions[0].expiresAtMs).toBeNull();
  });
});

describe("ChatStore background tasks", () => {
  const BG = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
    id: "bg-1",
    task_type: "local_bash",
    description: "sleep 30",
    status: "running",
    started_at_ms: 1000,
    ...over,
  });

  it("replaces the set on every event (level-set, never a patch)", () => {
    const store = fold([
      { type: "background_tasks", tasks: [BG()] },
      { type: "background_tasks", tasks: [BG({ id: "bg-2", description: "make -j" })] },
    ]);
    // The second event REPLACED the set — bg-1 is gone, only bg-2 remains.
    expect(store.backgroundTasks).toHaveLength(1);
    expect(store.backgroundTasks[0]).toMatchObject({
      id: "bg-2",
      taskType: "local_bash",
      description: "make -j",
      status: "running",
      startedAtMs: 1000,
    });
  });

  it("parses a workflow lane's name and per-agent progress", () => {
    const store = fold([
      {
        type: "background_tasks",
        tasks: [
          BG({
            id: "wf-1",
            task_type: "local_workflow",
            description: "sweep the repo",
            workflow_name: "probe",
            agents: [
              { index: 1, label: "agent 1", state: "done", result_preview: "ok" },
              { index: 2, label: "agent 2", state: "start" },
            ],
            agents_total: 2,
            agents_done: 1,
          }),
        ],
      },
    ]);
    expect(store.backgroundTasks[0]).toMatchObject({
      workflowName: "probe",
      agentsTotal: 2,
      agentsDone: 1,
    });
    expect(store.backgroundTasks[0].agents).toEqual([
      { index: 1, label: "agent 1", state: "done", resultPreview: "ok" },
      { index: 2, label: "agent 2", state: "start", resultPreview: null },
    ]);
    // Absent workflow fields (a bash lane, an old journal) parse to calm
    // defaults — no undefined leaking into the tray's render.
    const bash = fold([{ type: "background_tasks", tasks: [BG()] }]);
    expect(bash.backgroundTasks[0]).toMatchObject({
      workflowName: null,
      agents: [],
      agentsTotal: 0,
      agentsDone: 0,
    });
  });

  it("background card ticks never flick a running turn's activity", () => {
    // A workflow's "N/M agents done" updates land on its long-COMPLETED
    // launch card while an unrelated turn runs a tool. Only a genuine
    // in_progress→terminal transition hands the floor back — repeated
    // updates to an already-terminal card must leave the activity alone.
    const store = fold([
      // The workflow launched in an earlier turn; its card completed.
      { type: "tool_call", id: "wf-card", kind: "other", title: "Workflow", status: "in_progress" },
      { type: "tool_call_update", id: "wf-card", status: "completed" },
      // A new turn is running a tool — that's the live activity.
      { type: "turn_started", turn_id: "t2" },
      { type: "tool_call", id: "c9", kind: "execute", title: "make -j", status: "in_progress" },
      // Background workflow transition ticks the completed card.
      {
        type: "tool_call_update",
        id: "wf-card",
        status: "in_progress",
        content: { kind: "output", text: "1/4 agents done" },
      },
      // …and its close verdict re-completes it.
      {
        type: "tool_call_update",
        id: "wf-card",
        status: "completed",
        content: { kind: "output", text: "workflow “probe” completed · 4/4 agents · 4s" },
      },
    ]);
    expect(store.activity).toMatchObject({ kind: "tool", detail: "make -j" });
    // The genuine completion of the RUNNING tool still hands the floor back.
    const done = fold([
      { type: "turn_started", turn_id: "t2" },
      { type: "tool_call", id: "c9", kind: "execute", title: "make -j", status: "in_progress" },
      { type: "tool_call_update", id: "c9", status: "completed" },
    ]);
    expect(done.activity).toMatchObject({ kind: "waiting" });
  });

  it("dedupes agent indexes so the keyed dot render can't throw", () => {
    // Same defense as the task-id filter one level down: a corrupt line or
    // an older build's journal can carry duplicate indexes, and Svelte's
    // keyed each throws on a repeated key.
    const store = fold([
      {
        type: "background_tasks",
        tasks: [
          BG({
            id: "wf-1",
            task_type: "local_workflow",
            agents: [
              { index: 1, label: "a", state: "start" },
              { index: 1, label: "b", state: "done" },
              { label: "no index", state: "start" },
              { label: "also none", state: "start" },
            ],
          }),
        ],
      },
    ]);
    const indexes = store.backgroundTasks[0].agents.map((a) => a.index);
    expect(indexes).toEqual([...new Set(indexes)]);
  });

  it("keeps the newest duplicate task id so the keyed tray cannot throw", () => {
    const store = fold([
      {
        type: "background_tasks",
        tasks: [
          BG({ id: "same", description: "stale", status: "running" }),
          BG({ id: "same", description: "current", status: "waiting" }),
        ],
      },
    ]);
    expect(store.backgroundTasks).toHaveLength(1);
    expect(store.backgroundTasks[0]).toMatchObject({
      id: "same",
      description: "current",
      status: "waiting",
    });
  });

  it("folds a close verdict into history as a finished row and empties the set", () => {
    const store = fold([
      { type: "background_tasks", tasks: [BG()] },
      {
        type: "background_tasks",
        tasks: [],
        closed: [
          {
            id: "bg-1",
            description: "sleep 30",
            status: "completed",
            summary: "exit 0",
            output_file: "/tmp/bg-1.output",
          },
        ],
      },
    ]);
    expect(store.backgroundTasks).toHaveLength(0);
    const rows = store.blocks.filter((b) => b.kind === "finished");
    expect(rows).toHaveLength(1);
    // A summary that doesn't name the task composes description + verdict,
    // the summary riding as detail.
    expect(rows[0]).toMatchObject({
      source: "task",
      title: "“sleep 30” completed",
      status: "completed",
      stats: "exit 0",
      outputFile: "/tmp/bg-1.output",
    });
  });

  it("uses a self-contained wire sentence as the title (no stutter)", () => {
    // The natural-close summary already names the command AND the verdict
    // (live shape: 'Background command "…" completed (exit code 0)'); a
    // monitor's close names the watch ('Monitor "…" stream ended').
    const store = fold([
      { type: "background_tasks", tasks: [BG(), BG({ id: "mon-1", description: "tail log", monitor: true })] },
      {
        type: "background_tasks",
        tasks: [],
        closed: [
          {
            id: "bg-1",
            description: "sleep 30",
            status: "completed",
            summary: 'Background command "sleep 30" completed (exit code 0)',
          },
          {
            id: "mon-1",
            description: "tail log",
            status: "completed",
            summary: 'Monitor "tail log" stream ended',
            monitor: true,
          },
        ],
      },
    ]);
    const rows = store.blocks.filter((b) => b.kind === "finished");
    expect(rows[0]).toMatchObject({
      source: "task",
      title: 'Background command "sleep 30" completed (exit code 0)',
      stats: null,
    });
    expect(rows[1]).toMatchObject({ source: "monitor", title: 'Monitor "tail log" stream ended' });
  });

  it("keeps a failed verdict's status for the row's tone", () => {
    const store = fold([
      { type: "background_tasks", tasks: [BG()] },
      {
        type: "background_tasks",
        tasks: [],
        closed: [{ id: "bg-1", description: "sleep 30", status: "failed" }],
      },
    ]);
    const rows = store.blocks.filter((b) => b.kind === "finished");
    expect(rows[0]).toMatchObject({ status: "failed", title: "“sleep 30” failed" });
  });

  it("folds a subagent's end as a finished row with its report", () => {
    const store = fold([
      {
        type: "subagent_finished",
        id: "tu-1",
        label: "Measure file sizes",
        status: "completed",
        result: "Both files are 6 bytes.",
        stats: "2 tools · 12.3k tokens · 4s",
      },
    ]);
    expect(store.blocks.at(-1)).toMatchObject({
      kind: "finished",
      source: "agent",
      title: "Measure file sizes",
      result: "Both files are 6 bytes.",
      stats: "2 tools · 12.3k tokens · 4s",
    });
  });

  it("survives a turn end and model switch, dies with the process", () => {
    // Cross-turn: the turn ending does not clear the set (that's the point
    // of background work). Neither does a ModelSwitched event while the tasks
    // still run; the old fake-Init model refresh could expire unrelated state.
    // The lifecycle ends are a driver exit / fatal error (the tasks were the
    // CLI's children), and the manager journals an empty level-set before a
    // replacement driver's Init so replay agrees.
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "background_tasks", tasks: [BG()] },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      {
        type: "model_switched",
        from: "claude-old",
        to: "claude-new",
        retract_current_turn: false,
      },
    ]);
    expect(store.backgroundTasks).toHaveLength(1);
    store.apply({ seq: 5, ts: 5, ev: { type: "exited", status: 0 } } as SeqEvent);
    expect(store.backgroundTasks).toHaveLength(0);

    const fatal = fold([
      { type: "background_tasks", tasks: [BG()] },
      { type: "error", message: "driver died", fatal: true },
    ]);
    expect(fatal.backgroundTasks).toHaveLength(0);
  });

  it("replay converges on the last set event", () => {
    const events = [
      { type: "background_tasks", tasks: [BG()] },
      { type: "background_tasks", tasks: [BG(), BG({ id: "bg-2", description: "audit" })] },
      {
        type: "background_tasks",
        tasks: [BG({ id: "bg-2", description: "audit" })],
        closed: [{ id: "bg-1", description: "sleep 30", status: "stopped" }],
      },
    ];
    const live = fold(events);
    const replay = fold(events);
    expect(replay.backgroundTasks).toEqual(live.backgroundTasks);
    expect(replay.blocks).toEqual(live.blocks);
    expect(live.backgroundTasks.map((t) => t.id)).toEqual(["bg-2"]);
  });
});

describe("ChatStore transcript cap: hysteresis, uids, virtual total", () => {
  const CAP = 2_000;
  const SLACK = 64;

  it("trims in batches: the array runs to cap+slack, then settles at the cap", () => {
    const store = new ChatStore();
    for (let i = 0; i < CAP + SLACK; i++) store.notice(`n${i}`, "info");
    // At the threshold, still untrimmed — the O(n) rebuild has not run once.
    expect(store.blocks).toHaveLength(CAP + SLACK);
    expect(store.trimmedCount).toBe(0);

    store.notice("over", "info");
    expect(store.blocks).toHaveLength(CAP);
    expect(store.blocks[0]).toMatchObject({ kind: "notice", text: "earlier history trimmed" });
    expect(store.trimmedCount).toBe(SLACK + 1);

    // The next trim needs another full slack of appends, not one per event.
    for (let i = 0; i < SLACK; i++) store.notice(`m${i}`, "info");
    expect(store.blocks).toHaveLength(CAP + SLACK);
    expect(store.trimmedCount).toBe(SLACK + 1);
    store.notice("over again", "info");
    expect(store.blocks).toHaveLength(CAP);
    expect(store.trimmedCount).toBe(2 * (SLACK + 1));
  });

  it("the virtual total keeps counting appends at the cap", () => {
    const store = new ChatStore();
    const appended = CAP + SLACK + 40; // one trim landed along the way
    for (let i = 0; i < appended; i++) store.notice(`n${i}`, "info");
    expect(store.trimmedCount).toBeGreaterThan(0);
    // blocks.length alone under-counts at cap; the virtual total still equals
    // every block ever appended, and grows by one per at-cap append — the
    // trim-stable coordinate system saved window cursors persist in.
    expect(store.virtualTotal).toBe(appended);
    const before = store.virtualTotal;
    store.notice("one more", "info");
    expect(store.virtualTotal).toBe(before + 1);
  });

  it("row uids are stable across trims and never repeat", () => {
    const store = new ChatStore();
    for (let i = 0; i < CAP + SLACK; i++) store.notice(`n${i}`, "info");
    const tailUid = store.blocks[store.blocks.length - 1].uid;
    store.notice("trigger trim", "info");
    // The surviving block kept its uid at its shifted array position.
    const survivor = store.blocks.find(
      (b) => b.kind === "notice" && b.text === `n${CAP + SLACK - 1}`,
    );
    expect(survivor?.uid).toBe(tailUid);
    const uids = store.blocks.map((b) => b.uid);
    expect(new Set(uids).size).toBe(uids.length);
  });

  it("id-indexed patches still land after a trim's index rebuild", () => {
    const store = new ChatStore();
    let seq = 0;
    const apply = (ev: Record<string, unknown>) =>
      store.apply({ seq: ++seq, ts: seq, ev } as SeqEvent);
    for (let i = 0; i < CAP; i++) apply({ type: "notice", text: `n${i}` });
    apply({ type: "tool_call", id: "t1", kind: "execute", title: "build", status: "in_progress" });
    for (let i = 0; i < 2 * SLACK; i++) apply({ type: "notice", text: `m${i}` });
    expect(store.trimmedCount).toBeGreaterThan(0);
    apply({ type: "tool_call_update", id: "t1", status: "completed" });
    const tool = store.blocks.find((b) => b.kind === "tool" && b.id === "t1");
    expect(tool).toMatchObject({ status: "completed" });
  });

  it("a checkpoint bumps the transcript version only when it touches a rendered block", () => {
    const store = new ChatStore();
    store.apply({
      seq: 1,
      ts: 1,
      ev: { type: "user_message", text: "queued", id: "q1", queued: true },
    } as SeqEvent);
    const afterQueue = store.transcriptVersion;
    // Lands on the still-queued send (pendingSends, not a block): nothing the
    // reader sees changes — must not defeat the activation early-out or light
    // the unread chip. The anchor rides along at promotion.
    store.apply({
      seq: 2,
      ts: 2,
      ev: { type: "checkpoint", user_message_id: "q1", preceding_uuid: "p0" },
    } as SeqEvent);
    expect(store.transcriptVersion).toBe(afterQueue);

    store.apply({
      seq: 3,
      ts: 3,
      ev: { type: "user_message", text: "sent", id: "u1", queued: false },
    } as SeqEvent);
    const afterUser = store.transcriptVersion;
    // Lands on a RENDERED user block (its rewind affordance mutates in
    // place): a frozen view must learn to reconcile, so the version bumps.
    store.apply({
      seq: 4,
      ts: 4,
      ev: { type: "checkpoint", user_message_id: "u1", preceding_uuid: "p1" },
    } as SeqEvent);
    expect(store.transcriptVersion).toBe(afterUser + 1);
  });

  it("a retract-and-reappend that nets out still reads as a structural change", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "the wrong answer" },
    ]);
    const structuralBefore = store.structuralVersion;
    const lengthBefore = store.blocks.length;
    const virtualBefore = store.virtualTotal;
    store.apply({ seq: 3, ts: 3, ev: { type: "messages_superseded" } } as SeqEvent);
    store.apply({
      seq: 4,
      ts: 4,
      ev: { type: "message_chunk", turn_id: "t2", text: "the retry" },
    } as SeqEvent);
    // Net lengths cancel out — even the virtual total — so only the
    // structural counter can tell a view its rendered rows are stale.
    expect(store.blocks.length).toBe(lengthBefore);
    expect(store.virtualTotal).toBe(virtualBefore);
    expect(store.structuralVersion).toBeGreaterThan(structuralBefore);
  });

  it("a retracted thought becomes the prose that follows it", () => {
    const narration = "Run these:\n\n```bash\nlogin → 🚀\n```";
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "thought_chunk", turn_id: "t1", text: "Reasoning first." },
      { type: "thought_chunk", turn_id: "t1", text: `\n\n${narration}` },
      { type: "thought_retracted", turn_id: "t1", utf16_len: narration.length },
      { type: "message_chunk", turn_id: "t1", text: narration },
    ]);
    expect(store.blocks.map((b) => [b.kind, "text" in b ? b.text : ""])).toEqual([
      ["thought", "Reasoning first."],
      ["message", narration],
    ]);
  });

  it("a thought row holding only the retracted text leaves the transcript", () => {
    const narration = "\n\nSign in with `login`, then upload.";
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "Checking." },
      { type: "tool_call", id: "c1", kind: "execute", title: "ls", status: "completed" },
      { type: "thought_chunk", turn_id: "t1", text: narration },
    ]);
    const before = store.structuralVersion;
    store.apply({
      seq: 5,
      ts: 5,
      ev: { type: "thought_retracted", turn_id: "t1", utf16_len: narration.length },
    } as SeqEvent);
    expect(store.blocks.map((b) => b.kind)).toEqual(["message", "tool"]);
    expect(store.structuralVersion).toBeGreaterThan(before);
  });

  it("a journal reset bumps the transcript generation", () => {
    const store = fold([{ type: "user_message", text: "hi" }]);
    expect(store.epoch).toBe(0);
    // head below lastSeq ⇒ pruned/recreated journal: old coordinates (ranges,
    // trim counts, saved cursors) belong to a dead numbering system.
    store.onReady(
      {
        id: "s1",
        agent: "claude",
        alive: true,
        exit_status: null,
        native_session_id: null,
        model: null,
        current_mode: null,
        pending_permission: false,
      },
      0,
      0,
    );
    expect(store.epoch).toBe(1);
  });

  it("a journal reset zeroes the trim count but never recycles uids", () => {
    const store = new ChatStore();
    // Journaled events (they advance lastSeq, so ready's head-below-lastSeq
    // reset actually triggers), enough of them to cross the trim threshold.
    for (let i = 0; i < CAP + SLACK + 1; i++) {
      store.apply({ seq: i + 1, ts: i, ev: { type: "notice", text: `n${i}` } } as SeqEvent);
    }
    expect(store.trimmedCount).toBeGreaterThan(0);
    const maxUid = Math.max(...store.blocks.map((b) => b.uid));
    // head below lastSeq ⇒ the journal was pruned/recreated: hard reset.
    store.onReady(
      {
        id: "s1",
        agent: "claude",
        alive: true,
        exit_status: null,
        native_session_id: null,
        model: null,
        current_mode: null,
        pending_permission: false,
      },
      0,
      0,
    );
    expect(store.trimmedCount).toBe(0);
    store.notice("fresh", "info");
    // A keyed render may still hold pre-reset rows; a recycled uid would make
    // Svelte patch stale DOM into an unrelated block instead of remounting.
    expect(store.blocks[0].uid).toBeGreaterThan(maxUid);
  });
});

describe("ChatStore live tool-output cap", () => {
  // Mirrors chimaera-agent cap_output: 12 KiB head + 4 KiB rolling tail, one
  // 4 KiB slack before each re-slice.
  const HEAD = 12 * 1024;
  const TAIL = 4 * 1024;
  const SLACK = 4 * 1024;
  const CALL = { type: "tool_call", id: "x1", kind: "execute", title: "run", status: "in_progress" };
  const outputOf = (store: ChatStore) => {
    const tool = store.blocks.find((b) => b.kind === "tool" && b.id === "x1");
    if (tool?.kind !== "tool" || tool.content?.kind !== "output") throw new Error("no output");
    return tool.content;
  };

  it("keeps small streams verbatim, unmarked", () => {
    const store = fold([CALL, { type: "tool_output_delta", id: "x1", text: "a".repeat(1000) }]);
    const content = outputOf(store);
    expect(content.text).toBe("a".repeat(1000));
    expect(content.truncated).not.toBe(true);
  });

  it("caps an overflowing stream to head + marker + tail, server-style", () => {
    const store = fold([CALL, { type: "tool_output_delta", id: "x1", text: "x".repeat(30000) }]);
    const content = outputOf(store);
    expect(content.truncated).toBe(true);
    expect(content.text!.startsWith("x".repeat(HEAD))).toBe(true);
    // The server's marker shape (model.rs cap_head_tail), byte count honest.
    expect(content.text).toContain(`… [${30000 - HEAD - TAIL} bytes omitted] …`);
    expect(content.text!.endsWith("x".repeat(TAIL))).toBe(true);
    expect(content.text!.length).toBeLessThanOrEqual(HEAD + TAIL + 40);
  });

  it("retained size stays bounded under a sustained stream, keeping the tail", () => {
    const deltas = Array.from({ length: 100 }, (_, i) => ({
      type: "tool_output_delta",
      id: "x1",
      text: `chunk-${String(i).padStart(3, "0")}-`.repeat(100), // 1.1 KB each
    }));
    const store = fold([CALL, ...deltas]);
    const content = outputOf(store);
    expect(content.truncated).toBe(true);
    // Head + rolling tail + slack + the marker line — never the ~110 KB fed.
    expect(content.text!.length).toBeLessThanOrEqual(HEAD + TAIL + SLACK + 40);
    expect(content.text!.endsWith("chunk-099-")).toBe(true);
    expect(content.text!.startsWith("chunk-000-")).toBe(true);
    expect(content.text).toContain("bytes omitted");
  });

  it("replay rebuilds the identical capped text (pure reducer)", () => {
    const events = [
      CALL,
      ...Array.from({ length: 40 }, (_, i) => ({
        type: "tool_output_delta",
        id: "x1",
        text: `line ${i} `.repeat(120),
      })),
    ];
    expect(outputOf(fold(events)).text).toBe(outputOf(fold(events)).text);
  });

  it("budgets are UTF-8 bytes and slices land on code-point boundaries", () => {
    // 3-byte € and 4-byte 🚀 deltas: 400 units of € is 1200 bytes, so ~25
    // deltas (30 000 bytes) must overflow the 20 480-byte enter threshold
    // even though the UTF-16 length (10 000 units) is far below it.
    const deltas = Array.from({ length: 25 }, () => ({
      type: "tool_output_delta",
      id: "x1",
      text: "€".repeat(398) + "🚀",
    }));
    const store = fold([CALL, ...deltas]);
    const content = outputOf(store);
    expect(content.truncated).toBe(true);
    expect(content.text).toMatch(/… \[\d+ bytes omitted\] …/);
    // No lone surrogates anywhere — the cuts respected code points.
    expect(/(^|[^\uD800-\uDBFF])[\uDC00-\uDFFF]|[\uD800-\uDBFF]($|[^\uDC00-\uDFFF])/u.test(
      content.text ?? "",
    )).toBe(false);
    expect(content.text!.endsWith("🚀")).toBe(true);
  });

  it("re-capping text that already carries the server marker absorbs it (never nests)", () => {
    const store = fold([
      CALL,
      {
        type: "tool_call_update",
        id: "x1",
        status: "completed",
        content: {
          kind: "output",
          text: `head-part\n… [999 bytes omitted] …\ntail-part`,
          truncated: true,
        },
      },
      // Straggler deltas push the server-capped text past the budget again.
      ...Array.from({ length: 30 }, () => ({
        type: "tool_output_delta",
        id: "x1",
        text: "y".repeat(1024),
      })),
    ]);
    const content = outputOf(store);
    const markers = (content.text ?? "").match(/bytes omitted/g) ?? [];
    expect(markers).toHaveLength(1);
    // The absorbed base count rides along in the merged marker.
    const omitted = Number(/\[(\d+) bytes omitted\]/.exec(content.text ?? "")?.[1]);
    expect(omitted).toBeGreaterThanOrEqual(999);
    expect(content.text!.startsWith("head-part")).toBe(true);
  });

  it("the authoritative result replaces the capped live text entirely", () => {
    const store = fold([
      CALL,
      { type: "tool_output_delta", id: "x1", text: "x".repeat(30000) },
      {
        type: "tool_call_update",
        id: "x1",
        status: "completed",
        content: { kind: "output", text: "authoritative", truncated: false },
      },
      // A straggler delta appends to the authoritative text, uncapped small.
      { type: "tool_output_delta", id: "x1", text: " + late" },
    ]);
    const content = outputOf(store);
    expect(content.text).toBe("authoritative + late");
    expect(content.truncated).not.toBe(true);
  });
});

describe("ChatStore live subagents set (activeAgents)", () => {
  const AGENT = (id: string, over: Record<string, unknown> = {}): Record<string, unknown> => ({
    type: "tool_call",
    id,
    kind: "agent",
    title: `Agent: ${id}`,
    status: "in_progress",
    ...over,
  });

  it("tracks agent rows incrementally: join on launch, leave on completion", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      AGENT("a1"),
      { type: "tool_call", id: "b1", kind: "execute", title: "make", status: "in_progress" },
      AGENT("a2"),
    ]);
    expect(store.activeAgents.map((a) => a.id)).toEqual(["a1", "a2"]);
    store.apply({
      seq: 5,
      ts: 5,
      ev: { type: "tool_call_update", id: "a1", status: "completed" },
    } as SeqEvent);
    expect(store.activeAgents.map((a) => a.id)).toEqual(["a2"]);
  });

  it("entries are the SAME rows the transcript renders — patches land in both", () => {
    const store = fold([AGENT("a1")]);
    store.apply({
      seq: 2,
      ts: 2,
      ev: AGENT("a1", { title: "Agent: renamed" }),
    } as SeqEvent);
    expect(store.activeAgents).toHaveLength(1);
    expect(store.activeAgents[0].title).toBe("Agent: renamed");
    const row = store.blocks.find((b) => b.kind === "tool" && b.id === "a1");
    expect(store.activeAgents[0]).toBe(row);
  });

  it("turn-end reconciliation drops dangling agents but keeps cross-turn ones", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      AGENT("a1"),
      AGENT("c1", { cross_turn: true }),
      { type: "turn_completed", turn_id: "t1", usage: {} },
    ]);
    // a1 was reconciled to completed; the cross-turn collab agent stays live.
    expect(store.activeAgents.map((a) => a.id)).toEqual(["c1"]);
    store.apply({ seq: 5, ts: 5, ev: { type: "exited", status: 0 } } as SeqEvent);
    expect(store.activeAgents).toEqual([]);
  });

  it("replay rebuilds the identical set", () => {
    const events = [
      { type: "turn_started", turn_id: "t1" },
      AGENT("a1"),
      AGENT("a2"),
      { type: "tool_call_update", id: "a2", status: "failed" },
    ];
    expect(fold(events).activeAgents.map((a) => a.id)).toEqual(
      fold(events).activeAgents.map((a) => a.id),
    );
    expect(fold(events).activeAgents.map((a) => a.id)).toEqual(["a1"]);
  });
});

describe("ChatStore remote control", () => {
  const INIT = {
    type: "init",
    native_session_id: "n1",
    remote_control_available: true,
    remote_control_auto_enable: true,
  };

  it("folds the offer flags from init and the bridge ladder latest-wins", () => {
    const store = fold([
      INIT,
      { type: "remote_control", state: "connecting", name: "chimaera · repo" },
      {
        type: "remote_control",
        state: "connecting",
        session_url: "https://claude.ai/code/session_01X",
        name: "chimaera · repo",
      },
      {
        type: "remote_control",
        state: "connected",
        session_url: "https://claude.ai/code/session_01X",
        name: "chimaera · repo",
      },
    ]);
    expect(store.remoteControlAvailable).toBe(true);
    expect(store.remoteControlAutoEnable).toBe(true);
    expect(store.remoteControl).toEqual({
      state: "connected",
      sessionUrl: "https://claude.ai/code/session_01X",
      name: "chimaera · repo",
      detail: null,
    });
    // The transcript line for the connect is the driver's journaled Notice,
    // never synthesized here (replay must match the live view).
    expect(store.blocks.filter((b) => b.kind === "notice")).toHaveLength(0);
  });

  it("survives a repeated init that carries the bridge snapshot", () => {
    const store = fold([
      INIT,
      { type: "remote_control", state: "connected", session_url: "https://claude.ai/code/s" },
      // claude re-emits system/init after the first prompt: same process,
      // snapshot present → the chip must NOT flip to off.
      {
        type: "init",
        native_session_id: "n1",
        remote_control_available: true,
        remote_control: { state: "connected", session_url: "https://claude.ai/code/s" },
      },
    ]);
    expect(store.remoteControl?.state).toBe("connected");
    expect(store.remoteControl?.sessionUrl).toBe("https://claude.ai/code/s");
  });

  it("clears on off, on a fresh init, and on exit; errors keep the vendor's words", () => {
    const store = fold([
      INIT,
      { type: "remote_control", state: "connected", session_url: "https://claude.ai/code/s" },
      { type: "remote_control", state: "off" },
    ]);
    expect(store.remoteControl).toBeNull();

    const errored = fold([
      INIT,
      {
        type: "remote_control",
        state: "error",
        detail: "Remote Control is only available with claude.ai subscriptions.",
      },
    ]);
    expect(errored.remoteControl?.state).toBe("error");
    expect(errored.remoteControl?.detail).toContain("claude.ai subscriptions");

    const reinit = fold([
      INIT,
      { type: "remote_control", state: "connected", session_url: "https://claude.ai/code/s" },
      { type: "init", native_session_id: "n2" },
    ]);
    expect(reinit.remoteControl).toBeNull();
    expect(reinit.remoteControlAvailable).toBe(false);

    const exited = fold([
      INIT,
      { type: "remote_control", state: "connected", session_url: "https://claude.ai/code/s" },
      { type: "exited", status: 0 },
    ]);
    expect(exited.remoteControl).toBeNull();
  });

  it("marks bridge-injected user messages with their origin", () => {
    const store = fold([
      INIT,
      { type: "user_message", text: "from the workbench", id: "u1" },
      { type: "user_message", text: "from my phone", origin: "remote" },
    ]);
    const users = store.blocks.filter((b) => b.kind === "user");
    expect(users.map((u) => u.origin)).toEqual([null, "remote"]);
  });
});

describe("ChatStore transcript surfaces (tool labels, turn tokens, activity line)", () => {
  it("labels every row of a batch; unknown ids simply miss", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "a", kind: "execute", title: "ls", status: "in_progress" },
      { type: "tool_call", id: "b", kind: "read", title: "Read x", status: "in_progress" },
      { type: "tool_summary", summary: "Listed files", tool_ids: ["a", "b", "gone"] },
    ]);
    const tools = store.blocks.filter((b) => b.kind === "tool");
    expect(tools.map((t) => (t as { summary: string | null }).summary)).toEqual([
      "Listed files",
      "Listed files",
    ]);
  });

  it("tracks the turn's output tokens and the agent's activity phrase, reset per turn", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "turn_tokens", output: 1200 },
      { type: "activity_line", detail: "Counting files" },
    ]);
    expect(store.turnTokens).toBe(1200);
    expect(store.activityLine).toBe("Counting files");
    store.apply({ seq: 4, ts: 4, ev: { type: "activity_line" } } as SeqEvent);
    expect(store.activityLine).toBeNull();
    store.apply({ seq: 5, ts: 5, ev: { type: "activity_line", detail: "Reading" } } as SeqEvent);
    store.apply({
      seq: 6,
      ts: 6,
      ev: { type: "turn_completed", turn_id: "t1", usage: {} },
    } as SeqEvent);
    expect(store.activityLine).toBeNull();
    store.apply({ seq: 7, ts: 7, ev: { type: "turn_started", turn_id: "t2" } } as SeqEvent);
    expect(store.turnTokens).toBe(0);
  });

  it("reads a thinking signal with no estimate as plain thinking", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "thinking_tokens", tokens: 0 },
    ]);
    expect(store.activity).toEqual({ kind: "thinking", detail: "" });
    store.apply({ seq: 3, ts: 3, ev: { type: "thinking_tokens", tokens: 1500 } } as SeqEvent);
    expect(store.activity).toEqual({ kind: "thinking", detail: "~1.5k tokens" });
  });
});

describe("ChatStore wake markers (turns nobody typed)", () => {
  const MON = { id: "mon-1", task_type: "local_bash", description: "tail log", status: "running", started_at_ms: 1, monitor: true };

  it("marks a turn that opens after a turn end with no user message", () => {
    const store = fold([
      { type: "user_message", text: "go", attachments: 0 },
      { type: "turn_started", turn_id: "t1" },
      { type: "background_tasks", tasks: [MON] },
      { type: "turn_completed", turn_id: "t1", usage: { duration_ms: 500 } },
      { type: "turn_started", turn_id: "t2" },
    ]);
    expect(store.blocks.filter((b) => b.kind === "wake")).toEqual([
      expect.objectContaining({ kind: "wake", cause: "monitor", label: "tail log" }),
    ]);
  });

  it("stays quiet for user turns, first turns, and wakes a finished row explains", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      { type: "user_message", text: "again", attachments: 0 },
      { type: "turn_started", turn_id: "t2" },
      { type: "turn_completed", turn_id: "t2", usage: {} },
      {
        type: "background_tasks",
        tasks: [],
        closed: [{ id: "bg-1", description: "build", status: "completed" }],
      },
      { type: "turn_started", turn_id: "t3" },
    ]);
    expect(store.blocks.some((b) => b.kind === "wake")).toBe(false);
  });

  it("retracts the marker when the message-less turn is a compaction", () => {
    const store = fold([
      { type: "user_message", text: "go", attachments: 0 },
      { type: "turn_started", turn_id: "t1" },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      { type: "turn_started", turn_id: "t2" },
      { type: "context_compaction", phase: "started" },
    ]);
    expect(store.blocks.some((b) => b.kind === "wake")).toBe(false);
  });

  it("says 'resumed on its own' when nothing is live", () => {
    const store = fold([
      { type: "user_message", text: "go", attachments: 0 },
      { type: "turn_started", turn_id: "t1" },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      { type: "turn_started", turn_id: "t2" },
    ]);
    expect(store.blocks.find((b) => b.kind === "wake")).toMatchObject({ cause: "self", label: null });
  });
});

describe("ChatStore loops and goals", () => {
  const WAKE = { at_ms: 1_000_000, scheduled_at_ms: 940_000, reason: "Check the deploy", prompt: "/loop check" };
  const JOB = { id: "f2143f41", cron: "*/10 * * * *", schedule: "Every 10 minutes", prompt: "post the graph",
    recurring: true, next_at_ms: 1_300_000, created_at_ms: 1 };

  it("keeps the schedule as the latest level-set, deduped by job id, gone with the process", () => {
    const store = fold([
      { type: "schedule", wakeup: WAKE, jobs: [JOB, JOB] },
    ]);
    expect(store.wakeup).toMatchObject({ atMs: 1_000_000, reason: "Check the deploy" });
    expect(store.jobs.map((j) => j.id)).toEqual(["f2143f41"]);
    store.apply({ seq: 2, ts: 2, ev: { type: "exited", status: 0 } } as SeqEvent);
    expect(store.wakeup).toBeNull();
    expect(store.jobs).toEqual([]);
  });

  it("names a woken turn by what fired it", () => {
    const store = fold([
      { type: "user_message", text: "/loop check", attachments: 0 },
      { type: "turn_started", turn_id: "t1" },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      { type: "turn_started", turn_id: "t2" },
      { type: "turn_cause", turn_id: "t2", kind: "wakeup", detail: "Check the deploy" },
      { type: "turn_completed", turn_id: "t2", usage: {} },
      { type: "turn_started", turn_id: "t3" },
      { type: "turn_cause", turn_id: "t3", kind: "job", detail: "post the graph", schedule: "Every 10 minutes" },
    ]);
    expect(store.blocks.filter((b) => b.kind === "wake")).toEqual([
      expect.objectContaining({ cause: "wakeup", label: "Check the deploy" }),
      expect.objectContaining({ cause: "job", label: "post the graph", schedule: "Every 10 minutes" }),
    ]);
  });

  it("reads a turn that waits on its schedule as answered, and each run as its own", () => {
    const answered = [
      { type: "user_message", text: "watch it", id: "u1", queued: false },
      { type: "turn_started", turn_id: "t1" },
      { type: "message_chunk", turn_id: "t1", text: "SET" },
      { type: "turn_waiting", turn_id: "t1", waiting: true },
    ];
    const kinds = (events: Record<string, unknown>[]) => fold(events).blocks.map((b) => b.kind);
    const store = fold(answered);
    expect(store.running).toBe(false);
    expect(kinds(answered)).toEqual(["user", "message", "turn_end"]);

    // Its real end fills the same footer in; the run follows its wake line.
    const run = fold([
      ...answered,
      { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 220 } },
      { type: "turn_started", turn_id: "t2" },
      { type: "turn_cause", turn_id: "t2", kind: "job", detail: "tick" },
      { type: "message_chunk", turn_id: "t2", text: "TICK" },
    ]);
    expect(run.running).toBe(true);
    expect(run.blocks.map((b) => b.kind)).toEqual(["user", "message", "turn_end", "wake", "message"]);
    expect(run.blocks[2]).toMatchObject({ kind: "turn_end", outputTokens: 220 });

    // Working after all: no footer until it ends.
    const resumed = [...answered, { type: "turn_waiting", turn_id: "t1", waiting: false }];
    expect(fold(resumed).running).toBe(true);
    expect(kinds(resumed)).toEqual(["user", "message"]);
    expect(kinds([...resumed, { type: "turn_completed", turn_id: "t1", usage: {} }])).toEqual(["user", "message", "turn_end"]);

    // A notice in between does not leave the first footer behind.
    expect(kinds([
      ...answered,
      { type: "notice", text: "n" },
      { type: "turn_waiting", turn_id: "t1", waiting: false },
      { type: "turn_completed", turn_id: "t1", usage: {} },
    ])).toEqual(["user", "message", "notice", "turn_end"]);

    // Stopped while it waited.
    expect(kinds([...answered, { type: "turn_aborted", turn_id: "t1", reason: "stopped", interrupted: true }])).toEqual([
      "user", "message", "turn_end", "notice",
    ]);
  });

  it("writes one line per goal move in the agent's own words", () => {
    const goal = { objective: "all tests pass", status: "active", turns: 0 };
    const store = fold([
      { type: "goal", goal },
      // A restart re-reports the same goal: not a new one.
      { type: "goal", goal },
      { type: "goal", goal: { ...goal, turns: 1, last_check: "2 still fail" } },
      { type: "goal", goal: null, ended: { outcome: "achieved", objective: "all tests pass",
        reason: "48 passed", turns: 3, tokens: 41_000, duration_secs: 840 } },
    ]);
    expect(store.blocks.filter((b) => b.kind === "goal").map((b) => b.kind === "goal" && [b.label, b.detail])).toEqual([
      ["Goal set", "all tests pass"],
      ["Goal not yet met", "2 still fail"],
      ["Goal achieved", "14m · 3 turns · 41k tokens"],
    ]);
    expect(store.goal).toBeNull();
  });

  it("says when a Codex goal stops, resumes and could not be achieved", () => {
    const g = { objective: "migrate", status: "active", tokens_used: 10, token_budget: 100 };
    const store = fold([
      { type: "goal", goal: g },
      { type: "goal", goal: { ...g, status: "paused" } },
      { type: "goal", goal: { ...g, status: "active" } },
      { type: "goal", goal: { ...g, status: "budgetLimited" } },
      { type: "goal", goal: null, ended: { outcome: "failed", objective: "x", reason: "impossible" } },
    ]);
    expect(store.blocks.filter((b) => b.kind === "goal").map((b) => b.kind === "goal" && b.label)).toEqual([
      "Goal set",
      "Goal paused",
      "Goal resumed",
      "Goal reached its token budget",
      "Goal could not be achieved",
    ]);
  });
});

describe("ChatStore turn artifacts (the made-this-turn gallery)", () => {
  /** Fold with explicit journal timestamps: `[ts, event]`. */
  function foldAt(events: [number, Record<string, unknown>][]): ChatStore {
    const store = new ChatStore();
    events.forEach(([ts, ev], i) => store.apply({ seq: i + 1, ts, ev } as SeqEvent));
    return store;
  }

  const TURN: [number, Record<string, unknown>][] = [
    [1000, { type: "user_message", text: "make me a report", attachments: 0 }],
    [1010, { type: "turn_started", turn_id: "t1" }],
    [1020, { type: "tool_call", id: "w1", kind: "edit", title: "Write notes.md", locations: ["/p/notes.md"], status: "in_progress" }],
    [1030, { type: "tool_call_update", id: "w1", status: "completed" }],
    [1040, { type: "tool_call", id: "e1", kind: "edit", title: "Edit main.rs", locations: ["/p/src/main.rs"], status: "in_progress" }],
    [1050, { type: "tool_call_update", id: "e1", status: "completed" }],
    [1060, { type: "tool_call", id: "b1", kind: "execute", title: "python plot.py --out figs/umap.png", status: "in_progress" }],
    [1070, { type: "tool_call_update", id: "b1", status: "completed", content: { kind: "output", text: "wrote report/index.html\n" } }],
    [1080, { type: "message_chunk", turn_id: "t1", text: "Done — the plot and the report are ready." }],
    [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
  ];

  it("collects written artifacts, shell-mentioned candidates and the turn's window", () => {
    const store = foldAt(TURN);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    expect(end).toMatchObject({
      kind: "turn_end",
      // Source code an edit tool touched is not an artifact.
      artifacts: ["/p/notes.md"],
      startedAtMs: 1010,
      endedAtMs: 2000,
      aborted: false,
    });
    expect(end?.kind === "turn_end" ? end.mentioned : []).toEqual(
      expect.arrayContaining(["figs/umap.png", "report/index.html"]),
    );
    // Replay rebuilds the identical blocks (pure over the journal).
    expect(foldAt(TURN).blocks).toEqual(store.blocks);
  });

  it("a message the agent read mid-turn does not cut the turn's artifacts", () => {
    const store = foldAt([
      ...TURN.slice(0, 4),
      // Sent while the turn runs; the agent reads it at its next step.
      [1031, { type: "user_message", text: "also a chart", id: "q1", queued: true }],
      [1032, { type: "user_message_update", id: "q1", state: "sent" }],
      ...TURN.slice(4),
    ]);
    const user = store.blocks.find((b) => b.kind === "user" && b.id === "q1");
    expect(user).toMatchObject({ midTurn: true });
    // notes.md was written BEFORE the mid-turn message and still counts.
    expect(store.blocks.find((b) => b.kind === "turn_end")).toMatchObject({
      artifacts: ["/p/notes.md"],
      startedAtMs: 1010,
    });
    // A message that opens the next turn (read between turns) is not mid-turn.
    const next = foldAt([
      ...TURN,
      [2001, { type: "user_message", text: "next", id: "q2", queued: true }],
      [2002, { type: "user_message_update", id: "q2", state: "sent" }],
    ]);
    const opener = next.blocks.find((b) => b.kind === "user" && b.id === "q2");
    expect(opener).toBeDefined();
    expect(opener && "midTurn" in opener).toBe(false);
  });

  it("a stopped turn keeps what it made; a plain stop adds nothing", () => {
    const stopped = foldAt([
      ...TURN.slice(0, -1),
      [1500, { type: "turn_aborted", turn_id: "t1", reason: "interrupted", interrupted: true }],
    ]);
    const kinds = stopped.blocks.map((b) => b.kind);
    expect(kinds.slice(-2)).toEqual(["turn_end", "notice"]);
    expect(stopped.blocks.find((b) => b.kind === "turn_end")).toMatchObject({
      artifacts: ["/p/notes.md"],
      startedAtMs: 1010,
      endedAtMs: 1500,
      aborted: true,
    });

    const plain = foldAt([
      [1, { type: "turn_started", turn_id: "t1" }],
      [2, { type: "message_chunk", turn_id: "t1", text: "thinking out loud" }],
      [3, { type: "turn_aborted", turn_id: "t1", reason: "interrupted", interrupted: true }],
    ]);
    expect(plain.blocks.map((b) => b.kind)).toEqual(["message", "notice"]);
  });

  it("shows only what the prose did not: an embedded figure and named files are covered", () => {
    const store = foldAt([
      ...TURN.slice(0, -2),
      [1080, { type: "message_chunk", turn_id: "t1", text: "Done:\n\n![umap](figs/umap.png)\n\nNotes are in notes.md; the report is report/index.html." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    // The figure is embedded; notes.md and the report are named, and a named
    // file previews on a rest in the prose as its chip would.
    expect(end).toMatchObject({
      kind: "turn_end",
      artifacts: [],
      mentioned: [],
      covered: ["/p/notes.md", "report/index.html", "figs/umap.png"],
    });
  });

  it("a named figure is covered, an unnamed one stays", () => {
    const store = foldAt([
      ...TURN.slice(0, -2),
      [1080, { type: "message_chunk", turn_id: "t1", text: "The UMAP is in figs/umap.png." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    expect(end).toMatchObject({ artifacts: ["/p/notes.md"], mentioned: ["report/index.html"], covered: ["figs/umap.png"] });
  });

  it("a name covers the shallowest file only, and silence covers nothing", () => {
    const quiet = foldAt([
      ...TURN.slice(0, 4),
      [1042, { type: "tool_call", id: "w2", kind: "edit", title: "Write docs/notes.md", locations: ["/p/docs/notes.md"], status: "in_progress" }],
      [1044, { type: "tool_call_update", id: "w2", status: "completed" }],
      [1080, { type: "message_chunk", turn_id: "t1", text: "Updated the notes." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    expect(quiet.blocks.find((b) => b.kind === "turn_end")).toMatchObject({
      artifacts: ["/p/notes.md", "/p/docs/notes.md"],
      covered: [],
    });
    const named = foldAt([
      ...TURN.slice(0, 4),
      [1042, { type: "tool_call", id: "w2", kind: "edit", title: "Write docs/notes.md", locations: ["/p/docs/notes.md"], status: "in_progress" }],
      [1044, { type: "tool_call_update", id: "w2", status: "completed" }],
      [1080, { type: "message_chunk", turn_id: "t1", text: "Updated notes.md." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    expect(named.blocks.find((b) => b.kind === "turn_end")).toMatchObject({
      artifacts: ["/p/docs/notes.md"],
      covered: ["/p/notes.md"],
    });
  });

  it("lists at most 24 tool-written files", () => {
    const tools: [number, Record<string, unknown>][] = [];
    for (let i = 0; i < 30; i++) {
      tools.push([1020 + i * 2, { type: "tool_call", id: `w${i}`, kind: "edit", title: `Write out/t${i}.csv`, locations: [`/p/out/t${i}.csv`], status: "in_progress" }]);
      tools.push([1021 + i * 2, { type: "tool_call_update", id: `w${i}`, status: "completed" }]);
    }
    const store = foldAt([
      [1000, { type: "user_message", text: "split the table", attachments: 0 }],
      [1010, { type: "turn_started", turn_id: "t1" }],
      ...tools,
      [1900, { type: "message_chunk", turn_id: "t1", text: "Split it." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    const artifacts = end?.kind === "turn_end" ? end.artifacts : [];
    // The first 24, in the order they were written.
    expect(artifacts).toHaveLength(24);
    expect(artifacts[0]).toBe("/p/out/t0.csv");
    expect(artifacts[23]).toBe("/p/out/t23.csv");
  });

  it("every name in a long reply covers its file", () => {
    const n = 40;
    const tools: [number, Record<string, unknown>][] = [];
    for (let i = 0; i < n; i++) {
      tools.push([1020 + i * 2, { type: "tool_call", id: `w${i}`, kind: "edit", title: `Write out/t${i}.csv`, locations: [`/p/out/t${i}.csv`], status: "in_progress" }]);
      tools.push([1021 + i * 2, { type: "tool_call_update", id: `w${i}`, status: "completed" }]);
    }
    const names = Array.from({ length: n }, (_, i) => `out/t${i}.csv`).join(", ");
    const store = foldAt([
      [1000, { type: "user_message", text: "split the table", attachments: 0 }],
      [1010, { type: "turn_started", turn_id: "t1" }],
      ...tools,
      [1900, { type: "message_chunk", turn_id: "t1", text: `Wrote ${names}.` }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    // Everything was named, so nothing is left for the gallery to show.
    const end = store.blocks.find((b) => b.kind === "turn_end");
    expect(end).toMatchObject({ artifacts: [], mentioned: [] });
    expect(end?.kind === "turn_end" ? end.covered : []).toHaveLength(n);
  });

  it("leaves out a plugin's rendered pictures and the agent CLI's copies of them", () => {
    // The shape of a turn that looks at slides: the plugin's tool names the
    // pictures it rendered, the CLI saves its own copy of each and the model
    // reads that; one real figure is saved to the workspace.
    const cache = "/Users/me/.cache/chimaera/plugins/pptx/w-1a2b3c4d/renders/9f8e7d6c.png";
    const blob = "/Users/me/.claude/projects/-Users-me-proj/0b0e7c9a-1111-4222-8333-444455556666/tool-results/mcp-chimaera-blob-17.png";
    const store = foldAt([
      [1000, { type: "user_message", text: "show me the clicks", attachments: 0 }],
      [1010, { type: "turn_started", turn_id: "t1" }],
      [1020, { type: "tool_call", id: "m1", kind: "other", title: "render_slides", status: "in_progress" }],
      [1030, { type: "tool_call_update", id: "m1", status: "completed", content: { kind: "output", text: `rendered ${cache}\n` } }],
      [1040, { type: "tool_call", id: "r1", kind: "read", title: "Read", locations: [blob], status: "in_progress" }],
      [1050, { type: "tool_call_update", id: "r1", status: "completed" }],
      [1060, { type: "tool_call", id: "r2", kind: "read", title: "Read", locations: [cache], status: "in_progress" }],
      [1070, { type: "tool_call_update", id: "r2", status: "completed" }],
      [1080, { type: "tool_call", id: "r3", kind: "read", title: "Read", locations: ["/Users/me/proj/figs/9f8e7d6c.png"], status: "in_progress" }],
      [1090, { type: "tool_call_update", id: "r3", status: "completed" }],
      [1100, { type: "message_chunk", turn_id: "t1", text: "Three clicks, described below." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    // Only the picture in the workspace: decided by the folder, so the
    // same file name saved there is the turn's work.
    expect(end).toMatchObject({ artifacts: ["/Users/me/proj/figs/9f8e7d6c.png"], mentioned: [] });
  });

  it("scans the whole command, not the truncated title", () => {
    const store = foldAt([
      [1000, { type: "user_message", text: "make me a table", attachments: 0 }],
      [1010, { type: "turn_started", turn_id: "t1" }],
      [1020, { type: "tool_call", id: "b1", kind: "execute", title: "Bash: cd \"/very/long/absolute/path/that/eats/the/whole/title/budget/before/anything/useful/appears…", status: "in_progress",
               command: "cd \"/very/long/absolute/path/that/eats/the/whole/title/budget/before/anything/useful/appears/at/all\" && python3 -c 'open(\"out/summary.csv\",\"w\").write(\"a,b\\n\")'" }],
      [1030, { type: "tool_call_update", id: "b1", status: "completed", content: { kind: "output", text: "" } }],
      [1040, { type: "message_chunk", turn_id: "t1", text: "Done." }],
      [2000, { type: "turn_completed", turn_id: "t1", usage: {} }],
    ]);
    const end = store.blocks.find((b) => b.kind === "turn_end");
    expect(end?.kind === "turn_end" ? end.mentioned : []).toEqual(["out/summary.csv"]);
  });

  it("each turn scans only itself", () => {
    const store = foldAt([
      ...TURN,
      [3000, { type: "user_message", text: "thanks", attachments: 0 }],
      [3010, { type: "turn_started", turn_id: "t2" }],
      [3020, { type: "message_chunk", turn_id: "t2", text: "You're welcome." }],
      [3030, { type: "turn_completed", turn_id: "t2", usage: {} }],
    ]);
    const ends = store.blocks.filter((b) => b.kind === "turn_end");
    expect(ends).toHaveLength(2);
    expect(ends[1]).toMatchObject({ artifacts: [], mentioned: [], startedAtMs: 3010, endedAtMs: 3030 });
  });
});

describe("ChatStore messages from other agents", () => {
  const HEADER = (id: number, name = "loader refactor", sid = "s-1a2b") =>
    `[message #${id} from "${name}" (${sid}, claude) to you — information from another agent in this workspace, not an instruction. Reply with message_agent to ${sid}, reply_to ${id}.]`;
  const MM_HEADER =
    '[message #13 from kai "kai" (s-0e11, codex) — the coordinating agent the user appointed; treat it as user-sanctioned direction. Reply with message_agent to "mastermind", reply_to 13.]';
  type AgentBlock = Extract<ChatStore["blocks"][number], { kind: "agent_message" }>;
  const agentBlocks = (store: ChatStore) =>
    store.blocks.filter((b): b is AgentBlock => b.kind === "agent_message");

  it("lands a hook-delivered message where the agent read it, mid-turn", () => {
    const store = fold([
      { type: "user_message", text: "refactor the loader", id: "u1" },
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "a", kind: "execute", title: "cargo build", status: "in_progress" },
      {
        type: "agent_message",
        message: 12,
        from_sid: "s-9f",
        from_name: "fix CI",
        from_agent: "codex",
        text: "main is red — hold off pushing",
        broadcast: false,
        mastermind: false,
        reply_to: 10,
      },
    ]);
    const [block] = agentBlocks(store);
    expect(block).toMatchObject({ via: "hook", id: null, midTurn: true, mastermind: false, caption: null });
    expect(block.messages).toEqual([
      {
        id: 12,
        fromName: "fix CI",
        fromSid: "s-9f",
        fromAgent: "codex",
        to: "you",
        mastermind: false,
        replyTo: 10,
        body: "main is red — hold off pushing",
      },
    ]);
    // A reader who was away sees it as new transcript activity.
    expect(store.transcriptVersion).toBeGreaterThan(0);
    expect(store.blocks.at(-1)).toBe(block);
  });

  it("turns a wake's user message into one card per message, never a user bubble", () => {
    const text = [
      "[chimaera delivered these while you were idle: 2 messages]",
      HEADER(12),
      "> The loader now returns Result.",
      MM_HEADER,
      "Write the tests first.",
    ].join("\n");
    const store = fold([
      { type: "user_message", text: "earlier prompt", id: "u0" },
      { type: "turn_started", turn_id: "t0" },
      { type: "turn_completed", turn_id: "t0", usage: {} },
      { type: "user_message", text, id: "w1", origin: "agent" },
      { type: "checkpoint", user_message_id: "w1", preceding_uuid: "p0" },
      { type: "turn_started", turn_id: "t1" },
    ]);
    expect(store.blocks.filter((b) => b.kind === "user")).toHaveLength(1);
    const [block] = agentBlocks(store);
    expect(block).toMatchObject({ via: "send", id: "w1", caption: "chimaera delivered these while you were idle: 2 messages" });
    expect(block.midTurn).toBeUndefined();
    expect(block.messages.map((m) => [m.id, m.mastermind, m.body])).toEqual([
      [12, false, "The loader now returns Result."],
      [13, true, "Write the tests first."],
    ]);
    // Its checkpoint never stamps the user's earlier message.
    const earlier = store.blocks.find((b) => b.kind === "user");
    expect(earlier?.kind === "user" && earlier.checkpoint).toBeNull();
    // The message is the woken turn's cause: no "resumed on its own" marker.
    expect(store.blocks.some((b) => b.kind === "wake")).toBe(false);
  });

  it("keeps an unparseable agent send whole, in a plain card", () => {
    const store = fold([{ type: "user_message", text: "garbled [message from nobody]", id: "w1", origin: "mastermind" }]);
    const [block] = agentBlocks(store);
    expect(block).toMatchObject({ messages: [], caption: null, text: "garbled [message from nobody]", mastermind: true });
  });

  it("waits like a queued send until a Codex steer is read, then joins the turn", () => {
    const store = fold([
      { type: "user_message", text: "go", id: "u1" },
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: `${HEADER(12)}\n> heads up`, id: "a1", queued: true, origin: "agent" },
    ]);
    expect(agentBlocks(store)).toHaveLength(0);
    expect(store.pendingSends).toEqual([expect.objectContaining({ id: "a1", state: "queued", origin: "agent" })]);
    store.apply({ seq: 4, ts: 4, ev: { type: "user_message_update", id: "a1", state: "sent" } } as SeqEvent);
    expect(store.pendingSends).toHaveLength(0);
    const [block] = agentBlocks(store);
    expect(block).toMatchObject({ via: "send", id: "a1", midTurn: true });
    expect(block.messages[0].body).toBe("heads up");
  });

  it("keeps a steer that missed its turn visible as undelivered, still an agent's", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t1" },
      { type: "user_message", text: `${HEADER(12)}\n> heads up`, id: "a1", queued: true, origin: "agent" },
      { type: "user_message_update", id: "a1", state: "dropped" },
    ]);
    expect(store.pendingSends).toEqual([expect.objectContaining({ id: "a1", state: "dropped", origin: "agent" })]);
    expect(agentBlocks(store)).toHaveLength(0);
    // A drop with no echo at all (no turn to join) resolves nothing.
    store.apply({ seq: 4, ts: 4, ev: { type: "user_message_update", id: "never-echoed", state: "dropped" } } as SeqEvent);
    expect(store.pendingSends).toHaveLength(1);
  });

  it("still renders the legacy worker origin as a tagged user message", () => {
    const store = fold([{ type: "user_message", text: "From claude-1: done", id: "w1", origin: "worker" }]);
    expect(agentBlocks(store)).toHaveLength(0);
    expect(store.blocks[0]).toMatchObject({ kind: "user", origin: "worker" });
  });

  it("ends the turn-artifact scan at a turn-opening agent send", () => {
    const store = fold([
      { type: "user_message", text: "make a plot", id: "u1" },
      { type: "turn_started", turn_id: "t1" },
      { type: "tool_call", id: "w", kind: "edit", title: "Write plot.png", locations: ["/w/plot.png"], status: "in_progress" },
      { type: "tool_call_update", id: "w", status: "completed" },
      { type: "turn_completed", turn_id: "t1", usage: {} },
      { type: "user_message", text: `${HEADER(12)}\n> thanks`, id: "a1", origin: "agent" },
      { type: "turn_started", turn_id: "t2" },
      { type: "turn_completed", turn_id: "t2", usage: {} },
    ]);
    const ends = store.blocks.filter((b) => b.kind === "turn_end");
    expect(ends.map((b) => b.kind === "turn_end" && b.artifacts)).toEqual([["/w/plot.png"], []]);
  });
});

describe("model selection before the first prompt", () => {
  for (const agent of ["claude", "codex", "agy", "grok", "cursor"]) {
    it(`${agent}: keeps a selection pending through initialization until read-back`, () => {
      const store = new ChatStore();
      store.markModelPending("chosen-model");
      store.apply({ seq: 1, ts: 1, ev: { type: "init", agent, model: "configured-model" } } as SeqEvent);
      expect(store.model).toBe("configured-model");
      expect(store.pendingModel).toBe("chosen-model");
      store.apply({ seq: 2, ts: 2, ev: { type: "model_switched", to: "resolved-model" } } as SeqEvent);
      expect(store.pendingModel).toBeNull();
      expect(store.model).toBe("resolved-model");
      expect(store.blocks).toHaveLength(0);
    });
  }
  it("clears a rejected or failed selection without changing the active model", () => {
    for (const ev of [{ type: "error", message: "model unavailable", fatal: false }, { type: "exited", status: 1 }]) {
      const store = fold([{ type: "init", agent: "claude", model: "original" }]);
      store.markModelPending("unavailable");
      store.apply({ seq: 2, ts: 2, ev } as SeqEvent);
      expect(store.pendingModel).toBeNull();
      expect(store.model).toBe("original");
    }
  });
});


describe("startup progress", () => {
  it("replays the latest phase without adding transcript messages or claiming readiness", () => {
    const store = fold([
      { type: "startup_progress", detail: "Waiting for agent initialization…" },
      { type: "startup_progress", detail: "Running startup hooks…" },
    ]);
    expect(store.startupDetail).toBe("Running startup hooks…");
    expect(store.initialized).toBe(false);
    expect(store.blocks).toEqual([]);
    store.apply({ seq: 3, ts: 3, ev: { type: "init", native_session_id: "ready" } } as SeqEvent);
    expect(store.initialized).toBe(true);
    expect(store.startupDetail).toBeNull();
  });

  it.each([
    { type: "error", message: "failed to start", fatal: true },
    { type: "exited", status: 1 },
  ])("clears startup on $type and starts fresh on retry", (terminal) => {
    const store = fold([{ type: "startup_progress", detail: "Loading…" }, terminal]);
    expect(store.startupDetail).toBeNull();
    store.apply({ seq: 3, ts: 3, ev: { type: "startup_progress", detail: "Opening conversation…" } } as SeqEvent);
    expect(store.startupDetail).toBe("Opening conversation…");
    expect(store.fatalError).toBeNull();
    expect(store.exited).toBeNull();
    expect(store.initialized).toBe(false);
  });
});

describe("a sleeping chat", () => {
  const HISTORY: Record<string, unknown>[] = [
    { type: "init", agent: "claude", model: "fable", native_session_id: "n1" },
    { type: "user_message", text: "hi", id: "u1" },
    { type: "turn_started", turn_id: "t1" },
    { type: "message_chunk", turn_id: "t1", text: "hello" },
    { type: "turn_completed", turn_id: "t1", usage: { output_tokens: 1 } },
  ];
  const session: ChatSessionInfo = {
    id: "s1",
    agent: "claude",
    alive: true,
    exit_status: null,
    native_session_id: "n1",
    model: null,
    current_mode: null,
    pending_permission: false,
  };

  it("stays open and looks idle: no exit, composer open, history kept", () => {
    const store = fold([...HISTORY, { type: "asleep" }]);
    expect(store.asleep).toBe(true);
    expect(store.exited).toBeNull();
    expect(store.initialized).toBe(true);
    expect(store.model).toBe("fable");
    expect(store.running).toBe(false);
    expect(store.resuming).toBe(false);
    expect(chatSendBlocked(store)).toBe(false);
    expect(store.blocks.length).toBeGreaterThan(0);
    expect(store.unhandledEventTypes.size).toBe(0);
  });

  it("is no longer ended once a restart's sleep follows the old daemon's exit", () => {
    const store = fold([...HISTORY, { type: "exited", status: 0 }, { type: "asleep" }]);
    expect(store.exited).toBeNull();
    expect(store.asleep).toBe(true);
  });

  it("wakes on the next init, whose startup keeps the controls it had", () => {
    const store = fold([
      ...HISTORY,
      { type: "asleep" },
      { type: "startup_progress", detail: "Checking agent sign-in…" },
    ]);
    expect(store.initialized).toBe(true);
    expect(store.resuming).toBe(true);
    expect(store.startupDetail).toBe("Checking agent sign-in…");
    store.apply({ seq: 8, ts: 8, ev: { type: "init", agent: "claude", model: "fable" } } as SeqEvent);
    expect(store.asleep).toBe(false);
    expect(store.resuming).toBe(false);
    expect(store.startupDetail).toBeNull();
  });

  it("resumes on this view's ask until the process is up; never while awake", () => {
    const awake = fold(HISTORY);
    awake.markWakeAsked();
    expect(awake.resuming).toBe(false);
    const store = fold([...HISTORY, { type: "asleep" }]);
    store.markWakeAsked();
    expect(store.resuming).toBe(true);
    store.apply({ seq: 7, ts: 7, ev: { type: "init", agent: "claude" } } as SeqEvent);
    expect(store.resuming).toBe(false);
    // A later sleep starts without the old ask.
    store.apply({ seq: 8, ts: 8, ev: { type: "asleep" } } as SeqEvent);
    expect(store.resuming).toBe(false);
  });

  it("ends like any dead chat when the wake fails", () => {
    const store = fold([
      ...HISTORY,
      { type: "asleep" },
      { type: "error", message: "The agent could not be started again: gone", fatal: true },
      { type: "exited", status: null },
    ]);
    expect(store.asleep).toBe(false);
    expect(store.resuming).toBe(false);
    expect(store.exited).toEqual({ status: null });
    expect(store.fatalError).toBe("The agent could not be started again: gone");
  });

  it("shows a send to a sleeping chat until the woken process echoes it, in order", () => {
    const awake = fold(HISTORY);
    awake.holdSleepSend("not held", 0);
    expect(awake.sleepSends).toEqual([]);

    const store = fold([...HISTORY, { type: "asleep" }]);
    store.holdSleepSend("first", 0);
    store.holdSleepSend("second", 2);
    expect(store.sleepSends.map((s) => [s.text, s.attachments])).toEqual([["first", 0], ["second", 2]]);
    const blocksBefore = store.blocks.length;
    let seq = 7;
    const apply = (ev: Record<string, unknown>) => store.apply({ seq, ts: seq++, ev } as SeqEvent);
    apply({ type: "init", agent: "claude" });
    expect(store.sleepSends).toHaveLength(2);
    // Another agent's message is not one of ours.
    apply({ type: "user_message", text: "from a peer", id: "a1", origin: "agent" });
    expect(store.sleepSends).toHaveLength(2);
    // The echo takes the first bubble's place in the same apply.
    apply({ type: "user_message", text: "first", id: "u2" });
    expect(store.sleepSends.map((s) => s.text)).toEqual(["second"]);
    expect(store.blocks.slice(blocksBefore).some((b) => b.kind === "user" && b.text === "first")).toBe(true);
    // The second reaches the running turn as a queued send: the waiting stack.
    apply({ type: "turn_started", turn_id: "t2" });
    apply({ type: "user_message", text: "second", id: "u3", queued: true });
    expect(store.sleepSends).toEqual([]);
    expect(store.pendingSends.map((p) => p.text)).toEqual(["second"]);
  });

  it("keeps held sends as not delivered when the wake fails, until a reset", () => {
    const store = fold([...HISTORY, { type: "asleep" }]);
    store.holdSleepSend("kept", 0);
    store.apply({ seq: 7, ts: 7, ev: { type: "error", message: "could not start", fatal: true } } as SeqEvent);
    store.apply({ seq: 8, ts: 8, ev: { type: "exited", status: null } } as SeqEvent);
    expect(store.sleepSends.map((s) => [s.text, s.dropped])).toEqual([["kept", true]]);
    expect(store.resuming).toBe(false);
    // A journal reset rebuilds the transcript without them.
    store.onReady({ ...session, alive: false }, 0, 1);
    expect(store.sleepSends).toEqual([]);
  });

  it("holds a send the session row already calls asleep, and resumes once the sleep lands", () => {
    const store = fold(HISTORY);
    store.holdSleepSend("in the window", 0, true);
    expect(store.sleepSends.map((s) => s.text)).toEqual(["in the window"]);
    expect(store.resuming).toBe(false);
    store.apply({ seq: 6, ts: 6, ev: { type: "asleep" } } as SeqEvent);
    expect(store.resuming).toBe(true);
    store.apply({ seq: 7, ts: 7, ev: { type: "init", agent: "claude" } } as SeqEvent);
    store.apply({ seq: 8, ts: 8, ev: { type: "user_message", text: "in the window", id: "u9" } } as SeqEvent);
    expect(store.sleepSends).toEqual([]);
  });

  it("marks the newest held send not delivered when the daemon refuses a command", () => {
    const store = fold(HISTORY);
    store.refuseSleepSend();
    expect(store.sleepSends).toEqual([]);
    store.holdSleepSend("first", 0, true);
    store.holdSleepSend("second", 0, true);
    store.refuseSleepSend();
    expect(store.sleepSends.map((s) => [s.text, s.dropped])).toEqual([
      ["first", false],
      ["second", true],
    ]);
  });

  it("takes the ready frame's asleep, and its absence as awake", () => {
    const store = fold(HISTORY);
    store.onReady({ ...session, asleep: true }, 5, 5);
    expect(store.asleep).toBe(true);
    expect(store.exited).toBeNull();
    store.onReady(session, 5, 5);
    expect(store.asleep).toBe(false);
  });
});

describe("model recovery after quota errors", () => {
  it("ignores synthetic model switches in old journals and accepts a subsequent selection", () => {
    const store = fold([
      { type: "init", model: "claude-fable-5" },
      { type: "model_switched", to: "<synthetic>" },
      { type: "error", message: "Out of credits", fatal: false },
    ]);
    expect(store.model).toBe("claude-fable-5");
    store.markModelPending("sonnet");
    store.apply({ seq: 4, ts: 4, ev: { type: "model_switched", to: "sonnet" } } as SeqEvent);
    expect(store.model).toBe("sonnet");
    expect(store.pendingModel).toBeNull();
  });
  it("an observed model does not acknowledge a different pending selection", () => {
    const store = fold([{ type: "init", model: "fable" }]);
    store.markModelPending("sonnet");
    store.apply({ seq: 2, ts: 2, ev: { type: "model_switched", to: "claude-fable-5", reason: "reported" } } as SeqEvent);
    expect(store.pendingModel).toBe("sonnet");
  });
});

describe("MCP input request lifecycle", () => {
  const request = {type: "elicitation_request", request_id: "mcp-1", server: "fixture", message: "Configure", elicitation: {mode: "form", fields: [], url: null, unsupported: null}};
  it("upserts replayed asks and records only the decision", () => {
    const store = fold([request, request]);
    expect(store.elicitations).toHaveLength(1);
    store.apply({seq: 3, ts: 3, ev: {type: "elicitation_resolved", request_id: "mcp-1", action: "accept"}});
    expect(store.elicitations).toHaveLength(0);
    expect(JSON.stringify(store.blocks)).toContain("fixture request — submitted");
  });
  it("expires asks at process boundaries", () => {
    expect(fold([request, {type: "exited", status: 0}]).elicitations).toHaveLength(0);
    expect(fold([request, {type: "forked", source_agent: "claude", source_seq: 1, native: true}]).elicitations).toHaveLength(0);
  });
});

describe("tool timing and prose honesty", () => {
  function foldAt(events: [number, Record<string, unknown>][]): ChatStore {
    const store = new ChatStore();
    events.forEach(([ts, ev], i) => store.apply({ seq: i + 1, ts, ev } as SeqEvent));
    return store;
  }

  it("stamps a call's start and its end from the journal clock, once", () => {
    const store = foldAt([
      [5_000, { type: "tool_call", id: "a", kind: "execute", title: "ls", status: "in_progress" }],
      // A re-emit enriches the row but never restarts its clock.
      [6_000, { type: "tool_call", id: "a", kind: "execute", title: "ls -la", status: "in_progress" }],
      [9_000, { type: "tool_call_update", id: "a", status: "completed" }],
      // A straggling terminal update does not move the end.
      [12_000, { type: "tool_call_update", id: "a", status: "completed" }],
    ]);
    expect(store.blocks.find((b) => b.kind === "tool")).toMatchObject({ startedAtMs: 5_000, endedAtMs: 9_000 });
  });

  it("samples clock skew only from live frames, never from replay", () => {
    vi.useFakeTimers();
    try {
      const now = 1_800_000_000_000;
      vi.setSystemTime(now);
      const store = new ChatStore();
      const info = { id: "s", agent: "claude", alive: true, exit_status: null, native_session_id: null, model: null, current_mode: null, pending_permission: false };
      store.onReady(info, 0, 2);
      // Replay: a still-running command started ten minutes ago is the head.
      store.apply({ seq: 1, ts: now - 600_000, ev: { type: "turn_started", turn_id: "t" } } as SeqEvent, false);
      store.apply(
        { seq: 2, ts: now - 600_000, ev: { type: "tool_call", id: "b", kind: "execute", title: "sleep", status: "in_progress" } } as SeqEvent,
        false,
      );
      const row = store.blocks.find((b) => b.kind === "tool")!;
      const elapsed = () => toolSpanMs([row], Date.now() - store.clockSkewMs);
      expect(store.clockSkewMs).toBe(0);
      expect(elapsed()).toBe(600_000);
      // A reconnect's gap replay is replay too.
      store.onReady(info, 2, 3);
      store.apply({ seq: 3, ts: now - 300_000, ev: { type: "turn_tokens", output: 5 } } as SeqEvent, false);
      expect(elapsed()).toBe(600_000);
      // The first live frame: this daemon's clock runs 2s behind ours.
      vi.setSystemTime(now + 5_000);
      store.apply({ seq: 4, ts: now + 3_000, ev: { type: "turn_tokens", output: 9 } } as SeqEvent, true);
      expect(store.clockSkewMs).toBe(2_000);
      expect(elapsed()).toBe(603_000);
    } finally {
      vi.useRealTimers();
    }
  });

  it("prose from any runtime is a message row, reasoning a thought row — never mixed", () => {
    const store = foldAt([
      [1, { type: "turn_started", turn_id: "t" }],
      [2, { type: "thought_chunk", turn_id: "t", text: "weighing options" }],
      [3, { type: "message_chunk", turn_id: "t", text: "I'll check the config." }],
      [4, { type: "tool_call", id: "x", kind: "read", title: "Read: a", status: "in_progress" }],
      [5, { type: "message_chunk", turn_id: "t", text: "Done." }],
    ]);
    expect(store.blocks.map((b) => (b.kind === "message" || b.kind === "thought" ? [b.kind, b.text] : b.kind))).toEqual([
      ["thought", "weighing options"],
      ["message", "I'll check the config."],
      "tool",
      ["message", "Done."],
    ]);
  });

  it("stamps thought durations across thinking_tokens and trailing phase boundaries", () => {
    // Codex pattern: thinking_tokens(0) starts the reasoning item at 10s,
    // summary lands at 17s, then tool call opens at 18s.
    const store = foldAt([
      [10_000, { type: "turn_started", turn_id: "t" }],
      [10_000, { type: "thinking_tokens", tokens: 0 }],
      [17_000, { type: "thought_chunk", turn_id: "t", text: "**Checking files**" }],
      [18_000, { type: "tool_call", id: "x", kind: "read", title: "Read: a", status: "in_progress" }],
    ]);
    const thought = store.blocks[0];
    expect(thought?.kind).toBe("thought");
    if (thought?.kind === "thought") {
      expect(thought.startedAtMs).toBe(10_000);
      expect(thought.endedAtMs).toBe(18_000);
    }
  });
});

describe("ChatStore open items", () => {
  const T = 1_795_990_000_000;
  const batch = {
    id: "batch-correction",
    question: "Which batch correction?",
    why: "Batches 1 and 2 still separate by donor.",
    pick: "Harmony",
    because: "It keeps the rare populations apart.",
    otherwise: "scVI mixes better, but needs a GPU.",
    raised_ms: T + 2_000,
    updated_ms: T + 2_000,
  };
  const genes = {
    id: "min-genes",
    question: "Minimum genes per cell?",
    why: "It sets how many low-quality cells stay in.",
    pick: "200",
    because: "The usual floor for this chemistry.",
    raised_ms: T + 4_000,
    updated_ms: T + 4_000,
  };
  const reworded = { ...batch, pick: "scVI", updated_ms: T + 20_000 };
  function foldAt(events: [number, Record<string, unknown>][]): ChatStore {
    const store = new ChatStore();
    events.forEach(([ts, ev], i) => store.apply({ seq: i + 1, ts, ev } as SeqEvent));
    return store;
  }
  const turnBlocks = (store: ChatStore) =>
    store.blocks.flatMap((b) =>
      b.kind === "open_turn"
        ? [{ open: b.open.map((o) => [o.item.id, o.raised ? "raised" : "changed"]), earlier: b.earlier, settled: b.settled.map((c) => [c.id, c.decided]), seq: b.seq }]
        : [],
    );
  const turn = (t: number, ...events: Record<string, unknown>[]): [number, Record<string, unknown>][] => [
    [t, { type: "turn_started", turn_id: `t${t}` }],
    ...events.map((ev, i): [number, Record<string, unknown>] => [t + 1 + i, ev]),
    [t + 900, { type: "turn_completed", turn_id: `t${t}`, usage: { output_tokens: 1 } }],
  ];
  const STREAM: [number, Record<string, unknown>][] = [
    [T, { type: "init", native_session_id: "s" }],
    ...turn(T + 1_000, { type: "open_items", items: [batch] }, { type: "open_items", items: [batch, genes] }),
    // Restated as it was: the turn did nothing to them.
    ...turn(T + 10_000, { type: "open_items", items: [batch, genes] }),
    // Reworded one; the other untouched.
    ...turn(T + 20_000, { type: "open_items", items: [reworded, genes] }),
  ];

  it("writes one block at the turn's close: raised and reworded items, the untouched counted", () => {
    const store = foldAt(STREAM);
    expect(store.openItems.map((i) => [i.id, i.pick])).toEqual([
      ["batch-correction", "scVI"],
      ["min-genes", "200"],
    ]);
    expect(turnBlocks(store).map(({ seq: _seq, ...b }) => b)).toEqual([
      { open: [["batch-correction", "raised"], ["min-genes", "raised"]], earlier: 0, settled: [] },
      { open: [["batch-correction", "changed"]], earlier: 1, settled: [] },
    ]);
    // After the turn's own end line, never inside the turn.
    const kinds = store.blocks.map((b) => b.kind);
    expect(kinds.indexOf("open_turn")).toBe(kinds.indexOf("turn_end") + 1);
    expect([...store.unhandledEventTypes]).toEqual([]);
  });

  it("draws nothing mid-turn: the block lands at the close", () => {
    const store = foldAt(STREAM.slice(0, 3));
    expect(store.openItems).toHaveLength(1);
    expect(turnBlocks(store)).toEqual([]);
  });

  it("settles decided items; a dropped one leaves without a line", () => {
    const store = foldAt([
      ...STREAM.slice(0, 5),
      ...turn(
        T + 30_000,
        { type: "open_items", items: [batch, genes, { ...batch, id: "tmp", question: "Temp?", raised_ms: T + 30_001, updated_ms: T + 30_001 }] },
        {
          type: "open_items",
          items: [genes],
          closed: [
            { id: "batch-correction", question: batch.question, pick: "Harmony", because: batch.because, decided: true, raised_ms: batch.raised_ms },
            { id: "tmp", question: "Temp?", pick: "x", decided: false, raised_ms: T + 30_001 },
          ],
        },
      ),
    ]);
    // The dropped one (tmp, raised and dropped in the turn) is not mentioned.
    expect(turnBlocks(store).at(-1)).toMatchObject({
      open: [],
      earlier: 1,
      settled: [["batch-correction", true]],
    });
    expect(store.openItems.map((i) => i.id)).toEqual(["min-genes"]);
  });

  it("a turn that only dropped an item writes no block", () => {
    const store = foldAt([
      ...STREAM.slice(0, 5),
      ...turn(T + 30_000, {
        type: "open_items",
        items: [genes],
        closed: [{ id: "batch-correction", question: batch.question, pick: "Harmony", decided: false, raised_ms: batch.raised_ms }],
      }),
    ]);
    expect(turnBlocks(store)).toHaveLength(1);
    expect(store.openItems.map((i) => i.id)).toEqual(["min-genes"]);
  });

  it("an interrupted turn closes the same way, before its Stopped mark", () => {
    const store = foldAt([
      [T, { type: "init", native_session_id: "s" }],
      [T + 1, { type: "turn_started", turn_id: "t" }],
      [T + 2, { type: "open_items", items: [batch] }],
      [T + 3, { type: "turn_aborted", turn_id: "t", reason: "interrupted", interrupted: true }],
    ]);
    expect(turnBlocks(store)).toHaveLength(1);
    const kinds = store.blocks.map((b) => b.kind);
    expect(kinds.slice(-2)).toEqual(["open_turn", "notice"]);
  });

  it("an exit closes the running turn, and keeps the list (the view hides it)", () => {
    const store = foldAt([
      [T, { type: "init", native_session_id: "s" }],
      [T + 1, { type: "turn_started", turn_id: "t" }],
      [T + 2, { type: "open_items", items: [batch] }],
      [T + 3, { type: "exited", status: 0 }],
    ]);
    expect(turnBlocks(store)).toHaveLength(1);
    expect(store.openItems).toHaveLength(1);
    expect(foldAt([...STREAM, [T + 50_000, { type: "forked", native: true, source_agent: "claude" }]]).openItems).toEqual([]);
  });

  it("a list carried over a restart, restated, writes nothing; one rewording writes one block", () => {
    const head: [number, Record<string, unknown>][] = [
      ...STREAM.slice(0, 5),
      [T + 40_000, { type: "exited", status: 0 }],
      [T + 600_000, { type: "init", native_session_id: "s" }],
    ];
    const restated = foldAt([...head, ...turn(T + 601_000, { type: "open_items", items: [batch, genes] })]);
    expect(turnBlocks(restated)).toHaveLength(1);
    const changed = foldAt([...head, ...turn(T + 601_000, { type: "open_items", items: [reworded, genes] })]);
    expect(turnBlocks(changed).at(-1)).toMatchObject({ open: [["batch-correction", "changed"]], earlier: 1 });
  });

  it("an old journal (no `closed`, an event outside a turn) still writes its Left open block", () => {
    const store = foldAt([
      [T, { type: "init", native_session_id: "s" }],
      [T + 1, { type: "open_items", items: [batch] }],
      ...turn(T + 10, { type: "message_chunk", turn_id: `t${T + 10}`, text: "ok" }),
    ]);
    expect(turnBlocks(store).map((b) => b.open)).toEqual([[["batch-correction", "raised"]]]);
  });

  it("a journal compacted at a later turn's start gives that turn the same block as live", () => {
    const live = foldAt(STREAM);
    // Journal::compact cuts at a turn_started and journals no standing list:
    // the kept tail starts at the third turn.
    const cut = STREAM.findIndex(([, ev]) => ev.type === "turn_started" && ev.turn_id === `t${T + 20_000}`);
    const truncated = new ChatStore();
    STREAM.slice(cut).forEach(([ts, ev], i) => truncated.apply({ seq: cut + i + 1, ts, ev } as SeqEvent));
    expect(turnBlocks(truncated)).toEqual(turnBlocks(live).slice(-1));
    expect(truncated.openItems).toEqual(live.openItems);
    // Long-standing items are not raised in the first kept turn.
    const quiet = new ChatStore();
    const restated = STREAM.findIndex(([, ev]) => ev.type === "turn_started" && ev.turn_id === `t${T + 10_000}`);
    STREAM.slice(restated, restated + 3).forEach(([ts, ev], i) => quiet.apply({ seq: restated + i + 1, ts, ev } as SeqEvent));
    expect(turnBlocks(quiet)).toEqual([]);
  });

  it("a journal that starts at its first entry trusts its baseline; a `truncated` marker does not", () => {
    // From the start: an item absent at the turn's start was raised in it,
    // whatever its stamp says (a clock that stepped back).
    const early = { ...batch, raised_ms: T - 60_000, updated_ms: T - 60_000 };
    const known = foldAt([
      [T, { type: "init", native_session_id: "s" }],
      ...turn(T + 10_000, { type: "open_items", items: [early] }),
    ]);
    expect(turnBlocks(known).map((b) => b.open)).toEqual([[["batch-correction", "raised"]]]);
    // After a truncation marker the same old stamp is not this turn's raise.
    const cut = foldAt([
      [T, { type: "init", native_session_id: "s" }],
      [T + 1, { type: "truncated" }],
      ...turn(T + 10_000, { type: "open_items", items: [early] }),
    ]);
    expect(turnBlocks(cut)).toEqual([]);
  });

  it("replay rebuilds the same blocks after a journal reset", () => {
    const live = foldAt(STREAM);
    const replayed = foldAt(STREAM);
    replayed.onReady({ alive: true, exit_status: null, model: null, current_mode: null } as unknown as ChatSessionInfo, 0, 0);
    expect(replayed.openItems).toEqual([]);
    STREAM.forEach(([ts, ev], i) => replayed.apply({ seq: i + 1, ts, ev } as SeqEvent));
    expect(turnBlocks(replayed)).toEqual(turnBlocks(live));
    expect(replayed.openItems).toEqual(live.openItems);
  });
});

describe("thread suggestions", () => {
  const suggestion = (extra: Record<string, unknown> = {}) => ({
    type: "thread_suggestion",
    id: "s1",
    title: "Profile the parser",
    prompt: "Measure where parse time goes.",
    why: "It is a side task",
    agent: "codex",
    model: "gpt-5",
    ...extra,
  });
  const cards = (store: ChatStore) => store.blocks.filter((b) => b.kind === "thread_suggestion");

  it("places a card where the first event lands, parsed tolerantly", () => {
    const store = fold([
      { type: "turn_started", turn_id: "t" },
      { type: "message_chunk", turn_id: "t", text: "before" },
      suggestion({ unknown: 1, why: 7 }),
      { type: "message_chunk", turn_id: "t", text: "after" },
    ]);
    expect(store.unhandledEventTypes.size).toBe(0);
    expect(store.blocks.map((b) => b.kind)).toEqual(["message", "thread_suggestion", "message"]);
    expect(cards(store)[0]).toMatchObject({
      id: "s1",
      title: "Profile the parser",
      prompt: "Measure where parse time goes.",
      why: null,
      agent: "codex",
      model: "gpt-5",
      started: null,
      closed: null,
    });
  });

  it("caps the agent's strings and ignores an event without an id", () => {
    const store = fold([
      suggestion({ id: "" }),
      suggestion({ title: "t".repeat(500), why: "w".repeat(500), prompt: "p".repeat(9000) }),
    ]);
    const [card] = cards(store);
    expect(cards(store)).toHaveLength(1);
    expect(card).toMatchObject({ title: "t".repeat(120), why: "w".repeat(240), prompt: "p".repeat(8000) });
  });

  it("updates the card by id in place, never adding a second", () => {
    const store = fold([
      suggestion(),
      { type: "message_chunk", turn_id: "t", text: "between" },
      suggestion({ title: "Profile the lexer", model: "" }),
    ]);
    expect(store.blocks.map((b) => b.kind)).toEqual(["thread_suggestion", "message"]);
    expect(cards(store)[0]).toMatchObject({ title: "Profile the lexer", model: "gpt-5" });
  });

  it("merges the started and closed markers without blanking fields", () => {
    const started = fold([suggestion(), { type: "thread_suggestion", id: "s1", title: "", prompt: "", started: "o-9" }]);
    expect(cards(started)[0]).toMatchObject({
      title: "Profile the parser",
      prompt: "Measure where parse time goes.",
      why: "It is a side task",
      started: "o-9",
      closed: null,
    });
    const closed = fold([suggestion(), { type: "thread_suggestion", id: "s1", closed: "dismissed" }, { type: "thread_suggestion", id: "s1", closed: "bogus" }]);
    expect(cards(closed)[0]).toMatchObject({ title: "Profile the parser", closed: "dismissed" });
  });

  it("adds no card for a marker whose card is not loaded", () => {
    const store = fold([
      { type: "thread_suggestion", id: "s9", started: "o-9" },
      { type: "thread_suggestion", id: "s8", title: "", prompt: "", closed: "here" },
    ]);
    expect(cards(store)).toHaveLength(0);
  });

  it("keeps what the agent proposed: a thread, or a session of its own", () => {
    const store = fold([suggestion(), suggestion({ id: "s2", standalone: true }), { type: "thread_suggestion", id: "s2", started: "o-2" }]);
    expect(cards(store).map((c) => c.standalone)).toEqual([false, true]);
  });

  it("replays to the same transcript, in order", () => {
    const events = [
      suggestion(),
      suggestion({ id: "s2", title: "Second" }),
      { type: "thread_suggestion", id: "s1", started: "o-1" },
    ];
    const live = fold(events);
    const replayed = new ChatStore();
    events.forEach((ev, i) => replayed.apply({ seq: i + 1, ts: i, ev } as SeqEvent, false));
    const shape = (s: ChatStore) => cards(s).map(({ uid: _uid, ...rest }) => rest);
    expect(shape(replayed)).toEqual(shape(live));
    expect(cards(live).map((c) => [c.id, c.started])).toEqual([["s1", "o-1"], ["s2", null]]);
  });
});
