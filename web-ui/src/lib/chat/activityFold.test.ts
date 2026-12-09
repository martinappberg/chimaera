import { describe, expect, it } from "vitest";
import {
  compactActivitySpans,
  compactActivityTitle,
  FINISHED_FOLD_MIN,
  finishedTitle,
  foldSpans,
  foldTitle,
  type CompactStep,
} from "./activityFold";
import type { LabelledTool } from "./toolLabels";

// a = activity; m / u / n = any other row (a reply, a user message, a notice).
const spans = (row: string) => foldSpans(row.split(""), (c) => c === "a");

function tool(kind: string, over: Partial<LabelledTool> = {}): LabelledTool {
  return { tool: kind, status: "completed", locations: [], summary: null, ...over };
}

describe("foldSpans", () => {
  it("folds a run of two or more that a reply follows", () => {
    expect(spans("uaaam")).toEqual([[1, 4]]);
    expect(spans("aamaaam")).toEqual([
      [0, 2],
      [3, 6],
    ]);
  });

  it("folds a run whatever row follows it", () => {
    expect(spans("aanaaam")).toEqual([
      [0, 2],
      [3, 6],
    ]);
    expect(spans("aauaa")).toEqual([[0, 2]]);
  });

  it("leaves a lone line and the trailing run", () => {
    expect(spans("uam")).toEqual([]);
    expect(spans("amaaa")).toEqual([]);
    expect(spans("aa")).toEqual([]);
  });
});

describe("foldTitle", () => {
  it("leads with thinking, then the counted calls", () => {
    expect(
      foldTitle(3, [tool("execute"), tool("execute"), tool("read", { summary: "Read notes" })]),
    ).toBe("Thought, ran 2 commands, read a file");
    expect(foldTitle(1, [tool("agent", { title: "Agent: Measure sizes" })])).toBe(
      "Thought, ran agent “Measure sizes”",
    );
  });

  it("counts thoughts only when they are all there is", () => {
    expect(foldTitle(2, [])).toBe("Thought 2 times");
    expect(foldTitle(1, [])).toBe("Thought");
  });
});

describe("finished-work folds", () => {
  const spans = (kinds: string) => foldSpans(kinds.split(""), (k) => k === "f", FINISHED_FOLD_MIN);

  it("folds three or more settled finished lines, never fewer or the trailing run", () => {
    expect(spans("mfffm")).toEqual([[1, 4]]);
    expect(spans("mffm")).toEqual([]);
    expect(spans("mfff")).toEqual([]);
    expect(spans("ffffufff")).toEqual([[0, 4]]);
  });

  it("says what ended and how, naming each kind once", () => {
    const row = (source: string, status: string) => ({ source, status });
    expect(
      finishedTitle([
        row("task", "completed"),
        row("task", "completed"),
        row("task", "stopped"),
        row("task", "stopped"),
        row("task", "stopped"),
        row("agent", "completed"),
      ]),
    ).toBe("1 agent finished, 2 background tasks finished, 3 stopped");
    expect(finishedTitle([row("task", "failed"), row("monitor", "completed"), row("monitor", "completed")])).toBe(
      "1 background task failed, 2 monitors finished",
    );
    expect(finishedTitle([row("task", "killed"), row("task", "completed"), row("task", "killed")])).toBe(
      "1 background task finished, 2 killed",
    );
  });
});

describe("compact activity mode", () => {
  const cSpans = (row: string) => compactActivitySpans(row.split(""), (c) => c === "a");

  it("folds every contiguous activity run including single rows and the live trailing run", () => {
    expect(cSpans("uam")).toEqual([{ start: 1, end: 2, trailing: false }]);
    expect(cSpans("uamtaa")).toEqual([
      { start: 1, end: 2, trailing: false },
      { start: 4, end: 6, trailing: true },
    ]);
  });

  it("builds live and settled compact titles across providers without leaking raw thoughts", () => {
    const thoughtStep: CompactStep = {
      kind: "thought",
      uid: 1,
      text: "Let me inspect the parser carefully before editing anything.",
    };
    const headedThought: CompactStep = {
      kind: "thought",
      uid: 2,
      text: "**Checking the parser**\n\nLooks clean.",
    };
    const liveRead: CompactStep = {
      kind: "tool",
      uid: 3,
      tool: { id: "t1", ...tool("read", { status: "in_progress", locations: ["/ws/parser.ts"] }) },
    };
    const doneRead: CompactStep = {
      kind: "tool",
      uid: 3,
      tool: { id: "t1", ...tool("read", { status: "completed", locations: ["/ws/parser.ts"] }) },
    };

    expect(compactActivityTitle([thoughtStep], { live: true })).toBe("Thinking");
    expect(compactActivityTitle([thoughtStep], { live: false })).toBe("Thought");
    expect(compactActivityTitle([headedThought], { live: true })).toBe("Thinking · Checking the parser");
    expect(compactActivityTitle([headedThought], { live: false })).toBe("Thought · Checking the parser");
    expect(compactActivityTitle([thoughtStep, liveRead], { live: true })).toBe("Reading parser.ts");
    expect(
      compactActivityTitle([thoughtStep, liveRead], { live: true, activityLine: "Auditing parser edge cases" }),
    ).toBe("Auditing parser edge cases");
    expect(compactActivityTitle([thoughtStep, doneRead], { live: false })).toBe("Thought, read a file");
    expect(compactActivityTitle([doneRead], { live: true, activityKind: "thinking" })).toBe("Thinking");
    expect(compactActivityTitle([doneRead], { live: true, activityKind: "waiting" })).toBe("Read parser.ts");
    expect(compactActivityTitle([doneRead], { live: false })).toBe("Read parser.ts");
  });
});
