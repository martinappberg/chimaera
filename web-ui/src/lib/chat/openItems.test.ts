import { describe, expect, it } from "vitest";
import {
  OPEN_ITEMS_MAX,
  settledLine,
  afterColon,
  optionNames,
  asSentence,
  explanation,
  openItemChanges,
  openJumpLinks,
  openMarkerUids,
  openSummary,
  openTurnSummary,
  parseClosedItems,
  parseOpenItems,
  pickJoiner,
  type OpenItem,
} from "./openItems";

const wire = {
  id: "batch-correction",
  question: "Which batch correction?",
  why: "Batches 1 and 2 still separate by donor, so clusters would follow donors.",
  pick: "Harmony",
  because: "It keeps the rare populations apart and runs on CPU in minutes.",
  options: [
    { name: "scVI", note: "mixes better, but needs a GPU job of about two hours." },
    { name: "ComBat", note: "fast, but tends to flatten rare populations." },
    { name: "no correction" },
  ],
  raised_ms: 1_795_990_000_000,
  updated_ms: 1_795_990_000_000,
};

const item = (over: Partial<OpenItem> = {}): OpenItem => ({
  ...parseOpenItems([wire])[0],
  ...over,
});

describe("parseOpenItems", () => {
  it("reads the wire's snake_case fields into an item", () => {
    expect(parseOpenItems([wire])).toEqual([
      {
        id: "batch-correction",
        question: "Which batch correction?",
        why: wire.why,
        pick: "Harmony",
        because: wire.because,
        options: [
          { name: "scVI", note: "mixes better, but needs a GPU job of about two hours." },
          { name: "ComBat", note: "fast, but tends to flatten rare populations." },
          { name: "no correction", note: null },
        ],
        raisedMs: 1_795_990_000_000,
        updatedMs: 1_795_990_000_000,
      },
    ]);
  });

  it("is tolerant: junk entries, unknown fields, missing why/because/options, a wrapper object", () => {
    const short = { id: "s", question: "Keep it?", pick: "yes" };
    const out = parseOpenItems({ items: [null, 3, "x", { ...short, zz_later: { n: 1 } }] });
    expect(out).toHaveLength(1);
    expect(out[0]).toMatchObject({ why: "", because: "", options: [] });
    expect(parseOpenItems(undefined)).toEqual([]);
    expect(parseOpenItems("nope")).toEqual([]);
    expect(parseOpenItems({ items: "nope" })).toEqual([]);
  });

  it("reads options tolerantly: names required, notes optional, bounded, repeats dropped", () => {
    const [a] = parseOpenItems([
      { ...wire, options: [{ name: "A", note: "" }, "B", { note: "no name" }, { name: "A" }, 7, ...["C", "D", "E", "F", "G"].map((name) => ({ name }))] },
    ]);
    expect(a.options.map((o) => [o.name, o.note])).toEqual([
      ["A", null],
      ["B", null],
      ["C", null],
      ["D", null],
      ["E", null],
    ]);
  });

  it("reads an old journal's otherwise as one option named by its text", () => {
    const { options: _drop, ...old } = wire;
    const [a] = parseOpenItems([{ ...old, otherwise: "scVI mixes better." }]);
    expect(a.options).toEqual([{ name: "scVI mixes better.", note: null }]);
    const [b] = parseClosedItems([{ id: "c", question: "Q?", pick: "p", otherwise: "keep them", decided: true }]);
    expect(b.options).toEqual([{ name: "keep them", note: null }]);
  });

  it("drops items without an id or a question, keeps the first of a repeated id, caps the list", () => {
    const out = parseOpenItems([
      { ...wire, id: "" },
      { ...wire, question: "   " },
      { ...wire, id: 7 },
      wire,
      { ...wire, question: "a second copy" },
      ...Array.from({ length: 8 }, (_, i) => ({ ...wire, id: `n${i}` })),
    ]);
    expect(out).toHaveLength(OPEN_ITEMS_MAX);
    expect(out[0].question).toBe("Which batch correction?");
    expect(new Set(out.map((i) => i.id)).size).toBe(out.length);
  });

  it("never lets updated precede raised, and treats bad stamps as unknown", () => {
    const [a] = parseOpenItems([{ ...wire, raised_ms: 100, updated_ms: 50 }]);
    expect(a.updatedMs).toBe(100);
    const [b] = parseOpenItems([{ ...wire, raised_ms: "soon", updated_ms: Number.NaN }]);
    expect([b.raisedMs, b.updatedMs]).toEqual([0, 0]);
  });

  it("bounds the agent's text", () => {
    const [a] = parseOpenItems([{ ...wire, why: "x".repeat(5000) }]);
    expect(a.why.length).toBeLessThan(400);
  });
});

describe("openItemChanges", () => {
  it("marks new ids Left open and reworded ones Updated, in the new order", () => {
    const a = item();
    const b = item({ id: "min-genes", question: "Minimum genes per cell?" });
    expect(openItemChanges([], [a, b]).map((c) => [c.item.id, c.label])).toEqual([
      ["batch-correction", "Left open"],
      ["min-genes", "Left open"],
    ]);
    const reworded = { ...a, pick: "scVI" };
    expect(openItemChanges([a, b], [b, reworded]).map((c) => [c.item.id, c.label])).toEqual([
      ["batch-correction", "Updated"],
    ]);
  });

  it("adds nothing for an identical list, or one whose stamps alone moved", () => {
    const a = item();
    expect(openItemChanges([a], [{ ...a }])).toEqual([]);
    expect(openItemChanges([a], [{ ...a, updatedMs: a.updatedMs + 5 }])).toEqual([]);
    expect(openItemChanges([a], [])).toEqual([]);
  });
});

describe("links and summary", () => {
  it("offers one link until the text changes, then two, as clock times", () => {
    const now = new Date(2026, 10, 29, 18, 30).getTime();
    const raised = item({ raisedMs: new Date(2026, 10, 29, 17, 46).getTime(), updatedMs: new Date(2026, 10, 29, 17, 46).getTime() });
    expect(openJumpLinks(raised, now, "en-US")).toEqual([{ which: "first", text: "asked at 5:46 PM" }]);
    const updated = { ...raised, updatedMs: new Date(2026, 10, 29, 18, 2).getTime() };
    expect(openJumpLinks(updated, now, "en-US").map((l) => l.text)).toEqual(["asked at 5:46 PM", "changed at 6:02 PM"]);
    const yesterday = item({ raisedMs: new Date(2026, 10, 28, 9, 5).getTime(), updatedMs: new Date(2026, 10, 28, 9, 5).getTime() });
    expect(openJumpLinks(yesterday, now, "en-US")[0].text).toBe("asked 9:05 AM yesterday");
    expect(openJumpLinks(item({ raisedMs: 0, updatedMs: 0 }), now)[0].text).toBe("asked");
  });

  it("summarizes a list by its first question", () => {
    expect(openSummary([item(), item({ id: "x", question: "Other?" })])).toBe("Which batch correction?");
    expect(openSummary([])).toBe("");
  });
});

describe("parseClosedItems", () => {
  it("reads decided and dropped records, tolerant of junk", () => {
    const out = parseClosedItems([
      { id: "cells", question: "Drop the cells?", pick: "Dropping them", because: "They fail QC.", decided: true, raised_ms: 5, zz: 1 },
      { id: "genes", question: "Min genes?", pick: "200" },
      { id: "", question: "no id" },
      null,
      { id: "cells", question: "again" },
    ]);
    expect(out.map((c) => [c.id, c.decided, c.options.length, c.raisedMs])).toEqual([
      ["cells", true, 0, 5],
      ["genes", false, 0, 0],
    ]);
    expect(parseClosedItems(undefined)).toEqual([]);
  });
});

describe("openTurnSummary: what a turn did to the open items", () => {
  const a = item({ id: "a", question: "A?", raisedMs: 100, updatedMs: 100 });
  const b = item({ id: "b", question: "B?", raisedMs: 200, updatedMs: 200 });
  const closed = (id: string, decided: boolean) => parseClosedItems([{ id, question: `${id}?`, pick: "x", decided }])[0];

  it("lists raised and reworded items, counts the untouched", () => {
    const reworded = { ...a, pick: "scVI", updatedMs: 300 };
    expect(openTurnSummary([a], [reworded, b], [])).toEqual({
      open: [
        { item: reworded, raised: false },
        { item: b, raised: true },
      ],
      earlier: 0,
      settled: [],
    });
    expect(openTurnSummary([a, b], [a, { ...b, why: "new why" }], [])).toMatchObject({ earlier: 1 });
  });

  it("is null when the turn did nothing to them", () => {
    expect(openTurnSummary([a], [a], [])).toBeNull();
    expect(openTurnSummary([], [], [])).toBeNull();
    // Dropped without a record (an old journal): nothing to say.
    expect(openTurnSummary([a], [], [])).toBeNull();
  });

  it("settles decided items only; a dropped one is not mentioned", () => {
    const s = openTurnSummary([a], [], [closed("a", true), closed("c", false)])!;
    expect(s.open).toEqual([]);
    expect(s.settled.map((c) => [c.id, c.decided])).toEqual([["a", true]]);
    // A turn that only dropped items says nothing.
    expect(openTurnSummary([a], [], [closed("a", false)])).toBeNull();
    // Closed, then raised again in the same turn: open, not settled.
    expect(openTurnSummary([], [a], [closed("a", true)])!.settled).toEqual([]);
  });

  it("with a known baseline, absent at the start is raised whatever its stamp; after a cut, only if stamped in the turn", () => {
    const early = item({ id: "e", raisedMs: 8000, updatedMs: 8000 });
    expect(openTurnSummary([], [early], [], 10000)!.open).toEqual([{ item: early, raised: true }]);
    expect(openTurnSummary([], [early], [], 10000, false)).toBeNull();
    const reworded = { ...early, updatedMs: 10500 };
    expect(openTurnSummary([], [reworded], [], 10000, false)!.open).toEqual([{ item: reworded, raised: false }]);
  });

  it("a re-raised id (new raise stamp) is raised again", () => {
    expect(openTurnSummary([a], [{ ...a, raisedMs: 999, updatedMs: 999 }], [])!.open[0].raised).toBe(true);
  });
});

describe("openMarkerUids: where an item's turn-end block is", () => {
  it("first: the block of the turn that raised it; latest: the newest block since", () => {
    const a = item({ id: "a", raisedMs: 2_000, updatedMs: 4_000 });
    const old = item({ id: "a", raisedMs: 1_000, updatedMs: 1_000 });
    const blocks = [
      { kind: "message", uid: 1 },
      { kind: "open_turn", uid: 2, open: [{ item: old, raised: true }] },
      { kind: "open_turn", uid: 3, open: [{ item: { ...a, updatedMs: 2_000 }, raised: true }] },
      { kind: "open_turn", uid: 4, open: [{ item: a, raised: false }] },
    ];
    expect(openMarkerUids(blocks, [a]).get("a")).toEqual({ first: 3, latest: 4 });
    // The raising turn's block trimmed: the rewording still reachable.
    expect(openMarkerUids(blocks.slice(3), [a]).get("a")).toEqual({ latest: 4 });
    // Still running: no block yet.
    expect(openMarkerUids(blocks.slice(0, 2), [a]).get("a")).toEqual({});
  });
});

describe("prose", () => {
  it("joins the pick and its reason as two sentences", () => {
    expect(pickJoiner("Harmony")).toBe(". ");
    expect(pickJoiner("Drop them!")).toBe(" ");
    expect(pickJoiner("Recompute.")).toBe(" ");
  });

  it("lowers a phrase after a colon; names and acronyms keep their case", () => {
    expect(afterColon("It keeps rare populations apart")).toBe("it keeps rare populations apart");
    expect(afterColon("A full cabin")).toBe("a full cabin");
    expect(afterColon("I would keep them")).toBe("I would keep them");
    expect(afterColon("GPU job of two hours")).toBe("GPU job of two hours");
    expect(afterColon("Harmony keeps rare cells apart")).toBe("Harmony keeps rare cells apart");
    expect(afterColon("Python is faster")).toBe("Python is faster");
    expect(afterColon("The journal prefers primary sources")).toBe("the journal prefers primary sources");
    expect(afterColon("Anything goes")).toBe("Anything goes");
  });

  it("writes the settled line and the options by name", () => {
    expect(settledLine({ question: "Drop the 212 low-quality cells?", pick: "dropping them" })).toBe(
      "Drop the 212 low-quality cells? Went with dropping them.",
    );
    expect(optionNames(item().options)).toBe("scVI, ComBat, no correction");
  });

  it("writes the reasons as one paragraph: the reason, then the context", () => {
    expect(asSentence("It runs on CPU")).toBe("It runs on CPU.");
    expect(asSentence("Really?")).toBe("Really?");
    expect(explanation({ why: "Batches still separate by donor", because: "It keeps rare populations apart." })).toBe(
      "It keeps rare populations apart. Batches still separate by donor.",
    );
    expect(explanation({ because: "" })).toBe("");
  });
});
