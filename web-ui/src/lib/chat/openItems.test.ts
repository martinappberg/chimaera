import { describe, expect, it } from "vitest";
import {
  OPEN_ITEMS_MAX,
  openItemChanges,
  openJumpLinks,
  openMarkerText,
  openMarkerUids,
  openSummary,
  parseOpenItems,
  type OpenItem,
} from "./openItems";

const wire = {
  id: "batch-correction",
  question: "Which batch correction?",
  why: "Batches 1 and 2 still separate by donor, so clusters would follow donors.",
  pick: "Harmony",
  because: "It keeps the rare populations apart and runs on CPU in minutes.",
  otherwise: "scVI mixes better, but needs a GPU job of about two hours.",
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
        otherwise: wire.otherwise,
        raisedMs: 1_795_990_000_000,
        updatedMs: 1_795_990_000_000,
      },
    ]);
  });

  it("is tolerant: junk entries, unknown fields, a missing otherwise, a wrapper object", () => {
    const { otherwise: _drop, ...plain } = wire;
    const out = parseOpenItems({ items: [null, 3, "x", { ...plain, zz_later: { n: 1 } }] });
    expect(out).toHaveLength(1);
    expect(out[0].otherwise).toBeNull();
    expect(parseOpenItems(undefined)).toEqual([]);
    expect(parseOpenItems("nope")).toEqual([]);
    expect(parseOpenItems({ items: "nope" })).toEqual([]);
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

describe("markers and links", () => {
  it("words a marker line", () => {
    expect(openMarkerText({ label: "Left open", question: "Which batch correction?" })).toBe(
      "Left open · Which batch correction?",
    );
  });

  it("finds each item's first and latest line; a re-raised id starts over", () => {
    const blocks = [
      { kind: "message", uid: 1 },
      { kind: "open_marker", uid: 2, itemId: "a", label: "Left open" },
      { kind: "open_marker", uid: 3, itemId: "b", label: "Left open" },
      { kind: "open_marker", uid: 4, itemId: "a", label: "Updated" },
      { kind: "open_marker", uid: 5, itemId: "b", label: "Left open" },
    ];
    const at = openMarkerUids(blocks);
    expect(at.get("a")).toEqual({ first: 2, latest: 4 });
    expect(at.get("b")).toEqual({ first: 5, latest: 5 });
    expect(at.has("c")).toBe(false);
    // Trimmed past its "Left open": the oldest line left stands in.
    expect(openMarkerUids(blocks.slice(3)).get("a")).toEqual({ first: 4, latest: 4 });
  });

  it("offers one link until the text changes, then two", () => {
    const now = 1_795_990_000_000 + 40 * 60_000;
    const raised = item();
    expect(openJumpLinks(raised, now)).toEqual([{ which: "first", text: "raised 40m ago" }]);
    const updated = item({ updatedMs: now - 12 * 60_000 });
    expect(openJumpLinks(updated, now)).toEqual([
      { which: "first", text: "raised 40m ago" },
      { which: "latest", text: "updated 12m ago" },
    ]);
    expect(openJumpLinks(item({ raisedMs: now, updatedMs: now }), now)[0].text).toBe("raised just now");
    expect(openJumpLinks(item({ raisedMs: 0, updatedMs: 0 }), now)[0].text).toBe("raised");
  });

  it("summarizes a list by its first question", () => {
    expect(openSummary([item(), item({ id: "x", question: "Other?" })])).toBe("Which batch correction?");
    expect(openSummary([])).toBe("");
  });
});
