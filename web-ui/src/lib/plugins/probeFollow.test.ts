import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ api: vi.fn() }));
vi.mock("../net/api", () => ({
  api: mocks.api,
  ApiError: class extends Error {
    constructor(public status: number, message: string) {
      super(message);
    }
  },
}));

import { fetchConnections, type ConnectionsReport } from "./connections";
import { followOutcome, followProbe, haveParam, settlePending, markedAgents, probeMarks, probeQuery, readyToAct, settleWithin, stillComing, FOLLOW_MAX_ASKS } from "./probeFollow";

beforeEach(() => {
  mocks.api.mockReset();
});

describe("probe marks", () => {
  it("reads only well-formed marks", () => {
    expect(probeMarks({ seq: 4, pending: true })).toEqual({ seq: 4, pending: true });
    expect(probeMarks({ seq: "4", pending: "yes", refreshing: 1 })).toEqual({});
    expect(probeMarks(null)).toEqual({});
  });

  it("names every answered agent in have, never a pending one", () => {
    const agents = [
      { agent: "claude", seq: 3, refreshing: true },
      { agent: "codex", pending: true, seq: 0 },
      { agent: "cursor", seq: 9 },
      { agent: "old" },
    ];
    expect(haveParam(agents)).toBe("claude:3,cursor:9");
    expect(stillComing(agents)).toBe(true);
    expect(stillComing([{ agent: "claude", seq: 3 }])).toBe(false);
    expect(probeQuery(true, null)).toBe("?partial=true&refresh=true");
    expect(probeQuery(true, undefined)).toBe("?refresh=true");
    expect(probeQuery(false, undefined)).toBe("");
    expect(probeQuery(false, "claude:3,cursor:9")).toBe("?partial=true&have=claude%3A3%2Ccursor%3A9");
    expect(markedAgents({ claude: { pending: true }, codex: { seq: 2 } })).toEqual([
      { agent: "claude", pending: true },
      { agent: "codex", seq: 2 },
    ]);
  });
});

/** One canned answer per ask, recording each ask's query. */
function daemon(answers: unknown[]): string[] {
  const asked: string[] = [];
  mocks.api.mockImplementation(async (path: string) => {
    asked.push(path.slice(path.indexOf("?")));
    const next = answers.shift();
    if (next === undefined) throw new Error("asked once too often");
    return Response.json(next);
  });
  return asked;
}

const section = (agent: string, extra: Record<string, unknown>) => ({ agent, available: true, connections: [], errors: [], ...extra });

describe("followProbe", () => {
  it("shows each agent as it lands and stops once nothing is coming", async () => {
    const asked = daemon([
      { host: "h", agents: [section("claude", { pending: true, seq: 0 }), section("codex", { seq: 5 })] },
      { host: "h", agents: [section("claude", { seq: 7 }), section("codex", { seq: 5, refreshing: true })] },
      { host: "h", agents: [section("claude", { seq: 7 }), section("codex", { seq: 8 })] },
    ]);
    const seen: ConnectionsReport[] = [];
    const settled = await followProbe({
      ask: (have, first) => fetchConnections("w", first, have),
      agents: (r) => r.agents,
      onAnswer: (r) => seen.push(r),
      current: () => true,
      shown: () => true,
    });
    expect(settled).toBe("settled");
    expect(seen.map((r) => r.agents.map((a) => (a.pending ? "…" : a.seq)))).toEqual([
      ["…", 5],
      [7, 5],
      [7, 8],
    ]);
    // Only the first ask carries the refresh; each later one names what is shown.
    expect(asked).toEqual(["?partial=true&refresh=true", "?partial=true&have=codex%3A5", "?partial=true&have=claude%3A7%2Ccodex%3A5"]);
  });

  it("takes an older daemon's whole answer as the end of the chain", async () => {
    // No `partial` support: every agent at once, no marks at all.
    const asked = daemon([{ host: "h", agents: [section("claude", { connections: [{ name: "docs", kind: "mcp", status: "connected", source: "MCP server", login: false }] })] }]);
    const seen: ConnectionsReport[] = [];
    const settled = await followProbe({
      ask: (have, first) => fetchConnections("w", first, have),
      agents: (r) => r.agents,
      onAnswer: (r) => seen.push(r),
      current: () => true,
      shown: () => true,
    });
    expect(settled).toBe("settled");
    expect(asked).toHaveLength(1);
    expect(seen[0].agents[0].connections[0].name).toBe("docs");
    expect(seen[0].agents[0].pending).toBeUndefined();
  });

  it("shows the answer in hand but asks no more while hidden, and drops a superseded one", async () => {
    daemon([{ host: "h", agents: [section("claude", { pending: true })] }]);
    const seen: unknown[] = [];
    expect(
      await followProbe({
        ask: (have, first) => fetchConnections("w", first, have),
        agents: (r) => r.agents,
        onAnswer: (r) => seen.push(r),
        current: () => true,
        shown: () => false,
      }),
    ).toBe("hidden");
    expect(seen).toHaveLength(1);
    expect(mocks.api).toHaveBeenCalledTimes(1);

    daemon([{ host: "h", agents: [section("claude", { seq: 1 })] }]);
    const dropped: unknown[] = [];
    const end = await followProbe({
      ask: (have, first) => fetchConnections("w", first, have),
      agents: (r) => r.agents,
      onAnswer: (r) => dropped.push(r),
      current: () => false,
      shown: () => true,
    });
    expect(dropped).toHaveLength(0);
    expect(end).toBe("dropped");
  });

  it("never runs away", async () => {
    mocks.api.mockImplementation(async () => Response.json({ host: "h", agents: [section("claude", { refreshing: true, seq: 1 })] }));
    const settled = await followProbe({
      ask: (have, first) => fetchConnections("w", first, have),
      agents: (r) => r.agents,
      onAnswer: () => {},
      current: () => true,
      shown: () => true,
    });
    expect(settled).toBe("capped");
    expect(mocks.api).toHaveBeenCalledTimes(FOLLOW_MAX_ASKS);
  });
});

describe("after a chain", () => {
  it("keeps loading while hidden, stops honestly at the cap, and ignores a dropped one", () => {
    expect(followOutcome("settled")).toEqual({ loading: false, stalled: false });
    expect(followOutcome("hidden")).toEqual({ loading: true, stalled: false });
    expect(followOutcome("capped")).toEqual({ loading: false, stalled: true });
    expect(followOutcome("dropped")).toBeNull();
  });

  it("settles what is still coming: a pending agent says so, a refreshing one keeps its answer", () => {
    const agents = [
      { agent: "claude", pending: true, errors: [] as string[] },
      { agent: "codex", seq: 4, refreshing: true, errors: [] as string[] },
      { agent: "grok", seq: 2, errors: [] as string[] },
    ];
    const out = settlePending(agents, (a) => ({ ...a, errors: ["no answer"] }));
    expect(out.map((a) => [a.agent, a.pending, a.refreshing, a.errors])).toEqual([
      ["claude", undefined, undefined, ["no answer"]],
      ["codex", undefined, undefined, []],
      ["grok", undefined, undefined, []],
    ]);
    expect(out[2]).toBe(agents[2]);
  });
});

describe("before a primary action", () => {
  it("acts only once nothing is still coming; an older daemon's unmarked report acts at once", () => {
    expect(readyToAct(null)).toBe(true);
    expect(readyToAct([{ agent: "claude" }, { agent: "codex" }])).toBe(true);
    expect(readyToAct([{ agent: "claude", seq: 2 }])).toBe(true);
    expect(readyToAct([{ agent: "claude", seq: 2, refreshing: true }])).toBe(false);
    expect(readyToAct([{ agent: "claude", seq: 2 }, { agent: "codex", pending: true }])).toBe(false);
  });

  it("waits at most its bound, and a failed wait still counts as ended", async () => {
    vi.useFakeTimers();
    try {
      const never = new Promise<void>(() => {});
      const late = settleWithin(never, 60_000);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(await late).toBe(false);
      expect(vi.getTimerCount()).toBe(0);
      expect(await settleWithin(Promise.resolve(), 60_000)).toBe(true);
      expect(await settleWithin(Promise.reject(new Error("x")), 60_000)).toBe(true);
      expect(vi.getTimerCount()).toBe(0);
      const abort = new AbortController();
      const closed = settleWithin(never, 60_000, abort.signal);
      abort.abort();
      expect(await closed).toBe(false);
      expect(vi.getTimerCount()).toBe(0);
      expect(await settleWithin(never, 60_000, abort.signal)).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });
});
