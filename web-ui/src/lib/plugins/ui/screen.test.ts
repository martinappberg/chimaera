import { describe, expect, it } from "vitest";
import { diffLines, nodes, optionValues, seedField, str, tone, type FormCtx } from "./screen";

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
