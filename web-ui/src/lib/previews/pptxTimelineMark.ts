/**
 * Where a timeline row's target is on the stage, for the outline the rail
 * draws while a row is hovered or focused. It only reads the drawn slide:
 * the outline is an overlay of the view's own, never a style or a class on
 * the slide's elements (which builds, the edit layer and a saved file own).
 *
 * A target is found by the tags `pptxTag.ts` put on the stage slide: the
 * shape's element, its paragraphs for a paragraph range, the whole shape
 * for its background. A member of a group (which PowerPoint never animates
 * apart, but another writer may name) is found through the group's drawn
 * element, one child a member, and falls back to the group it is drawn in.
 *
 * The box follows what is on screen: a shape a build moved, grew or turned
 * is outlined where it stands, turned as it is (the element's own layout
 * size, and the turn and scale of every transform between it and the
 * stage); where that can't be read the outline is the plain bounding box.
 */

import type { TaggedSlide } from "./pptxTag";
import type { Target } from "./pptxTiming";
import type { RailShape } from "./pptxTimelineRows";

/** An outline in the stage box's px: its centre, size, and turn in degrees. */
export interface MarkBox {
  cx: number;
  cy: number;
  w: number;
  h: number;
  deg: number;
}

/** Paragraphs outlined for one range (the held-state cap, R31). */
const PARAS_MAX = 256;

// --- pure --------------------------------------------------------------------------

/** The 2D part of a computed `transform` (`matrix(a, b, c, d, e, f)`, or
 *  a `matrix3d` without perspective or tilt); null for `none` or anything else. */
export function matrixParts(v: string): { a: number; b: number; c: number; d: number } | null {
  const m = /^matrix(3d)?\(([^)]*)\)$/.exec(v.trim());
  if (m === null) return null;
  const n = m[2]!.split(",").map((x) => Number(x.trim()));
  if (n.some((x) => !Number.isFinite(x))) return null;
  if (m[1] === undefined) return n.length === 6 ? { a: n[0]!, b: n[1]!, c: n[2]!, d: n[3]! } : null;
  if (n.length !== 16) return null;
  // Flat on the page: no z in x or y, no perspective.
  if (n[2] !== 0 || n[3] !== 0 || n[6] !== 0 || n[7] !== 0 || n[8] !== 0 || n[9] !== 0 || n[11] !== 0) return null;
  return { a: n[0]!, b: n[1]!, c: n[4]!, d: n[5]! };
}

/** A computed `rotate` in degrees (`none`, `30deg`, `0.5rad`, `1turn`);
 *  null for a turn about another axis. */
export function rotateDeg(v: string): number | null {
  const s = v.trim();
  if (s === "none" || s === "") return 0;
  const m = /^(-?[0-9.]+(?:e-?[0-9]+)?)(deg|rad|turn|grad)$/.exec(s);
  if (m === null) return null;
  const n = Number(m[1]);
  if (!Number.isFinite(n)) return null;
  return m[2] === "deg" ? n : m[2] === "rad" ? (n * 180) / Math.PI : m[2] === "turn" ? n * 360 : n * 0.9;
}

/** A computed `scale` as `[x, y]` (`none`, `1.5`, `1.5 2`, `1.5 2 1`); null otherwise. */
export function scaleParts(v: string): [number, number] | null {
  const s = v.trim();
  if (s === "none" || s === "") return [1, 1];
  const n = s.split(/\s+/).map(Number);
  if (n.length < 1 || n.length > 3 || n.some((x) => !Number.isFinite(x))) return null;
  return [n[0]!, n[1] ?? n[0]!];
}

/** The bounding box of a `w` × `h` box turned `deg`. */
export function turnedBounds(w: number, h: number, deg: number): { w: number; h: number } {
  const r = (deg * Math.PI) / 180;
  const c = Math.abs(Math.cos(r));
  const s = Math.abs(Math.sin(r));
  return { w: w * c + h * s, h: w * s + h * c };
}

/**
 * One outline around several boxes: turned as they are when they share a
 * turn (a paragraph range inside a rotated shape), else their plain
 * bounding box.
 */
export function unionBoxes(parts: readonly MarkBox[]): MarkBox | null {
  const first = parts[0];
  if (first === undefined) return null;
  if (parts.length === 1) return first;
  const same = parts.every((p) => Math.abs(p.deg - first.deg) < 0.01);
  const deg = same ? first.deg : 0;
  const r = (deg * Math.PI) / 180;
  const cos = Math.cos(r);
  const sin = Math.sin(r);
  let x0 = Infinity;
  let y0 = Infinity;
  let x1 = -Infinity;
  let y1 = -Infinity;
  for (const p of parts) {
    // Into the shared frame (turned back by `deg`); a part with its own
    // turn goes in by its bounding box.
    const size = same ? p : turnedBounds(p.w, p.h, p.deg);
    const ux = p.cx * cos + p.cy * sin;
    const uy = -p.cx * sin + p.cy * cos;
    x0 = Math.min(x0, ux - size.w / 2);
    x1 = Math.max(x1, ux + size.w / 2);
    y0 = Math.min(y0, uy - size.h / 2);
    y1 = Math.max(y1, uy + size.h / 2);
  }
  const ux = (x0 + x1) / 2;
  const uy = (y0 + y1) / 2;
  return { cx: ux * cos - uy * sin, cy: ux * sin + uy * cos, w: x1 - x0, h: y1 - y0, deg };
}

// --- the DOM side ------------------------------------------------------------------

/** The element a group draws its members into (itself, or the inner plane
 *  of a group the renderer projects in 3D). */
function memberHost(group: HTMLElement): HTMLElement {
  return group.querySelector<HTMLElement>(":scope > div > [data-pptx-shape3d-group-content]") ?? group;
}

/**
 * The drawn elements of `target` on the tagged stage slide; empty when its
 * shape isn't drawn. `shape` says where a group's member sits.
 */
export function targetElements(tagged: TaggedSlide | undefined, shape: RailShape | undefined, target: Target): HTMLElement[] {
  const top = tagged?.shapes.get(shape?.top ?? target.spid);
  if (top === undefined) return [];
  if (shape !== undefined && shape.path.length > 0) {
    let el = top.el;
    for (const step of shape.path) {
      const kids = Array.from(memberHost(el).children).filter((c): c is HTMLElement => c instanceof HTMLElement);
      // One element a member, in order; anything else (a member that failed
      // to draw, a diagram the renderer reorders) keeps the group so far.
      const next = kids.length === step.of ? kids[step.at] : undefined;
      if (next === undefined) break;
      el = next;
    }
    return [el];
  }
  if (target.para !== null && !target.bg && top.paras !== null) {
    const [a, b] = target.para;
    const some = top.paras.slice(Math.max(0, a), Math.min(b + 1, a + PARAS_MAX));
    if (some.length > 0) return some;
  }
  return [top.el];
}

function measure(el: HTMLElement, within: HTMLElement, origin: DOMRect): MarkBox | null {
  const r = el.getBoundingClientRect();
  if (!(r.width > 0 || r.height > 0)) return null;
  const plain: MarkBox = { cx: r.left + r.width / 2 - origin.left, cy: r.top + r.height / 2 - origin.top, w: r.width, h: r.height, deg: 0 };
  let deg = 0;
  let sx = 1;
  let sy = 1;
  for (let a: HTMLElement | null = el; a !== null && a !== within; a = a.parentElement) {
    const cs = getComputedStyle(a);
    const turn = rotateDeg(cs.rotate);
    const grow = scaleParts(cs.scale);
    if (turn === null || grow === null) return plain;
    deg += turn;
    sx *= grow[0];
    sy *= grow[1];
    if (cs.transform !== "none") {
      const m = matrixParts(cs.transform);
      if (m === null) return plain;
      deg += (Math.atan2(m.b, m.a) * 180) / Math.PI;
      sx *= Math.hypot(m.a, m.b);
      sy *= Math.hypot(m.c, m.d);
    }
  }
  const w = el.offsetWidth * Math.abs(sx);
  const h = el.offsetHeight * Math.abs(sy);
  // The turned box must bound to what the browser measured; a skew, a 3D
  // turn or a zoomed ancestor doesn't, and gets the plain box.
  const b = turnedBounds(w, h, deg);
  const off = Math.max(1.5, 0.02 * Math.max(r.width, r.height));
  if (!(w > 0 && h > 0) || Math.abs(b.w - r.width) > off || Math.abs(b.h - r.height) > off) return plain;
  const mod = ((deg % 360) + 360) % 360;
  return { ...plain, w, h, deg: mod > 180 ? mod - 360 : mod };
}

/**
 * The outline of `els` in `within`'s px (the stage's slide box, whose
 * top-left is the origin); null when nothing of them is laid out.
 */
export function markBox(els: readonly HTMLElement[], within: HTMLElement): MarkBox | null {
  if (els.length === 0) return null;
  const origin = within.getBoundingClientRect();
  const parts: MarkBox[] = [];
  for (const el of els) {
    if (!within.contains(el)) continue;
    const m = measure(el, within, origin);
    if (m !== null) parts.push(m);
  }
  return unionBoxes(parts);
}
