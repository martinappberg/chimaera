import { describe, expect, it } from "vitest";
import { quoteTag } from "./replyTags";
import {
  findInSqueezed,
  findPassageBlock,
  keepAnchors,
  looseKey,
  nearest,
  passageOf,
  publishQuotes,
  quotesFrom,
  sessionAnchors,
  watchQuotes,
  squeeze,
} from "./replyMarks";
import type { ChatBlock } from "./store.svelte";

function block(uid: number, kind: "message" | "user" | "tool", text: string): ChatBlock {
  return { uid, kind, text } as unknown as ChatBlock;
}

describe("a quoted passage, found again", () => {
  it("reads the passage back from what a quote tag sends", () => {
    const tag = quoteTag("line one\n\nline two")!;
    expect(passageOf(tag.whole)).toBe("line one\n\nline two");
    // Cut at the quote's cap: the ellipsis was never in the transcript.
    expect(passageOf("> some words…")).toBe("some words");
  });

  it("picks the occurrence nearest to where the mark was made", () => {
    const hay = "abcXabcXabc";
    expect(nearest(hay, "abc", 0)).toBe(0);
    expect(nearest(hay, "abc", 5)).toBe(4);
    expect(nearest(hay, "abc", 100)).toBe(8);
    expect(nearest(hay, "zzz", 0)).toBe(-1);
    expect(nearest(hay, "", 0)).toBe(-1);
  });

  it("finds a passage in a row's text whatever the whitespace between", () => {
    const row = squeeze("Batches 1 and 2\nstill   separate by donor. Batches 1 and 2 again.");
    const found = findInSqueezed(row, "Batches 1 and 2 still separate", 0);
    expect(found).toEqual([0, squeeze("Batches 1 and 2 still separate").length]);
    // The second occurrence, by where the mark was made.
    const second = row.lastIndexOf("Batches1and2");
    expect(findInSqueezed(row, "Batches 1 and 2", second)).toEqual([second, second + 12]);
    expect(findInSqueezed(row, "never said", 0)).toBeNull();
  });

  it("falls back to the passage's first line when the rest is elsewhere", () => {
    const row = squeeze("The first paragraph ends here.");
    const passage = "first paragraph ends here.\nA tool row's text between";
    expect(findInSqueezed(row, passage, 0)).toEqual([3, 3 + squeeze("first paragraph ends here.").length]);
    // A first line too short to tell anything apart is not tried alone.
    expect(findInSqueezed(squeeze("ok then"), "ok\nsomething else", 0)).toBeNull();
  });

  it("matches a selection of rendered Markdown against its source", () => {
    const source = "1. Use **Harmony** for the [batches](docs/batch.md)\n2. Then `scVI`";
    expect(looseKey(source)).toContain(looseKey("Use Harmony for the batches\nThen scVI"));
  });

  it("finds the nearest message before the reply that holds the passage", () => {
    const blocks = [
      block(1, "message", "Batches 1 and 2 still separate by donor."),
      block(2, "tool", "Batches 1 and 2 still separate by donor."),
      block(3, "message", "As said: **Batches 1 and 2** still separate by donor."),
      block(4, "user", "> Batches 1 and 2 still separate by donor\n\nwhy?"),
    ];
    const passage = "Batches 1 and 2 still separate by donor";
    expect(findPassageBlock(blocks, passage, 3)).toBe(3);
    expect(findPassageBlock(blocks, passage, 2)).toBe(1);
    // The user's own reply that quoted it is not where it came from.
    expect(findPassageBlock(blocks, passage, blocks.length)).toBe(3);
    expect(findPassageBlock(blocks, "nothing like it was ever said", blocks.length)).toBeNull();
    expect(findPassageBlock(blocks, "   ", blocks.length)).toBeNull();
  });

  it("keeps only the anchors whose tag the draft still holds", () => {
    const own = sessionAnchors("s1");
    own.set("> a", { uid: 1, at: 0 });
    own.set("> b", { uid: 2, at: 4 });
    keepAnchors("s1", ["> b"]);
    expect([...sessionAnchors("s1").keys()]).toEqual(["> b"]);
    keepAnchors("s1", []);
    expect(sessionAnchors("s1").size).toBe(0);
  });
});

describe("what the window's drafts quote", () => {
  it("marks a passage in the session it was selected in, whichever draft quotes it", () => {
    const chat = {};
    const kai = {};
    const dropped: string[] = [];
    let told = 0;
    const stop = watchQuotes(() => told++);
    publishQuotes(chat, { session: "s1", quotes: [{ whole: "> own", from: "s1" }, { whole: "> untagged" }], drop: (w) => dropped.push(w) });
    // kai's docked composer quotes a passage of s1's transcript: no ×.
    publishQuotes(kai, { session: "kai", quotes: [{ whole: "> handed", from: "s1" }, { whole: "> kai's own" }], drop: null });
    expect(told).toBe(2);
    const s1 = quotesFrom("s1");
    expect(s1.map((q) => q.whole)).toEqual(["> own", "> untagged", "> handed"]);
    expect(s1.map((q) => q.drop !== null)).toEqual([true, true, false]);
    s1[0].drop?.();
    expect(dropped).toEqual(["> own"]);
    // A tag with no source is its own draft's session's.
    expect(quotesFrom("kai").map((q) => q.whole)).toEqual(["> kai's own"]);
    expect(quotesFrom("elsewhere")).toEqual([]);
    // The same words quoted by both: one mark, with the × the chat offers.
    publishQuotes(kai, { session: "kai", quotes: [{ whole: "> own", from: "s1" }], drop: null });
    expect(quotesFrom("s1").filter((q) => q.whole === "> own").map((q) => q.drop !== null)).toEqual([true]);
    // A composer that goes takes its quotes with it.
    publishQuotes(chat, null);
    expect(quotesFrom("s1").map((q) => [q.whole, q.drop])).toEqual([["> own", null]]);
    publishQuotes(kai, null);
    expect(quotesFrom("s1")).toEqual([]);
    publishQuotes(kai, null);
    expect(told).toBe(5);
    stop();
  });
});
