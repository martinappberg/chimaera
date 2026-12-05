import { describe, expect, it } from "vitest";
import type { RecentConvo } from "./launcher";
import type { Session } from "./sessions";
import { flatOrder, foldMark, groupAgents, originOf, splitRecents } from "./threads";

function agent(id: string, extra: Partial<Session> = {}): Session {
  return {
    id,
    name: id,
    cwd: "/w",
    cols: 80,
    rows: 24,
    created_at: 0,
    alive: true,
    exit_status: null,
    title: null,
    workspace_id: "w",
    kind: "agent",
    agent_kind: "claude",
    agent_state: "finished",
    agent_title: null,
    origin: id,
    parent: null,
    ...extra,
  };
}

function recent(key: string, extra: Partial<RecentConvo> = {}): RecentConvo {
  return {
    key,
    kind: "claude",
    title: key,
    resume: key,
    lastActive: 1,
    ui: "chat",
    worktree: null,
    origin: null,
    parent: null,
    ...extra,
  };
}

const ids = (list: readonly { id: string }[]) => list.map((s) => s.id);
const keys = (list: readonly { key: string }[]) => list.map((r) => r.key);

describe("originOf", () => {
  it("is the session's own id until the daemon says otherwise", () => {
    expect(originOf(agent("s-1", { origin: undefined }))).toBe("s-1");
    expect(originOf(agent("s-1", { origin: null }))).toBe("s-1");
    expect(originOf(agent("s-9", { origin: "s-1" }))).toBe("s-1");
  });
});

describe("groupAgents", () => {
  it("nests a thread under the agent its parent names, in roster order", () => {
    const groups = groupAgents(
      [
        agent("a"),
        agent("t1", { parent: "a" }),
        agent("b"),
        agent("t2", { parent: "a" }),
      ],
      [],
    );
    expect(ids(groups.map((g) => g.head))).toEqual(["a", "b"]);
    expect(ids(groups[0].threads)).toEqual(["t1", "t2"]);
    expect(groups[1].threads).toEqual([]);
    expect(ids(flatOrder(groups))).toEqual(["a", "t1", "t2", "b"]);
  });

  it("finds a parent that was reopened under a new session id by its origin", () => {
    const groups = groupAgents(
      [agent("s-new", { origin: "s-old" }), agent("t", { parent: "s-old" })],
      [],
    );
    expect(ids(groups.map((g) => g.head))).toEqual(["s-new"]);
    expect(ids(groups[0].threads)).toEqual(["t"]);
  });

  it("gives a thread a row of its own while its parent is not running", () => {
    const groups = groupAgents([agent("t", { parent: "gone" }), agent("b")], []);
    expect(ids(groups.map((g) => g.head))).toEqual(["t", "b"]);
  });

  it("flattens a deeper chain to one level and survives a cycle", () => {
    const deep = groupAgents(
      [agent("a"), agent("t", { parent: "a" }), agent("tt", { parent: "t" })],
      [],
    );
    expect(ids(deep.map((g) => g.head))).toEqual(["a"]);
    expect(ids(deep[0].threads)).toEqual(["t", "tt"]);

    const loop = groupAgents([agent("x", { parent: "y" }), agent("y", { parent: "x" })], []);
    expect(ids(flatOrder(loop)).sort()).toEqual(["x", "y"]);
    const self = groupAgents([agent("x", { parent: "x" })], []);
    expect(ids(self.map((g) => g.head))).toEqual(["x"]);
  });

  it("hangs a running agent's ended threads on it, newest first as given", () => {
    const groups = groupAgents(
      [agent("a"), agent("t", { parent: "a" })],
      [
        recent("r1", { parent: "a" }),
        recent("r2"),
        recent("r3", { parent: "a" }),
        recent("r4", { parent: "elsewhere" }),
      ],
    );
    expect(keys(groups[0].earlier)).toEqual(["r1", "r3"]);
  });

  it("hangs an ended thread of a running thread on that thread's head", () => {
    const groups = groupAgents(
      [agent("a"), agent("t", { parent: "a" })],
      [recent("r", { parent: "t" })],
    );
    expect(keys(groups[0].earlier)).toEqual(["r"]);
  });
});

describe("splitRecents", () => {
  it("keeps an ended conversation's ended threads with it", () => {
    const rows = splitRecents(
      [
        recent("p", { origin: "s-p" }),
        recent("t1", { origin: "s-t1", parent: "s-p" }),
        recent("q", { origin: "s-q" }),
        recent("t2", { origin: "s-t2", parent: "s-p" }),
      ],
      [],
    );
    expect(keys(rows.top)).toEqual(["p", "q"]);
    expect(keys(rows.under.get("p") ?? [])).toEqual(["t1", "t2"]);
    expect(rows.under.has("q")).toBe(false);
  });

  it("leaves a running agent's ended threads to the agent's own group", () => {
    const rows = splitRecents(
      [recent("t", { origin: "s-t", parent: "s-a" }), recent("q")],
      [agent("s-a")],
    );
    expect(keys(rows.top)).toEqual(["q"]);
    expect(rows.under.size).toBe(0);
  });

  it("lists a thread whose parent is nowhere as a conversation of its own", () => {
    const rows = splitRecents([recent("t", { origin: "s-t", parent: "s-gone" })], []);
    expect(keys(rows.top)).toEqual(["t"]);
  });
});

describe("foldMark", () => {
  const unread = (id: string) => id === "u";

  it("says approval before unread, and nothing when the threads are quiet", () => {
    const waiting = agent("w", { agent_state: "needs_permission" });
    expect(foldMark([agent("u"), waiting], unread)).toBe("approval");
    expect(foldMark([agent("u"), agent("q")], unread)).toBe("unread");
    expect(foldMark([agent("q")], unread)).toBeNull();
    expect(foldMark([], unread)).toBeNull();
  });

  it("ignores an approval a dead thread still claims", () => {
    const dead = agent("d", { agent_state: "needs_permission", alive: false });
    expect(foldMark([dead], unread)).toBeNull();
  });
});
