/**
 * Which shapes Morph pairs between two slides (the timing contract's R34,
 * `fixtures/pptx-timing/README.md`): read from the two slide parts alone,
 * so the viewer and the PowerPoint plugin's parser name the same pairs.
 * Pure, capped, never throws.
 *
 * What PowerPoint's own film shows (the rule cites each experiment): a
 * `!!` name pairs two shapes whatever they are; otherwise only shapes of
 * the same kind and content pair, the same look before any other, and
 * among equals the pairing with the least total squared distance between
 * centres. Plain names, shape ids and creation ids decide nothing.
 */

import { attrValue, resolvedChildren as resolved, TIMING_CAPS, utf8Over, xmlText } from "./pptxTiming";
import { scan, type XmlEl } from "./pptxXml";

/** A top-level shape as Morph compares it. */
export interface MorphShape {
  /** Its `p:cNvPr@id` (R3), as written. */
  id: string;
  name: string;
  /** What must be equal for two shapes to pair without a `!!` name:
   *  its element and geometry (`sp/prst:rect`, `sp/custom`, `pic`, …)… */
  kind: string;
  /** …and its content: `=` and the content itself, or `#` and a digest
   *  of it when it is long (equal digests stand for equal contents). */
  content: string;
  /** A digest of the shape's own source without its non-visual properties
   *  and its `xfrm`: two shapes look the same when those texts are equal. */
  look: string;
  /** Twice its centre, in EMU (exact integers). */
  cx2: number;
  cy2: number;
}

export type MorphRule = "name" | "look" | "kind";

/** Why a slide's shapes were not read (R34's caps): its Morph then fades. */
export type MorphApproximate = "part-too-large" | "unreadable" | "too-many-shapes";

/** A slide's shapes in draw order; `approximate` when they were not read. */
export type MorphShapeList = readonly MorphShape[] & { readonly approximate?: MorphApproximate };

/** The pairs of one Morph, the incoming slide's shapes in draw order. */
export interface MorphPairs {
  /** Shape ids: `from` on the slide shown before, `to` on this one. */
  pairs: { from: string; to: string; by: MorphRule }[];
  /** Shapes of the slide before with no partner (they fade out). */
  leave: string[];
  /** Shapes of this slide with no partner (they fade in). */
  arrive: string[];
  /** Either slide was past a cap or unreadable: no pairs, and the Morph
   *  plays as a fade (pairs, leave and arrive are then empty). */
  approximate?: MorphApproximate;
}

export const MORPH_CAPS = {
  /** UTF-8 bytes of a slide part read for its shapes (R21's part cap). */
  partBytes: TIMING_CAPS.partBytes,
  /** Top-level shapes taking part (a valid id not seen before); past it
   *  the slide's shapes are not read and its Morph fades. */
  shapes: 500,
  /** Group levels below a top-level shape whose members count in its content. */
  depth: 8,
  /** Members of one group that count in its content (the first, in order). */
  members: 256,
  /** Shapes on either side of one candidate set matched exactly; a larger set is matched nearest first. */
  exact: 8,
} as const;

/** UTF-16 units of content kept as written; a longer one is kept as a digest. */
const CONTENT_INLINE = 256;

const NS_P: ReadonlySet<string> = new Set(["http://schemas.openxmlformats.org/presentationml/2006/main", "http://purl.oclc.org/ooxml/presentationml/main"]);
const NS_A: ReadonlySet<string> = new Set(["http://schemas.openxmlformats.org/drawingml/2006/main", "http://purl.oclc.org/ooxml/drawingml/main"]);
const NS_R: ReadonlySet<string> = new Set([
  "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
  "http://purl.oclc.org/ooxml/officeDocument/relationships",
]);
const SHAPES: ReadonlySet<string> = new Set(["sp", "pic", "cxnSp", "grpSp", "graphicFrame"]);
const NV: ReadonlySet<string> = new Set(["nvSpPr", "nvPicPr", "nvCxnSpPr", "nvGrpSpPr", "nvGraphicFramePr"]);
const ID = /^[0-9]{1,10}$/;
const INT = /^-?[0-9]{1,9}$/;

function attr(xml: string, el: XmlEl, qname: string): string | null {
  const a = el.attrs.find((x) => x.qname === qname);
  return a === undefined ? null : attrValue(xml.slice(a.valueStart, a.valueEnd));
}
const isP = (el: XmlEl, local: string): boolean => el.local === local && NS_P.has(el.ns);
const isA = (el: XmlEl, local: string): boolean => el.local === local && NS_A.has(el.ns);
const isShape = (el: XmlEl): boolean => SHAPES.has(el.local) && NS_P.has(el.ns);
const int = (v: string | null): number => (v !== null && INT.test(v) ? Number(v) : 0);
/** Length-prefixed, so no field's text can read as the next field. */
const field = (s: string): string => `${s.length}:${s}`;

/** FNV-1a over UTF-16 units, two lanes, and the length. Equal digests stand
 *  for equal texts, so a slide's source need not be kept; a crafted
 *  collision can pair two shapes R34 would not (it never throws). */
function digest(s: string): string {
  let a = 0x811c9dc5;
  let b = 0x01000193;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    a = Math.imul(a ^ c, 0x01000193);
    b = Math.imul(b ^ c, 0x85ebca6b) + 0x9e3779b9;
  }
  return `${(a >>> 0).toString(16)}.${(b >>> 0).toString(16)}.${s.length}`;
}
const contentKey = (s: string): string => (s.length <= CONTENT_INLINE ? `=${s}` : `#${digest(s)}`);

/** A shape's words (R34): each paragraph's runs and fields, a line break
 *  a vertical tab, paragraphs joined by a line feed; nothing when every
 *  paragraph is empty. */
function words(xml: string, el: XmlEl): string {
  const body = el.children.find((c) => isP(c, "txBody"));
  if (body === undefined) return "";
  const paras: string[] = [];
  let any = false;
  for (const p of body.children) {
    if (!isA(p, "p")) continue;
    let line = "";
    for (const r of p.children) {
      if (isA(r, "br")) line += "\u000b";
      else if (isA(r, "r") || isA(r, "fld")) {
        const t = r.children.find((c) => isA(c, "t"));
        if (t !== undefined) line += xmlText(xml, t);
      }
    }
    if (line !== "") any = true;
    paras.push(line);
  }
  return any ? paras.join("\n") : "";
}

function xfrmOf(el: XmlEl): XmlEl | undefined {
  if (el.local === "graphicFrame") return el.children.find((c) => isP(c, "xfrm"));
  const pr = el.children.find((c) => isP(c, el.local === "grpSp" ? "grpSpPr" : "spPr"));
  return pr?.children.find((c) => isA(c, "xfrm"));
}

function kindOf(xml: string, el: XmlEl): string {
  if (el.local === "sp" || el.local === "cxnSp") {
    const pr = el.children.find((c) => isP(c, "spPr"));
    const prst = pr?.children.find((c) => isA(c, "prstGeom"));
    if (prst !== undefined) return `${el.local}/prst:${attr(xml, prst, "prst") ?? ""}`;
    if (pr?.children.some((c) => isA(c, "custGeom")) === true) return `${el.local}/custom`;
    // No geometry of its own (a placeholder): a shape draws as a rectangle, a connector as a line.
    return `${el.local}/prst:${el.local === "sp" ? "rect" : "line"}`;
  }
  if (el.local === "graphicFrame") {
    const graphic = el.children.find((c) => isA(c, "graphic"));
    const data = graphic?.children.find((c) => isA(c, "graphicData"));
    return `graphicFrame/${data === undefined ? "" : (attr(xml, data, "uri") ?? "")}`;
  }
  return el.local;
}

/** The image a picture shows: its blip's `r:embed` target in the part's relationships. */
function imageOf(xml: string, el: XmlEl, rels: ReadonlyMap<string, string> | undefined): string {
  const fill = el.children.find((c) => isP(c, "blipFill"));
  const blip = fill?.children.find((c) => isA(c, "blip"));
  if (blip === undefined) return "";
  for (const a of blip.attrs) {
    const colon = a.qname.indexOf(":");
    if (colon < 0 || a.qname.slice(colon + 1) !== "embed" || !NS_R.has(blip.scope.get(a.qname.slice(0, colon)) ?? "")) continue;
    return rels?.get(attrValue(xml.slice(a.valueStart, a.valueEnd))) ?? "";
  }
  return "";
}

/** A shape's content, unkeyed: words, an image, or a group's members. */
function contentOf(xml: string, el: XmlEl, rels: ReadonlyMap<string, string> | undefined, depth: number): string {
  if (el.local === "sp") return words(xml, el);
  if (el.local === "pic") return imageOf(xml, el, rels);
  if (el.local !== "grpSp" || depth >= MORPH_CAPS.depth) return "";
  let out = "";
  let n = 0;
  for (const c of resolved(xml, el)) {
    if (!isShape(c)) continue;
    if (n++ >= MORPH_CAPS.members) break;
    out += field(kindOf(xml, c)) + field(contentKey(contentOf(xml, c, rels, depth + 1)));
  }
  return out;
}

const refused = (why: MorphApproximate): MorphShape[] & { approximate: MorphApproximate } => Object.assign([] as MorphShape[], { approximate: why });

/**
 * A slide part's top-level shapes, in draw order. `rels` maps the part's
 * relationship ids to their targets as written (a picture's content is
 * its image). A part the scanner refuses, or one past the caps, has none
 * and says why (`approximate`).
 */
export function morphShapes(slideXml: string, rels?: ReadonlyMap<string, string>): MorphShape[] & { approximate?: MorphApproximate } {
  if (utf8Over(slideXml, 0, slideXml.length, MORPH_CAPS.partBytes)) return refused("part-too-large");
  let root: XmlEl;
  try {
    root = scan(slideXml);
  } catch {
    return refused("unreadable");
  }
  try {
    const tree = root.children.find((c) => isP(c, "cSld"))?.children.find((c) => isP(c, "spTree"));
    if (tree === undefined) return [];
    const out: MorphShape[] = [];
    const seen = new Set<string>();
    for (const el of resolved(slideXml, tree)) {
      if (!isShape(el)) continue;
      const nv = el.children.find((c) => NV.has(c.local) && NS_P.has(c.ns));
      const pr = nv?.children.find((c) => isP(c, "cNvPr"));
      const id = pr === undefined ? null : attr(slideXml, pr, "id");
      // A shape without an id of its own, or with one an earlier shape
      // took, takes no part: nothing could name it.
      if (pr === undefined || nv === undefined || id === null || !ID.test(id) || seen.has(id)) continue;
      seen.add(id);
      if (out.length >= MORPH_CAPS.shapes) return refused("too-many-shapes");
      const xf = xfrmOf(el);
      const off = xf?.children.find((c) => isA(c, "off"));
      const ext = xf?.children.find((c) => isA(c, "ext"));
      // The look: the shape's own source without its name and its place.
      let look = "";
      let at = el.start;
      for (const cut of xf === undefined ? [nv] : [nv, xf].sort((a, b) => a.start - b.start)) {
        look += slideXml.slice(at, cut.start);
        at = cut.end;
      }
      look += slideXml.slice(at, el.end);
      out.push({
        id,
        name: attr(slideXml, pr, "name") ?? "",
        kind: kindOf(slideXml, el),
        content: contentKey(contentOf(slideXml, el, rels, 0)),
        look: digest(look),
        cx2: 2 * int(off === undefined ? null : attr(slideXml, off, "x")) + int(ext === undefined ? null : attr(slideXml, ext, "cx")),
        cy2: 2 * int(off === undefined ? null : attr(slideXml, off, "y")) + int(ext === undefined ? null : attr(slideXml, ext, "cy")),
      });
    }
    return out;
  } catch {
    // Not expected on any input; a slide this code can't read fades.
    return refused("unreadable");
  }
}

/** Squared distance between two doubled centres, exact. */
function far(a: MorphShape, b: MorphShape): bigint {
  const dx = BigInt(a.cx2 - b.cx2);
  const dy = BigInt(a.cy2 - b.cy2);
  return dx * dx + dy * dy;
}

/**
 * One-to-one pairs between `S` (the slide before) and `T` (this slide),
 * as many as the smaller holds, by R34's assignment: the least total
 * squared distance; among equal totals, the first in the order that lists
 * each source's choice (targets in draw order, then none) source by source.
 * Past `MORPH_CAPS.exact` on either side: nearest pair first.
 */
function assign(S: readonly MorphShape[], T: readonly MorphShape[]): [number, number][] {
  const n = Math.min(S.length, T.length);
  if (n === 0) return [];
  if (S.length > MORPH_CAPS.exact || T.length > MORPH_CAPS.exact) {
    const all: { d: bigint; s: number; t: number }[] = [];
    for (let s = 0; s < S.length; s++) for (let t = 0; t < T.length; t++) all.push({ d: far(S[s]!, T[t]!), s, t });
    all.sort((a, b) => (a.d < b.d ? -1 : a.d > b.d ? 1 : a.s - b.s || a.t - b.t));
    const usedS = new Array<boolean>(S.length).fill(false);
    const usedT = new Array<boolean>(T.length).fill(false);
    const out: [number, number][] = [];
    for (const { s, t } of all) {
      if (usedS[s] || usedT[t]) continue;
      usedS[s] = true;
      usedT[t] = true;
      out.push([s, t]);
      if (out.length === n) break;
    }
    return out.sort((a, b) => a[0] - b[0]);
  }
  const cost = S.map((a) => T.map((b) => far(a, b)));
  let best: bigint | null = null;
  let bestPick: number[] = [];
  const pick: number[] = [];
  const used = new Array<boolean>(T.length).fill(false);
  // Choices in the tie order, so the first strictly better total found is
  // kept: a later one only replaces it when it is strictly less. Costs are
  // never negative, so a partial total at the best so far can't win.
  const walk = (s: number, total: bigint, paired: number): void => {
    if (best !== null && total >= best) return;
    if (s === S.length) {
      if (paired === n) {
        best = total;
        bestPick = pick.slice();
      }
      return;
    }
    for (let t = 0; t < T.length; t++) {
      if (used[t]) continue;
      used[t] = true;
      pick.push(t);
      walk(s + 1, total + cost[s]![t]!, paired + 1);
      pick.pop();
      used[t] = false;
    }
    // Staying unpaired, only while the sources left can still fill every target.
    if (S.length - s - 1 >= n - paired) {
      pick.push(-1);
      walk(s + 1, total, paired);
      pick.pop();
    }
  };
  walk(0, 0n, 0);
  const out: [number, number][] = [];
  bestPick.forEach((t, s) => {
    if (t >= 0) out.push([s, t]);
  });
  return out;
}

const bang = (s: MorphShape): boolean => s.name.startsWith("!!");

/** R34: the pairs between the slide shown before (`prev`) and this one. */
export function morphPairs(prev: MorphShapeList, cur: MorphShapeList): MorphPairs {
  const why = prev.approximate ?? cur.approximate;
  if (why !== undefined) return { pairs: [], leave: [], arrive: [], approximate: why };
  const from = new Array<number>(cur.length).fill(-1);
  const rule = new Array<MorphRule | null>(cur.length).fill(null);
  const taken = new Array<boolean>(prev.length).fill(false);
  const pass = (by: MorphRule, among: (s: MorphShape) => boolean, key: (s: MorphShape) => string): void => {
    // Candidate sets by key; sets share no shape, so their order is free.
    const sets = new Map<string, { S: number[]; T: number[] }>();
    cur.forEach((s, i) => {
      if (from[i] !== -1 || !among(s)) return;
      const k = key(s);
      let set = sets.get(k);
      if (set === undefined) sets.set(k, (set = { S: [], T: [] }));
      set.T.push(i);
    });
    prev.forEach((s, i) => {
      if (taken[i] || !among(s)) return;
      sets.get(key(s))?.S.push(i);
    });
    for (const { S, T } of sets.values()) {
      for (const [s, t] of assign(
        S.map((i) => prev[i]!),
        T.map((i) => cur[i]!),
      )) {
        from[T[t]!] = S[s]!;
        rule[T[t]!] = by;
        taken[S[s]!] = true;
      }
    }
  };
  pass("name", bang, (s) => s.name);
  // A `!!` shape pairs with its own name or with nothing.
  const plain = (s: MorphShape): boolean => !bang(s);
  pass("look", plain, (s) => field(s.kind) + field(s.content) + s.look);
  pass("kind", plain, (s) => field(s.kind) + s.content);
  const out: MorphPairs = { pairs: [], leave: [], arrive: [] };
  cur.forEach((s, i) => {
    if (from[i] === -1) out.arrive.push(s.id);
    else out.pairs.push({ from: prev[from[i]!]!.id, to: s.id, by: rule[i]! });
  });
  prev.forEach((s, i) => {
    if (!taken[i]) out.leave.push(s.id);
  });
  return out;
}
