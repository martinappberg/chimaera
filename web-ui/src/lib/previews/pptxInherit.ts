/**
 * What a slide's placeholder takes from its layout and its master, beyond
 * where it sits: its fill, outline, geometry, effects and style.
 *
 * PowerPoint draws a placeholder with every shape property its slide leaves
 * unsaid taken from the layout's placeholder of the same `idx`, and what
 * that leaves unsaid from the master's placeholder of its kind. A theme uses
 * this for its panels: a title layout whose title placeholder is filled
 * dark with white text, a "takeaways" column on a tinted box. pptx-renderer
 * passes down a placeholder's position, size and text properties but none
 * of its shape properties, so such a slide lost its panel (white text on a
 * white slide).
 *
 * `inheritLooks` writes the missing properties into the slide's XML as the
 * renderer is about to read it, so the renderer parses them like any shape's
 * own; nothing is drawn or styled after the fact. That text is the render
 * model's alone (`pptxDeck.ts` `materializeSlide`): the file, the edit
 * history's parts, the timing extract and Morph's shapes (R34 compares a
 * shape's source) all keep the slide as written.
 *
 * Pure: strings in, strings out, over `pptxXml.ts`'s offset-carrying scan;
 * a part that doesn't scan is left alone. Names resolve through namespaces,
 * and each copied element carries the declarations its prefixes need, so a
 * layout that binds DrawingML to another prefix than its slide still works.
 * Deck text is never interpreted: it is copied as XML or not at all.
 */

import { applySplices, attr, PptxXmlError, scan, type Splice, type XmlEl } from "./pptxXml";

const NS_P: ReadonlySet<string> = new Set([
  "http://schemas.openxmlformats.org/presentationml/2006/main",
  "http://purl.oclc.org/ooxml/presentationml/main",
]);
const NS_A: ReadonlySet<string> = new Set([
  "http://schemas.openxmlformats.org/drawingml/2006/main",
  "http://purl.oclc.org/ooxml/drawingml/main",
]);
const NS_R: ReadonlySet<string> = new Set([
  "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
  "http://purl.oclc.org/ooxml/officeDocument/relationships",
]);
const A_URI = "http://schemas.openxmlformats.org/drawingml/2006/main";

export const INHERIT_CAPS = {
  /** UTF-16 units of a slide, layout or master part read for this. */
  part: 4 * 1024 * 1024,
  /** UTF-16 units of one inherited element (a custom geometry can be long). */
  fragment: 128 * 1024,
  /** UTF-16 units all of a slide's placeholders may take together: past
   *  it the slide is drawn as written (two thousand placeholders each
   *  taking a long geometry would otherwise make gigabytes of XML). */
  added: 1024 * 1024,
  /** Placeholders read from one part. */
  shapes: 2000,
  /** Group nesting followed for placeholders. */
  depth: 8,
} as const;

/** The shape properties a placeholder passes down, in the order `p:spPr`
 *  holds them (`style` is the shape's own `p:style`, after `p:spPr`). */
export type LookPart = "geom" | "fill" | "ln" | "effect" | "scene" | "sp3d" | "style";
const SP_PARTS: readonly LookPart[] = ["geom", "fill", "ln", "effect", "scene", "sp3d"];
/** Where each `p:spPr` child stands in its sequence (CT_ShapeProperties). */
const RANK: Record<string, number> = { xfrm: 0, geom: 1, fill: 2, ln: 3, effect: 4, scene: 5, sp3d: 6 };

/** An element copied out of a layout or master, complete with the
 *  namespace declarations it needs. */
export interface Fragment {
  xml: string;
  /** Where its relationship ids are (`r:embed`, `r:link`, …), as offsets
   *  into `xml`: they name the source part's relationships, not the slide's. */
  rels: { start: number; end: number }[];
}

export interface PlaceholderLook {
  /** `p:ph@idx` (0 when absent). */
  idx: number;
  /** `p:ph@type` as written; null when absent. */
  type: string | null;
  parts: Partial<Record<LookPart, Fragment>>;
}

/** Which look part a child of `p:spPr` is, if any. */
function spPart(el: XmlEl): LookPart | null {
  if (!NS_A.has(el.ns)) return null;
  switch (el.local) {
    case "prstGeom":
    case "custGeom":
      return "geom";
    case "noFill":
    case "solidFill":
    case "gradFill":
    case "blipFill":
    case "pattFill":
    case "grpFill":
      return "fill";
    case "ln":
      return "ln";
    case "effectLst":
    case "effectDag":
      return "effect";
    case "scene3d":
      return "scene";
    case "sp3d":
      return "sp3d";
    default:
      return null;
  }
}

const child = (el: XmlEl, ns: ReadonlySet<string>, local: string): XmlEl | undefined => el.children.find((c) => c.local === local && ns.has(c.ns));

/** A placeholder shape's `p:ph`: a `p:sp` or `p:pic` that has one. */
function phOf(xml: string, shape: XmlEl): { idx: number; type: string | null } | null {
  const nv = shape.children.find((c) => NS_P.has(c.ns) && (c.local === "nvSpPr" || c.local === "nvPicPr"));
  const nvPr = nv === undefined ? undefined : child(nv, NS_P, "nvPr");
  const ph = nvPr === undefined ? undefined : child(nvPr, NS_P, "ph");
  if (ph === undefined) return null;
  const idx = attr(xml, ph, "idx");
  return { idx: idx !== null && /^[0-9]{1,10}$/.test(idx) ? Number(idx) : 0, type: attr(xml, ph, "type") };
}

/** The placeholder shapes of a part's shape tree, those inside groups too. */
function placeholders(xml: string, root: XmlEl): { shape: XmlEl; idx: number; type: string | null }[] {
  const out: { shape: XmlEl; idx: number; type: string | null }[] = [];
  const cSld = child(root, NS_P, "cSld");
  const tree = cSld === undefined ? undefined : child(cSld, NS_P, "spTree");
  if (tree === undefined) return out;
  const walk = (el: XmlEl, depth: number): void => {
    for (const c of el.children) {
      if (out.length >= INHERIT_CAPS.shapes) return;
      if (!NS_P.has(c.ns)) continue;
      if (c.local === "grpSp") {
        if (depth < INHERIT_CAPS.depth) walk(c, depth + 1);
      } else if (c.local === "sp" || c.local === "pic") {
        const ph = phOf(xml, c);
        if (ph !== null) out.push({ shape: c, ...ph });
      }
    }
  };
  walk(tree, 0);
  return out;
}

const escAttr = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/"/g, "&quot;");

/** A reference as XML allows one without a DTD: the five names, or a character's number. */
const REFERENCE = /^&(?:amp|lt|gt|quot|apos|#[0-9]{1,7}|#x[0-9a-fA-F]{1,6});/;

/** Whether an attribute's value is one an XML parser takes: no `<`, and
 *  every `&` a reference. The scanner reads a value to its closing quote
 *  whatever it holds; a browser's parser refuses the whole part. */
function attrValueOk(xml: string, start: number, end: number): boolean {
  for (let i = start; i < end; i++) {
    const c = xml.charCodeAt(i);
    if (c === 60 /* < */) return false;
    if (c === 38 /* & */ && !REFERENCE.test(xml.slice(i, i + 12))) return false;
  }
  return true;
}

/**
 * `el`'s source with a declaration for every prefix it takes from outside
 * itself, so it means the same wherever it is put; null when it is past
 * the cap, uses a prefix nothing binds, or holds something an XML parser
 * would refuse where the scanner didn't (an element copied into a slide
 * must never make the slide unreadable).
 */
function fragmentOf(xml: string, el: XmlEl): Fragment | null {
  if (el.end - el.start > INHERIT_CAPS.fragment) return null;
  const used = new Set<string>();
  const rels: { start: number; end: number }[] = [];
  const own = new Set<string>();
  let sound = true;
  /** `inside`: the prefixes declared between `el` and `e`, both included. */
  const walk = (e: XmlEl, inside: ReadonlySet<string>): void => {
    let here = inside;
    const names = new Set<string>();
    for (const a of e.attrs) {
      // The same attribute twice, or a value no parser takes.
      if (names.has(a.qname) || !attrValueOk(xml, a.valueStart, a.valueEnd)) sound = false;
      names.add(a.qname);
      if (a.qname !== "xmlns" && !a.qname.startsWith("xmlns:")) continue;
      if (here === inside) here = new Set(inside);
      (here as Set<string>).add(a.qname === "xmlns" ? "" : a.qname.slice(6));
    }
    if (e === el) for (const p of here) own.add(p);
    const colon = e.qname.indexOf(":");
    const prefix = colon < 0 ? "" : e.qname.slice(0, colon);
    if (!here.has(prefix)) used.add(prefix);
    for (const a of e.attrs) {
      if (a.qname === "xmlns" || a.qname.startsWith("xmlns:")) continue;
      const c = a.qname.indexOf(":");
      // An attribute without a prefix is in no namespace.
      if (c < 0) continue;
      const ap = a.qname.slice(0, c);
      if (!here.has(ap)) used.add(ap);
      if (NS_R.has(e.scope.get(ap) ?? "")) rels.push({ start: a.valueStart, end: a.valueEnd });
    }
    for (const c of e.children) walk(c, here);
  };
  walk(el, new Set());
  if (!sound) return null;
  let decls = "";
  for (const prefix of used) {
    if (own.has(prefix) || prefix === "xml") continue;
    const uri = el.scope.get(prefix);
    if (uri === undefined) {
      // No default namespace is nothing to declare; an unbound prefix is not XML we can move.
      if (prefix === "") continue;
      return null;
    }
    decls += prefix === "" ? ` xmlns="${escAttr(uri)}"` : ` xmlns:${prefix}="${escAttr(uri)}"`;
  }
  const head = el.start + 1 + el.qname.length;
  const shift = decls.length - el.start;
  return { xml: xml.slice(el.start, head) + decls + xml.slice(head, el.end), rels: rels.map((r) => ({ start: r.start + shift, end: r.end + shift })) };
}

/**
 * The placeholders of a layout or master part with what each passes down.
 * A part that is too large or doesn't scan passes nothing down.
 */
export function placeholderLooks(partXml: string): PlaceholderLook[] {
  if (partXml.length > INHERIT_CAPS.part) return [];
  let root: XmlEl;
  try {
    root = scan(partXml);
  } catch (e) {
    if (e instanceof PptxXmlError) return [];
    throw e;
  }
  const out: PlaceholderLook[] = [];
  for (const p of placeholders(partXml, root)) {
    const parts: Partial<Record<LookPart, Fragment>> = {};
    const spPr = child(p.shape, NS_P, "spPr");
    for (const c of spPr?.children ?? []) {
      const part = spPart(c);
      if (part === null || parts[part] !== undefined) continue;
      const f = fragmentOf(partXml, c);
      if (f !== null) parts[part] = f;
    }
    const style = child(p.shape, NS_P, "style");
    if (style !== undefined) {
      const f = fragmentOf(partXml, style);
      if (f !== null) parts.style = f;
    }
    out.push({ idx: p.idx, type: p.type, parts });
  }
  return out;
}

/** The master placeholder kind a placeholder type inherits from (the
 *  renderer's `masterPlaceholderType`, so a placeholder's look and its
 *  position come from the same master placeholder). */
export function masterType(type: string | null): string {
  const t = type ?? "obj";
  if (t === "ctrTitle") return "title";
  return ["obj", "subTitle", "pic", "chart", "clipArt", "dgm", "media", "tbl"].includes(t) ? "body" : t;
}

/** A relationship id of the layout's or master's part as one the slide's
 *  part can use; null when it can't be carried over. */
export type MapRel = (from: "layout" | "master", id: string) => string | null;

function carried(f: Fragment, from: "layout" | "master", mapRel: MapRel | undefined): string | null {
  if (f.rels.length === 0) return f.xml;
  if (mapRel === undefined) return null;
  let out = "";
  let at = 0;
  for (const r of [...f.rels].sort((a, b) => a.start - b.start)) {
    const id = mapRel(from, f.xml.slice(r.start, r.end));
    if (id === null) return null;
    out += f.xml.slice(at, r.start) + escAttr(id);
    at = r.end;
  }
  return out + f.xml.slice(at);
}

/** A placeholder with a fill or an outline and no geometry anywhere is a
 *  rectangle, as PowerPoint draws it. */
const RECT = `<a:prstGeom xmlns:a="${A_URI}" prst="rect"><a:avLst/></a:prstGeom>`;

/** Whether one element about to be written parses on its own (the viewer
 *  asks a browser's parser, which is stricter than the scanner). */
export type AcceptFragment = (xml: string) => boolean;

/**
 * `slideXml` with every shape property its placeholders leave unsaid taken
 * from `layout`'s placeholder of the same `idx`, else from `master`'s of its
 * kind (`placeholderLooks` of each part). A property the slide states,
 * `a:noFill` included, stays the slide's. Returns the same string when there
 * is nothing to add or the slide can't be read.
 *
 * `accept` sees every element written, as written: one it refuses leaves
 * the whole slide as written. Each element carries its own namespace
 * declarations and goes in between two of the slide's elements, so a slide
 * that parsed still parses when every element written parses alone; asking
 * of each (a few hundred bytes, the same few for every slide of a layout)
 * rather than of the whole slide spares a second parse of every slide drawn.
 */
export function inheritLooks(
  slideXml: string,
  layout: readonly PlaceholderLook[],
  master: readonly PlaceholderLook[],
  mapRel?: MapRel,
  accept?: AcceptFragment,
): string {
  if (slideXml.length > INHERIT_CAPS.part) return slideXml;
  if (!layout.some(hasParts) && !master.some(hasParts)) return slideXml;
  let root: XmlEl;
  try {
    root = scan(slideXml);
  } catch (e) {
    if (e instanceof PptxXmlError) return slideXml;
    throw e;
  }
  const splices: Splice[] = [];
  /** Each element written, for `accept`. */
  const written: string[] = [];
  for (const p of placeholders(slideXml, root)) {
    const spPr = child(p.shape, NS_P, "spPr");
    if (spPr === undefined) continue;
    const fromLayout = layout.find((l) => l.idx === p.idx);
    const kind = masterType(fromLayout === undefined ? p.type : fromLayout.type);
    const fromMaster = master.find((m) => (m.type ?? "obj") === kind);
    const take = (part: LookPart): string | null => {
      const l = fromLayout?.parts[part];
      if (l !== undefined) return carried(l, "layout", mapRel);
      const m = fromMaster?.parts[part];
      return m === undefined ? null : carried(m, "master", mapRel);
    };
    const own = new Set(spPr.children.map(spPart).filter((x): x is LookPart => x !== null));
    const add: { part: LookPart; xml: string }[] = [];
    for (const part of SP_PARTS) {
      if (own.has(part)) continue;
      const xml = take(part);
      if (xml !== null) add.push({ part, xml });
    }
    const drawn = add.some((a) => a.part === "fill" || a.part === "ln");
    if (drawn && !own.has("geom") && !add.some((a) => a.part === "geom")) add.unshift({ part: "geom", xml: RECT });
    if (add.length > 0) {
      for (const a of add) written.push(a.xml);
      if (spPr.selfClosing) {
        // `<p:spPr/>` opens to hold them.
        const open = slideXml.slice(spPr.start, spPr.end).replace(/\s*\/>$/, ">");
        splices.push({ start: spPr.start, end: spPr.end, text: `${open}${add.map((a) => a.xml).join("")}</${spPr.qname}>` });
      } else {
        // Each goes after the last child that comes before it in the
        // sequence (an element the sequence doesn't know counts as last).
        const at = new Map<number, string>();
        for (const a of add) {
          const before = spPr.children.findLast((c) => {
            const part = spPart(c);
            const rank = part !== null ? RANK[part]! : NS_A.has(c.ns) && c.local === "xfrm" ? RANK.xfrm! : Infinity;
            return rank < RANK[a.part]!;
          });
          const offset = before?.end ?? spPr.openEnd;
          at.set(offset, (at.get(offset) ?? "") + a.xml);
        }
        for (const [offset, text] of at) splices.push({ start: offset, end: offset, text });
      }
    }
    if (child(p.shape, NS_P, "style") === undefined) {
      const style = take("style");
      // `p:style` follows `p:spPr` in a shape and in a picture alike.
      if (style !== null) {
        splices.push({ start: spPr.end, end: spPr.end, text: style });
        written.push(style);
      }
    }
  }
  if (splices.length === 0) return slideXml;
  let added = 0;
  for (const s of splices) if ((added += s.text.length) > INHERIT_CAPS.added) return slideXml;
  if (accept !== undefined && !written.every(accept)) return slideXml;
  return applySplices(slideXml, splices);
}

function hasParts(l: PlaceholderLook): boolean {
  for (const _ in l.parts) return true;
  return false;
}
