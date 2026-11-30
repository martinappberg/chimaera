import { describe, expect, it } from "vitest";
import { Marked } from "marked";

import { chatMarkedExtensions } from "./markedExtensions";
import { markdownSpacedLinks } from "./spacedLinks";
import { hrefRef } from "./paths";

/** The chat's parser exactly (its extension list + breaks), on a private
 *  instance so these tests can't perturb the global marked. */
const md = new Marked();
md.use(...chatMarkedExtensions);
const parse = (src: string) => md.parse(src, { async: false, breaks: true }) as string;

/** The same parser without spaced links: what chat rendered before. */
const before = new Marked();
before.use(...chatMarkedExtensions.filter((x) => x !== markdownSpacedLinks));
const parseBefore = (src: string) => before.parse(src, { async: false, breaks: true }) as string;

/** The `<…>` form marked already reads: what a spaced path must equal. */
const angled = (src: string) => src.replace(/\]\(([^<][^\n]*?)\)(?=[^)]*$)/, "](<$1>)");

describe("spaced file links in chat", () => {
  it("links a path with spaces and an em dash, as the `<…>` form does", () => {
    const src = "Read the [summary](literature/papers_summarized/Gayoso 2026 — AlphaGenome 2 conditional cell-state model.md).";
    const html = parse(src);
    expect(html).toContain(
      '<a href="literature/papers_summarized/Gayoso%202026%20%E2%80%94%20AlphaGenome%202%20conditional%20cell-state%20model.md">summary</a>',
    );
    expect(html).toBe(parse(angled(src)));
    // What a click resolves: the path as written.
    const href = /href="([^"]+)"/.exec(html)![1];
    expect(hrefRef(href)?.path).toBe(
      "literature/papers_summarized/Gayoso 2026 — AlphaGenome 2 conditional cell-state model.md",
    );
  });

  it("takes other unicode and a bare name with an extension", () => {
    expect(parse("[résumé](docs/Café notes 日本語.md)")).toBe(parse("[résumé](<docs/Café notes 日本語.md>)"));
    expect(parse("see [notes](meeting notes.txt)")).toContain('<a href="meeting%20notes.txt">notes</a>');
  });

  it("keeps parentheses that pair inside the name", () => {
    const html = parse("[plot](figs/run 2 (final).png) after");
    expect(html).toContain('<a href="figs/run%202%20(final).png">plot</a> after');
    // An unpaired one never closes the destination: text as before.
    expect(parse("[plot](figs/run 2 (final.png) x")).toBe("<p>[plot](figs/run 2 (final.png) x</p>\n");
  });

  it("embeds an image with a spaced path", () => {
    const html = parse("![UMAP of all cells](figs/umap all cells.png)");
    expect(html).toBe('<p><img src="figs/umap%20all%20cells.png" alt="UMAP of all cells"></p>\n');
    expect(html).toBe(parse("![UMAP of all cells](<figs/umap all cells.png>)"));
  });

  it("keeps a line suffix, as the unspaced form does", () => {
    for (const [spaced, line, col, endLine] of [
      ["notes/a b.md:12", 12, undefined, undefined],
      ["notes/a b.md:12:3", 12, 3, undefined],
      ["notes/a b.md:12-20", 12, undefined, 20],
    ] as const) {
      const html = parse(`[x](${spaced})`);
      const plain = parse(`[x](${spaced.replace("a b", "ab")})`);
      expect(html, spaced).toContain(`href="${spaced.replace(" ", "%20")}"`);
      expect(plain).toContain("<a ");
      const href = /href="([^"]+)"/.exec(html)![1];
      expect(hrefRef(href), spaced).toEqual({
        path: "notes/a b.md",
        line,
        ...(col !== undefined ? { col } : {}),
        ...(endLine !== undefined ? { endLine } : {}),
      });
    }
    // Not a line suffix: the name has no extension after it.
    expect(parse("[x](notes/a b:12)")).toBe(parseBefore("[x](notes/a b:12)"));
  });

  it("keeps a quoted word inside a name", () => {
    expect(parse("![a](talks/my deck 'final'.pptx#slide=2)")).toContain(
      'src="talks/my%20deck%20&#39;final&#39;.pptx#slide=2"',
    );
  });

  it("keeps a fragment, a slide included", () => {
    expect(parse("[results](notes/run report.md#results)")).toContain('href="notes/run%20report.md#results"');
    expect(parse("![s](talks/lab meeting.pptx#slide=3)")).toContain('src="talks/lab%20meeting.pptx#slide=3"');
    expect(hrefRef("talks/lab%20meeting.pptx#slide=3")?.path).toBe("talks/lab meeting.pptx");
  });

  it("reads the label as a link's: inline markdown and escaped brackets", () => {
    expect(parse("[**the** `code` \\] \\*](a b/c.md)")).toBe(parse("[**the** `code` \\] \\*](<a b/c.md>)"));
    expect(parse("[see [1] here](a b/c.md)")).toBe(parse("[see [1] here](<a b/c.md>)"));
    expect(parse("[a `]` b](x y/z.md)")).toBe(parse("[a `]` b](<x y/z.md>)"));
  });

  it("leaves everything that is not a spaced file path to marked", () => {
    for (const src of [
      // Prose in brackets and parentheses.
      "[note](this is an aside) and more",
      "[1] (see the text above)",
      "[draft](open the file)",
      // A URL, spaced or not.
      "[the docs](https://example.com/a b)",
      "[mail](mailto:me at example.com)",
      // A title after a path, a command line, a fragment only.
      '[x](a b.md "title")',
      "[x](d/a b.md 'title')",
      "[run](python scripts/plot.py --out x.png)",
      "[top](#the heading)",
      // Across a line, or an unclosed destination.
      "[x](a\nb.md)",
      "[x](figs/a b.png",
      // Code.
      "`[x](a b.md)` and ``[y](c d.md)``",
      // An escaped bracket opens nothing.
      "\\[x](a b.md)",
      // An unmatched backtick in the label, as marked's label grammar.
      "[`](a b.md)",
      // Prose and web addresses that only look like paths.
      "[see](input/output section)",
      "[here](is it a/b?)",
      "[1](see Smith et al. 2020/21)",
      "[docs](Python 3.x)",
      "[x](.. /a b.md)",
      "[x](www.example.com/a b)",
      "[x](example.com/a b.html)",
      "[x](docs/ a b.md)",
      // A tab or a `*` is no path character.
      "[x](a\tb/c.md)",
      "[x](a b/*.md)",
    ]) {
      expect(parse(src), src).toBe(parseBefore(src));
      expect(parse(src), src).not.toMatch(/<a href="[^"h]|<img /);
    }
    expect(parse("```\n[x](a b.md)\n```")).not.toContain("<a ");
    // Unspaced links are marked's own, untouched.
    expect(parse("[x](a/b.md) [y](https://example.com)")).toBe(
      '<p><a href="a/b.md">x</a> <a href="https://example.com">y</a></p>\n',
    );
  });

  it("leaves a destination marked's own rule reads to marked (a title after it)", () => {
    for (const src of ["[x](d/a.md (title))", "[x](d/a.md 'it\\'s')", '[x](d/a.md "the title")']) {
      expect(parse(src), src).toBe(parseBefore(src));
      expect(parse(src), src).toContain('href="d/a.md" title=');
    }
  });

  it("parses deeply nested labels in linear time", () => {
    // Each level used to re-read the labels inside it: 2^depth.
    for (const depth of [40, 400]) {
      const src = "[".repeat(depth) + "a" + "](b c.md)".repeat(depth);
      const t0 = performance.now();
      const html = parse(src);
      expect(performance.now() - t0, `depth ${depth}`).toBeLessThan(500);
      expect(html.match(/<a /g)?.length ?? 0).toBeLessThanOrEqual(1);
    }
    const wide = "[a](b c.md) ".repeat(2000);
    const t0 = performance.now();
    expect(parse(wide).match(/<a /g)?.length).toBe(2000);
    expect(performance.now() - t0).toBeLessThan(1500);
  });

  it("never nests a link: one in the label keeps the outer as text, as marked does", () => {
    expect(parse("[see [inner](x.md)](a b/c.md)")).toBe(parseBefore("[see [inner](x.md)](a b/c.md)"));
    expect(parse("[see [inner](x y.md)](a b/c.md)")).toBe(
      '<p>[see <a href="x%20y.md">inner</a>](a b/c.md)</p>\n',
    );
  });

  it("gives raw HTML in the label to marked", () => {
    const src = '[a <b title="x]">c</b>](p q.md)';
    expect(parse(src)).toBe(parseBefore(src));
  });

  it("is text until its closing parenthesis arrives, then the link", () => {
    const full = "Read [the summary](notes/a long name.md) now.";
    for (let i = 1; i < full.length; i++) {
      const prefix = full.slice(0, i);
      const closed = i > full.indexOf(".md)") + 3;
      expect(parse(prefix).includes("<a "), prefix).toBe(closed);
    }
  });
});
