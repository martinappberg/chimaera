import { describe, expect, it } from "vitest";
import { MORPH_CAPS, morphPairs, morphShapes, type MorphPairs } from "./pptxMorphPairs";

/**
 * R34 (`fixtures/pptx-timing/README.md`): which shapes Morph pairs. Each
 * test names the experiment of PowerPoint's own film it encodes (study
 * decks `v5-m2` … `v5-m6`; the corpus deck `morph-pairs` repeats them and
 * its golden is checked by `pptxTiming.test.ts`). Positions are in inches
 * on lanes 1 in apart, as the study decks drew them.
 */

const NS =
  'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"';
const IN = 914400;

interface Opts {
  kind?: "rect" | "ellipse" | "roundRect" | "text";
  fill?: string;
  line?: string;
  words?: string;
  /** Box in inches: x, y, w, h. */
  box?: [number, number, number, number];
  rot?: number;
}

let auto = 100;
function sp(name: string, x: number, y: number, o: Opts = {}, id = auto++): string {
  const [bx, by, w, h] = o.box ?? [x, y, 1, 0.6];
  const kind = o.kind ?? "rect";
  const geom = kind === "text" ? "rect" : kind;
  const fill = kind === "text" ? "<a:noFill/>" : `<a:solidFill><a:srgbClr val="${o.fill ?? "C82828"}"/></a:solidFill>`;
  const line = o.line === undefined ? "" : `<a:ln w="76200"><a:solidFill><a:srgbClr val="${o.line}"/></a:solidFill></a:ln>`;
  const color = kind === "text" ? `<a:solidFill><a:srgbClr val="${o.fill ?? "000000"}"/></a:solidFill>` : "";
  const body = o.words === undefined ? "" : `<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang="en-US">${color}</a:rPr><a:t>${o.words}</a:t></a:r></a:p></p:txBody>`;
  const rot = o.rot === undefined ? "" : ` rot="${o.rot * 60000}"`;
  return (
    `<p:sp><p:nvSpPr><p:cNvPr id="${id}" name="${name}"/><p:cNvSpPr${kind === "text" ? ' txBox="1"' : ""}/><p:nvPr/></p:nvSpPr>` +
    `<p:spPr><a:xfrm${rot}><a:off x="${Math.round(bx * IN)}" y="${Math.round(by * IN)}"/><a:ext cx="${Math.round(w * IN)}" cy="${Math.round(h * IN)}"/></a:xfrm>` +
    `<a:prstGeom prst="${geom}"><a:avLst/></a:prstGeom>${fill}${line}</p:spPr>${body}</p:sp>`
  );
}

function pic(name: string, x: number, y: number, rid: string, id = auto++): string {
  return (
    `<p:pic><p:nvPicPr><p:cNvPr id="${id}" name="${name}"/><p:cNvPicPr/><p:nvPr/></p:nvPicPr>` +
    `<p:blipFill><a:blip r:embed="${rid}"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>` +
    `<p:spPr><a:xfrm><a:off x="${x * IN}" y="${y * IN}"/><a:ext cx="${IN}" cy="${IN}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>`
  );
}

function grp(name: string, x: number, y: number, members: string, id = auto++): string {
  return (
    `<p:grpSp><p:nvGrpSpPr><p:cNvPr id="${id}" name="${name}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>` +
    `<p:grpSpPr><a:xfrm><a:off x="${x * IN}" y="${y * IN}"/><a:ext cx="${IN}" cy="${IN}"/><a:chOff x="0" y="0"/><a:chExt cx="${IN}" cy="${IN}"/></a:xfrm></p:grpSpPr>${members}</p:grpSp>`
  );
}

function table(name: string, x: number, y: number, cell: string, id = auto++): string {
  return (
    `<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="${id}" name="${name}"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>` +
    `<p:xfrm><a:off x="${x * IN}" y="${y * IN}"/><a:ext cx="${3 * IN}" cy="${IN}"/></p:xfrm>` +
    `<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table"><a:tbl><a:tr h="370840"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>${cell}</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>`
  );
}

function slide(shapes: string): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld ${NS}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>${shapes}</p:spTree></p:cSld></p:sld>`;
}

/** The pairs between two slides, by name: `from>to:rule`, then who leaves and arrives. */
function named(before: string, after: string, relsA?: Map<string, string>, relsB?: Map<string, string>): { pairs: string[]; leave: string[]; arrive: string[] } {
  const a = morphShapes(slide(before), relsA);
  const b = morphShapes(slide(after), relsB);
  const p = morphPairs(a, b);
  const nameA = (id: string) => a.find((s) => s.id === id)!.name;
  const nameB = (id: string) => b.find((s) => s.id === id)!.name;
  return { pairs: p.pairs.map((x) => `${nameA(x.from)}>${nameB(x.to)}:${x.by}`), leave: p.leave.map(nameA), arrive: p.arrive.map(nameB) };
}

const L = 0.5;
const R = 11.8;
const NEAR = 3;

describe("Morph pairs (R34), as PowerPoint's film shows them", () => {
  it("pairs `!!` names whatever the type, and the same plain name on another type not at all (v5-m2 E1)", () => {
    expect(named(sp("Alpha", L, 0) + sp("Delta", L, 1, { fill: "289640" }) + sp("!!Echo", L, 2, { fill: "2850C8" }), sp("Alpha", R, 0) + sp("Delta", R, 1, { kind: "ellipse", fill: "289640" }) + sp("!!Echo", R, 2, { kind: "ellipse", fill: "2850C8" }))).toEqual({
      pairs: ["Alpha>Alpha:look", "!!Echo>!!Echo:name"],
      leave: ["Delta"],
      arrive: ["Delta"],
    });
  });

  it("pairs `!!` across words and before a nearer plain shape (v5-m5 D, v5-m4 Z7)", () => {
    expect(named(sp("!!R", L, 3, { words: "Golf" }), sp("!!R", R, 4, { words: "Hotel" })).pairs).toEqual(["!!R>!!R:name"]);
    expect(named(sp("!!Nm", L, 0), sp("Other", NEAR, 0) + sp("!!Nm", R, 5))).toEqual({ pairs: ["!!Nm>!!Nm:name"], leave: [], arrive: ["Other"] });
  });

  it("never pairs a `!!` shape with another name, even of its look (v5-m6 2)", () => {
    expect(named(sp("!!Solo", L, 0) + sp("Plain", L, 3), sp("Plain2", R, 0) + sp("!!Other", R, 3))).toEqual({
      pairs: ["Plain>Plain2:look"],
      leave: ["!!Solo"],
      arrive: ["!!Other"],
    });
  });

  it("decides nothing by plain names or shape ids: the nearer shape wins (v5-m4 Z6, Z8; v5-m2 E2)", () => {
    expect(named(sp("Nm", L, 0), sp("Other", NEAR, 0) + sp("Nm", R, 5)).pairs).toEqual(["Nm>Other:look"]);
    expect(named(sp("a", L, 0, {}, 50), sp("c", NEAR, 0, {}, 7) + sp("d", R, 5, {}, 50)).pairs).toEqual(["a>c:look"]);
    // The same id on another type does not pair.
    expect(named(sp("Charlie1", L, 1, {}, 22), sp("Charlie2", R, 1, { kind: "ellipse" }, 22))).toMatchObject({ pairs: [], leave: ["Charlie1"], arrive: ["Charlie2"] });
  });

  it("pairs only the same words, under any name; a text box is a rectangle (v5-m2 E4, v5-m4 Z9 and Z16, v5-m5 N)", () => {
    expect(named(sp("T1", L, 0, { kind: "text", words: "Foxtrot" }) + sp("U1", L, 2, { kind: "text", words: "Golf" }), sp("T2", R, 0, { kind: "text", words: "Foxtrot" }) + sp("U2", R, 2, { kind: "text", words: "Hotel" }))).toEqual({
      pairs: ["T1>T2:look"],
      leave: ["U1"],
      arrive: ["U2"],
    });
    expect(named(sp("Tx", L, 2, { words: "Golf" }), sp("Tx", R, 2, { words: "Hotel" })).pairs).toEqual([]);
    expect(named(sp("m1", L, 0, { kind: "text", words: "Mike" }), sp("m2", 10.5, 0, { words: "Mike" })).pairs).toEqual(["m1>m2:kind"]);
    expect(named(sp("n1", L, 3), sp("n2", R, 3, { words: "X" })).pairs).toEqual([]);
    // A rounded rectangle is another kind (v5-m4 Z16 Rr).
    expect(named(sp("Rr", L, 3), sp("Rr", R, 3, { kind: "roundRect" })).pairs).toEqual([]);
  });

  it("pairs pictures of the same image only, groups of the same members only, tables whatever their cells (v5-m5 F, v5-m6 10, v5-m6 3)", () => {
    const relsA = new Map([
      ["rId2", "../media/image1.png"],
      ["rId3", "../media/image2.png"],
    ]);
    const relsB = new Map([["rId7", "../media/image1.png"]]);
    expect(named(pic("p1", 0.5, 0.3, "rId2") + pic("p2", 0.5, 1.8, "rId3"), pic("p3", 10.5, 1.8, "rId7"), relsA, relsB)).toEqual({ pairs: ["p1>p3:kind"], leave: ["p2"], arrive: [] });
    const members = (a: string) => sp("left", 0, 0, { kind: a === "rect" ? "rect" : "ellipse" }) + sp("right", 0.5, 0, { kind: "ellipse" });
    expect(named(grp("g1", 0.5, 3, members("rect")), grp("g2", 3, 3, members("ellipse")) + grp("g4", 10.5, 3, members("rect")))).toEqual({
      pairs: ["g1>g4:kind"],
      leave: [],
      arrive: ["g2"],
    });
    expect(named(table("tb1", 0.5, 4.5, "one"), table("tb2", 9.5, 4.5, "two")).pairs).toEqual(["tb1>tb2:kind"]);
  });

  it("pairs the same look before a nearer one; size and turn are not look (v5-m5 C and O, v5-m4 Z5 and Z13, v5-m6 7 and 8)", () => {
    expect(named(sp("a", L, 0), sp("c", NEAR, 0, { fill: "BE2828" }) + sp("d", R, 5)).pairs).toEqual(["a>d:look"]);
    expect(named(sp("a", L, 0, { line: "000000" }), sp("c", NEAR, 0, { line: "00A000" }) + sp("d", R, 5, { line: "000000" })).pairs).toEqual(["a>d:look"]);
    expect(named(sp("q1", L, 0, { kind: "text", words: "Quebec", fill: "C82828" }), sp("q2", NEAR, 0, { kind: "text", words: "Quebec", fill: "2850C8" }) + sp("q3", 10.3, 5, { kind: "text", words: "Quebec", fill: "C82828" })).pairs).toEqual(["q1>q3:look"]);
    expect(named(sp("a", L, 0), sp("c", NEAR, 0, { box: [NEAR, 0.35, 3, 1.8] }) + sp("d", R, 5)).pairs).toEqual(["a>c:look"]);
    expect(named(sp("a", L, 0), sp("c", NEAR, 0, { rot: 45 }) + sp("d", R, 5)).pairs).toEqual(["a>c:look"]);
    // With no look alike, the nearest (v5-m5 C2).
    expect(named(sp("a", L, 0), sp("c", NEAR, 0, { fill: "2850C8" }) + sp("d", R, 5, { fill: "289640" })).pairs).toEqual(["a>c:kind"]);
  });

  it("measures nearness between centres (v5-m5 L)", () => {
    expect(named(sp("a", 1, 3, { box: [1, 3, 1, 0.6] }), sp("X", 0, 0, { box: [1.5, 3, 8, 3] }) + sp("Y", 0, 0, { box: [3.5, 1, 1, 0.6] })).pairs).toEqual(["a>Y:look"]);
  });

  it("takes the least total squared distance, whatever either slide draws first (v5-m4 Z4, v5-m5 A and A2, v5-m6 1)", () => {
    const parallel = ["a>c:look", "b>d:look"];
    expect(named(sp("a", 1, 2) + sp("b", 5, 2), sp("c", 4, 2) + sp("d", 8, 2)).pairs).toEqual(parallel);
    expect(named(sp("b", 5, 2) + sp("a", 1, 2), sp("c", 4, 2) + sp("d", 8, 2)).pairs).toEqual(parallel);
    expect(named(sp("a", 1, 2) + sp("b", 5, 2), sp("d", 8, 2) + sp("c", 4, 2)).pairs).toEqual(["b>d:look", "a>c:look"]);
    // A to D and B to C (6 and 6.5 in) over A to C and B to D (1 and 10 in): squared, not plain, distance.
    const at = (x: number, y: number): Opts => ({ box: [x, y, 1, 0.6] });
    expect(named(sp("A", 0, 0, at(4, 0.5)) + sp("B", 0, 0, at(1.725, 6.11)), sp("C", 0, 0, at(5, 0.5)) + sp("D", 0, 0, at(10, 0.5))).pairs).toEqual(["B>C:look", "A>D:look"]);
  });

  it("gives a tie to the shape drawn first, on either slide (v5-m4 Y1 and Y2, v5-m5 I and I2)", () => {
    expect(named(sp("a", L, 2), sp("c", R, 1) + sp("d", R, 3)).pairs).toEqual(["a>c:look"]);
    expect(named(sp("a", L, 2), sp("d", R, 3) + sp("c", R, 1)).pairs).toEqual(["a>d:look"]);
    expect(named(sp("a", L, 1) + sp("b", L, 3), sp("c", R, 2))).toEqual({ pairs: ["a>c:look"], leave: ["b"], arrive: [] });
    expect(named(sp("b", L, 3) + sp("a", L, 1), sp("c", R, 2))).toEqual({ pairs: ["b>c:look"], leave: ["a"], arrive: [] });
  });
});

describe("Morph pairs (R34): what a slide part says", () => {
  it("reads words through runs, fields, breaks and XML text, compared as written", () => {
    const body = (paras: string) => `<p:sp><p:nvSpPr><p:cNvPr id="${auto++}" name="w"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:prstGeom prst="rect"/></p:spPr><p:txBody><a:bodyPr/>${paras}</p:txBody></p:sp>`;
    const content = (paras: string) => morphShapes(slide(body(paras)))[0]!.content;
    expect(content("<a:p><a:r><a:t>Al</a:t></a:r><a:r><a:t>pha</a:t></a:r><a:br/><a:fld id='x'><a:t>1</a:t></a:fld></a:p><a:p><a:r><a:t><![CDATA[<b>]]></a:t></a:r></a:p>")).toBe("=Alpha\u000b1\n<b>");
    expect(content("<a:p><a:r><a:t>&amp;&#x41;&constructor;&__proto__;</a:t></a:r></a:p>")).toBe("=&A&constructor;&__proto__;");
    expect(content("<a:p><a:r><a:t>a\r\nb\rc</a:t></a:r></a:p>")).toBe("=a\nb\nc");
    // Not trimmed; empty paragraphs between words count; all empty is no words.
    expect(content("<a:p><a:r><a:t> x </a:t></a:r></a:p><a:p/><a:p><a:r><a:t>y</a:t></a:r></a:p>")).toBe("= x \n\ny");
    expect(content("<a:p/><a:p><a:endParaRPr/></a:p>")).toBe("=");
    // A run's text is its first a:t; text outside runs and fields is not words.
    expect(content("<a:p><a:r><a:t>x</a:t><a:t>y</a:t></a:r><a:t>z</a:t></a:p>")).toBe("=x");
  });

  it("reads kinds: the element and its geometry", () => {
    const kinds = morphShapes(
      slide(
        sp("a", 0, 0) +
          `<p:sp><p:nvSpPr><p:cNvPr id="2" name="ph"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp>` +
          `<p:sp><p:nvSpPr><p:cNvPr id="3" name="c"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:custGeom/></p:spPr></p:sp>` +
          `<p:cxnSp><p:nvCxnSpPr><p:cNvPr id="4" name="l"/><p:cNvCxnSpPr/><p:nvPr/></p:nvCxnSpPr><p:spPr/></p:cxnSp>` +
          table("t", 0, 0, "x", 5),
      ),
    ).map((s) => s.kind);
    expect(kinds).toEqual(["sp/prst:rect", "sp/prst:rect", "sp/custom", "cxnSp/prst:line", "graphicFrame/http://schemas.openxmlformats.org/drawingml/2006/table"]);
  });

  it("centres in exact integers, absurd offsets included", () => {
    const raw = (off: string, ext: string, id: number) => `<p:sp><p:nvSpPr><p:cNvPr id="${id}" name="s"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off ${off}/><a:ext ${ext}/></a:xfrm></p:spPr></p:sp>`;
    const got = morphShapes(slide(raw('x="-999999999" y="999999999"', 'cx="999999999" cy="-5"', 2) + raw('x="1234567890" y=" 7"', 'cx="1e3" cy="0x10"', 3)));
    expect(got.map((s) => [s.cx2, s.cy2])).toEqual([
      [-999999999, 1999999993],
      [0, 0],
    ]);
    // A tie IEEE doubles can't see: squared distances 4e9² and 4e9² + 1.
    const s = raw('x="-999999999" y="0"', 'cx="0" cy="0"', 2);
    const p = morphPairs(morphShapes(slide(s)), morphShapes(slide(raw('x="999999999" y="0"', 'cx="0" cy="1"', 3) + raw('x="999999999" y="0"', 'cx="0" cy="0"', 4))));
    expect(p.pairs).toEqual([{ from: "2", to: "4", by: "look" }]);
  });

  it("matches past MORPH_CAPS.exact nearest first", () => {
    const ring = (n: number, prst: string) => Array.from({ length: n }, (_, k) => sp(`z${k}`, 20 + k, 0, { kind: prst === "rect" ? "rect" : "ellipse" })).join("");
    // Z4 among others placed alike: exact with 8 a side, nearest first with 9.
    const before = (n: number) => sp("a", 1, 2) + sp("b", 5, 2) + ring(n - 2, "rect");
    const after = (n: number) => sp("c", 4, 2) + sp("d", 8, 2) + ring(n - 2, "rect");
    expect(named(before(MORPH_CAPS.exact), after(MORPH_CAPS.exact)).pairs.slice(0, 2)).toEqual(["a>c:look", "b>d:look"]);
    expect(named(before(MORPH_CAPS.exact + 1), after(MORPH_CAPS.exact + 1)).pairs.slice(0, 2)).toEqual(["b>c:look", "a>d:look"]);
  });

  it("skips shapes without a valid id of their own, and reads through AlternateContent", () => {
    const got = morphShapes(
      slide(
        sp("a", 0, 0, {}, 2) +
          sp("dup", 0, 0, {}, 2).replace('id="2"', 'id="2"') +
          ["0x1", " 3", "12345678901", "", "-4", "٣"].map((id) => sp("bad", 0, 0).replace(/id="\d+"/, `id="${id}"`)).join("") +
          `<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:p14="http://schemas.microsoft.com/office/powerpoint/2010/main"><mc:Choice Requires="p14">${sp("choice", 0, 0, {}, 5)}</mc:Choice><mc:Fallback>${sp("fallback", 0, 0, {}, 6)}</mc:Fallback></mc:AlternateContent>` +
          sp("ten", 0, 0, {}, 4294967295),
      ),
    );
    expect(got.map((s) => [s.id, s.name])).toEqual([
      ["2", "a"],
      ["5", "choice"],
      ["4294967295", "ten"],
    ]);
  });

  it("treats every string from the file as data (R1)", () => {
    const names = ["__proto__", "constructor", "toString", "!!__proto__", "!!hasOwnProperty"];
    const before = names.map((n, k) => sp(n, L, k)).join("");
    const after = names.map((n, k) => sp(n, R, k, { kind: "ellipse" })).join("");
    const p = named(before, after);
    expect(p.pairs).toEqual(["!!__proto__>!!__proto__:name", "!!hasOwnProperty>!!hasOwnProperty:name"]);
    expect(p.leave).toEqual(names.slice(0, 3));
    const shapes = morphShapes(slide(sp("&constructor;", 0, 0)), new Map([["__proto__", "x"]]));
    expect(shapes[0]!.name).toBe("&constructor;");
    expect(morphShapes(slide(pic("p", 0, 0, "__proto__")))[0]!.content).toBe("=");
  });
});

describe("Morph pairs (R34): bounds", () => {
  it("refuses a part over 4 MiB of UTF-8, or one the scanner refuses, and its Morph then fades", () => {
    const pad = (s: string, n: number) => slide(`<!--${s.repeat(n)}-->${sp("a", 0, 0)}`);
    expect(morphShapes(pad("x", MORPH_CAPS.partBytes)).approximate).toBe("part-too-large");
    expect(morphShapes(pad("€", Math.ceil(MORPH_CAPS.partBytes / 3))).approximate).toBe("part-too-large");
    expect(morphShapes(pad("x", 1000)).approximate).toBeUndefined();
    for (const bad of ["", "<p:sld", "<a></b>", "<!DOCTYPE x><x/>"]) expect(morphShapes(bad).approximate, bad).toBe("unreadable");
    // Not a slide: no shapes, read.
    expect(morphShapes("<x/>")).toEqual([]);
    const ok = morphShapes(slide(sp("a", 0, 0)));
    const refused: MorphPairs = { pairs: [], leave: [], arrive: [], approximate: "unreadable" };
    expect(morphPairs(ok, morphShapes("<p:sld"))).toEqual(refused);
    expect(morphPairs(morphShapes("<p:sld"), ok)).toEqual(refused);
  });

  it("refuses a slide of more than MORPH_CAPS.shapes shapes at once, counting only shapes with ids", () => {
    const bare = (id: string) => `<p:sp><p:nvSpPr><p:cNvPr id="${id}" name="s"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/></p:sp>`;
    const n = (k: number, extra = "") => slide(Array.from({ length: k }, (_, i) => bare(String(i + 2))).join("") + extra);
    expect(morphShapes(n(MORPH_CAPS.shapes, bare("x").repeat(50) + bare("2"))).length).toBe(MORPH_CAPS.shapes);
    expect(morphShapes(n(MORPH_CAPS.shapes + 1)).approximate).toBe("too-many-shapes");
    const t0 = performance.now();
    // As many as fit under the part cap.
    const many = morphShapes(n(30_000));
    expect(many.approximate).toBe("too-many-shapes");
    expect(performance.now() - t0).toBeLessThan(5000);
  });

  it("pairs MORPH_CAPS.shapes alike shapes a side in bounded time", () => {
    const side = (x: number) => slide(Array.from({ length: MORPH_CAPS.shapes }, (_, i) => sp("s", x + (i % 25), Math.floor(i / 25))).join(""));
    const a = morphShapes(side(0));
    const b = morphShapes(side(0.5));
    const t0 = performance.now();
    const p = morphPairs(a, b);
    expect(performance.now() - t0).toBeLessThan(5000);
    expect(p.pairs).toHaveLength(MORPH_CAPS.shapes);
  });

  it("reads deep nesting, huge text and deep groups without throwing", () => {
    const deepText = `<p:sp><p:nvSpPr><p:cNvPr id="2" name="t"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:p><a:r><a:t>${"<x>".repeat(100_000)}y${"</x>".repeat(100_000)}</a:t></a:r></a:p></p:txBody></p:sp>`;
    expect(morphShapes(slide(deepText))[0]!.content).toBe("=y");
    const huge = "z".repeat(1_500_000);
    const big = morphShapes(slide(sp("h", 0, 0, { words: huge }, 2) + sp("i", 0, 0, { words: `${huge}!` }, 3)));
    expect(big[0]!.content.startsWith("#")).toBe(true);
    expect(big[0]!.content).not.toBe(big[1]!.content);
    let g = sp("leaf", 0, 0, {}, 9);
    for (let k = 0; k < 5000; k++) g = grp("g", 0, 0, g, 10 + k);
    expect(morphShapes(slide(g))).toHaveLength(1);
  });

  it("never throws on odd structure", () => {
    const odd = [
      `<p:sld ${NS}/>`,
      `<p:sld ${NS}><p:cSld/></p:sld>`,
      `<p:sld ${NS}><p:cSld><p:spTree/></p:cSld></p:sld>`,
      slide("<p:sp/><p:pic/><p:grpSp/><p:graphicFrame/><p:cxnSp/>"),
      slide(`<p:sp><p:nvSpPr><p:cNvPr id="2"/></p:nvSpPr><p:spPr><a:xfrm/></p:spPr><p:txBody/></p:sp>`),
      slide(`<p:pic><p:nvPicPr><p:cNvPr id="2" name="p"/></p:nvPicPr><p:blipFill><a:blip x:embed="rId1" xmlns:x="urn:x"/></p:blipFill></p:pic>`),
    ];
    for (const xml of odd) {
      const s = morphShapes(xml);
      expect(() => morphPairs(s, s)).not.toThrow();
    }
  });
});
