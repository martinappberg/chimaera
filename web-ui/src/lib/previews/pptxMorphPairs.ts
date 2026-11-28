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

import { decodeEntities, scan, type XmlEl } from "./pptxXml";

/** A top-level shape as Morph compares it. */
export interface MorphShape {
  /** Its `p:cNvPr@id` (R3). */
  id: string;
  name: string;
  /** What must be equal for two shapes to pair without a `!!` name. */
  kind: string;
  content: string;
  /** What makes two shapes of one kind and content look the same. */
  look: string;
  /** Twice its centre, in EMU (exact integers). */
  cx2: number;
  cy2: number;
}

export type MorphRule = "name" | "look" | "kind";

/** The pairs of one Morph, the incoming slide's shapes in draw order. */
export interface MorphPairs {
  /** Shape ids: `from` on the slide shown before, `to` on this one. */
  pairs: { from: string; to: string; by: MorphRule }[];
  /** Shapes of the slide before with no partner (they fade out). */
  leave: string[];
  /** Shapes of this slide with no partner (they fade in). */
  arrive: string[];
}

export const MORPH_CAPS = {
  /** UTF-8-ish size of a slide part read for its shapes (UTF-16 units). */
  partUnits: 4 * 1024 * 1024,
  /** Top-level shapes read from a slide; past it the slide has none (the Morph fades). */
  shapes: 500,
  /** Group nesting followed for a group's content. */
  depth: 8,
  /** Members listed for a group's content. */
  members: 256,
  /** UTF-16 units of a shape's text that count. */
  text: 16_384,
  /** Shapes on either side of one candidate set matched exactly; a larger set is matched greedily. */
  exact: 8,
} as const;

const NS_P: ReadonlySet<string> = new Set(["http://schemas.openxmlformats.org/presentationml/2006/main", "http://purl.oclc.org/ooxml/presentationml/main"]);
const NS_A: ReadonlySet<string> = new Set(["http://schemas.openxmlformats.org/drawingml/2006/main", "http://purl.oclc.org/ooxml/drawingml/main"]);
const NS_R: ReadonlySet<string> = new Set([
  "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
  "http://purl.oclc.org/ooxml/officeDocument/relationships",
]);
const NS_MC = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const UNDERSTOOD: ReadonlySet<string> = new Set([
  "http://schemas.microsoft.com/office/powerpoint/2010/main",
  "http://schemas.microsoft.com/office/powerpoint/2015/09/main",
]);

const SHAPES: ReadonlySet<string> = new Set(["sp", "pic", "cxnSp", "grpSp", "graphicFrame"]);
const NV: ReadonlySet<string> = new Set(["nvSpPr", "nvPicPr", "nvCxnSpPr", "nvGrpSpPr", "nvGraphicFramePr"]);
const ID = /^[0-9]{1,10}$/;
const INT = /^-?[0-9]{1,9}$/;

function attr(xml: string, el: XmlEl, qname: string): string | null {
  const a = el.attrs.find((x) => x.qname === qname);
  return a === undefined ? null : decodeEntities(xml.slice(a.valueStart, a.valueEnd).replace(/\r\n|[\t\n\r]/g, " "));
}
const isP = (el: XmlEl, local: string): boolean => el.local === local && NS_P.has(el.ns);
const isA = (el: XmlEl, local: string): boolean => el.local === local && NS_A.has(el.ns);
const int = (v: string | null): number => (v !== null && INT.test(v) ? Number(v) : 0);

/** `el`'s children, an `mc:AlternateContent` replaced by the branch R13 takes. */
function resolved(xml: string, el: XmlEl): XmlEl[] {
  const out: XmlEl[] = [];
  for (const c of el.children) {
    if (c.local !== "AlternateContent" || c.ns !== NS_MC) {
      out.push(c);
      continue;
    }
    const choice = c.children.find((x) => {
      if (x.local !== "Choice" || x.ns !== NS_MC) return false;
      const req = (attr(xml, x, "Requires") ?? "").split(/[ \t\n\r]+/).filter((p) => p !== "");
      return req.length > 0 && req.every((p) => UNDERSTOOD.has(x.scope.get(p) ?? ""));
    });
    const branch = choice ?? c.children.find((x) => x.local === "Fallback" && x.ns === NS_MC);
    if (branch !== undefined) out.push(...branch.children);
  }
  return out;
}

/** FNV-1a over UTF-16 units, two seeds: equality of looks, never an identity. */
function hash(s: string): string {
  let a = 0x811c9dc5;
  let b = 0x01000193;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    a = Math.imul(a ^ c, 0x01000193);
    b = Math.imul(b ^ c, 0x85ebca6b) + 0x9e3779b9;
  }
  return `${(a >>> 0).toString(16)}.${(b >>> 0).toString(16)}.${s.length}`;
}

/** A shape's words: each paragraph's runs and fields, a line break a
 *  vertical tab, paragraphs joined by a line feed. */
function words(xml: string, el: XmlEl): string {
  const body = el.children.find((c) => isP(c, "txBody"));
  if (body === undefined) return "";
  const paras: string[] = [];
  let size = 0;
  for (const p of body.children) {
    if (!isA(p, "p")) continue;
    let line = "";
    for (const r of p.children) {
      if (isA(r, "br")) line += "\u000b";
      else if (isA(r, "r") || isA(r, "fld")) {
        const t = r.children.find((c) => isA(c, "t"));
        if (t !== undefined && t.closeStart > t.openEnd) line += decodeEntities(xml.slice(t.openEnd, t.closeStart).replace(/\r\n?/g, "\n"));
      }
    }
    size += line.length + 1;
    if (size > MORPH_CAPS.text) break;
    paras.push(line);
  }
  // A body of empty paragraphs is no words at all.
  return paras.every((p) => p === "") ? "" : paras.join("\n");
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
    if (prst !== undefined) return `${el.local}:${attr(xml, prst, "prst") ?? ""}`;
    if (pr?.children.some((c) => isA(c, "custGeom")) === true) return `${el.local}:custom`;
    // A shape without a geometry of its own (a placeholder) draws as a rectangle.
    return `${el.local}:${el.local === "sp" ? "rect" : "line"}`;
  }
  if (el.local === "graphicFrame") {
    const graphic = el.children.find((c) => isA(c, "graphic"));
    const data = graphic?.children.find((c) => isA(c, "graphicData"));
    return `graphicFrame:${data === undefined ? "" : (attr(xml, data, "uri") ?? "")}`;
  }
  return el.local;
}

function contentOf(xml: string, el: XmlEl, rels: ReadonlyMap<string, string> | undefined, depth: number): string {
  if (el.local === "sp") return words(xml, el);
  if (el.local === "pic") {
    const fill = el.children.find((c) => isP(c, "blipFill"));
    const blip = fill?.children.find((c) => isA(c, "blip"));
    if (blip === undefined) return "";
    for (const a of blip.attrs) {
      const colon = a.qname.indexOf(":");
      if (colon < 0 || a.qname.slice(colon + 1) !== "embed" || !NS_R.has(blip.scope.get(a.qname.slice(0, colon)) ?? "")) continue;
      return rels?.get(decodeEntities(xml.slice(a.valueStart, a.valueEnd))) ?? "";
    }
    return "";
  }
  if (el.local === "grpSp") {
    if (depth >= MORPH_CAPS.depth) return "";
    const parts: string[] = [];
    for (const c of resolved(xml, el)) {
      if (!SHAPES.has(c.local) || !NS_P.has(c.ns)) continue;
      if (parts.length >= MORPH_CAPS.members) break;
      // Length-prefixed, so no member's words can read as another member.
      const one = `${kindOf(xml, c)}\u0000${contentOf(xml, c, rels, depth + 1)}`;
      parts.push(`${one.length}:${one}`);
    }
    return parts.join("");
  }
  return "";
}

/**
 * A slide part's top-level shapes, in draw order. `rels` maps the part's
 * relationship ids to their targets (a picture's content is its image).
 * A part the scanner refuses, or one past the caps, has none.
 */
export function morphShapes(slideXml: string, rels?: ReadonlyMap<string, string>): MorphShape[] {
  if (slideXml.length > MORPH_CAPS.partUnits) return [];
  try {
    const root = scan(slideXml);
    const tree = root.children.find((c) => isP(c, "cSld"))?.children.find((c) => isP(c, "spTree"));
    if (tree === undefined) return [];
    const out: MorphShape[] = [];
    const seen = new Set<string>();
    for (const el of resolved(slideXml, tree)) {
      if (!SHAPES.has(el.local) || !NS_P.has(el.ns)) continue;
      const nv = el.children.find((c) => NV.has(c.local) && NS_P.has(c.ns));
      const pr = nv?.children.find((c) => isP(c, "cNvPr"));
      const id = pr === undefined ? null : attr(slideXml, pr, "id");
      // A shape without an id of its own takes no part: nothing could name it.
      if (pr === undefined || id === null || !ID.test(id) || seen.has(id)) continue;
      seen.add(id);
      if (out.length >= MORPH_CAPS.shapes) return [];
      const xf = xfrmOf(el);
      const off = xf?.children.find((c) => isA(c, "off"));
      const ext = xf?.children.find((c) => isA(c, "ext"));
      // The look: the shape's own source without its name and its place.
      let look = "";
      let at = el.start;
      for (const cut of [nv, xf].filter((c): c is XmlEl => c !== undefined).sort((a, b) => a.start - b.start)) {
        look += slideXml.slice(at, cut.start);
        at = cut.end;
      }
      look += slideXml.slice(at, el.end);
      out.push({
        id,
        name: attr(slideXml, pr, "name") ?? "",
        kind: kindOf(slideXml, el),
        content: contentOf(slideXml, el, rels, 0),
        look: hash(look),
        cx2: 2 * int(off === undefined ? null : attr(slideXml, off, "x")) + int(ext === undefined ? null : attr(slideXml, ext, "cx")),
        cy2: 2 * int(off === undefined ? null : attr(slideXml, off, "y")) + int(ext === undefined ? null : attr(slideXml, ext, "cy")),
      });
    }
    return out;
  } catch {
    return [];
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
 * as many as the smaller holds: the least total squared distance; among
 * equal totals, the earliest-drawn source takes the earliest-drawn target
 * it can. Past `MORPH_CAPS.exact` on either side: nearest pair first.
 */
function assign(S: readonly MorphShape[], T: readonly MorphShape[]): [number, number][] {
  const n = Math.min(S.length, T.length);
  if (n === 0) return [];
  if (S.length > MORPH_CAPS.exact || T.length > MORPH_CAPS.exact) {
    const all: { d: bigint; s: number; t: number }[] = [];
    for (let s = 0; s < S.length; s++) for (let t = 0; t < T.length; t++) all.push({ d: far(S[s]!, T[t]!), s, t });
    all.sort((a, b) => (a.d < b.d ? -1 : a.d > b.d ? 1 : a.s - b.s || a.t - b.t));
    const usedS = new Set<number>();
    const usedT = new Set<number>();
    const out: [number, number][] = [];
    for (const { s, t } of all) {
      if (usedS.has(s) || usedT.has(t)) continue;
      usedS.add(s);
      usedT.add(t);
      out.push([s, t]);
      if (out.length === n) break;
    }
    return out;
  }
  const cost = S.map((a) => T.map((b) => far(a, b)));
  let best: bigint | null = null;
  let bestPick: number[] = [];
  const pick: number[] = [];
  const used = new Array<boolean>(T.length).fill(false);
  // Sources in draw order, each trying targets in draw order, then (when
  // there are more sources than targets) staying unpaired: the first
  // strictly better total wins, so ties keep the earliest choice.
  const walk = (s: number, total: bigint, paired: number): void => {
    if (best !== null && total >= best) return;
    if (s === S.length) {
      if (paired === n) {
        best = total;
        bestPick = pick.slice();
      }
      return;
    }
    if (paired + (S.length - s) < n) return;
    for (let t = 0; t < T.length; t++) {
      if (used[t]) continue;
      used[t] = true;
      pick.push(t);
      walk(s + 1, total + cost[s]![t]!, paired + 1);
      pick.pop();
      used[t] = false;
    }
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
export function morphPairs(prev: readonly MorphShape[], cur: readonly MorphShape[]): MorphPairs {
  const from = new Array<number>(cur.length).fill(-1);
  const rule = new Array<MorphRule | null>(cur.length).fill(null);
  const taken = new Array<boolean>(prev.length).fill(false);
  const pass = (by: MorphRule, among: (s: MorphShape) => boolean, key: (s: MorphShape) => string): void => {
    // Candidate sets by key, in the order this slide first draws one.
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
      for (const [s, t] of assign(S.map((i) => prev[i]!), T.map((i) => cur[i]!))) {
        from[T[t]!] = S[s]!;
        rule[T[t]!] = by;
        taken[S[s]!] = true;
      }
    }
  };
  pass("name", bang, (s) => s.name);
  // A `!!` shape pairs with its own name or with nothing.
  const plain = (s: MorphShape): boolean => !bang(s);
  pass("look", plain, (s) => `${s.kind.length}:${s.kind}${s.content.length}:${s.content}${s.look}`);
  pass("kind", plain, (s) => `${s.kind.length}:${s.kind}${s.content}`);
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
