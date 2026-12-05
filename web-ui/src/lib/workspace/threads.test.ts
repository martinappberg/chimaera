import { describe, expect, it } from "vitest";
import type { RecentConvo } from "./launcher";
import type { Session } from "./sessions";
import {
  flatOrder,
  foldMark,
  groupAgents,
  moveInRail,
  originOf,
  railOrder,
  railSpotAt,
  splitRecents,
} from "./threads";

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

describe("the rail's order and moves", () => {
  const ids = (rows: readonly Session[]) => rows.map((s) => s.id);

  it("puts placed rows first, by rank, then the rest as given", () => {
    const rows = [agent("a"), agent("b", { rank: 1 }), agent("c"), agent("d", { rank: 0 })];
    expect(ids(railOrder(rows))).toEqual(["d", "b", "a", "c"]);
    expect(ids(flatOrder(groupAgents(rows, [])))).toEqual(["d", "b", "a", "c"]);
  });

  it("moves a row above another and numbers every row again", () => {
    const moved = moveInRail([agent("a"), agent("b"), agent("c")], "c", { parent: null, before: "a" });
    expect(ids(railOrder(moved ?? []))).toEqual(["c", "a", "b"]);
    expect(moved?.map((s) => s.rank)).toEqual([1, 2, 0]);
  });

  it("nests under a head, and under a thread's parent when dropped on a thread", () => {
    const rows = [agent("a"), agent("b", { parent: "a" }), agent("c")];
    const moved = moveInRail(rows, "c", { parent: "b", before: "b" });
    const groups = groupAgents(moved ?? [], []);
    expect(groups.map((g) => [g.head.id, ...g.threads.map((t) => t.id)])).toEqual([["a", "c", "b"]]);
    const out = moveInRail(moved ?? [], "c", { parent: null, before: null });
    expect(groupAgents(out ?? [], []).map((g) => g.head.id)).toEqual(["a", "c"]);
  });

  it("refuses a row under itself or under its own thread", () => {
    const rows = [agent("a"), agent("b", { parent: "a" })];
    expect(moveInRail(rows, "a", { parent: "a", before: null })).toBeNull();
    expect(moveInRail(rows, "a", { parent: "b", before: null })).toBeNull();
    expect(moveInRail(rows, "x", { parent: null, before: null })).toBeNull();
  });

  it("an agent with running threads cannot become a thread, and still reorders", () => {
    const rows = [agent("a"), agent("t", { parent: "a" }), agent("b")];
    expect(moveInRail(rows, "a", { parent: "b", before: null })).toBeNull();
    const after = moveInRail(rows, "a", { parent: null, before: null }) ?? [];
    expect(groupAgents(after, []).map((g) => [g.head.id, ...g.threads.map((t) => t.id)])).toEqual([["b"], ["a", "t"]]);
    // Once its thread has left, it nests like any other row.
    const alone = moveInRail(rows, "t", { parent: null, before: null }) ?? [];
    expect(moveInRail(alone, "a", { parent: "b", before: null })).not.toBeNull();
  });
});

describe("railSpotAt", () => {
  // a (open: a1, a2), b, c — rows 30px tall with a 1px gap, threads 18px in.
  const rows = [agent("a"), agent("a1", { parent: "a" }), agent("a2", { parent: "a" }), agent("b"), agent("c")];
  const groups = groupAgents(rows, []);
  const box = (id: string, n: number, thread = false) => ({
    id,
    top: 100 + n * 31,
    bottom: 130 + n * 31,
    left: thread ? 26 : 8,
  });
  const boxes = [box("a", 0), box("a1", 1, true), box("a2", 2, true), box("b", 3), box("c", 4)];
  const open = () => false;
  const at = (drag: string, n: number, part: number, x = 120) =>
    railSpotAt(groups, open, boxes, drag, x, 100 + n * 31 + part * 30);

  it("a head's middle nests, its edges place a line", () => {
    expect(at("c", 3, 0.5)).toEqual({ parent: "b", before: null, mark: { kind: "into", id: "b" } });
    expect(at("c", 3, 0.1)).toEqual({ before: "b", mark: { kind: "top", id: "b" } });
    expect(at("a", 3, 0.9)).toEqual({ before: "c", mark: { kind: "bottom", id: "b" } });
  });

  it("under an open head the line is its first thread", () => {
    expect(at("c", 0, 0.9)).toEqual({ parent: "a", before: "a1", mark: { kind: "top", id: "a1" } });
  });

  it("a thread's halves place it among the threads; the last one's bottom leaves the group by the edge", () => {
    expect(at("c", 1, 0.2)).toEqual({ parent: "a", before: "a1", mark: { kind: "top", id: "a1" } });
    expect(at("c", 2, 0.8)).toEqual({ parent: "a", before: null, mark: { kind: "bottom", id: "a2" } });
    expect(at("a1", 2, 0.8, 10)).toEqual({ parent: null, before: "b", mark: { kind: "out", id: "a2" } });
  });

  it("never lands a row above itself, on itself or under its own threads", () => {
    expect(at("b", 3, 0.1)).toEqual({ before: "c", mark: { kind: "top", id: "b" } });
    expect(at("b", 3, 0.5)).toBeNull();
    expect(at("a", 1, 0.2)).toBeNull();
    expect(at("a", 0, 0.9)).toBeNull();
  });

  it("an agent carrying threads only lands above or below a whole group", () => {
    // Over another agent's middle: a line, never "into".
    expect(at("a", 3, 0.6)).toEqual({ before: "c", mark: { kind: "bottom", id: "b" } });
    expect(at("a", 3, 0.3)).toEqual({ before: "b", mark: { kind: "top", id: "b" } });
    // b carries a thread too: dragged over a's group it goes below all of it.
    const both = [...rows, agent("b1", { parent: "b" })];
    const spot = (n: number, part: number) =>
      railSpotAt(groupAgents(both, []), open, boxes, "b", 120, 100 + n * 31 + part * 30);
    expect(spot(0, 0.7)).toEqual({ before: "c", mark: { kind: "out", id: "a2" } });
    expect(spot(0, 0.2)).toEqual({ before: "a", mark: { kind: "top", id: "a" } });
    const c = (n: number, part: number) =>
      railSpotAt(groupAgents([...rows, agent("c1", { parent: "c" })], []), open, boxes, "c", 120, 100 + n * 31 + part * 30);
    expect(c(1, 0.5)).toEqual({ before: "b", mark: { kind: "out", id: "a2" } });
    expect(c(0, 0.6)).toEqual({ before: "b", mark: { kind: "out", id: "a2" } });
  });

  it("a folded head takes a drop below it as a row of its own, and nothing counts off the list", () => {
    expect(railSpotAt(groups, () => true, boxes, "c", 120, 100 + 0.9 * 30)).toEqual({
      before: "b",
      mark: { kind: "bottom", id: "a" },
    });
    expect(railSpotAt(groups, open, boxes, "c", 120, 40)).toBeNull();
    expect(railSpotAt(groups, open, [], "c", 120, 110)).toBeNull();
  });

  it("a row drawn as a head sends no parent when it only reorders", () => {
    // Threads switched off: the rail is flat, and moving a thread keeps its link.
    const flat = groupAgents(rows, [], false);
    const flatBoxes = rows.map((r, n) => box(r.id, n));
    const spot = railSpotAt(flat, open, flatBoxes, "a1", 120, 100 + 4 * 31 + 0.9 * 30, false);
    expect(spot).toEqual({ before: null, mark: { kind: "bottom", id: "c" } });
    const moved = moveInRail(rows, "a1", { before: spot?.before ?? null }) ?? [];
    expect(moved.find((s) => s.id === "a1")?.parent).toBe("a");
    expect(ids(railOrder(moved))).toEqual(["a", "a2", "b", "c", "a1"]);
  });

  it("an orphan thread drawn as a head keeps its parent on a reorder", () => {
    // t's parent "gone" is not running: t is drawn as a head of its own.
    const orphans = [agent("t", { parent: "gone" }), agent("b"), agent("c")];
    const drawn = groupAgents(orphans, []);
    expect(drawn.map((g) => g.head.id)).toEqual(["t", "b", "c"]);
    const spot = railSpotAt(drawn, open, [box("t", 0), box("b", 1), box("c", 2)], "t", 120, 100 + 2 * 31 + 0.1 * 30);
    expect(spot).toEqual({ before: "c", mark: { kind: "top", id: "c" } });
    const moved = moveInRail(orphans, "t", { before: "c" }) ?? [];
    expect(moved.find((s) => s.id === "t")?.parent).toBe("gone");
    expect(ids(railOrder(moved))).toEqual(["b", "t", "c"]);
  });

  it("a thread dragged out of a running group still sends null", () => {
    const spot = at("a1", 2, 0.8, 10);
    expect(spot).toEqual({ parent: null, before: "b", mark: { kind: "out", id: "a2" } });
    expect(spot !== null && "parent" in spot).toBe(true);
    const moved = moveInRail(rows, "a1", { parent: null, before: "b" }) ?? [];
    expect(moved.find((s) => s.id === "a1")?.parent).toBeNull();
  });
});
