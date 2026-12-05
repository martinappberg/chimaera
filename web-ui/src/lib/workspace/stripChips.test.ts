import { describe, expect, it } from "vitest";

import type { AgentState, Session } from "./sessions";
import { isWorking, stripChips, type ChipSignals } from "./stripChips";
import type { AgentGroup } from "./threads";

function agent(id: string, state: AgentState | null = "finished", over: Partial<Session> = {}): Session {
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
    workspace_id: "ws",
    kind: "agent",
    agent_kind: "claude",
    agent_state: state,
    agent_title: null,
    ...over,
  } as Session;
}

const group = (head: Session, threads: Session[] = []): AgentGroup => ({ head, threads, earlier: [] });

function signals(unread: string[] = [], asking: string[] = []): ChipSignals {
  return { isUnread: (id) => unread.includes(id), asks: (s) => asking.includes(s.id) };
}

describe("stripChips", () => {
  it("is empty while nothing has news", () => {
    expect(stripChips([group(agent("a")), group(agent("b"), [agent("t")])], "a", signals())).toEqual([]);
  });

  it("gives a chip to a working, an unread and a waiting agent, in the rail's order", () => {
    const chips = stripChips(
      [group(agent("w", "running")), group(agent("quiet")), group(agent("u")), group(agent("p", "needs_permission"))],
      null,
      signals(["u"]),
    );
    expect(chips.map((c) => [c.row.id, c.news])).toEqual([
      ["w", "working"],
      ["u", "unread"],
      ["p", "waiting"],
    ]);
    expect(chips.every((c) => c.carrier === c.row)).toBe(true);
  });

  it("puts waiting over unread over working on one agent", () => {
    const busy = agent("a", "finished", { background_running: 2 });
    expect(stripChips([group(busy)], null, signals(["a"]))[0].news).toBe("unread");
    expect(stripChips([group(agent("a", "needs_permission"))], null, signals(["a"]))[0].news).toBe("waiting");
  });

  it("rolls a thread's news up into its agent's chip, and opens the thread", () => {
    const head = agent("a");
    const waiting = agent("t2", "needs_permission");
    const [chip] = stripChips([group(head, [agent("t1", "running"), waiting])], null, signals());
    expect(chip.row).toBe(head);
    expect(chip.news).toBe("waiting");
    expect(chip.carrier).toBe(waiting);
  });

  it("keeps the chip on the agent when it is as loud as its threads", () => {
    const head = agent("a", "running");
    const [chip] = stripChips([group(head, [agent("t", "running")])], null, signals());
    expect(chip.carrier).toBe(head);
  });

  it("lets a louder thread take the chip from a working agent", () => {
    const head = agent("a", "running");
    const done = agent("t");
    const [chip] = stripChips([group(head, [done])], null, signals(["t"]));
    expect(chip.news).toBe("unread");
    expect(chip.carrier).toBe(done);
  });

  it("counts a wake request as waiting, on the agent or a thread", () => {
    expect(stripChips([group(agent("a"))], null, signals([], ["a"]))[0].news).toBe("waiting");
    const asked = agent("t");
    const [chip] = stripChips([group(agent("a"), [asked])], null, signals([], ["t"]));
    expect(chip.news).toBe("waiting");
    expect(chip.carrier).toBe(asked);
  });

  it("never waits on a session that is not running", () => {
    const dead = agent("a", "needs_permission", { alive: false });
    expect(stripChips([group(dead)], null, signals([], ["a"]))).toEqual([]);
  });

  it("marks the chip focused for the agent or any of its threads", () => {
    const groups = [group(agent("a", "running"), [agent("t")])];
    expect(stripChips(groups, "a", signals())[0].focused).toBe(true);
    expect(stripChips(groups, "t", signals())[0].focused).toBe(true);
    expect(stripChips(groups, "other", signals())[0].focused).toBe(false);
    expect(stripChips(groups, null, signals())[0].focused).toBe(false);
  });
});

describe("isWorking", () => {
  it("is a running turn or background work, never a stalled or ended one", () => {
    expect(isWorking(agent("a", "running"))).toBe(true);
    expect(isWorking(agent("a", "finished", { background_running: 1 }))).toBe(true);
    expect(isWorking(agent("a", "running", { stalled: true }))).toBe(false);
    expect(isWorking(agent("a", "finished"))).toBe(false);
    expect(isWorking(agent("a", "running", { alive: false }))).toBe(false);
  });
});
