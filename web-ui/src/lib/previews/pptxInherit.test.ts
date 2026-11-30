import { describe, expect, it } from "vitest";
import { INHERIT_CAPS, inheritLooks, masterType, placeholderLooks } from "./pptxInherit";
import { scan, type XmlEl } from "./pptxXml";

/**
 * What a slide's placeholder takes from its layout and master: read from
 * small parts shaped like the curated themes' own (a title placeholder
 * filled dark on its layout, a tinted "takeaways" body). How the result
 * draws is verified live against every theme layout.
 */

const A = "http://schemas.openxmlformats.org/drawingml/2006/main";
const P = "http://schemas.openxmlformats.org/presentationml/2006/main";
const R = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS = `xmlns:a="${A}" xmlns:r="${R}" xmlns:p="${P}"`;

const ph = (type: string | null, idx: number | null) => `<p:ph${type === null ? "" : ` type="${type}"`}${idx === null ? "" : ` idx="${idx}"`}/>`;
/** A placeholder shape: its `p:ph`, the inside of its `p:spPr` (null: `<p:spPr/>`), anything after it. */
const sp = (id: number, phXml: string, spPr: string | null, after = "<p:txBody><a:bodyPr/><a:p><a:r><a:t>Text &amp; more</a:t></a:r></a:p></p:txBody>") =>
  `<p:sp><p:nvSpPr><p:cNvPr id="${id}" name="S${id}"/><p:cNvSpPr/><p:nvPr>${phXml}</p:nvPr></p:nvSpPr>${spPr === null ? "<p:spPr/>" : `<p:spPr>${spPr}</p:spPr>`}${after}</p:sp>`;
const part = (root: string, shapes: string, ns = NS) =>
  `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n<p:${root} ${ns}><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>${shapes}</p:spTree></p:cSld></p:${root}>`;

const XFRM = '<a:xfrm><a:off x="0" y="0"/><a:ext cx="12191695" cy="4297680"/></a:xfrm>';
const RECT = '<a:prstGeom prst="rect"><a:avLst/></a:prstGeom>';
const DARK = '<a:solidFill><a:schemeClr val="tx1"/></a:solidFill>';
const LINE = '<a:ln w="12700"><a:solidFill><a:srgbClr val="D0D5DD"/></a:solidFill></a:ln>';

/** The children of the `p:spPr` of shape `id`, by local name, with their namespaces checked. */
function spPrOf(xml: string, id: number): { names: string[]; els: XmlEl[]; style: boolean } {
  const root = scan(xml);
  const find = (el: XmlEl): XmlEl | null => {
    if (el.local === "sp" || el.local === "pic") {
      const c = el.children[0]?.children.find((x) => x.local === "cNvPr");
      if (c !== undefined && xml.slice(c.attrs[0]!.valueStart, c.attrs[0]!.valueEnd) === String(id)) return el;
    }
    for (const c of el.children) {
      const got = find(c);
      if (got !== null) return got;
    }
    return null;
  };
  const shape = find(root)!;
  const spPr = shape.children.find((c) => c.local === "spPr")!;
  for (const c of spPr.children) expect(c.ns, c.qname).toBe(A);
  return { names: spPr.children.map((c) => c.local), els: spPr.children, style: shape.children.some((c) => c.local === "style" && c.ns === P) };
}

describe("what a layout's placeholders pass down", () => {
  const layout = part(
    "sldLayout",
    `<p:sp><p:nvSpPr><p:cNvPr id="2" name="Band"/><p:cNvSpPr/><p:nvPr userDrawn="1"/></p:nvSpPr><p:spPr>${XFRM}${RECT}${DARK}</p:spPr></p:sp>` +
      sp(3, ph("ctrTitle", null), XFRM + RECT + DARK) +
      sp(4, ph("subTitle", 1), XFRM) +
      `<p:grpSp><p:nvGrpSpPr><p:cNvPr id="9" name="G"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>${sp(5, ph("body", 12), XFRM + LINE + '<a:effectLst><a:outerShdw blurRad="50800"><a:srgbClr val="000000"/></a:outerShdw></a:effectLst>', '<p:style><a:lnRef idx="1"><a:schemeClr val="accent1"/></a:lnRef></p:style>')}</p:grpSp>`,
  );

  it("reads each placeholder's own properties, in a group too, and no other shape's", () => {
    const looks = placeholderLooks(layout);
    expect(looks.map((l) => [l.idx, l.type, Object.keys(l.parts)])).toEqual([
      [0, "ctrTitle", ["geom", "fill"]],
      [1, "subTitle", []],
      [12, "body", ["ln", "effect", "style"]],
    ]);
    // Each fragment stands alone: it declares what it uses.
    const fill = looks[0]!.parts.fill!;
    expect(fill.xml).toBe(`<a:solidFill xmlns:a="${A}"><a:schemeClr val="tx1"/></a:solidFill>`);
    expect(fill.rels).toEqual([]);
    expect(scan(looks[2]!.parts.style!.xml).ns).toBe(P);
  });

  it("gives nothing for a part it can't read or that is too large", () => {
    expect(placeholderLooks("<p:sldLayout><unclosed>")).toEqual([]);
    expect(placeholderLooks("")).toEqual([]);
    expect(placeholderLooks(`${layout}${" ".repeat(INHERIT_CAPS.part)}`)).toEqual([]);
    // An element past the cap is left out, the rest still passes down.
    const fat = part("sldLayout", sp(3, ph("title", null), `${RECT}<a:custGeom><a:pathLst>${"<a:path/>".repeat(20000)}</a:pathLst></a:custGeom>${DARK}`));
    expect(Object.keys(placeholderLooks(fat)[0]!.parts)).toEqual(["geom", "fill"]);
    const fatOnly = part("sldLayout", sp(3, ph("title", null), `<a:custGeom><a:pathLst>${"<a:path/>".repeat(20000)}</a:pathLst></a:custGeom>${DARK}`));
    expect(Object.keys(placeholderLooks(fatOnly)[0]!.parts)).toEqual(["fill"]);
  });
});

describe("a slide's placeholder takes what it leaves unsaid", () => {
  const layout = placeholderLooks(part("sldLayout", sp(3, ph("ctrTitle", null), XFRM + RECT + DARK) + sp(4, ph("body", 3), XFRM + '<a:solidFill><a:schemeClr val="bg2"/></a:solidFill>' + LINE)));
  const none = placeholderLooks(part("sldMaster", ""));

  it("an empty `p:spPr` opens to hold the layout's geometry and fill; the rest of the slide is as written", () => {
    const slide = part("sld", sp(2, ph("ctrTitle", null), null) + sp(5, ph("subTitle", 1), null));
    const out = inheritLooks(slide, layout, none);
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "solidFill"]);
    expect(spPrOf(out, 5).names).toEqual([]);
    expect(out).toContain(`<p:spPr><a:prstGeom xmlns:a="${A}" prst="rect"><a:avLst/></a:prstGeom><a:solidFill xmlns:a="${A}"><a:schemeClr val="tx1"/></a:solidFill></p:spPr>`);
    // Only that `p:spPr` changed.
    const at = slide.indexOf("<p:spPr/>");
    expect(out.startsWith(slide.slice(0, at))).toBe(true);
    expect(out.endsWith(slide.slice(at + "<p:spPr/>".length))).toBe(true);
  });

  it("each property goes where the schema has it, among those the slide states", () => {
    const own = '<a:ln w="38100"><a:noFill/></a:ln>';
    const slide = part("sld", sp(7, ph("body", 3), XFRM + own));
    const out = inheritLooks(slide, layout, none);
    // The fill goes between the slide's own xfrm and its own outline, which stays.
    expect(spPrOf(out, 7).names).toEqual(["xfrm", "prstGeom", "solidFill", "ln"]);
    expect(out).toContain(own);
    expect(out).not.toContain('w="12700"');
    // A rectangle is assumed for a fill no one gave a geometry.
    expect(out).toContain(`<a:prstGeom xmlns:a="${A}" prst="rect"><a:avLst/></a:prstGeom><a:solidFill`);
  });

  it("what the slide states stays the slide's: `a:noFill` is a fill", () => {
    const slide = part("sld", sp(2, ph("ctrTitle", null), `${XFRM}<a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom><a:noFill/>`));
    expect(inheritLooks(slide, layout, none)).toBe(slide);
  });

  it("a slide with nothing to take, or that can't be read, is the same string", () => {
    const plain = part("sld", sp(2, ph("title", 99), null));
    expect(inheritLooks(plain, layout, none)).toBe(plain);
    expect(inheritLooks(part("sld", sp(2, ph("ctrTitle", null), null)), none, none)).toBe(part("sld", sp(2, ph("ctrTitle", null), null)));
    const broken = "<p:sld><p:cSld><oops></p:sld>";
    expect(inheritLooks(broken, layout, none)).toBe(broken);
    const big = part("sld", sp(2, ph("ctrTitle", null), null)) + " ".repeat(INHERIT_CAPS.part);
    expect(inheritLooks(big, layout, none)).toBe(big);
  });

  it("is settled after one pass", () => {
    const slide = part("sld", sp(2, ph("ctrTitle", null), null) + sp(7, ph("body", 3), XFRM));
    const once = inheritLooks(slide, layout, none);
    expect(once).not.toBe(slide);
    expect(inheritLooks(once, layout, none)).toBe(once);
  });

  it("asks of each element it writes, exactly as written, and writes nothing when one is refused", () => {
    const slide = part("sld", sp(2, ph("ctrTitle", null), null) + sp(7, ph("body", 3), XFRM));
    const asked: string[] = [];
    const out = inheritLooks(slide, layout, none, undefined, (xml) => (asked.push(xml), true));
    expect(out).toBe(inheritLooks(slide, layout, none));
    // Every element asked about is in the slide as asked, and the slide
    // gained exactly them (and the end tag of the `p:spPr` that opened).
    expect(asked.length).toBe(5);
    for (const xml of asked) expect(out).toContain(xml);
    const opened = "<p:spPr></p:spPr>".length - "<p:spPr/>".length;
    expect(out.length - slide.length).toBe(asked.reduce((n, x) => n + x.length, opened));
    for (const refused of asked) expect(inheritLooks(slide, layout, none, undefined, (xml) => xml !== refused)).toBe(slide);
  });

  it("a shape that is no placeholder takes nothing", () => {
    const slide = part("sld", `<p:sp><p:nvSpPr><p:cNvPr id="2" name="Box"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/></p:sp>`);
    expect(inheritLooks(slide, layout, none)).toBe(slide);
  });
});

describe("the master, where the layout says nothing", () => {
  const master = placeholderLooks(part("sldMaster", sp(2, ph("title", null), XFRM + RECT + DARK) + sp(3, ph("body", 1), XFRM + LINE) + sp(4, ph("sldNum", 4), XFRM + '<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>')));

  it("a placeholder's kind picks the master's placeholder, as the renderer picks it for position", () => {
    expect(["ctrTitle", "title", "subTitle", "obj", "pic", "tbl", "chart", "body", "sldNum", "ftr", "dt", null].map(masterType)).toEqual(["title", "title", "body", "body", "body", "body", "body", "body", "sldNum", "ftr", "dt", "body"]);
    const layout = placeholderLooks(part("sldLayout", sp(2, ph("ctrTitle", null), XFRM) + sp(3, ph("subTitle", 1), XFRM)));
    const slide = part("sld", sp(2, ph("ctrTitle", null), null) + sp(3, ph("subTitle", 1), null) + sp(4, ph("sldNum", 4), null));
    const out = inheritLooks(slide, layout, master);
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "solidFill"]);
    expect(spPrOf(out, 3).names).toEqual(["prstGeom", "ln"]);
    // No layout placeholder of that idx: the slide's own type picks the master's.
    expect(spPrOf(out, 4).names).toEqual(["prstGeom", "solidFill"]);
    expect(out).toContain('val="FF0000"');
  });

  it("the layout's word is final where it has one: its `a:noFill` hides the master's fill, its geometry replaces the master's", () => {
    const layout = placeholderLooks(part("sldLayout", sp(2, ph("title", null), `${XFRM}<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom><a:noFill/>`)));
    const out = inheritLooks(part("sld", sp(2, ph("title", null), null)), layout, master);
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "noFill"]);
    expect(out).toContain('prst="roundRect"');
    expect(out).not.toContain('val="tx1"');
  });
});

describe("names and references travel with what is copied", () => {
  it("a layout that binds DrawingML to another prefix than its slide", () => {
    const layoutNs = `xmlns:d="${A}" xmlns:p="${P}"`;
    const layout = placeholderLooks(
      `<p:sldLayout ${layoutNs}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="3" name="T"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><d:solidFill><d:srgbClr val="13294B"/></d:solidFill></p:spPr></p:sp></p:spTree></p:cSld></p:sldLayout>`,
    );
    // The slide knows no `d:`.
    const out = inheritLooks(part("sld", sp(2, ph("title", null), null)), layout, []);
    expect(out).toContain(`<d:solidFill xmlns:d="${A}"><d:srgbClr val="13294B"/></d:solidFill>`);
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "solidFill"]);
  });

  it("a slide whose PresentationML is the default namespace still gets a `p:style` it can read", () => {
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("body", 1), XFRM, '<p:style><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef></p:style>')));
    const slide = `<sld xmlns="${P}" xmlns:a="${A}"><cSld><spTree><sp><nvSpPr><cNvPr id="2" name="B"/><cNvSpPr/><nvPr><ph type="body" idx="1"/></nvPr></nvSpPr><spPr/><txBody><a:bodyPr/></txBody></sp></spTree></cSld></sld>`;
    const out = inheritLooks(slide, layout, []);
    const got = spPrOf(out, 2);
    expect(got.style).toBe(true);
    // Right after `spPr`, before the text.
    expect(out).toMatch(/<spPr\/><p:style xmlns:p="[^"]+" xmlns:a="[^"]+">.*<\/p:style><txBody>/);
  });

  it("a picture fill names a relationship of the layout: the slide is given one of its own, or the fill stays behind", () => {
    const blip = '<a:blipFill><a:blip r:embed="rId7"/><a:stretch><a:fillRect/></a:stretch></a:blipFill>';
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("title", null), XFRM + RECT + blip + LINE)));
    expect(layout[0]!.parts.fill!.rels).toHaveLength(1);
    const slide = part("sld", sp(2, ph("title", null), null));
    const asked: string[] = [];
    const out = inheritLooks(slide, layout, [], (from, id) => (asked.push(`${from}:${id}`), "rIdInherited1"));
    expect(asked).toEqual(["layout:rId7"]);
    expect(out).toContain('r:embed="rIdInherited1"');
    expect(out).not.toContain("rId7");
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "blipFill", "ln"]);
    // No way to carry it: everything else still comes.
    for (const without of [inheritLooks(slide, layout, []), inheritLooks(slide, layout, [], () => null)]) {
      expect(spPrOf(without, 2).names).toEqual(["prstGeom", "ln"]);
      expect(without).not.toContain("blip");
    }
    // An id is written as an attribute value, whatever it holds.
    expect(inheritLooks(slide, layout, [], () => 'a"b<c&d')).toContain('r:embed="a&quot;b&lt;c&amp;d"');
  });

  it("a picture placeholder takes its frame's geometry and outline", () => {
    const pic = (spPr: string | null) =>
      `<p:pic><p:nvPicPr><p:cNvPr id="6" name="Pic"/><p:cNvPicPr/><p:nvPr><p:ph type="pic" idx="13"/></p:nvPr></p:nvPicPr><p:blipFill><a:blip r:embed="rId2"/></p:blipFill>${spPr === null ? "<p:spPr/>" : `<p:spPr>${spPr}</p:spPr>`}</p:pic>`;
    const layout = placeholderLooks(part("sldLayout", sp(4, ph("pic", 13), `${XFRM}<a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 8000"/></a:avLst></a:prstGeom>${LINE}`)));
    const out = inheritLooks(part("sld", pic(null)), layout, []);
    expect(spPrOf(out, 6).names).toEqual(["prstGeom", "ln"]);
    expect(out).toContain('fmla="val 8000"');
    // The picture's own `p:blipFill` is not a shape fill and is left alone.
    expect(out).toContain('<p:blipFill><a:blip r:embed="rId2"/></p:blipFill>');
  });

  it("a prefix declared inside what is copied needs nothing from outside (PowerPoint's own picture fills)", () => {
    const blip =
      '<a:blipFill><a:blip r:embed="rId3"><a:extLst><a:ext uri="{28A0092B-C50C-407E-A947-70E740481C1C}"><a14:useLocalDpi xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" val="0"/></a:ext></a:extLst></a:blip><a:stretch><a:fillRect/></a:stretch></a:blipFill>';
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("title", null), XFRM + RECT + blip)));
    const f = layout[0]!.parts.fill!;
    expect(f).toBeDefined();
    // `a` and `r` come from the layout's root; `a14` is the fragment's own.
    expect(f.xml.startsWith(`<a:blipFill xmlns:a="${A}" xmlns:r="${R}">`)).toBe(true);
    expect(f.xml.match(/xmlns:a14=/g)).toHaveLength(1);
    const out = inheritLooks(part("sld", sp(2, ph("title", null), null)), layout, [], () => "rIdInherited1");
    expect(spPrOf(out, 2).names).toEqual(["prstGeom", "blipFill"]);
    // An element that declares its own DrawingML prefix gets no second declaration.
    const selfDeclared = placeholderLooks(part("sldLayout", sp(3, ph("title", null), `<a:solidFill xmlns:a="${A}"><a:srgbClr val="13294B"/></a:solidFill>`)));
    expect(selfDeclared[0]!.parts.fill!.xml).toBe(`<a:solidFill xmlns:a="${A}"><a:srgbClr val="13294B"/></a:solidFill>`);
  });

  it("what a browser's parser would refuse is not copied: the slide stays readable", () => {
    const slide = part("sld", sp(2, ph("title", null), null));
    const bad = [
      '<a:solidFill><a:srgbClr val="a<b"/></a:solidFill>',
      '<a:solidFill><a:srgbClr val="13294B" val="FFFFFF"/></a:solidFill>',
      '<a:solidFill><a:srgbClr val="&nbsp;"/></a:solidFill>',
      '<a:solidFill><a:srgbClr val="a & b"/></a:solidFill>',
      '<a:solidFill><a:srgbClr val="&#xZZ;"/></a:solidFill>',
    ];
    for (const fill of bad) {
      const layout = placeholderLooks(part("sldLayout", sp(3, ph("title", null), XFRM + RECT + fill + LINE)));
      expect(Object.keys(layout[0]!.parts), fill).toEqual(["geom", "ln"]);
      expect(spPrOf(inheritLooks(slide, layout, []), 2).names, fill).toEqual(["prstGeom", "ln"]);
    }
    // References XML knows are fine.
    const ok = placeholderLooks(part("sldLayout", sp(3, ph("title", null), '<a:solidFill><a:srgbClr val="&amp;&#65;&#x41;&lt;&quot;"/></a:solidFill>')));
    expect(Object.keys(ok[0]!.parts)).toEqual(["fill"]);
  });

  it("a slide is not made huge: past the cap on what is added it is drawn as written", () => {
    const long = `<a:custGeom><a:pathLst>${"<a:path/>".repeat(1200)}</a:pathLst></a:custGeom>`;
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("body", 1), XFRM + long + DARK)));
    expect(layout[0]!.parts.geom!.xml.length).toBeGreaterThan(10_000);
    const some = part("sld", Array.from({ length: 50 }, (_, k) => sp(k + 2, ph("body", 1), null)).join(""));
    expect(inheritLooks(some, layout, [])).not.toBe(some);
    const many = part("sld", Array.from({ length: 150 }, (_, k) => sp(k + 2, ph("body", 1), null)).join(""));
    expect(inheritLooks(many, layout, [])).toBe(many);
    expect(INHERIT_CAPS.added).toBeLessThan(INHERIT_CAPS.part);
  });

  it("something the sequence doesn't know, before `a:xfrm`, doesn't pull what is added ahead of it", () => {
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("title", null), XFRM + RECT + DARK)));
    const slide = part("sld", sp(2, ph("title", null), `<x:odd xmlns:x="urn:x"/>${XFRM}<a:extLst/>`));
    const out = inheritLooks(slide, layout, []);
    expect(out).toContain(`</a:xfrm><a:prstGeom xmlns:a="${A}" prst="rect"><a:avLst/></a:prstGeom><a:solidFill`);
    expect(out).toContain("</a:solidFill><a:extLst/>");
  });

  it("copies a layout's text as it is written, references and quotes included", () => {
    const odd = `<a:solidFill><a:srgbClr val="13294B"><a:alpha val='50000'/></a:srgbClr><!-- a &amp; b --></a:solidFill>`;
    const layout = placeholderLooks(part("sldLayout", sp(3, ph("title", null), odd)));
    const out = inheritLooks(part("sld", sp(2, ph("title", null), null)), layout, []);
    expect(out).toContain(`<a:srgbClr val="13294B"><a:alpha val='50000'/></a:srgbClr><!-- a &amp; b --></a:solidFill>`);
    expect(() => scan(out)).not.toThrow();
  });
});
