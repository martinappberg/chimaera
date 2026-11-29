import { describe, expect, it } from "vitest";
import type { TimelineEntry } from "../workspace/timeline.svelte";
import { groupHeadline, recentGroups, shortAge } from "./recent";

const names = (sid: string) => (sid === "s1" ? "fix normalization" : undefined);

describe("recentGroups", () => {
  it("takes the newest groups", () => {
    const entries: TimelineEntry[] = Array.from({ length: 6 }, (_, i) => ({
      seq: i + 1,
      ts: (i + 1) * 3_600_000,
      kind: "command",
      command: { text: `cmd${i}`, exit: 0, ms: 1000, source: "user" },
    }));
    expect(recentGroups(entries).map((g) => g.seq)).toEqual([6, 5, 4, 3]);
  });
});

describe("groupHeadline", () => {
  const g = (e: TimelineEntry) => recentGroups([e])[0];
  it("uses the user's prompt for an episode", () => {
    expect(groupHeadline(g({ seq: 1, ts: 1, kind: "episode", sid: "s1", title: "Compare size factors", end: "finished" }), names)).toBe(
      "Compare size factors",
    );
    expect(groupHeadline(g({ seq: 1, ts: 1, kind: "episode", sid: "s1", end: "errored" }), names)).toBe(
      "fix normalization was active · errored",
    );
  });
  it("words commands, jobs and crashes", () => {
    expect(groupHeadline(g({ seq: 1, ts: 1, kind: "command", command: { text: "make", exit: 2, ms: 10, source: "user" } }), names)).toBe(
      "make failed · exit 2",
    );
    expect(groupHeadline(g({ seq: 1, ts: 1, kind: "job", job: { id: "9", name: "align_batch2", state: "OUT_OF_MEMORY" } }), names)).toBe(
      "align_batch2 out of memory",
    );
    expect(groupHeadline(g({ seq: 1, ts: 1, kind: "session", sid: "s1", end: "errored" }), names)).toBe("fix normalization crashed");
  });
});

describe("shortAge", () => {
  it("is short", () => {
    expect(shortAge(0, 30_000)).toBe("now");
    expect(shortAge(0, 25 * 60_000)).toBe("25m");
    expect(shortAge(0, 3 * 3_600_000)).toBe("3h");
    expect(shortAge(0, 2 * 86_400_000)).toBe("2d");
  });
});
