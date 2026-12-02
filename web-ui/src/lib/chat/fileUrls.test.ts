import { describe, expect, it } from "vitest";
import { Marked } from "marked";

import { chatMarkedExtensions } from "./markedExtensions";
import { fileUrlPath, markdownFileUrls } from "./fileUrls";
import { hrefRef } from "./paths";
import { advanceSegments, type SegmenterState } from "./streamSegments";

/** The chat's parser exactly (its extension list + breaks), on a private
 *  instance so these tests can't perturb the global marked. */
const md = new Marked();
md.use(...chatMarkedExtensions);
const parse = (src: string) => md.parse(src, { async: false, breaks: true }) as string;

/** The same parser without the rewrite: what chat rendered before. */
const before = new Marked();
before.use(...chatMarkedExtensions.filter((x) => x !== markdownFileUrls));
const parseBefore = (src: string) => before.parse(src, { async: false, breaks: true }) as string;

const hrefs = (html: string) => [...html.matchAll(/(?:href|src)="([^"]*)"/g)].map((m) => m[1]);

describe("file: URLs in chat links", () => {
  it("renders an agent's file:/// link as the local path link it names", () => {
    // Verbatim from an Antigravity reply.
    const src =
      '1. [reply4-1-native-powerpoint-shape.png](file:///tmp/promo-pptx/final/thread/reply4-1-native-powerpoint-shape.png) *("Mucus" selected …)*';
    const html = parse(src);
    expect(html).toBe(
      parse(
        '1. [reply4-1-native-powerpoint-shape.png](/tmp/promo-pptx/final/thread/reply4-1-native-powerpoint-shape.png) *("Mucus" selected …)*',
      ),
    );
    expect(hrefRef(hrefs(html)[0])?.path).toBe("/tmp/promo-pptx/final/thread/reply4-1-native-powerpoint-shape.png");
    // Before: the URL itself, which the sanitizer drops.
    expect(hrefs(parseBefore(src))[0]).toMatch(/^file:/);
  });

  it("takes the localhost host, any case, and the one-slash form", () => {
    for (const url of [
      "file://localhost/tmp/x.png",
      "file://LocalHost/tmp/x.png",
      "FILE:///tmp/x.png",
      "file:/tmp/x.png",
    ]) {
      expect(parse(`[x](${url})`), url).toBe(parse("[x](/tmp/x.png)"));
    }
  });

  it("embeds a file:/// image as a local image", () => {
    expect(parse("![plot](file:///tmp/run/plot.png)")).toBe(parse("![plot](/tmp/run/plot.png)"));
    expect(parse("![s](file:///d/deck.pptx#slide=3)")).toContain('src="/d/deck.pptx#slide=3"');
  });

  it("keeps percent escapes for the path decoders, so they give the real name", () => {
    const html = parse("[a](file:///tmp/My%20Run/a%23b%20c.png)");
    expect(hrefs(html)).toEqual(["/tmp/My%20Run/a%23b%20c.png"]);
    // `%23` stays part of the name; it is not a fragment.
    expect(hrefRef(hrefs(html)[0])).toEqual({ path: "/tmp/My Run/a#b c.png" });
  });

  it("reads unencoded spaces through spaced links", () => {
    const html = parse("[x](file:///tmp/a b.png) and ![y](file:///tmp/My Run/plot 2.png)");
    expect(hrefs(html)).toEqual(["/tmp/a%20b.png", "/tmp/My%20Run/plot%202.png"]);
    expect(hrefRef(hrefs(html)[0])?.path).toBe("/tmp/a b.png");
    expect(html).toBe(parse("[x](/tmp/a b.png) and ![y](/tmp/My Run/plot 2.png)"));
  });

  it("keeps a line fragment and drops a query, as a path link reads them", () => {
    expect(hrefRef(hrefs(parse("[x](file:///src/a.rs#L12-L20)"))[0])).toEqual({
      path: "/src/a.rs",
      line: 12,
      endLine: 20,
    });
    expect(hrefs(parse("[x](file:///src/a.rs?raw=1#L3)"))).toEqual(["/src/a.rs#L3"]);
  });

  it("rewrites an angle autolink's target, not its text", () => {
    const html = parse("<file:///tmp/x.log>");
    expect(hrefs(html)).toEqual(["/tmp/x.log"]);
    expect(html).toContain(">file:///tmp/x.log</a>");
  });

  it("leaves other hosts, a `//` path, character references and a bare drive alone (the sanitizer rules on them)", () => {
    for (const url of [
      "file://server/share/x.png",
      "file:////server/share/x.png",
      "file://evil.com/x.png",
      // A character reference the HTML parser would decode into `//host`.
      "file:///&#x2F;evil.com/x.png",
      "file:///&#47;evil.com/x.png",
      "file:///&#92;evil.com/x.png",
      "file:///&sol;evil.com/x.png",
      // A drive with no path after it names no file.
      "file:///C:",
      "file:///c%3A",
    ]) {
      expect(fileUrlPath(url), url).toBeNull();
      expect(hrefs(parse(`[x](${url})`)), url).toEqual(hrefs(parseBefore(`[x](${url})`)));
      expect(hrefs(parse(`![x](${url})`)), url).toEqual(hrefs(parseBefore(`![x](${url})`)));
    }
  });

  it("reads a Windows drive as the drive path, in the daemon's spelling", () => {
    expect(fileUrlPath("file:///C:/Users/me/x.png")).toBe("C:/Users/me/x.png");
    expect(fileUrlPath("file:///c%3A/out/plot.png#L3")).toBe("C:/out/plot.png#L3");
    expect(fileUrlPath("file://localhost/D:/run/a.png")).toBe("D:/run/a.png");
    expect(hrefs(parse("[x](file:///C:/Users/me/x.png)"))).toEqual(["C:/Users/me/x.png"]);
  });

  it("never turns another scheme into a path, so dangerous ones stay the sanitizer's to drop", () => {
    for (const url of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "vbscript:msgbox(1)",
      "file:javascript:alert(1)",
      "file:data:text/html,x",
      "https://example.com/file:///tmp/x",
    ]) {
      expect(fileUrlPath(url), url).toBeNull();
      expect(parse(`[x](${url})`), url).toBe(parseBefore(`[x](${url})`));
      expect(parse(`![x](${url})`), url).toBe(parseBefore(`![x](${url})`));
    }
  });

  it("only ever produces a schemeless absolute path", () => {
    for (const url of [
      "file:///a",
      "file:///",
      "file://localhost/a b",
      "file:/ab:c",
      "file:///javascript:alert(1)",
      "file:///%2F%2Fhost/x",
    ]) {
      const p = fileUrlPath(url);
      expect(p, url).not.toBeNull();
      expect(p!.startsWith("/") && !p!.startsWith("//"), url).toBe(true);
    }
  });

  it("streams as it settles", () => {
    const text =
      "Saved:\n\n1. [a.png](file:///tmp/r/a.png)\n2. ![b](file://localhost/tmp/r/b.png)\n\nThen [c](file:///tmp/c d.md#L4).";
    let state: SegmenterState | null = null;
    const closed: string[] = [];
    let open = "";
    for (let n = 1; n <= text.length; n++) {
      const adv = advanceSegments(state, text.slice(0, n));
      if (!adv.extended) closed.length = 0;
      closed.push(...adv.newlyClosed);
      open = adv.open;
      state = adv.state;
    }
    const joined = closed.map(parse).join("") + (open.trim().length > 0 ? parse(open) : "");
    expect(joined).toBe(parse(text));
    expect(hrefs(joined)).toEqual(["/tmp/r/a.png", "/tmp/r/b.png", "/tmp/c%20d.md#L4"]);
  });
});
