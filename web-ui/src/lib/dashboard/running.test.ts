import { describe, expect, it } from "vitest";
import type { Session } from "../workspace/sessions";
import { isBusy } from "../workspace/sessions";
import {
  ActivityClock,
  WORKING_GRACE_MS,
  byActivity,
  cardFooter,
  cardSteps,
  foldLabel,
  foldRunning,
  jobTimeLeft,
  lastTimelineActivity,
  planLabel,
  planStepRows,
  runningAgents,
  runningJobs,
  runningPhrase,
  stepsBeyond,
  terminalsLine,
  useCards,
} from "./running";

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
  it("draws cards only when asked; rows unfold otherwise", () => {
    expect(useCards("auto")).toBe(false);
    expect(useCards("comfortable")).toBe(true);
    expect(useCards("compact")).toBe(false);
  });
});

describe("byActivity", () => {
  const idle = (id: string, created: number) => s({ id, created_at: created, agent_state: "finished" });
  const working = (id: string, created: number) => s({ id, created_at: created, agent_state: "running" });
  const none = () => undefined;

  it("puts working agents first, then whoever did something latest", () => {
    const agents = [idle("a", 1), working("b", 2), idle("c", 3), idle("d", 4)];
    // c finished a turn at 50 s, a at 90 s; d did nothing since it started.
    const timeline = new Map([
      ["a", 90_000],
      ["c", 50_000],
    ]);
    expect(byActivity(agents, isBusy, none, timeline).map((x) => x.id)).toEqual(["b", "a", "c", "d"]);
  });

  it("keeps working agents in the order they started, whatever they did since", () => {
    const agents = [working("a", 1), working("b", 2), idle("c", 3)];
    // b sent a message a moment ago; it keeps its place behind a.
    const timeline = new Map([["b", 99_000]]);
    expect(byActivity(agents, isBusy, none, timeline).map((x) => x.id)).toEqual(["a", "b", "c"]);
  });

  it("counts a stop as working for a short grace, so a flicker never moves a row", () => {
    const clock = new ActivityClock();
    const tui = (active: boolean) => s({ id: "t", created_at: 1, agent_state: null, ui: "term", agent_kind: "codex", output_active: active });
    clock.observe([tui(true)], isBusy, 1_000);
    clock.observe([tui(false)], isBusy, 2_000);
    expect(clock.working(tui(false), isBusy, 2_000 + WORKING_GRACE_MS - 1)).toBe(true);
    expect(clock.working(tui(false), isBusy, 2_000 + WORKING_GRACE_MS)).toBe(false);
    clock.observe([tui(true)], isBusy, 3_000);
    expect(clock.working(tui(true), isBusy, 99_999)).toBe(true);
  });

  it("names when a grace ends, so the order re-derives then", () => {
    const clock = new ActivityClock();
    const a = (active: boolean) => s({ id: "a", created_at: 1, agent_state: null, ui: "term", agent_kind: "codex", output_active: active });
    const b = (active: boolean) => s({ id: "b", created_at: 2, agent_state: null, ui: "term", agent_kind: "codex", output_active: active });
    expect(clock.graceEndAfter(0)).toBeNull();
    clock.observe([a(true), b(true)], isBusy, 1_000);
    clock.observe([a(false), b(true)], isBusy, 2_000);
    clock.observe([a(false), b(false)], isBusy, 5_000);
    expect(clock.graceEndAfter(5_000)).toBe(2_000 + WORKING_GRACE_MS);
    // An ordering taken after a's grace ended waits on b's only.
    expect(clock.graceEndAfter(2_000 + WORKING_GRACE_MS)).toBe(5_000 + WORKING_GRACE_MS);
    expect(clock.graceEndAfter(5_000 + WORKING_GRACE_MS)).toBeNull();
    // Working again: no grace pending for it.
    clock.observe([a(true), b(true)], isBusy, 6_000);
    expect(clock.graceEndAfter(6_000)).toBeNull();
  });

  it("falls back to creation order, newest first, with nothing else to go on", () => {
    const agents = [idle("a", 1), idle("b", 2), idle("c", 2)];
    expect(byActivity(agents, isBusy, none, new Map()).map((x) => x.id)).toEqual(["b", "c", "a"]);
  });

  it("ranks by what the page saw before the Timeline catches up", () => {
    const clock = new ActivityClock();
    const before = [working("a", 1), idle("b", 2)];
    clock.observe(before, isBusy, 1_000);
    // a stops at 5 s; its episode has not landed yet, b's older one has.
    const after = [idle("a", 1), idle("b", 2)];
    clock.observe(after, isBusy, 5_000);
    expect(clock.seen("a")).toBe(5_000);
    expect(clock.seen("b")).toBeUndefined();
    const timeline = new Map([["b", 4_000]]);
    expect(byActivity(after, isBusy, (id) => clock.seen(id), timeline).map((x) => x.id)).toEqual(["a", "b"]);
    // A session gone from the roster is forgotten.
    clock.observe([idle("b", 2)], isBusy, 6_000);
    expect(clock.seen("a")).toBeUndefined();
  });

  it("reads each session's newest Timeline stamp", () => {
    const m = lastTimelineActivity([
      { sid: "a", ts: 5 },
      { sid: "a", ts: 9 },
      { ts: 100 },
      { sid: "b", ts: 3 },
    ]);
    expect([...m.entries()]).toEqual([
      ["a", 9],
      ["b", 3],
    ]);
  });
});

describe("planStepRows", () => {
  it("reads the wire's steps tolerantly", () => {
    const plan = {
      done: 1,
      total: 20,
      steps: [{ text: "Read", status: "done" }, { text: "Fit", status: "in_progress" }, { text: "Plot", status: "blocked" }, { text: "" }, null, { status: "done" }],
    };
    expect(planStepRows(plan)).toEqual([
      { text: "Read", status: "done" },
      { text: "Fit", status: "in_progress" },
      { text: "Plot", status: "todo" },
    ]);
    expect(stepsBeyond(plan, 3)).toBe(17);
    expect(planStepRows({ done: 0, total: 2 })).toEqual([]);
    expect(planStepRows({ done: 0, total: 2, steps: "x" })).toEqual([]);
    expect(planStepRows(null)).toEqual([]);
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

describe("cardSteps", () => {
  const now = 1_000_000;
  it("lists done, the step in progress with what it is doing, the next one and the rest", () => {
    const a = s({ now_line: "editing qc.py", ui: "term", plan: { done: 3, total: 7, current: "Rerun batch 2", next: "Check the size factors" } });
    const steps = cardSteps(a, runningPhrase(a, now));
    expect(steps).toMatchObject({ done: 3, current: "Rerun batch 2", next: "Check the size factors", more: 2, aside: null });
    // The phrase for a working chat with a step IS the step: nothing beside it.
    const chat = s({ plan: { done: 3, total: 7, current: "Rerun batch 2" } });
    expect(cardSteps(chat, runningPhrase(chat, now)).doing).toBeNull();
  });
  it("puts a state phrase beside the step, or on its own line without one", () => {
    const waiting = s({ agent_state: "idle_prompt", plan: { done: 1, total: 3, current: "Pick a build" } });
    expect(cardSteps(waiting, runningPhrase(waiting, now)).doing?.text).toBe("waiting on you");
    const bare = s({ agent_state: "idle_prompt" });
    expect(cardSteps(bare, runningPhrase(bare, now))).toMatchObject({ current: null, aside: { text: "waiting on you" }, more: 0, done: 0 });
  });
  it("is empty for an idle chat without a plan", () => {
    const idle = s({ agent_state: "finished" });
    expect(cardSteps(idle, runningPhrase(idle, now))).toEqual({ done: 0, current: null, doing: null, next: null, more: 0, aside: null });
  });
});

describe("cardFooter", () => {
  it("says files changed and the branch, or nothing", () => {
    expect(cardFooter(s({ files_touched: ["/w/a", "/w/b", "/w/c"], git: { repo: "/w", worktree: "/w", branch: "fix/norm", detached: false, head: null } }))).toBe(
      "3 files changed · fix/norm",
    );
    expect(cardFooter(s({ files_touched: ["/w/a"] }))).toBe("1 file changed");
    expect(cardFooter(s({}))).toBeNull();
  });
  it("says the branch alone only when it is not the workspace's own", () => {
    const git = (branch: string) => ({ repo: "/w", worktree: "/w", branch, detached: false, head: null });
    expect(cardFooter(s({ git: git("main") }), "main")).toBeNull();
    expect(cardFooter(s({ git: git("fix/norm") }), "main")).toBe("fix/norm");
  });
});
