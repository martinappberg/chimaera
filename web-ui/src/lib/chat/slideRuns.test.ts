import { describe, expect, it } from "vitest";
import { describeBlock, mayBeImageOpening, slideSizes, type BlockView, type FlowBlock, type InlineView } from "./slideRuns";

const text: FlowBlock = { slides: 0 };
const writing: FlowBlock = { slides: 0, pending: true };
const row = (slides: number): FlowBlock => ({ slides });
const unsure = (slides: number): FlowBlock => ({ slides, unsure: true });

describe("slideSizes, settled", () => {
  it("sizes a run by how many slides stand together", () => {
    expect(slideSizes([text, row(1), text], false)).toEqual([null, "lone", null]);
    expect(slideSizes([text, row(2), text], false)).toEqual([null, "pair", null]);
    expect(slideSizes([text, row(3), text], false)).toEqual([null, "strip", null]);
    expect(slideSizes([row(7)], false)).toEqual(["strip"]);
  });

  it("counts paragraphs that follow one another as one run", () => {
    // One slide a paragraph, twice: a pair, each half the row.
    expect(slideSizes([row(1), row(1), text], false)).toEqual(["pair", "pair", null]);
    expect(slideSizes([row(1), row(1), row(1)], false)).toEqual(["strip", "strip", "strip"]);
    expect(slideSizes([row(2), row(1)], false)).toEqual(["strip", "strip"]);
  });

  it("keeps runs apart when anything stands between them", () => {
    expect(slideSizes([row(1), text, row(1), text, row(3)], false)).toEqual(["lone", null, "lone", null, "strip"]);
  });

  it("ends every run, the last one too, and nothing is unsure any more", () => {
    expect(slideSizes([text, row(1)], false)).toEqual([null, "lone"]);
    // Text that was the opening of an image when the reply ended is text.
    expect(slideSizes([row(1), writing], false)).toEqual(["lone", null]);
    expect(slideSizes([row(1), unsure(1)], false)).toEqual(["pair", "pair"]);
  });

  it("has nothing to say about a reply without slides", () => {
    expect(slideSizes([], false)).toEqual([]);
    expect(slideSizes([text, text], true)).toEqual([null, null]);
  });
});

describe("slideSizes, while the reply streams", () => {
  it("holds the last run while it can still grow", () => {
    expect(slideSizes([text, row(1)], true)).toEqual([null, "held"]);
    expect(slideSizes([text, row(2)], true)).toEqual([null, "held"]);
    // The next slide is being written, in a paragraph of its own.
    expect(slideSizes([row(1), writing], true)).toEqual(["held", null]);
    // Three closed is a strip whatever follows: nothing to hold.
    expect(slideSizes([row(2), row(1)], true)).toEqual(["strip", "strip"]);
  });

  it("lets a run take its size once, when what follows cannot be a slide", () => {
    expect(slideSizes([row(1), text], true)).toEqual(["lone", null]);
    expect(slideSizes([row(1), row(1), text], true)).toEqual(["pair", "pair", null]);
    // An image being written that is itself followed by text ended the run.
    expect(slideSizes([row(1), writing, text], true)).toEqual(["lone", null, null]);
  });

  it("does not count the block being written toward a strip", () => {
    // Two closed, a third in the block being written: words may yet follow
    // it on its line, leaving two. Held, not shown as a strip of three.
    expect(slideSizes([row(1), row(1), unsure(1)], true)).toEqual(["held", "held", "held"]);
    // A strip being written in one paragraph is held until it closes…
    expect(slideSizes([unsure(3)], true)).toEqual(["held"]);
    // …and three closed with a fourth being written is a strip either way.
    expect(slideSizes([row(3), unsure(1)], true)).toEqual(["strip", "strip"]);
  });

  it("leaves earlier runs as they were decided", () => {
    expect(slideSizes([row(1), text, row(1)], true)).toEqual(["lone", null, "held"]);
    expect(slideSizes([row(2), text, row(2), writing], true)).toEqual(["pair", null, "held", null]);
  });
});

// --- a reply as it streams ---------------------------------------------------------------

const S: InlineView = { kind: "slide" };
const BR: InlineView = { kind: "break" };
const T = (t: string): InlineView => ({ kind: "text", text: t });
const p = (...nodes: InlineView[]): BlockView => ({ row: false, nodes });
const slides = (n: number): BlockView => ({ row: true, nodes: Array.from({ length: n }, () => [S, BR]).flat().slice(0, -1) });

/** The sizes of the closed rows `closed` (each a paragraph of that many
 *  slides) when the open tail holds `tail`, its last block being written. */
function sizes(closed: number[], tail: BlockView[]): (string | null)[] {
  const blocks = [...closed.map((n) => describeBlock(slides(n), false)), ...tail.map((b, i) => describeBlock(b, i === tail.length - 1))];
  return slideSizes(blocks, true);
}

const ORDER = { held: 0, strip: 0, pair: 1, lone: 2 } as const;

/** No row's size goes down from one step to the next. */
function neverShrinks(steps: (string | null)[][], rows: number): void {
  for (let r = 0; r < rows; r++) {
    let last = -1;
    for (const step of steps) {
      const s = step[r];
      if (s === null || s === undefined) continue;
      const v = ORDER[s as keyof typeof ORDER];
      expect(v, `row ${r}: ${steps.map((x) => x[r]).join(" → ")}`).toBeGreaterThanOrEqual(last);
      last = v;
    }
  }
}

describe("a run's size as the next block is written (what marked renders at each chunk)", () => {
  it("a list straight after two slide paragraphs: the first is never sized alone", () => {
    // `![a](…)⏎⏎![b](…)` then `⏎*` then ` item`.
    const steps = [
      sizes([1], [slides(1)]), // b complete, still being written
      sizes([1], [p(S, BR, T("*"))]), // <p><img b><br>*</p>
      sizes([1], [slides(1), p()]), // <p><img b></p><ul>: the list is the block being written
    ];
    expect(steps).toEqual([["held", "held"], ["held", "held"], ["pair", "pair", null]]);
    neverShrinks(steps, 2);
  });

  it("holds through every marker that may split off under a slide", () => {
    for (const marker of ["*", "-", "+", "1", "1.", "1)", "#", ">", "`", "```", "~~~", "---", "* * *", "|", "| a |", "a | b"]) {
      expect(sizes([1], [p(S, BR, T(marker))]), marker).toEqual(["held", "held"]);
    }
    // A heading made of a slide by a `-` under it (`<h2><img></h2>`).
    expect(sizes([1], [p(S)])).toEqual(["held", "held"]);
  });

  it("ends the run on words that cannot be a slide", () => {
    // Words on the next line stay in the paragraph: it is a sentence with a slide in it.
    expect(sizes([1], [p(S, BR, T("Then the text"))])).toEqual(["lone", null]);
    // Words on the slide's own line.
    expect(sizes([1], [p(S, T(" shows the end state."))])).toEqual(["lone", null]);
    expect(sizes([1], [p(T("Then"))])).toEqual(["lone", null]);
    expect(sizes([2], [p(T("And"))])).toEqual(["pair", null]);
  });

  it("holds while a caption with brackets or a path with parentheses is written", () => {
    for (const opening of ["!", "![", "![a [x] b", "![a [x] b](deck", "![a](deck(1)", "![a](deck(1).pp", "![a][r", "![a](<my deck.pptx", '![a](deck.pptx "the ti']) {
      expect(sizes([1], [p(T(opening))]), opening).toEqual(["held", null]);
    }
  });

  it("two slide paragraphs and a third that turns into a sentence: nothing was shown as a strip", () => {
    // `…![c](…)` complete, then ` shows the end state.` on the same line.
    const steps = [sizes([1, 1], [slides(1)]), sizes([1, 1], [p(S, T(" shows the end state."))])];
    expect(steps).toEqual([["held", "held", "held"], ["pair", "pair", null]]);
    neverShrinks(steps, 2);
  });

  it("a strip in one paragraph, with a sentence after it", () => {
    const steps = [
      sizes([], [slides(1)]),
      sizes([], [p(S, BR, T("![Click 2](talks/de"))]), // the sanitizer keeps it a row; here it reads as a sentence
      sizes([], [slides(3)]),
      sizes([3], [p(T("T"))]),
      sizes([3], [p(T("Then more"))]),
    ];
    expect(steps[2]).toEqual(["held"]);
    expect(steps[3]).toEqual(["strip", null]);
    expect(steps[4]).toEqual(["strip", null]);
  });

  it("a lone slide, then text: held, then large for good", () => {
    const steps = [sizes([], [slides(1)]), sizes([1], []), sizes([1], [p(T("T"))]), sizes([1], [p(T("That is the state"))])];
    expect(steps).toEqual([["held"], ["held"], ["lone", null], ["lone", null]]);
    neverShrinks(steps, 1);
  });
});

describe("describeBlock", () => {
  it("is certain about any block that is not the one being written", () => {
    expect(describeBlock(slides(2), false)).toEqual({ slides: 2 });
    expect(describeBlock(p(S, BR, T("*")), false)).toEqual({ slides: 0 });
    expect(describeBlock(p(T("![a](b")), false)).toEqual({ slides: 0 });
  });

  it("takes anything else in the block as a sentence", () => {
    expect(describeBlock(p(S, { kind: "other" }), true)).toEqual({ slides: 0 });
    expect(describeBlock(p(T("See "), S), true)).toEqual({ slides: 0 });
    expect(describeBlock(p(S, BR, T("words"), BR, S), true)).toEqual({ slides: 0 });
    expect(describeBlock(p({ kind: "other" }), true)).toEqual({ slides: 0 });
  });

  it("reads a row that is empty of slides as no row", () => {
    expect(describeBlock({ row: true, nodes: [] }, true)).toEqual({ slides: 0 });
  });
});

describe("mayBeImageOpening", () => {
  it("is true for an image that more characters could complete", () => {
    for (const t of [
      "!",
      "![",
      "![Click 2",
      "![Click 2]",
      "![Click 2](",
      "![Click 2](talks/deck.pptx#slide=2&cl",
      "![](x",
      "![a [x] b",
      "![a [x] b](deck.pp",
      "![a](deck(1)",
      "![a](deck(1).pptx#slide=2",
      "![a](<my deck.pptx#slide=2",
      "![a](<my deck.pptx#slide=2>",
      // A path with spaces, which the chat reads (spacedLinks.ts).
      "![a](b c",
      "![a](talks/my deck.pptx#slide=2",
      "![a](talks/my deck (1).pptx#slide=2",
      "![a](my file's.png",
      // A quoted word inside a spaced name, not a title.
      "![a](my deck 'final'.pp",
      "![a](b 'c' d.pn",
      "![a](talks/my deck.pptx#slide=2 \"the ti",
      '![a](deck.pptx#slide=2 "the ti',
      "![a](deck.pptx#slide=2 'the title'",
      "![a][r",
      "![a\\]b",
      "![a caption on\ntwo lines",
    ]) {
      expect(mayBeImageOpening(t), t).toBe(true);
    }
  });

  it("is false once a quoted name or title closes the destination", () => {
    for (const t of ["![a](my deck 'final'.pptx#slide=2)", "![a](b 'c' d.png) and", "![a](b 'c' d\ne"]) {
      expect(mayBeImageOpening(t), t).toBe(false);
    }
  });

  it("is false for text that has closed as something else, or is no image", () => {
    for (const t of ["", "Then", "! no", "!![", "[a](b", "![a] and", "![a](b)", "![a](b c)", "![a](b c) and", "![a](b c\nd", "![a](b) and", '![a](b "t" x', "![a][r]"]) {
      expect(mayBeImageOpening(t), t).toBe(false);
    }
  });

  it("reads a long line once, and gives up past its cap", () => {
    const t0 = performance.now();
    expect(mayBeImageOpening("![a](<" + " ".repeat(2000))).toBe(true);
    expect(mayBeImageOpening("![" + "[".repeat(2000))).toBe(true);
    expect(mayBeImageOpening("![a](" + "x".repeat(5000))).toBe(false);
    expect(performance.now() - t0).toBeLessThan(50);
  });
});
