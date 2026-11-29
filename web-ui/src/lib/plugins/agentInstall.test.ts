import { describe, expect, it } from "vitest";
import { agentInstallKey, deriveInstallStates, installAnswer, installState, pruneStopping } from "./agentInstall";
import { type AgentInstallJob } from "./store";
import { normalizeInstallJob } from "./pluginActions";

function job(phase: AgentInstallJob["phase"], extra: Partial<AgentInstallJob> = {}): AgentInstallJob {
  return {
    id: "j1",
    agent: "codex",
    plugin: "pptx",
    workspace_id: "ws",
    agent_plugin_id: "decks@x",
    mode: "install",
    phase,
    message: phase === "failed" ? "Install failed (exit 7)." : "",
    output: phase === "failed" ? "error: no network" : null,
    truncated: false,
    exit_status: phase === "failed" ? 7 : null,
    started_ms: 1,
    ended_ms: phase === "running" ? null : 2,
    ...extra,
  };
}

const key = agentInstallKey("ws", "pptx", "codex", "decks@x");
const none = new Map();
const noJobs = new Map<string, AgentInstallJob[]>();

describe("agent install state", () => {
  it("a row is idle unless something says otherwise, and keys by workspace, plugin, agent and id", () => {
    const map = new Map([[key, { state: "failed" as const, message: "no", output: null, job: null }]]);
    expect(installState(map, "ws", "pptx", "codex", "decks@x")).toEqual({ state: "failed", message: "no", output: null, job: null });
    expect(installState(map, "ws", "pptx", "claude", "decks@x")).toEqual({ state: "idle" });
    expect(installState(map, null, "pptx", "codex", "decks@x")).toEqual({ state: "idle" });
  });

  it("busy from the click, then while the reported job runs — a reload or second window included", () => {
    // The POST still on its way: busy, with no job Stop could name yet.
    expect(deriveInstallStates(new Map([[key, { state: "busy" }]]), noJobs, new Set()).get(key)).toEqual({ state: "busy", job: null });
    const running = new Map([["ws", [job("running")]]]);
    expect(deriveInstallStates(none, running, new Set()).get(key)).toEqual({ state: "busy", job: { agent: "codex", id: "j1" } });
    // The click in flight and its job both known: the job is Stop's.
    expect(deriveInstallStates(new Map([[key, { state: "busy" }]]), running, new Set()).get(key)).toEqual({
      state: "busy",
      job: { agent: "codex", id: "j1" },
    });
    // Another row of the same plugin is untouched.
    expect(deriveInstallStates(none, running, new Set()).get(agentInstallKey("ws", "pptx", "claude", "decks@x"))).toBeUndefined();
  });

  it("a finished job leaves nothing but a failure, with its output and the job to acknowledge", () => {
    expect(deriveInstallStates(none, new Map([["ws", [job("done")]]]), new Set()).get(key)).toBeUndefined();
    expect(deriveInstallStates(none, new Map([["ws", [job("cancelled")]]]), new Set()).get(key)).toBeUndefined();
    expect(deriveInstallStates(none, new Map([["ws", [job("failed")]]]), new Set()).get(key)).toEqual({
      state: "failed",
      message: "Install failed (exit 7).",
      output: "error: no network",
      job: { agent: "codex", id: "j1" },
    });
    // Dismissed here: gone at once.
    expect(deriveInstallStates(none, new Map([["ws", [job("failed")]]]), new Set(["j1"])).get(key)).toBeUndefined();
  });

  it("a stopped job is not a failure: the row is idle again, the plain Add / Update", () => {
    const stopped = new Map([["ws", [job("cancelled", { message: "Install cancelled." })]]]);
    expect(deriveInstallStates(none, stopped, new Set()).get(key)).toBeUndefined();
    expect(installState(deriveInstallStates(none, stopped, new Set()), "ws", "pptx", "codex", "decks@x")).toEqual({ state: "idle" });
  });

  it("a refusal shows unless a job is running for the row", () => {
    const refused = new Map([[key, { state: "failed" as const, message: "already installing" }]]);
    expect(deriveInstallStates(refused, noJobs, new Set()).get(key)).toEqual({ state: "failed", message: "already installing", output: null, job: null });
    expect(deriveInstallStates(refused, new Map([["ws", [job("running")]]]), new Set()).get(key)).toEqual({
      state: "busy",
      job: { agent: "codex", id: "j1" },
    });
  });

  it("an answer with a job is the background path; a session alone is an older daemon's terminal", () => {
    expect(installAnswer({ job: job("running"), session_id: null })).toBe("job");
    expect(installAnswer({ job: null, session_id: "s1" })).toBe("session");
    expect(installAnswer({ job: null, session_id: null })).toBe("none");
  });

  it("a job from the wire is checked, and an older daemon's report has none", () => {
    expect(normalizeInstallJob({ id: "j", agent: "claude", plugin: "p", agent_plugin_id: "a@m", phase: "done" })).toMatchObject({
      phase: "done",
      mode: "install",
      output: null,
    });
    expect(normalizeInstallJob({ id: "j", agent: "claude", plugin: "p", agent_plugin_id: "a@m", phase: "weird" })).toBeNull();
    expect(normalizeInstallJob(null)).toBeNull();
    expect(normalizeInstallJob({ session_id: "s" })).toBeNull();
  });
});

describe("a report asked before the job started", () => {
  it("keeps a job this window just started, and nothing else, when the report lacks it", async () => {
    const { mergeReportedJobs } = await import("./pluginActions");
    const mine = job("running", { id: "new" });
    const seeded = new Map([["new", 1_000]]);
    expect(mergeReportedJobs([mine], [], seeded, 2_000)).toEqual([mine]);
    // Too long ago, or not this window's: the report wins.
    expect(mergeReportedJobs([mine], [], seeded, 60_000)).toEqual([]);
    expect(mergeReportedJobs([mine], [], new Map(), 2_000)).toEqual([]);
    // The report knows the agent's job: it is the truth.
    const done = job("done", { id: "new" });
    expect(mergeReportedJobs([mine], [done], seeded, 2_000)).toEqual([done]);
  });
});

describe("stop requests", () => {
  it("keep only jobs the report shows running: finished, cancelled or gone ones drop out", () => {
    const stopping = new Set(["run", "done", "stopped", "gone"]);
    const jobs = new Map([
      ["ws", [job("running", { id: "run" }), job("done", { id: "done" }), job("cancelled", { id: "stopped" })]],
    ]);
    expect([...pruneStopping(stopping, jobs)]).toEqual(["run"]);
    expect(pruneStopping(stopping, noJobs).size).toBe(0);
  });
});
