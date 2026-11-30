import { describe, expect, it } from "vitest";
import type { Session } from "../workspace/sessions";
import { foldLabel, foldRunning, jobTimeLeft, planLabel, runningAgents, runningJobs, runningPhrase, terminalsLine, useCards } from "./running";

function s(over: Partial<Session>): Session {
  return {
    id: "a",
    name: "a",
    cwd: "/w",
    cols: 80,
    rows: 24,
    created_at: 1,
    alive: true,
    exit_status: null,
    title: null,
    workspace_id: "w",
    kind: "agent",
    agent_state: "running",
    agent_title: null,
    ui: "chat",
    ...over,
  };
}

describe("runningAgents", () => {
  it("lists live agents of the workspace by creation, never the Mastermind", () => {
    const list = runningAgents(
      [
        s({ id: "b", created_at: 2 }),
        s({ id: "a", created_at: 1 }),
        s({ id: "mm", created_at: 0, mastermind: true }),
        s({ id: "dead", alive: false }),
        s({ id: "other", workspace_id: "x" }),
        s({ id: "sh", kind: "shell", agent_state: null }),
      ],
      "w",
    );
    expect(list.map((x) => x.id)).toEqual(["a", "b"]);
  });
});

describe("useCards", () => {
  it("follows the density setting", () => {
    expect(useCards(3, "auto")).toBe(true);
    expect(useCards(4, "auto")).toBe(false);
    expect(useCards(8, "comfortable")).toBe(true);
    expect(useCards(1, "compact")).toBe(false);
  });
});

describe("planLabel", () => {
  it("reads done/total", () => {
    expect(planLabel({ done: 3, total: 7 })).toBe("3/7");
    expect(planLabel({ done: 0, total: 0 })).toBeNull();
    expect(planLabel(null)).toBeNull();
    expect(planLabel(undefined)).toBeNull();
  });
});

describe("runningPhrase", () => {
  const now = 1_000_000;
  it("prefers the step in progress while running", () => {
    expect(runningPhrase(s({ plan: { done: 1, total: 3, current: "Rerun batch 2" } }), now)).toMatchObject({
      text: "Rerun batch 2",
      markdown: true,
    });
  });
  it("says waiting on you and errors in the rail's words", () => {
    expect(runningPhrase(s({ agent_state: "idle_prompt" }), now)).toMatchObject({ text: "waiting on you", tone: "warn" });
    expect(runningPhrase(s({ agent_state: "errored" }), now)?.tone).toBe("err");
    expect(runningPhrase(s({ agent_state: "rate_limited" }), now)?.text).toBe("rate limited");
  });
  it("says when a looping chat wakes, never finished", () => {
    const p = runningPhrase(
      s({ agent_state: "finished", next_wake: { at_ms: now + 4 * 60_000, label: "check the job", count: 1 } }),
      now,
    );
    expect(p?.text).toBe("wakes in 4m · check the job");
  });
  it("calls out a stalled claim", () => {
    expect(runningPhrase(s({ stalled: true, ui: "term" }), now)?.text).toBe("no output for a while");
  });
  it("says nothing for a chat that is simply idle or finished", () => {
    expect(runningPhrase(s({ agent_state: "finished" }), now)).toBeNull();
    expect(runningPhrase(s({ agent_state: "finished", status_detail: "review ready" }), now)).toBeNull();
    expect(runningPhrase(s({ agent_state: "finished", plan: { done: 3, total: 3, current: "stale step" } }), now)).toBeNull();
    expect(runningPhrase(s({ agent_state: null }), now)).toBeNull();
  });
  it("says what a working agent is on, or nothing", () => {
    expect(runningPhrase(s({ ui: "term", now_line: "ran Bash" }), now)?.text).toBe("ran Bash");
    expect(runningPhrase(s({}), now)).toBeNull();
  });
});

describe("jobs and terminals", () => {
  it("keeps running jobs and words their time left", () => {
    const jobs = [
      { id: "1", name: "align", partition: "p", state: "RUNNING", time_left: "2:14:00", nodes: "n1" },
      { id: "2", name: "wait", partition: "p", state: "PENDING", time_left: "4:00:00", nodes: "" },
    ];
    expect(runningJobs(jobs).map((j) => j.id)).toEqual(["1"]);
    expect(jobTimeLeft("2:14:00")).toBe("2h 14m left");
    expect(jobTimeLeft("UNLIMITED")).toBe("UNLIMITED");
    expect(jobTimeLeft("NOT_SET")).toBe("");
  });
  it("counts terminals and busy ones", () => {
    const shell = (id: string, phase: Session["phase"]) => s({ id, kind: "shell", agent_state: null, ui: "term", phase });
    expect(terminalsLine([shell("t1", "ready"), shell("t2", "running")], "w")).toBe("2 terminals · 1 running a command");
    expect(terminalsLine([shell("t1", "ready")], "w")).toBe("1 terminal");
    expect(terminalsLine([], "w")).toBeNull();
  });
});

describe("foldRunning", () => {
  // Agents by number; the busy ones are the multiples of five.
  const agents = Array.from({ length: 17 }, (_, i) => i + 1);
  const busy = (n: number) => n % 5 === 0;

  it("never folds a busy agent and keeps creation order", () => {
    const { shown, hidden } = foldRunning(agents, busy, false);
    expect(shown).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 10, 15]);
    expect(hidden).toBe(7);
    expect(foldLabel(hidden)).toBe("7 more idle");
  });

  it("shows every busy agent even past the limit", () => {
    const { shown, hidden } = foldRunning(agents, (n) => n <= 12, false);
    expect(shown).toEqual(agents.slice(0, 12));
    expect(hidden).toBe(5);
  });

  it("never hides a single idle agent behind a fold row", () => {
    expect(foldRunning(agents.slice(0, 11), () => false, false)).toEqual({ shown: agents.slice(0, 11), hidden: 0 });
    expect(foldRunning(agents.slice(0, 12), () => false, false).hidden).toBe(2);
  });

  it("shows all when expanded or within the limit", () => {
    expect(foldRunning(agents, busy, true)).toEqual({ shown: agents, hidden: 0 });
    expect(foldRunning([1, 2, 3], () => false, false)).toEqual({ shown: [1, 2, 3], hidden: 0 });
  });
});
