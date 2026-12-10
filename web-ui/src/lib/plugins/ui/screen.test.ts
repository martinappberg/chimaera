import { describe, expect, it } from "vitest";
import { cardBadges, cardStatus, childKeys, formSecondary, stateDot, diffLines, disclosureOpen, menuRows, nodes, optionValues, richCard, rowMark, seedField, str, tone, type FormCtx } from "./screen";

describe("a screen's small rules", () => {
  it("reads tones and nodes defensively", () => {
    expect(tone("warn")).toBe("warn");
    expect(tone("purple")).toBe("neutral");
    expect(nodes([{ type: "text" }, "x", null, { notype: 1 }])).toHaveLength(1);
    expect(nodes("nope")).toEqual([]);
    expect(str(3)).toBe("3");
    expect(str({}, "d")).toBe("d");
  });
});

describe("the diff node", () => {
  it("marks lines, and words within an edited paragraph in prose", () => {
    const code = diffLines("a\nb\nc", "a\nB\nc", false);
    expect(code.map((l) => l.kind)).toEqual(["same", "del", "add", "same"]);
    const prose = diffLines("the quick brown fox", "the quick red fox", true);
    expect(prose).toHaveLength(1);
    const line = prose[0];
    expect(line.kind).toBe("change");
    if (line.kind === "change") {
      const words = line.words.filter((w) => w.kind !== "same").map((w) => `${w.kind}:${w.text}`);
      expect(words).toEqual(["del:brown", "add:red"]);
    }
  });

  it("stays bounded on huge inputs", () => {
    const big = Array.from({ length: 3000 }, (_, i) => `line ${i}`).join("\n");
    const out = diffLines(big, `${big}\nmore`, false);
    expect(out.length).toBeGreaterThan(3000);
  });
});

describe("a form field across redraws", () => {
  const fresh = (): FormCtx => ({ values: {}, dirty: {}, seeded: {} });

  it("keeps what the user typed while the plugin draws the same value", () => {
    const f = fresh();
    expect(seedField(f, "note", "")).toBe("");
    f.values.note = "typed";
    f.dirty.note = true;
    expect(seedField(f, "note", "")).toBe("typed");
    expect(f.dirty.note).toBe(true);
  });

  it("lets the plugin win when it changes the value (a Reset, a Fill, a push)", () => {
    const f = fresh();
    seedField(f, "note", "");
    f.values.note = "typed";
    f.dirty.note = true;
    expect(seedField(f, "note", "filled")).toBe("filled");
    expect(f.dirty.note).toBeUndefined();
    expect(f.values.note).toBe("filled");
    // From then on a redraw with the same value shows it.
    expect(seedField(f, "note", "filled")).toBe("filled");
  });

  it("drops a kept choice the plugin no longer offers", () => {
    const f = fresh();
    const offered = (opts: unknown) => (v: unknown) => optionValues(opts).includes(str(v));
    seedField(f, "host", "a", offered(["a", "b"]));
    f.values.host = "b";
    f.dirty.host = true;
    expect(seedField(f, "host", "a", offered(["a", "b"]))).toBe("b");
    expect(seedField(f, "host", "a", offered([{ value: "a" }]))).toBe("a");
    expect(f.dirty.host).toBeUndefined();
  });

  it("compares values, not identities", () => {
    const f = fresh();
    seedField(f, "tags", ["x"]);
    f.values.tags = ["y"];
    f.dirty.tags = true;
    expect(seedField(f, "tags", ["x"])).toEqual(["y"]);
  });
});

describe("cards, rows and menus", () => {
  it("marks a row by its state, and nothing for anything else", () => {
    expect(rowMark({ state: "idle" })).toEqual({ kind: "dot", dot: "off", word: "waiting" });
    expect(rowMark({ state: "busy" })).toEqual({ kind: "dot", dot: "on", word: "running" });
    expect(rowMark({ state: "ok" })).toEqual({ kind: "icon", icon: "check", tone: "accent", word: "finished" });
    expect(rowMark({ state: "warn" })).toEqual({ kind: "dot", dot: "warn", word: "needs attention" });
    expect(rowMark({ state: "bad" })).toEqual({ kind: "icon", icon: "x", tone: "bad", word: "failed" });
    expect(rowMark({ state: "running" })).toBeNull();
    expect(rowMark({})).toBeNull();
    expect(rowMark(null)).toBeNull();
  });

  it("draws states in the app's dot vocabulary, never a made-up green", () => {
    expect(stateDot("ok")).toBe("on");
    expect(stateDot("busy")).toBe("on");
    expect(stateDot("idle")).toBe("off");
    expect(stateDot("warn")).toBe("warn");
    expect(stateDot("bad")).toBe("bad");
  });

  it("reads a card's status: words, and a dot only with a state", () => {
    expect(cardStatus({ text: "connected", state: "ok" })).toEqual({ text: "connected", state: "ok" });
    expect(cardStatus({ text: "2 running" })).toEqual({ text: "2 running", state: null });
    expect(cardStatus({ text: "x", state: "purple" })).toEqual({ text: "x", state: null });
    expect(cardStatus({ state: "ok" })).toBeNull();
    expect(cardStatus("connected")).toBeNull();
  });

  it("keeps the menu rows it can run", () => {
    expect(
      menuRows([
        { label: "Remove", action: "remove", payload: { id: 1 }, tone: "bad" },
        { label: "Edit", action: "edit" },
        { label: "", action: "x" },
        { label: "No action" },
        "junk",
      ]),
    ).toEqual([
      { label: "Remove", action: "remove", payload: { id: 1 }, danger: true },
      { label: "Edit", action: "edit", payload: null, danger: false },
    ]);
    expect(menuRows(undefined)).toEqual([]);
  });

  it("draws a card with a head only when it uses a head's props", () => {
    expect(richCard({ type: "card", title: "Plain", children: [] })).toBe(false);
    expect(richCard({ type: "card", title: "A", subtitle: "kind" })).toBe(true);
    expect(richCard({ type: "card", collapsible: true })).toBe(true);
    expect(richCard({ type: "card", status: { text: "on" } })).toBe(true);
    expect(richCard({ type: "card", badges: [{ text: "here" }] })).toBe(true);
    expect(richCard({ type: "card", actions: [{ type: "button", label: "Go", action: "go" }] })).toBe(true);
    expect(richCard({ type: "card", menu: [{ label: "Edit", action: "edit" }] })).toBe(true);
    expect(richCard({ type: "card", badges: [], actions: [], menu: [] })).toBe(false);
  });

  it("keeps the user's toggle while the plugin keeps sending the same `collapsed`", () => {
    expect(disclosureOpen(true, undefined, true)).toBe(false);
    expect(disclosureOpen(true, undefined, undefined)).toBe(true);
    // the user opened a collapsed card; a redraw with the same value keeps it open
    expect(disclosureOpen(true, true, true)).toBe(true);
    // the user closed an open card; a redraw keeps it closed
    expect(disclosureOpen(false, false, undefined)).toBe(false);
    // the plugin changed its mind: its value wins
    expect(disclosureOpen(true, false, true)).toBe(false);
    expect(disclosureOpen(false, true, false)).toBe(true);
  });
});

describe("a form's way out", () => {
  it("reads `cancel` as {label, action, payload}, or nothing", () => {
    expect(formSecondary({ label: "Cancel", action: "stop", payload: { id: 2 } })).toEqual({
      label: "Cancel",
      action: "stop",
      payload: { id: 2 },
    });
    expect(formSecondary({ label: "Cancel", action: "stop" })).toEqual({ label: "Cancel", action: "stop", payload: null });
    expect(formSecondary({ label: "Cancel" })).toBeNull();
    expect(formSecondary({ action: "stop" })).toBeNull();
    expect(formSecondary("Cancel")).toBeNull();
    expect(formSecondary(undefined)).toBeNull();
  });
});

describe("a node's identity", () => {
  it("keys children by their own id, else by position", () => {
    const keys = childKeys([
      { type: "card", id: "beta" },
      { type: "card", id: "alpha" },
      { type: "text" },
      { type: "card", id: "alpha" },
      { type: "form", id: "alpha" },
      { type: "card", id: 7 },
    ]);
    expect(keys).toEqual(["#beta:card", "#alpha:card", "2:text", "3:card", "#alpha:form", "5:card"]);
    // a card added above keeps the others' keys
    expect(childKeys([{ type: "card", id: "new" }, { type: "card", id: "beta" }])[1]).toBe("#beta:card");
  });

  it("drops a badge without text", () => {
    expect(cardBadges([{ text: "here", tone: "accent" }, { text: "" }, { text: "  " }, "x", null])).toEqual([
      { text: "here", tone: "accent" },
    ]);
    expect(cardBadges(undefined)).toEqual([]);
  });
});
