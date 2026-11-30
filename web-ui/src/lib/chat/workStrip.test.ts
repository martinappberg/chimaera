import { describe, expect, it } from "vitest";
import { foldWork, workParts } from "./workStrip";

describe("pinned work folding", () => {
  it("folds tasks, background work and a schedule into one strip", () => {
    const parts = workParts({ goal: false, plan: true, open: false, agents: false, background: true, schedule: true });
    expect(parts).toEqual(["plan", "background", "schedule"]);
    expect(foldWork(parts, false)).toBe(true);
  });

  it("lists open items after the task list, as their own kind", () => {
    const parts = workParts({ goal: true, plan: true, open: true, agents: true, background: false, schedule: false });
    expect(parts).toEqual(["goal", "plan", "open", "agents"]);
    expect(foldWork(parts, false)).toBe(true);
    expect(workParts({ goal: false, plan: false, open: true, agents: false, background: false, schedule: false })).toEqual(["open"]);
  });

  it("keeps a folded strip stable as work finishes, then releases the lone card", () => {
    expect(foldWork(["plan", "schedule"], true)).toBe(true);
    expect(foldWork(["plan", "schedule"], false)).toBe(false);
    expect(foldWork(["plan"], true)).toBe(false);
    expect(foldWork([], true)).toBe(false);
  });
});
