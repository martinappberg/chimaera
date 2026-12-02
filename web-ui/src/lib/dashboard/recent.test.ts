import { describe, expect, it } from "vitest";
import type { TimelineEntry } from "../workspace/timeline.svelte";
import { foldCountLabel, groupHeadline, recentGroups, recentRows, shortAge } from "./recent";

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

describe("recentRows", () => {
  const ep = (seq: number, sid: string, title: string, end: "finished" | "errored" = "finished"): TimelineEntry => ({
    seq,
    ts: seq * 3_600_000,
    kind: "episode",
    sid,
    title,
    end,
  });
  const restart = "The Chimaera daemon hosting this session restarted, so this chat resumed";

  it("folds identical lines from several chats into one, with the count", () => {
    const rows = recentRows([ep(1, "a", restart), ep(2, "b", restart), ep(3, "c", restart), ep(4, "d", "Plot the UMAP")], names);
    expect(rows.map((r) => [r.headline, r.count])).toEqual([
      ["Plot the UMAP", 1],
      [restart, 3],
    ]);
    expect(foldCountLabel(rows[1])).toBe("3 chats");
    expect(foldCountLabel(rows[0])).toBe("");
  });

  it("leaves a highlight to Outputs", () => {
    const highlight = { seq: 9, ts: 9 * 3_600_000, kind: "highlight", sid: "a", title: "Loss", highlight: { path: "p.png", caption: "Loss" } };
    const rows = recentRows([ep(1, "a", "Plot the UMAP"), highlight], names);
    expect(rows.map((r) => r.headline)).toEqual(["Plot the UMAP"]);
  });

  it("keeps the newest one's age and the highest seq for the new dot", () => {
    const [row] = recentRows([ep(1, "a", restart), ep(5, "b", restart)], names);
    expect(row.group.ts).toBe(5 * 3_600_000);
    expect(row.seq).toBe(5);
  });

  it("never folds bad news into good", () => {
    const rows = recentRows([ep(1, "a", "Run it"), ep(2, "b", "Run it", "errored")], names);
    expect(rows.map((r) => [r.bad, r.count])).toEqual([
      [true, 1],
      [false, 1],
    ]);
  });

  it("takes four rows after folding", () => {
    const entries = [
      ...[1, 2, 3, 4, 5].map((i) => ep(i + 10, `s${i}`, restart)),
      ep(1, "x", "one"),
      ep(2, "y", "two"),
      ep(3, "z", "three"),
      ep(4, "w", "four"),
    ];
    const rows = recentRows(entries, names);
    expect(rows.map((r) => r.headline)).toEqual([restart, "four", "three", "two"]);
    expect(rows[0].count).toBe(5);
  });
});
