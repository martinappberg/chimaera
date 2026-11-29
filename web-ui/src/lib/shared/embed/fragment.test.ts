import { describe, expect, it } from "vitest";
import { parseFileRef, revealOf } from "../fileRef";
import fixture from "../fileRefs.fixture.json";
import {
  deckLabel,
  fragmentLabel,
  fragmentReveal,
  parseEmbedFragment,
  rangeOutside,
  tableCounts,
  tableSlice,
  tableWindow,
} from "./fragment";

describe("parseEmbedFragment", () => {
  it("reads GitHub line ranges", () => {
    expect(parseEmbedFragment("L10-L30", "a.rs")).toEqual({ lines: { start: 10, end: 30 } });
    expect(parseEmbedFragment("#L12", "a.rs")).toEqual({ lines: { start: 12, end: 12 } });
    expect(parseEmbedFragment("L12C3-L14C1", "a.rs")).toEqual({ lines: { start: 12, end: 14, col: 3 } });
    expect(parseEmbedFragment("L5-20", "a.rs")).toEqual({ lines: { start: 5, end: 20 } });
    expect(parseEmbedFragment("L9-L3", "a.rs")).toEqual({ lines: { start: 9, end: 9 } });
    expect(parseEmbedFragment("L0", "a.rs")).toEqual({});
  });

  it("reads PDF pages and regions", () => {
    expect(parseEmbedFragment("page=3", "p.pdf")).toEqual({ at: { page: 3 } });
    expect(parseEmbedFragment("page=4&xywh=160,120,320,240", "p.pdf")).toEqual({
      at: { page: 4, region: { x: 160, y: 120, w: 320, h: 240 } },
    });
    expect(parseEmbedFragment("xywh=percent:10,10,50,50", "a.png").at?.region).toEqual({
      x: 10,
      y: 10,
      w: 50,
      h: 50,
      percent: true,
    });
    expect(parseEmbedFragment("xywh=1,2,0,5", "a.png")).toEqual({});
    expect(parseEmbedFragment("page=0", "p.pdf")).toEqual({});
  });

  it("reads media moments in seconds or clock time", () => {
    expect(parseEmbedFragment("t=30,45", "a.mp4")).toEqual({ at: { time: { start: 30, end: 45 } } });
    expect(parseEmbedFragment("t=1:02", "a.mp4")).toEqual({ at: { time: { start: 62 } } });
    expect(parseEmbedFragment("t=,10", "a.mp4")).toEqual({ at: { time: { start: 0, end: 10 } } });
    expect(parseEmbedFragment("t=npt:1:00:05.5", "a.mp4").at?.time).toEqual({ start: 3605.5 });
    expect(parseEmbedFragment("t=20,10", "a.mp4")).toEqual({ at: { time: { start: 20 } } });
    expect(parseEmbedFragment("t=nope", "a.mp4")).toEqual({});
  });

  it("reads table blocks, the RFC 7111 way", () => {
    expect(parseEmbedFragment("row=5-9", "de.tsv")).toEqual({ at: { table: { row: 5, endRow: 9 } } });
    expect(parseEmbedFragment("row=4", "de.tsv")).toEqual({ at: { table: { row: 4 } } });
    // A backwards span keeps its start, as a reference does.
    expect(parseEmbedFragment("row=9-4", "de.tsv")).toEqual({ at: { table: { row: 9 } } });
    expect(parseEmbedFragment("col=2-3", "de.csv")).toEqual({ at: { table: { col: 2, endCol: 3 } } });
    expect(parseEmbedFragment("cell=5,2-9,4", "de.csv")).toEqual({
      at: { table: { row: 5, col: 2, endRow: 9, endCol: 4 } },
    });
  });

  it("keeps RFC 7111's open end, which a locator drops", () => {
    expect(parseEmbedFragment("row=4-*", "de.csv")).toEqual({ at: { table: { row: 4 } }, rowsToEnd: true });
    // Prose may have peeled the asterisk as bold markup.
    expect(parseEmbedFragment("row=4-", "de.csv").rowsToEnd).toBe(true);
    expect(parseEmbedFragment("row=4-*;8-9", "de.csv").rowsToEnd).toBe(true);
    expect(parseEmbedFragment("row=4", "de.csv").rowsToEnd).toBeUndefined();
    expect(parseEmbedFragment("row=4-*&row=6-7", "de.csv")).toEqual({ at: { table: { row: 6, endRow: 7 } } });
  });

  it("reads sheets and A1 ranges", () => {
    expect(parseEmbedFragment("sheet=Summary%20Q3&range=B2:F9", "b.xlsx")).toEqual({
      at: { sheet: "Summary Q3", range: { row: 2, col: 2, endRow: 9, endCol: 6 } },
    });
    expect(parseEmbedFragment("range=AA10", "b.xlsx").at?.range).toEqual({ row: 10, col: 27 });
    expect(parseEmbedFragment("range=A:C", "b.xlsx").at?.range).toEqual({ col: 1, endCol: 3 });
    expect(parseEmbedFragment("range=$B$2:$D$4", "b.xlsx").at?.range).toEqual({ row: 2, col: 2, endRow: 4, endCol: 4 });
    expect(parseEmbedFragment("range=Genes!B2", "b.xlsx").at).toEqual({ sheet: "Genes", range: { row: 2, col: 2 } });
    expect(parseEmbedFragment("range=B2:??", "b.xlsx")).toEqual({});
  });

  it("reads cells by the file's kind, slides, and falls back to a heading anchor", () => {
    expect(parseEmbedFragment("cell=7", "nb.ipynb")).toEqual({ at: { cell: 7 } });
    // Not a notebook: `cell=` is RFC 7111's `row,col`, and `7` is not one.
    expect(parseEmbedFragment("cell=7", "de.csv")).toEqual({});
    expect(parseEmbedFragment("cell=5,2", "de.csv")).toEqual({ at: { table: { row: 5, col: 2 } } });
    expect(parseEmbedFragment("slide=3", "deck.md")).toEqual({ at: { slide: 3 } });
    expect(parseEmbedFragment("slide=id:257&click=2", "deck.pptx")).toEqual({ at: { slideId: 257, click: 2 } });
    expect(parseEmbedFragment("Results", "notes.md")).toEqual({ anchor: "Results" });
    expect(parseEmbedFragment("#my-section%20two", "notes.md")).toEqual({ anchor: "my-section two" });
    expect(parseEmbedFragment("", "a")).toEqual({});
    expect(parseEmbedFragment(null, "a")).toEqual({});
    expect(parseEmbedFragment("bogus=1", "a")).toEqual({});
  });
});

describe("fragmentLabel", () => {
  it("names the piece shown", () => {
    const label = (f: string, path = "x") => fragmentLabel(parseEmbedFragment(f, path));
    expect(label("L10-L30")).toBe("lines 10–30");
    expect(label("L7")).toBe("line 7");
    expect(label("page=3&xywh=1,2,3,4")).toBe("page 3 · region");
    // Rows as the grid numbers them: RFC 7111's header line is row 1, so
    // with a header every row is one less.
    expect(label("row=2-*", "d.csv")).toBe("rows 1–end");
    expect(label("row=5-9", "d.csv")).toBe("rows 4–8");
    expect(label("row=4", "d.csv")).toBe("row 3");
    expect(label("row=1-6", "d.csv")).toBe("rows 1–5");
    expect(label("row=1", "d.csv")).toBe("row 1");
    expect(label("cell=5,2", "d.csv")).toBe("cell 4,2");
    expect(label("cell=5,2-9,4", "d.csv")).toBe("cells 4,2–8,4");
    expect(label("col=3", "d.csv")).toBe("column 3");
    expect(label("col=2-4", "d.csv")).toBe("columns 2–4");
    expect(label("sheet=S&range=A1:F20", "b.xlsx")).toBe("S!A1:F20");
    expect(label("sheet=Q1%20Summary", "b.xlsx")).toBe("Q1 Summary");
    expect(label("range=C:A", "b.xlsx")).toBe("A:C");
    expect(label("range=9:3", "b.xlsx")).toBe("3:9");
    expect(label("t=30,45")).toBe("0:30–0:45");
    expect(label("t=3725")).toBe("from 1:02:05");
    expect(label("cell=2", "nb.ipynb")).toBe("cell 2");
    expect(label("slide=3", "deck.md")).toBe("slide 3");
    expect(label("slide=6&click=1", "deck.pptx")).toBe("slide 6 · click 1");
    expect(label("slide=id:257&click=0", "deck.pptx")).toBe("slide id 257 · click 0");
    expect(label("Results")).toBe("# Results");
    expect(fragmentLabel({})).toBe("");
  });

  it("keeps the fragment's rows when the table has no header line", () => {
    const label = (f: string) => fragmentLabel(parseEmbedFragment(f, "peaks.bed"), false);
    expect(label("row=5-9")).toBe("rows 5–9");
    expect(label("cell=5,2")).toBe("cell 5,2");
  });
});

describe("fragmentReveal: open in a pane at the same spot", () => {
  it("hands each viewer its own anchor", () => {
    const reveal = (f: string, path: string) => fragmentReveal(parseEmbedFragment(f, path));
    expect(reveal("L10-L30", "a.rs")).toEqual({ line: 10, endLine: 30 });
    expect(reveal("L12C3", "a.rs")).toEqual({ line: 12, col: 3 });
    expect(reveal("page=3", "p.pdf")).toEqual({ line: 1, page: 3 });
    expect(reveal("t=5,9", "a.mp4")).toEqual({ line: 1, time: { start: 5, end: 9 } });
    expect(reveal("xywh=1,2,3,4", "a.png")).toEqual({ line: 1, region: { x: 1, y: 2, w: 3, h: 4 } });
    // A percent region reaches the viewer as one (it was dropped before).
    expect(reveal("xywh=percent:10,10,50,50", "a.png")).toEqual({
      line: 1,
      region: { x: 10, y: 10, w: 50, h: 50, percent: true },
    });
    // Table rows as RFC 7111 rows (the header line is row 1), not a line.
    expect(reveal("row=5-9", "de.tsv")).toEqual({ line: 1, table: { row: 5, endRow: 9 } });
    expect(reveal("row=5-*", "de.tsv")).toEqual({ line: 1, table: { row: 5 } });
    // A spreadsheet range in sheet coordinates: the view places it on its grid.
    expect(reveal("sheet=S&range=B2:C3", "b.xlsx")).toEqual({
      line: 1,
      sheet: "S",
      range: { row: 2, col: 2, endRow: 3, endCol: 3 },
    });
    expect(reveal("cell=2", "nb.ipynb")).toEqual({ line: 1, cell: 2 });
    expect(reveal("slide=4", "deck.md")).toEqual({ line: 1, slide: 4 });
    expect(reveal("slide=id:257&click=2", "deck.pptx")).toEqual({ line: 1, slideId: 257, click: 2 });
    expect(reveal("Results", "notes.md")).toBeUndefined();
    expect(fragmentReveal({})).toBeUndefined();
  });

  it("is the Reveal a reference to the same fragment opens", () => {
    const cases: [string, string][] = [
      ["src/app.rs", "L10-L30"],
      ["src/app.rs", "L12C3-L14"],
      ["src/app.rs", "L0"],
      ["paper.pdf", "page=4&xywh=160,120,320,240"],
      ["figs/umap.png", "xywh=percent:25,25,50,50"],
      ["demo.mp4", "t=npt:1:02:03.5,1:02:10"],
      ["results/de.tsv", "row=5-9"],
      ["results/de.tsv", "row=5-*"],
      ["results/de.csv", "cell=5,2-9,4"],
      ["results/de.csv", "col=2"],
      ["summary.xlsx", "sheet=Q1%20Summary&range=B2:F9"],
      ["summary.xlsx", "range=Genes!$B$2:$F$9"],
      ["analysis.ipynb", "cell=7"],
      ["deck.md", "slide=3"],
      ["notes.md", "installation"],
    ];
    for (const [path, frag] of cases) {
      const viaRef = revealOf(parseFileRef(`${path}#${frag}`, { delimited: true }));
      expect(fragmentReveal(parseEmbedFragment(frag, path)), `${path}#${frag}`).toEqual(viaRef);
    }
  });

  it("agrees with every fragment in fileRefs.fixture.json", () => {
    let n = 0;
    for (const c of fixture.refs) {
      const hash = c.input.indexOf("#");
      // Only a clean `path#fragment`: wrappers and trailing punctuation are
      // the reference parser's business, not a card's.
      if (c.expect === null || hash < 0 || /^[(]|[.)]$/.test(c.input)) continue;
      const frag = c.input.slice(hash + 1);
      const expected = revealOf(c.expect as Parameters<typeof revealOf>[0]);
      expect(fragmentReveal(parseEmbedFragment(frag, c.expect.path)), c.input).toEqual(expected);
      n += 1;
    }
    expect(n).toBeGreaterThanOrEqual(30);
  });
});

describe("tableSlice / tableWindow", () => {
  const slice = (f: string, path: string, origin: [number, number] = [0, 0]) =>
    tableSlice(parseEmbedFragment(f, path), origin);

  it("counts the header as row 1, per RFC 7111", () => {
    expect(tableWindow(slice("row=2-4", "d.csv"), true)).toEqual({ offset: 0, limit: 3 });
    expect(tableWindow(slice("row=5-7", "d.csv"), true)).toEqual({ offset: 3, limit: 3 });
    // row=1 selects the header: the data starts right after it.
    expect(tableWindow(slice("row=1-3", "d.csv"), true)).toEqual({ offset: 0, limit: 2 });
    expect(tableWindow(slice("cell=5,2-9,4", "d.csv"), true)).toEqual({ offset: 3, limit: 5 });
  });

  it("starts data at row 1 without a header", () => {
    expect(tableWindow(slice("row=1-3", "x.bed"), false)).toEqual({ offset: 0, limit: 3 });
  });

  it("peeks without rows, from an open start, and caps a long selection", () => {
    expect(tableWindow(undefined, true)).toEqual({ offset: 0, limit: 10 });
    expect(tableWindow(slice("col=2", "d.csv"), true, 6)).toEqual({ offset: 0, limit: 6 });
    expect(tableWindow(slice("row=2-10000", "d.csv"), true)).toEqual({ offset: 0, limit: 50 });
    expect(tableWindow(slice("row=12-*", "d.csv"), true)).toEqual({ offset: 10, limit: 10 });
  });

  it("places an A1 range on the grid through the sheet's origin", () => {
    // Used range from A1: A1 row 2 is the first data row.
    expect(slice("range=B2:F9", "b.xlsx")).toEqual({ row: 2, col: 2, endRow: 9, endCol: 6 });
    expect(tableWindow(slice("range=B2:F9", "b.xlsx"), true)).toEqual({ offset: 0, limit: 8 });
    // Used range from C4 (header row 4, first column C): D5:E6 is the grid's
    // first two data rows, its second and third columns.
    expect(slice("sheet=S&range=D5:E6", "b.xlsx", [3, 2])).toEqual({ row: 2, col: 2, endRow: 3, endCol: 3 });
    expect(tableWindow(slice("range=D5:E6", "b.xlsx", [3, 2]), true)).toEqual({ offset: 0, limit: 2 });
    expect(tableWindow(slice("range=C10:C12", "b.xlsx", [3, 2]), true)).toEqual({ offset: 5, limit: 3 });
    // A row= on a spreadsheet is the grid's own RFC 7111 row, origin or not.
    expect(slice("row=3", "b.xlsx", [3, 2])).toEqual({ row: 3 });
  });

  it("tells a range beside the sheet's data from one on it", () => {
    const r = (a1: string) => parseEmbedFragment(`range=${a1}`, "b.xlsx").at!.range!;
    expect(rangeOutside(r("B2:C3"), [3, 2])).toBe(true); // above the header row
    expect(rangeOutside(r("A5:B9"), [3, 2])).toBe(true); // left of column C
    expect(rangeOutside(r("B2:D6"), [3, 2])).toBe(false); // overlaps: clamped
    expect(rangeOutside(r("C4"), [3, 2])).toBe(false); // the header cell
    expect(rangeOutside(r("A:B"), [3, 2])).toBe(true);
    expect(rangeOutside(r("5:9"), [3, 2])).toBe(false);
    expect(rangeOutside(r("B2:C3"), [0, 0])).toBe(false);
  });
});

describe("tableCounts", () => {
  const cols = ["track_id", "cell_group", "bigwig_path"];
  const rows = (n: number) => Array.from({ length: n }, (_, i) => [`t${i}`, "g", "p"]);
  const whole = { numbered: false, first: 1, hasHeader: true, sheet: false };
  const sliced = { ...whole, numbered: true };

  it("says a header-only file has no data rows instead of drawing blank space", () => {
    const page = { columns: cols, rows: [], truncated: false, total_rows: 0, est_rows: null };
    expect(tableCounts(page, whole)).toEqual({ foot: "0 rows", empty: "no data rows — only the header" });
    // A row slice of it says the same: there is nothing past the header.
    expect(tableCounts(page, { ...sliced, first: 4 }).empty).toBe("no data rows — only the header");
  });

  it("says an empty file or sheet is empty", () => {
    const page = { columns: [], rows: [], truncated: false, total_rows: 0 };
    expect(tableCounts(page, whole).empty).toBe("the file is empty");
    expect(tableCounts({ columns: [], rows: [], truncated: false }, { ...whole, sheet: true }).empty).toBe(
      "the sheet is empty",
    );
    // Header-less (BED): the preset names come back as columns, but no rows.
    expect(tableCounts({ ...page, columns: ["chrom", "start"] }, { ...whole, hasHeader: false }).empty).toBe(
      "the file is empty",
    );
  });

  it("counts a table that fits the card once", () => {
    expect(tableCounts({ columns: cols, rows: rows(3), truncated: false, total_rows: 3 }, whole)).toEqual({
      foot: "3 rows",
      empty: null,
    });
    expect(tableCounts({ columns: cols, rows: rows(1), truncated: false, total_rows: 1 }, whole).foot).toBe("1 row");
    // fs/xlsx has no totals: a page that is not truncated is the whole sheet.
    expect(tableCounts({ columns: cols, rows: rows(4), truncated: false }, { ...whole, sheet: true }).foot).toBe(
      "4 rows",
    );
  });

  it("says how much of a longer table the card shows", () => {
    expect(tableCounts({ columns: cols, rows: rows(10), truncated: true, total_rows: 20_000 }, whole).foot).toBe(
      "first 10 · 20,000 rows",
    );
    expect(
      tableCounts({ columns: cols, rows: rows(10), truncated: true, total_rows: null, est_rows: 1_234_567.4 }, whole)
        .foot,
    ).toBe("first 10 · ~1.2M rows");
    // The same words as the full grid's footer for the same estimate.
    expect(tableCounts({ columns: cols, rows: rows(10), truncated: true, est_rows: 4_321 }, whole).foot).toBe(
      "first 10 · ~4,321 rows",
    );
    expect(tableCounts({ columns: cols, rows: rows(10), truncated: true }, whole).foot).toBe("first 10 · more rows");
    expect(tableCounts({ columns: cols, rows: rows(3), truncated: false, total_rows: 40 }, sliced).foot).toBe(
      "3 shown · 40 rows",
    );
  });

  it("says why a slice came back empty", () => {
    const past = { columns: cols, rows: [], truncated: false, total_rows: 12 };
    expect(tableCounts(past, { ...sliced, first: 40 })).toEqual({ foot: "12 rows", empty: "the table ends at row 12" });
    const deep = { columns: cols, rows: [], truncated: false, total_rows: null, est_rows: 2e6, scan_limited: true };
    expect(tableCounts(deep, { ...sliced, first: 1_500_000 }).empty).toBe(
      "row 1,500,000 is further in than one read goes — open the table to get there",
    );
    // A .gz past its decode cap: rows go on, but no read reaches them.
    const capped = { columns: cols, rows: [], truncated: true, total_rows: null, est_rows: null };
    expect(tableCounts(capped, { ...sliced, first: 9_000_000 })).toEqual({
      foot: "more rows",
      empty: "row 9,000,000 is past what a preview can read",
    });
    // fs/xlsx: a range below the sheet's data, no total to name.
    expect(tableCounts({ columns: cols, rows: [], truncated: false }, { ...sliced, sheet: true }).empty).toBe(
      "no rows there",
    );
  });
});

describe("deckLabel", () => {
  const f = (frag: string | null) => parseEmbedFragment(frag, "talks/deck.pptx");
  it("names the slide where it stands now, with the click shown", () => {
    // An id resolves to its place; a click past the slide's last is the last.
    expect(deckLabel(f("slide=id:257&click=9"), { slide: 6, of: 12, click: 3 })).toBe("slide 6 · click 3");
    expect(deckLabel(f("slide=6"), { slide: 6, of: 12, click: null })).toBe("slide 6");
    // A click asked of a slide with none: the slide as drawn.
    expect(deckLabel(f("slide=6&click=2"), { slide: 6, of: 12, click: null })).toBe("slide 6");
    expect(deckLabel(f("slide=6&click=0"), { slide: 6, of: 12, click: 0 })).toBe("slide 6 · click 0");
  });
  it("counts the slides of a deck with none named", () => {
    expect(deckLabel(f(null), { slide: 1, of: 12, click: null })).toBe("12 slides");
    expect(deckLabel(f(""), { slide: 1, of: 1, click: null })).toBe("1 slide");
  });
  it("says what was written until the deck is read", () => {
    expect(deckLabel(f("slide=id:257&click=2"), null)).toBe("slide id 257 · click 2");
    expect(deckLabel(f(null), null)).toBe("");
  });
});
