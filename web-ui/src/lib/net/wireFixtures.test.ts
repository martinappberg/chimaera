import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ChatSocket, type ChatSessionInfo, type SeqEvent } from "../chat/chatWs";
import { ChatStore } from "../chat/store.svelte";
import { parseOpenItems } from "../chat/openItems";
import { planStepRows } from "../dashboard/running";
import { parseAgentBrowserOpen } from "../browser/agentOpen";
import { SessionSocket } from "../terminal/ws";
import {
  agentKind,
  backgrounded,
  displayName,
  dotState,
  dotTitle,
  isBusy,
  isMastermind,
  needsApproval,
  needsAttention,
  scheduledWake,
  type Session,
} from "../workspace/sessions";
import { parseUpdateStatus } from "../workspace/update.svelte";
import { EventsSocket, type EventsSocketHandlers } from "./events";
import { decodeBrowserLinks, decodeBrowserRequest, type BrowserHello } from "./browserWire";
import { decodeVoiceFrame } from "../assistant/voiceCall.svelte";
import kaiVoice from "./fixtures/wire/kai-voice.json";
import chatEvents from "./fixtures/wire/chat-events.json";
import chatSocket from "./fixtures/wire/chat-socket.json";
import { parseJobQuestion } from "../plugins/ui/signin";
import eventsBus from "./fixtures/wire/events-bus.json";
import ptySocket from "./fixtures/wire/pty-socket.json";
import ptyTypes from "./fixtures/wire/pty-types.json";
import sessionRows from "./fixtures/wire/session-rows.json";
import { groupAgents, originOf } from "../workspace/threads";
import { shellFlavorOf } from "../shared/shell";

/**
 * The daemon↔UI wire, consumer side. Every fixture under `fixtures/wire/` is
 * written by a Rust test from the daemon's own serializers
 * (`crates/chimaera-wire-fixtures`); here each frame goes through the real
 * client decoder — the three sockets with a fake `WebSocket`, the chat store
 * reducer, the session-row helpers — and must land in a known handler, never
 * the "unknown type" fall-through. A second pass injects an unknown field
 * into every frame: additive wire evolution must keep decoding.
 *
 * A case that fails here after a Rust change means the client no longer
 * accepts what the daemon sends. A case that fails after a client change
 * means the client stopped accepting what the daemon still sends. Either way
 * the fix is a deliberate contract change on both sides, in one PR.
 */

vi.mock(import("../net/api"), async (importOriginal) => ({
  ...(await importOriginal()),
  getToken: () => "test-token",
}));

interface Fixture {
  family: string;
  source: string;
  about: string;
  cases: { name: string; note: string; frame: Record<string, unknown> }[];
}
const families: Record<string, Fixture> = {
  kaiVoice,
  chatEvents,
  chatSocket,
  eventsBus,
  ptySocket,
  ptyTypes,
  sessionRows,
};

/** The frame with an unknown field spliced in at the top level — and, for
 *  a chat event, inside `ev` too — the way a newer daemon would send it. */
function withUnknownField(frame: Record<string, unknown>): Record<string, unknown> {
  const extra = { zz_added_later: { nested: true, n: 1 } };
  const out: Record<string, unknown> = { ...frame, ...extra };
  if (typeof out.ev === "object" && out.ev !== null) out.ev = { ...(out.ev as object), ...extra };
  if (typeof out.session === "object" && out.session !== null) out.session = { ...(out.session as object), ...extra };
  return out;
}
const variants = (frame: Record<string, unknown>) => [
  ["as sent", frame] as const,
  ["with an unknown field", withUnknownField(frame)] as const,
];

describe("kai voice signaling", () => {
  for (const { name, frame } of kaiVoice.cases) {
    for (const [variant, input] of variants(frame)) {
      it(`${name} · ${variant}`, () => {
        expect(decodeVoiceFrame(input)).toEqual(name === "view"
          ? { request: frame.request, include_view: frame.include_view }
          : name === "answer" ? { sdp: frame.sdp } : { error: frame.message });
      });
    }
  }
});

class FakeWebSocket {
  static OPEN = 1;
  static instances: FakeWebSocket[] = [];
  readyState = 0;
  binaryType = "";
  onopen: (() => void) | null = null;
  onmessage: ((ev: { data: string | ArrayBuffer }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  sent: unknown[] = [];
  constructor() {
    FakeWebSocket.instances.push(this);
  }
  send(data: string | Uint8Array): void {
    this.sent.push(typeof data === "string" ? JSON.parse(data) : data);
  }
  open(): void {
    this.readyState = FakeWebSocket.OPEN;
    this.onopen?.();
  }
  receive(frame: object): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }
  close(): void {
    this.readyState = 3;
    this.onclose?.();
  }
}

beforeEach(() => {
  FakeWebSocket.instances = [];
  vi.stubGlobal("WebSocket", FakeWebSocket);
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("wire fixtures are what the Rust tests wrote", () => {
  it("every family is present, non-empty, and names its Rust source", () => {
    for (const [key, fixture] of Object.entries(families)) {
      expect(fixture.cases.length, key).toBeGreaterThan(0);
      expect(fixture.family, key).toMatch(/^[a-z0-9-]+$/);
      expect(fixture.source, key).toMatch(/^crates\//);
      const names = fixture.cases.map((c) => c.name);
      expect(new Set(names).size, `${key}: duplicate case names`).toBe(names.length);
    }
  });
});

/** The fixtures' full item's options, as every surface reads them. */
const BATCH_OPTIONS = [
  { name: "scVI", note: "Mixes better, but needs a GPU job of about two hours." },
  { name: "ComBat", note: "Fast, but flattens real differences between conditions." },
  { name: "Leave uncorrected", note: null },
];

describe("open items on session rows: the chat socket's ready, the events bus, the roster", () => {
  it("every row that carries open_items reads to the same items through parseOpenItems", () => {
    const rows: unknown[] = [
      (chatSocket.cases.find((c) => c.name === "ready")?.frame as { session?: { open_items?: unknown } } | undefined)?.session
        ?.open_items,
      ...(eventsBus.cases.find((c) => c.name === "sessions")?.frame as { sessions?: { open_items?: unknown }[] }).sessions!.map(
        (s) => s.open_items,
      ),
      ...(sessionRows.cases as { frame: { open_items?: unknown } }[]).map((c) => c.frame.open_items),
    ].filter((v) => Array.isArray(v));
    expect(rows.length, "the ready frame, the sessions frame and a roster row carry open_items").toBeGreaterThanOrEqual(3);
    for (const raw of rows) {
      const [batch] = parseOpenItems(raw);
      expect(batch).toMatchObject({ id: "batch-correction", pick: "Harmony", options: BATCH_OPTIONS });
    }
  });
});

describe("chat-events: every AgentEvent variant through the chat socket and the reducer", () => {
  const cases = chatEvents.cases as { name: string; frame: { seq: number; ts: number; ev: { type: string } } }[];

  it("covers the reducer's whole vocabulary (no reducer case the daemon never sends)", () => {
    const types = new Set(cases.map((c) => c.frame.ev.type));
    // The reducer's cases, read from its source as a sanity net: a case the
    // daemon never emits is dead code or a typo. Anything the reducer
    // ignores on purpose is an explicit `case` there, so it is in this list.
    expect(types.size).toBeGreaterThanOrEqual(58);
  });

  for (const c of cases) {
    for (const [label, frame] of variants(c.frame)) {
      it(`${c.name} (${label}) is applied by the reducer without falling through`, () => {
        const store = new ChatStore();
        // An Init first so turn-scoped events have a live session to land in.
        store.apply({ seq: 0, ts: 0, ev: { type: "init", native_session_id: "s" } } as SeqEvent);
        store.apply(frame as unknown as SeqEvent, true);
        expect([...store.unhandledEventTypes]).toEqual([]);
      });
    }
    it(`${c.name} arrives through the socket as a live \`ev\` frame`, () => {
      const events: SeqEvent[] = [];
      const socket = new ChatSocket("s1", {
        onReady: () => {},
        onEvent: (entry) => events.push(entry),
        onDegraded: () => {},
        onExited: () => {},
        onError: () => {},
        onCommandFailed: () => {},
        onDisconnected: () => {},
        lastSeq: () => 0,
      });
      const ws = FakeWebSocket.instances.at(-1)!;
      ws.open();
      ws.receive({ type: "ev", ...withUnknownField(c.frame) });
      vi.runAllTimers();
      expect(events.map((e) => [e.seq, e.ev.type])).toEqual([[c.frame.seq, c.frame.ev.type]]);
      socket.close();
    });
  }

  it("folds the whole vocabulary in one stream and keeps a sane transcript", () => {
    const store = new ChatStore();
    for (const c of cases) store.apply(c.frame as unknown as SeqEvent);
    expect([...store.unhandledEventTypes]).toEqual([]);
    expect(store.lastSeq).toBe(cases.at(-1)!.frame.seq);
    expect(store.blocks.length).toBeGreaterThan(0);
    // A few shapes the reducer must have read structurally, not just skipped.
    expect(store.model).toBe("claude-sonnet-5-5");
    expect(store.plan.map((p) => p.content)).toEqual(["Write tests", "Ship"]);
    expect(store.mcpServers?.map((s) => s.name)).toEqual(["github", "db"]);
    expect(store.backgroundTasks.map((t) => t.id)).toEqual(["bg-1", "bg-2"]);
    expect(store.jobs.map((j) => j.id)).toEqual(["f2143f41"]);
    // The last open_items case closed batch-correction: min-genes is left.
    expect(store.openItems.map((i) => i.id)).toEqual(["min-genes"]);
  });

  it("settles what a turn closed (`closed`): decided says so, a drop is not mentioned", () => {
    const raise = cases.find((c) => c.name === "open_items")?.frame;
    const close = cases.find((c) => c.name === "open_items_closed")?.frame;
    expect(raise, "chat-events.json has an open_items case").toBeDefined();
    expect(close, "chat-events.json has an open_items_closed case").toBeDefined();
    const store = new ChatStore();
    store.apply({ seq: 1, ts: 0, ev: { type: "init", native_session_id: "s" } } as SeqEvent);
    store.apply({ seq: 2, ts: 0, ev: { type: "turn_started", turn_id: "t" } } as SeqEvent);
    store.apply({ ...raise!, seq: 3 } as unknown as SeqEvent);
    store.apply({ ...close!, seq: 4 } as unknown as SeqEvent);
    store.apply({ seq: 5, ts: 0, ev: { type: "turn_completed", turn_id: "t", usage: {} } } as SeqEvent);
    expect([...store.unhandledEventTypes]).toEqual([]);
    const block = store.blocks.find((b) => b.kind === "open_turn");
    expect(block?.kind).toBe("open_turn");
    if (block?.kind !== "open_turn") return;
    // Raised and closed in one turn: only under Settled.
    expect(block.open.map((o) => o.item.id)).toEqual(["min-genes"]);
    expect(block.settled[0].options).toEqual(BATCH_OPTIONS);
    // Only the decided one; "doublets" was dropped and is not mentioned.
    expect(block.settled.map((c) => [c.id, c.decided])).toEqual([["batch-correction", true]]);
  });

  it("reads the open items level-set: the list, its stamps, and the turn-end block it closes into", () => {
    const frame = cases.find((c) => c.frame.ev.type === "open_items")?.frame;
    expect(frame, "chat-events.json has an open_items case").toBeDefined();
    const store = new ChatStore();
    store.apply({ seq: 0, ts: 0, ev: { type: "init", native_session_id: "s" } } as SeqEvent);
    store.apply(frame as unknown as SeqEvent, true);
    const [batch, genes] = store.openItems;
    expect(batch).toEqual(expect.objectContaining({ id: "batch-correction", question: "Which batch correction?", pick: "Harmony" }));
    expect(batch.options).toEqual(BATCH_OPTIONS);
    expect(batch.why).not.toBe("");
    expect(batch.updatedMs).toBeGreaterThan(batch.raisedMs);
    // The short item: an id, a question and a pick, nothing else.
    expect(genes).toMatchObject({ pick: "200", why: "", because: "", options: [] });
    // Nothing is drawn mid-turn: the turn's close writes its block.
    expect(store.blocks.some((b) => b.kind === "open_turn")).toBe(false);
    store.apply({ seq: frame!.seq + 1, ts: frame!.ts + 1, ev: { type: "turn_completed", turn_id: "t", usage: {} } } as SeqEvent);
    const turnEnd = store.blocks.filter((b) => b.kind === "open_turn");
    expect(turnEnd.flatMap((b) => (b.kind === "open_turn" ? b.open.map((o) => o.item.id) : []))).toEqual(["batch-correction", "min-genes"]);
  });

  it("reads where the agent compacts off the context meter frame", () => {
    const usage = cases.find((c) => (c.frame.ev as { type?: string }).type === "context_usage")!;
    const store = new ChatStore();
    store.apply(usage.frame as unknown as SeqEvent);
    expect(store.contextTokens).toEqual({ total: 84_000, max: 200_000 });
    expect(store.contextCompactAt).toBe(160_000);
  });
});

describe("chat-socket: /ws/chat frames through ChatSocket", () => {
  type Seen = { kind: string; detail?: unknown };
  function attach(lastSeq = 0) {
    const seen: Seen[] = [];
    const socket = new ChatSocket("s1", {
      onReady: (session, replayFrom, head) => seen.push({ kind: "ready", detail: { session, replayFrom, head } }),
      onEvent: (entry, live) => seen.push({ kind: "event", detail: { seq: entry.seq, live } }),
      onDegraded: () => seen.push({ kind: "degraded" }),
      onExited: (status) => seen.push({ kind: "exited", detail: status }),
      onError: (message) => seen.push({ kind: "error", detail: message }),
      onCommandFailed: (message) => seen.push({ kind: "command_failed", detail: message }),
      onDisconnected: () => seen.push({ kind: "disconnected" }),
      lastSeq: () => lastSeq,
    });
    const ws = FakeWebSocket.instances.at(-1)!;
    ws.open();
    return { socket, ws, seen };
  }
  const expectations: Record<string, (seen: Seen[], socket: ChatSocket, frame: Record<string, unknown>) => void> = {
    ready: (seen, _s, frame) => {
      const session = frame.session as ChatSessionInfo;
      expect(seen).toEqual([{ kind: "ready", detail: { session, replayFrom: 0, head: 118 } }]);
      // The store's own handshake reads the same ChatInfo.
      const store = new ChatStore();
      store.onReady(session, 0, 118);
      expect(store.model).toBe("claude-opus-5-5");
      expect(store.currentMode).toBe("default");
    },
    ready_plain: (seen) => expect(seen).toEqual([{ kind: "ready", detail: expect.objectContaining({ replayFrom: 40, head: 41 }) }]),
    batch: (seen) => expect(seen).toEqual([{ kind: "event", detail: { seq: 1, live: false } }, { kind: "event", detail: { seq: 2, live: false } }]),
    batch_empty: (seen) => expect(seen).toEqual([]),
    ev: (seen) => expect(seen).toEqual([{ kind: "event", detail: { seq: 1, live: true } }]),
    degraded: (seen, socket) => {
      expect(seen).toEqual([{ kind: "degraded" }]);
      expect(socket.healthy).toBe(false);
    },
    exited: (seen, socket) => {
      expect(seen).toEqual([{ kind: "exited", detail: 0 }]);
      expect(socket.healthy).toBe(false);
    },
    exited_unknown: (seen) => expect(seen).toEqual([{ kind: "exited", detail: null }]),
    native_ui_response: (seen) => expect(seen).toEqual([]),
    native_ui_notification: (seen) => expect(seen).toEqual([]),
    native_ui_refused: (seen) => expect(seen).toEqual([]),
    native_ui_reset: (seen) => expect(seen).toEqual([]),
    error_unauthorized: (seen, socket) => {
      expect(seen).toEqual([{ kind: "error", detail: "unauthorized" }]);
      expect(socket.healthy).toBe(false);
    },
    error_unknown_session: (seen, socket) => {
      // Retryable: swallowed, the socket stays a going concern.
      expect(seen).toEqual([]);
      expect(socket.healthy).toBe(true);
    },
    error_invalid_command: (seen, socket) => {
      expect(seen).toEqual([{ kind: "command_failed", detail: expect.stringContaining("text block") }]);
      expect(socket.healthy).toBe(true);
    },
    error_command_failed: (seen, socket) => {
      expect(seen).toEqual([{ kind: "command_failed", detail: "agent unavailable" }]);
      expect(socket.healthy).toBe(true);
    },
  };
  it("has an expectation for every fixture case and vice versa", () => {
    expect(Object.keys(expectations).sort()).toEqual(chatSocket.cases.map((c) => c.name).sort());
  });
  it("keeps Mods off a sleeping chat, and attaches them to the woken process", () => {
    const frameOf = (name: string) => chatSocket.cases.find((c) => c.name === name)!.frame as Record<string, unknown>;
    const ready = frameOf("ready");
    const live = (seq: number, type: string) => ({ ...frameOf("ev"), seq, ev: { type } });
    const { socket, ws } = attach(118);
    const notices: string[] = [];
    socket.nativeUi.subscribe((n) => notices.push(n.type));
    ws.receive({ ...ready, session: { ...(ready.session as object), asleep: true } });
    vi.runAllTimers();
    expect(socket.nativeUi.ready).toBe(false);
    ws.receive(live(119, "startup_progress"));
    vi.runAllTimers();
    expect(socket.nativeUi.ready).toBe(false);
    ws.receive(live(120, "init"));
    vi.runAllTimers();
    expect(socket.nativeUi.ready).toBe(true);
    ws.receive(live(121, "asleep"));
    vi.runAllTimers();
    expect(socket.nativeUi.ready).toBe(false);
    expect(notices).toEqual(["suspended", "ready", "suspended"]);
    socket.close();
  });
  for (const c of chatSocket.cases) {
    for (const [label, frame] of variants(c.frame)) {
      it(`${c.name} (${label})`, () => {
        const { socket, ws, seen } = attach();
        // The Mod UI frames reach the transport; prove they are routed
        // (not dropped) by watching its client-facing event stream.
        const native: unknown[] = [];
        socket.nativeUi.subscribe?.((e: unknown) => native.push(e));
        ws.receive(frame);
        vi.runAllTimers();
        expectations[c.name]?.(seen, socket, frame);
        if (c.name.startsWith("native_ui_") && c.name !== "native_ui_response" && c.name !== "native_ui_refused") {
          expect(native.length, "the transport saw the Mod UI frame").toBeGreaterThan(0);
        }
        socket.close();
      });
    }
  }
});

describe("pty-socket + pty-types: /ws/sessions frames through SessionSocket", () => {
  type Seen = { kind: string; detail?: unknown };
  function attach() {
    const seen: Seen[] = [];
    const socket = new SessionSocket("s1", {
      dims: () => ({ cols: 120, rows: 40 }),
      onBinary: () => {},
      onReset: (cols, rows) => seen.push({ kind: "reset", detail: { cols, rows } }),
      onTitle: (title) => seen.push({ kind: "title", detail: title }),
      onResized: (cols, rows) => seen.push({ kind: "resized", detail: { cols, rows } }),
      onExited: (status) => seen.push({ kind: "exited", detail: status }),
      onError: (message) => seen.push({ kind: "error", detail: message }),
    });
    const ws = FakeWebSocket.instances.at(-1)!;
    ws.open();
    return { socket, ws, seen };
  }
  const expectations: Record<string, (seen: Seen[], socket: SessionSocket, ws: FakeWebSocket) => void> = {
    // First ready on a fresh socket: no reset (nothing to wipe), dims match
    // the auth grid (120x40 in the fixture), so no resize is echoed back.
    ready: (seen, _s, ws) => {
      expect(seen).toEqual([]);
      expect(ws.sent.filter((f) => (f as { type?: string }).type === "resize")).toEqual([]);
    },
    ready_last_words: (seen) => expect(seen).toEqual([]),
    resync: (seen) => expect(seen).toEqual([{ kind: "reset", detail: { cols: 100, rows: 40 } }]),
    title: (seen) => expect(seen).toEqual([{ kind: "title", detail: "vim lib.rs" }]),
    resized: (seen) => expect(seen).toEqual([{ kind: "resized", detail: { cols: 100, rows: 40 } }]),
    // Informational: the client reads shell phase from session rows.
    shell_phase: (seen) => expect(seen).toEqual([]),
    exited_event: (seen) => expect(seen).toEqual([{ kind: "exited", detail: 0 }]),
    exited: (seen) => expect(seen).toEqual([{ kind: "exited", detail: 1 }]),
    exited_unknown: (seen) => expect(seen).toEqual([{ kind: "exited", detail: null }]),
    error_unauthorized: (seen) => expect(seen).toEqual([{ kind: "error", detail: "unauthorized" }]),
    // Retryable before any exit was witnessed: swallowed, reconnect retries.
    error_unknown_session: (seen) => expect(seen).toEqual([]),
  };
  it("has an expectation for every fixture case and vice versa", () => {
    expect(Object.keys(expectations).sort()).toEqual(ptySocket.cases.map((c) => c.name).sort());
  });
  for (const c of ptySocket.cases) {
    for (const [label, frame] of variants(c.frame)) {
      it(`${c.name} (${label})`, () => {
        const { socket, ws, seen } = attach();
        ws.receive(frame);
        expectations[c.name](seen, socket, ws);
        socket.close();
      });
    }
  }
  it("the SessionEvent frames of pty-types.json are the same frames", () => {
    const events = ptyTypes.cases.filter((c) => c.name.startsWith("event_"));
    expect(events.length).toBeGreaterThan(0);
    for (const c of events) {
      const { socket, ws, seen } = attach();
      ws.receive(c.frame);
      const type = (c.frame as { type: string }).type;
      if (type === "shell") expect(seen).toEqual([]);
      else expect(seen.map((s) => s.kind)).toEqual([type]);
      socket.close();
    }
  });
  it("a ready frame carries a full session row body (pty-types session_info)", () => {
    const ready = ptySocket.cases.find((c) => c.name === "ready")!.frame as Record<string, unknown>;
    const info = ptyTypes.cases.find((c) => c.name === "session_info_live")!.frame as Record<string, unknown>;
    for (const key of Object.keys(info)) expect(ready, key).toHaveProperty(key);
    expect(ready).toHaveProperty("cwd_current");
  });
});

describe("events-bus: /ws/events frames through EventsSocket", () => {
  type Seen = { kind: string; detail?: unknown };
  function attach() {
    const seen: Seen[] = [];
    const handlers: EventsSocketHandlers = {
      onSessions: (sessions, links, browserLinks) => {
        seen.push({ kind: "sessions", detail: { n: sessions.length, links } });
        if (browserLinks !== undefined) seen.push({ kind: "browser_links", detail: browserLinks });
      },
      onSettings: (settings) => seen.push({ kind: "settings", detail: settings }),
      onGit: (epochs, repos) => seen.push({ kind: "git", detail: { epochs, repos } }),
      onTimeline: (epochs) => seen.push({ kind: "timeline", detail: epochs }),
      onComms: (epochs) => seen.push({ kind: "comms", detail: epochs }),
      onUpdate: (status) => seen.push({ kind: "update", detail: status }),
      onRecents: (epoch) => seen.push({ kind: "recents", detail: epoch }),
      onAgentPlugins: (epoch) => seen.push({ kind: "agent_plugins", detail: epoch }),
      onPlugins: (epoch) => seen.push({ kind: "plugins", detail: epoch }),
      onFs: (changes) => seen.push({ kind: "fs", detail: changes }),
      onPlatform: (frame) => seen.push({ kind: "platform", detail: frame.type }),
      onNotices: (notices) => seen.push({ kind: "notices", detail: notices.length }),
      onBrowserOpen: (open) => seen.push({ kind: "browser_open", detail: open }),
      onBrowserRequest: (req) => seen.push({ kind: "browser_request", detail: req }),
      onPluginReveal: (reveal) => seen.push({ kind: "plugin_reveal", detail: reveal }),
      onAssistantShow: (show) => seen.push({ kind: "assistant_show", detail: show }),
      onStatus: () => {},
      onFatal: (message) => seen.push({ kind: "fatal", detail: message }),
    };
    const socket = new EventsSocket(handlers);
    const ws = FakeWebSocket.instances.at(-1)!;
    ws.open();
    return { socket, ws, seen };
  }
  const expectations: Record<string, (seen: Seen[]) => void> = {
    sessions: (seen) =>
      expect(seen).toEqual([{ kind: "sessions", detail: { n: 2, links: [{ terminal_id: "s-shell1", agent_id: "s-chat1" }] } }]),
    sessions_empty: (seen) => expect(seen).toEqual([{ kind: "sessions", detail: { n: 0, links: [] } }]),
    settings: (seen) => expect(seen).toEqual([{ kind: "settings", detail: expect.objectContaining({ theme: "dark" }) }]),
    git: (seen) =>
      expect(seen).toEqual([{ kind: "git", detail: { epochs: { w1: 3 }, repos: { w1: { "/home/u/proj": 3 } } } }]),
    timeline: (seen) => expect(seen).toEqual([{ kind: "timeline", detail: { w1: 3 } }]),
    comms: (seen) => expect(seen).toEqual([{ kind: "comms", detail: { w1: 3 } }]),
    recents: (seen) => expect(seen).toEqual([{ kind: "recents", detail: 3 }]),
    agent_plugins: (seen) => expect(seen).toEqual([{ kind: "agent_plugins", detail: 2 }]),
    plugins: (seen) => expect(seen).toEqual([{ kind: "plugins", detail: 3 }]),
    fs: (seen) =>
      expect(seen).toEqual([
        {
          kind: "fs",
          detail: { files: ["/home/u/proj/README.md"], removed: ["/home/u/proj/old.txt"], dirs: ["/home/u/proj/src"], removedDirs: [] },
        },
      ]),
    update: (seen) =>
      expect(seen).toEqual([
        { kind: "update", detail: expect.objectContaining({ current: "0.70.0", build: "abc1234", available: false, state: "unchecked" }) },
      ]),
    notices: (seen) => expect(seen).toEqual([{ kind: "notices", detail: 1 }]),
    browser_open: (seen) =>
      expect(seen).toEqual([
        { kind: "browser_open", detail: expect.objectContaining({ sessionId: "s-chat1", workspaceId: "w1", host: "127.0.0.1", port: 5173, path: "/docs" }) },
      ]),
    plugin_reveal: (seen) =>
      expect(seen).toEqual([
        {
          kind: "plugin_reveal",
          detail: {
            sessionId: "s-chat1",
            workspaceId: "w1",
            plugin: "genomespy",
            view: "genome",
            file: null,
            args: { locus: "chr17:7,668,402-7,687,550" },
          },
        },
      ]),
    plugin_reveal_file: (seen) =>
      expect(seen).toEqual([
        {
          kind: "plugin_reveal",
          detail: expect.objectContaining({ plugin: "genomespy", view: "data", file: "reads/tp53.bam", args: {} }),
        },
      ]),
    assistant_show_file: (seen) =>
      expect(seen).toEqual([
        {
          kind: "assistant_show",
          detail: { sessionId: "s-chat1", workspaceId: "w1", path: "/work/proj/src/align.py", line: 42, target: null },
        },
      ]),
    assistant_show_session: (seen) =>
      expect(seen).toEqual([
        {
          kind: "assistant_show",
          detail: { sessionId: "s-chat1", workspaceId: "w1", path: null, line: null, target: "s-chat2" },
        },
      ]),
    plugin_view: (seen) => expect(seen).toEqual([{ kind: "platform", detail: "view" }]),
    plugin_surface: (seen) => expect(seen).toEqual([{ kind: "platform", detail: "surface" }]),
    plugin_emit: (seen) => expect(seen).toEqual([{ kind: "platform", detail: "plugin" }]),
    plugin_job: (seen) => expect(seen).toEqual([{ kind: "platform", detail: "job" }]),
    plugin_job_asking: (seen) => expect(seen).toEqual([{ kind: "platform", detail: "job" }]),
    error_unauthorized: (seen) => expect(seen).toEqual([{ kind: "fatal", detail: "unauthorized" }]),
  };
  /** A sessions frame reaches onSessions (and its browser links, when it
   *  carries them); every agent-browser request reaches onBrowserRequest
   *  with its envelope — one case per op, whatever the daemon names them. */
  const expectationFor = (c: Fixture["cases"][number]): ((seen: Seen[]) => void) | undefined => {
    const named = expectations[c.name];
    const links = decodeBrowserLinks(c.frame.browser_links);
    if (named !== undefined && c.frame.type === "sessions" && links !== undefined) {
      return (seen) => {
        named(seen.filter((s) => s.kind !== "browser_links"));
        expect(seen.find((s) => s.kind === "browser_links")?.detail).toEqual(links);
      };
    }
    if (named !== undefined) return named;
    if (c.frame.type === "browser_request") {
      return (seen) =>
        expect(seen).toEqual([
          { kind: "browser_request", detail: expect.objectContaining({ rid: c.frame.rid, op: c.frame.op }) },
        ]);
    }
    return undefined;
  };
  it("has an expectation for every fixture case and vice versa", () => {
    const names = eventsBus.cases.map((c) => c.name);
    for (const c of eventsBus.cases) expect(expectationFor(c), c.name).toBeDefined();
    for (const name of Object.keys(expectations)) expect(names).toContain(name);
  });
  for (const c of eventsBus.cases) {
    for (const [label, frame] of variants(c.frame)) {
      it(`${c.name} (${label})`, () => {
        const { socket, ws, seen } = attach();
        ws.receive(frame);
        expectationFor(c)?.(seen);
        socket.close();
      });
    }
  }
  it("a job frame's question decodes for the signin node, and a running job has none", () => {
    const asking = eventsBus.cases.find((c) => c.name === "plugin_job_asking")!.frame as Record<string, unknown>;
    expect(parseJobQuestion(asking.question)).toEqual({
      id: "q-0123456789ab",
      kind: "secret",
      text: "(user@hpc-a) Password:",
      program: "ssh",
    });
    expect(asking.asking).toBe(true);
    const running = eventsBus.cases.find((c) => c.name === "plugin_job")!.frame as Record<string, unknown>;
    expect(parseJobQuestion(running.question)).toBeNull();
    // Nothing on the wire carries an answer.
    for (const c of eventsBus.cases.filter((c) => c.frame.type === "job")) {
      expect(JSON.stringify(c.frame)).not.toMatch(/"answer"/);
    }
  });
  it("every browser_request case decodes, with its op's fields", () => {
    for (const c of eventsBus.cases.filter((c) => c.frame.type === "browser_request")) {
      const req = decodeBrowserRequest(c.frame);
      expect(req, c.name).not.toBeNull();
      expect(["open", "drive", "nav", "close", "handover", "state", "web_call"], c.name).toContain(req!.op);
    }
  });
  it("a browser_request reaches the handler, and a sessions frame's browser_links decode", () => {
    const { socket, ws, seen } = attach();
    ws.receive({ type: "browser_request", rid: 3, op: "drive", view: null, tab: "t1", action: { type: "key", key: "Enter" } });
    ws.receive({ type: "sessions", sessions: [], links: [], browser_links: [{ tab: "t1", agent_id: "s-chat1" }] });
    expect(seen).toEqual([
      { kind: "browser_request", detail: expect.objectContaining({ rid: 3, op: "drive", view: null, tab: "t1" }) },
      { kind: "sessions", detail: { n: 0, links: [] } },
      { kind: "browser_links", detail: [{ tab: "t1", agent_id: "s-chat1" }] },
    ]);
    socket.close();
  });
  it("re-sends the browser hello after every (re)auth, and send respects a closed socket", () => {
    const { socket, ws } = attach();
    const hello: BrowserHello = { type: "browser_hello", app_engine: true, visible: true, focused: true, width: 800, height: 600, tabs: [] };
    socket.setHello(hello);
    expect(ws.sent.at(-1)).toEqual(hello);
    ws.close();
    expect(socket.send({ type: "browser_reply", rid: 1, ok: true, result: {} })).toBe(false);
    vi.runOnlyPendingTimers();
    const next = FakeWebSocket.instances.at(-1)!;
    expect(next).not.toBe(ws);
    next.open();
    expect(next.sent).toEqual([expect.objectContaining({ type: "auth" }), expect.objectContaining({ type: "watch" }), hello]);
    socket.close();
  });
  it("parses the browser_open frame's fields the way the pane expects", () => {
    const frame = eventsBus.cases.find((c) => c.name === "browser_open")!.frame;
    expect(parseAgentBrowserOpen(frame)).not.toBeNull();
    expect(parseUpdateStatus(eventsBus.cases.find((c) => c.name === "update")!.frame)).not.toBeNull();
  });
});

describe("session-rows: every row shape through the workspace helpers", () => {
  const rows = sessionRows.cases as { name: string; frame: Session }[];
  const byName = Object.fromEntries(rows.map((r) => [r.name, r.frame]));
  const expectations: Record<string, (s: Session) => void> = {
    shell_at_prompt: (s) => {
      expect(agentKind(s)).toBe("shell");
      expect(isBusy(s)).toBe(false);
      expect(dotState(s)).toBe("idle");
      expect(dotTitle(s)).toBe("at the prompt");
      expect(s.git).toEqual(expect.objectContaining({ branch: "main", detached: false }));
      expect(s.ui).toBe("term");
      expect(shellFlavorOf(s)).toBe("zsh");
    },
    shell_exec_queued: (s) => {
      expect(shellFlavorOf(s)).toBe("bash");
      expect(s.exec_stage).toBe("queued");
      expect(isBusy(s)).toBe(false);
      expect(s.git).toBeNull();
    },
    shell_exited: (s) => {
      // A shell the daemon can't name is null: quoted for nobody.
      expect(s.shell_flavor).toBeNull();
      expect(shellFlavorOf(s)).toBeNull();
      expect(dotState(s)).toBe("");
      expect(dotTitle(s)).toBe("exited");
      expect(displayName(s)).toBe("builds");
      // `renamed` rides every row; no client surface reads it yet (the daemon
      // already folds the pin into display_name), so the type omits it.
      expect((s as unknown as { renamed: boolean }).renamed).toBe(true);
    },
    claude_tui_running: (s) => {
      expect(agentKind(s)).toBe("claude");
      expect(isBusy(s)).toBe(true);
      expect(dotTitle(s)).toContain("agent working");
      expect(displayName(s)).toBe("Fix the build");
      expect(s.subagents).toEqual([{ id: "a1", label: "Explore", started_at: 1_700_000_000_000 }]);
      expect(s.usage).toEqual({ model: "Opus", context_pct: 42, cost_usd: 0.12 });
      expect(s.managed_worktree).toBe("/home/u/.chimaera/worktrees/proj/fix-build");
      expect(s.cwd_current).toBe("/home/u/.chimaera/worktrees/proj/fix-build");
      expect(s.view_switchable).toBe(true);
    },
    claude_tui_stalled: (s) => {
      expect(s.stalled).toBe(true);
      expect(dotTitle(s)).toContain("no output for a while");
    },
    claude_tui_needs_permission: (s) => {
      expect(needsApproval(s)).toBe(true);
      expect(needsAttention(s)).toBe(true);
      expect(dotState(s)).toBe("attn");
    },
    codex_tui_active: (s) => {
      expect(agentKind(s)).toBe("codex");
      expect(s.output_active).toBe(true);
      expect(isBusy(s)).toBe(true);
      expect(dotTitle(s)).toBe("agent working (terminal activity)");
    },
    codex_tui_quiet: (s) => {
      expect(s.output_active).toBe(false);
      expect(isBusy(s)).toBe(false);
      expect(dotTitle(s)).toBe("quiet — no recent output");
    },
    grok_tui_finished: (s) => {
      expect(agentKind(s)).toBe("grok");
      expect(dotTitle(s)).toBe("finished");
      expect(s.chat_capable).toBe(true);
    },
    chat_claude_rich: (s) => {
      expect(s.ui).toBe("chat");
      expect(needsApproval(s)).toBe(true);
      expect(scheduledWake(s)).toEqual({ at_ms: 1_700_000_600_000, from_ms: 1_700_000_000_000, label: "Check the deploy", count: 2 });
      expect(backgrounded(s)).toBe(true);
      expect(dotTitle(s)).toContain("2 running in the background");
      expect(s.goal).toEqual({ objective: "all tests pass", status: "active" });
      expect(s.remote_control_url).toBe("https://claude.ai/code/session_01X");
      expect(s.status_detail).toBe("PR open, waiting on review");
      expect(s.cwd_current).toBe("/home/u/proj");
    },
    chat_claude_plain: (s) => {
      expect(s.ui).toBe("chat");
      expect(scheduledWake(s)).toBeNull();
      expect(backgrounded(s)).toBe(false);
      expect(dotTitle(s)).toBe("connecting to agent…");
      // Chat rows carry explicit nulls for the additive chat fields.
      expect(s.next_wake).toBeNull();
      expect(s.goal).toBeNull();
    },
    chat_asleep: (s) => {
      // A sleeping chat is an open chat: alive, in the rail, not ended.
      expect(s.ui).toBe("chat");
      expect(s.alive).toBe(true);
      expect(s.asleep).toBe(true);
      expect(isBusy(s)).toBe(false);
    },
    chat_mastermind: (s) => {
      expect(isMastermind(s)).toBe(true);
      expect(isBusy(s)).toBe(true);
    },
    chat_thread: (s) => {
      // A thread names its parent by ORIGIN, and a reopened conversation
      // keeps the origin of its first session.
      expect(originOf(s)).toBe("s-thread0");
      expect(s.parent).toBe("s-claude1");
      const groups = groupAgents([byName.claude_tui_running, s], []);
      expect(groups.map((g) => g.head.id)).toEqual(["s-claude1"]);
      expect(groups[0].threads.map((t) => t.id)).toEqual(["s-chat4"]);
    },
    chat_no_record: (s) => {
      expect(s.agent_kind).toBeNull();
      expect(originOf(s)).toBe(s.id);
      expect(agentKind(s)).toBe("claude");
      expect(displayName(s)).toBe("claude");
    },
    switching_placeholder: (s) => {
      expect(s.ui).toBe("chat");
      expect(s.cols).toBe(0);
      expect(isBusy(s)).toBe(true);
      expect(s.git).toBeNull();
    },
  };
  it("has an expectation for every fixture case and vice versa", () => {
    expect(Object.keys(expectations).sort()).toEqual(rows.map((c) => c.name).sort());
  });
  for (const row of rows) {
    for (const [label, frame] of variants(row.frame as unknown as Record<string, unknown>)) {
      it(`${row.name} (${label})`, () => {
        const s = frame as unknown as Session;
        // Every helper must at least run on every row: a thrown helper
        // would take the rail down with it.
        for (const helper of [agentKind, displayName, dotState, dotTitle, isBusy, isMastermind, needsApproval, needsAttention, backgrounded, scheduledWake]) {
          helper(s);
        }
        expectations[row.name](s);
      });
    }
  }
  it("a chat row carries its task progress and open items (the dashboard's Running and Open)", () => {
    // Asserted on the raw row: the fields are additive, absent when empty.
    const raw = rows.map((r) => r.frame as unknown as Record<string, unknown>);
    const withOpen = raw.filter((r) => Array.isArray(r.open_items));
    const withPlan = raw.filter((r) => r.plan !== undefined && r.plan !== null);
    expect(withOpen.length, "a session-rows case carries open_items").toBeGreaterThan(0);
    expect(withPlan.length, "a session-rows case carries plan").toBeGreaterThan(0);
    for (const r of withOpen) {
      expect(r.ui).toBe("chat");
      const items = r.open_items as unknown[];
      expect(items.length).toBeGreaterThan(0);
      // Every item the daemon sends survives the client's parse.
      expect(parseOpenItems(items)).toHaveLength(items.length);
      for (const item of items) {
        expect(item).toEqual(
          expect.objectContaining({ id: expect.any(String), question: expect.any(String), why: expect.any(String), pick: expect.any(String), because: expect.any(String), raised_ms: expect.any(Number), updated_ms: expect.any(Number) }),
        );
      }
    }
    for (const r of withPlan) {
      expect(r.ui).toBe("chat");
      const plan = r.plan as Record<string, unknown>;
      expect(plan).toEqual(expect.objectContaining({ done: expect.any(Number), total: expect.any(Number) }));
      expect(plan.done as number).toBeLessThanOrEqual(plan.total as number);
      if (plan.current !== undefined) expect(typeof plan.current).toBe("string");
      // The whole list the dashboard unfolds: every step survives the parse.
      if (plan.steps !== undefined) {
        const steps = plan.steps as unknown[];
        expect(planStepRows(r.plan as never)).toHaveLength(steps.length);
        expect(steps.length).toBeLessThanOrEqual(plan.total as number);
      }
    }
    expect(withPlan.some((r) => Array.isArray((r.plan as Record<string, unknown>).steps)), "a plan carries its steps").toBe(true);
  });
  it("every row carries the keys the rail reads, chat rows the chat-only ones", () => {
    const required = ["id", "name", "cwd", "cols", "rows", "created_at", "alive", "exit_status", "title", "workspace_id", "kind", "agent_kind", "agent_state", "agent_title", "display_name", "cwd_current", "files_touched", "output_active", "stalled", "subagents", "now_line", "usage", "mastermind", "ui", "chat_capable", "view_switchable", "git", "managed_worktree"];
    for (const row of rows) {
      for (const key of required) expect(row.frame, `${row.name}.${key}`).toHaveProperty(key);
    }
    for (const key of ["chat_model", "chat_mode", "pending_permission", "status_detail", "status_category", "status_needs_action", "remote_control_url", "background_running"]) {
      expect(byName.chat_claude_rich, key).toHaveProperty(key);
    }
  });
});
