import { describe, expect, it } from "vitest";
import { changeSize, diffLines, diffStat } from "./lineDiff";

const shape = (rows: ReturnType<typeof diffLines>) =>
  rows.map((r) => `${r.kind === "ctx" ? " " : r.kind === "add" ? "+" : r.kind === "del" ? "-" : "~"}${r.text}`);

describe("diffLines", () => {
  it("shows an appended line against a whole-file before and after", () => {
    const rows = diffLines("alpha\nbeta\ngamma\n", "alpha\nbeta\ngamma\ndelta\n");
    expect(shape(rows)).toEqual(["~1", " beta", " gamma", "+delta"]);
    expect(diffStat(rows)).toEqual({ added: 1, removed: 0 });
  });

  it("pairs a changed line as a removal then an addition", () => {
    const rows = diffLines("a\nb\nc", "a\nB\nc");
    expect(shape(rows)).toEqual([" a", "-b", "+B", " c"]);
  });

  it("folds long unchanged runs between two changes", () => {
    const before = Array.from({ length: 12 }, (_, i) => `l${i}`);
    const after = [...before];
    after[1] = "x";
    after[10] = "y";
    expect(shape(diffLines(before.join("\n"), after.join("\n"), 1))).toEqual([
      " l0",
      "-l1",
      "+x",
      " l2",
      "~6",
      " l9",
      "-l10",
      "+y",
      " l11",
    ]);
  });

  it("says nothing moved when only the final newline differs", () => {
    expect(shape(diffLines("a\nb", "a\nb\n"))).toEqual(["~2"]);
    expect(diffLines("", "")).toEqual([]);
  });

  it("reads a new file as additions only", () => {
    expect(shape(diffLines("", "one\ntwo\n"))).toEqual(["+one", "+two"]);
  });

  it("falls back to remove-all, add-all when the middle is too large to compare", () => {
    const a = Array.from({ length: 600 }, (_, i) => `a${i}`).join("\n");
    const b = Array.from({ length: 600 }, (_, i) => `b${i}`).join("\n");
    const rows = diffLines(a, b);
    expect(diffStat(rows)).toEqual({ added: 600, removed: 600 });
    expect(rows[0].kind).toBe("del");
    expect(rows[rows.length - 1].kind).toBe("add");
  });
});

describe("changeSize", () => {
  const lcs = (a: string, b: string) => diffStat(diffLines(a, b, 0));
  const file = Array.from({ length: 40 }, (_, i) => `line ${i}`);
  const text = (rows: string[]) => `${rows.join("\n")}\n`;
  const edit = (f: (rows: string[]) => void) => {
    const rows = [...file];
    f(rows);
    return text(rows);
  };

  it("matches the opened diff on typical edits", () => {
    const cases: [string, string][] = [
      // pure insert, pure delete, a replaced block, a one-line change
      [text(file), edit((r) => r.splice(10, 0, "new a", "new b", "new c"))],
      [text(file), edit((r) => r.splice(5, 4))],
      [text(file), edit((r) => r.splice(20, 3, "x", "y", "z", "w", "v"))],
      [text(file), edit((r) => (r[7] = "changed"))],
      // mixed: several hunks, blank and repeated lines, both ends touched
      [
        text(["", "a", "", "b", ...file, "}", "}"]),
        text(["", "A", "", "b", ...file.slice(0, 15), "inserted", "", ...file.slice(18), "}", "}", "}"]),
      ],
      // an Edit's changed lines only, and new or emptied text
      ["  const x = 1;\n  return x;", "  const x = 2;\n  log(x);\n  return x;"],
      ["", "one\ntwo\n"],
      ["one\ntwo\n", ""],
      ["a\nb", "a\nb\n"],
    ];
    for (const [a, b] of cases) expect(changeSize(a, b)).toEqual(lcs(a, b));
  });

  it("counts a moved line as kept, where the opened diff shows it removed and added", () => {
    const a = text(["a", "b", "c", "d"]);
    const b = text(["a", "c", "b", "d"]);
    expect(lcs(a, b)).toEqual({ added: 1, removed: 1 });
    expect(changeSize(a, b)).toEqual({ added: 0, removed: 0 });
  });

  it("stays fast and exact past the opened diff's comparison bound", () => {
    const a = Array.from({ length: 20_000 }, (_, i) => `a${i}`);
    const b = a.map((l, i) => (i % 100 === 1 ? `${l}!` : l));
    const started = performance.now();
    expect(changeSize(text(a), text(b))).toEqual({ added: 200, removed: 200 });
    expect(performance.now() - started).toBeLessThan(200);
  });
});
