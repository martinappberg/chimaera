/**
 * Morph played between two drawn, tagged stage slides: paired shapes move,
 * resize, turn and recolour from where the outgoing slide has them to where
 * the incoming one does; the rest fade out and in.
 *
 * What PowerPoint's own film shows (`v5-m2`…`v5-m7`, `v5-t4`), and how it
 * is drawn here:
 *
 * - One eased clock p for the whole Morph (`MORPH_EASE`), the same shape
 *   at 0.5, 2 and 4 s. Every channel is linear in p, so each animation is
 *   two keyframes (plus the fades' corners) under that easing, offsets in p.
 * - A pair draws with the incoming shape's own element, moved from the
 *   outgoing shape's box on screen (its state's move, grow and turn
 *   included) to its own. A shape the renderer draws as stretchable parts
 *   (its SVGs, a picture filling it, its text body) is laid out at every
 *   size: its left, top, width and height play, its SVG stretches to the box
 *   (outlines kept their width) and its text is laid out in the box, never
 *   stretched (`Wide`, `Grow`). Anything else (a group, a table) plays as a
 *   whole on `translate` and `scale`. A turn takes the short way. Fill,
 *   outline and text colours blend; a text size scales the text body.
 * - A pair whose drawings differ (a `!!` pair of other shapes or words) is
 *   both drawings cross-fading along that one path: the outline morph
 *   PowerPoint draws is not attempted.
 * - A shape with no partner on the incoming slide fades out over p 0 to
 *   1/3; one with no partner on the outgoing slide fades in over p 2/3 to 1;
 *   the background cross-fades over the whole Morph.
 * - The incoming slide's draw order holds; a leaving shape stays above the
 *   shapes it was drawn above (merged by the pairs).
 *
 * The outgoing slide is never written: what it shows during the Morph is
 * drawn by copies inside the incoming slide (its leaving shapes, the other
 * drawing of a cross-fade, its background), removed at the landing.
 */

import { drawnShapes, paintedKeyframes, paintedProps, type Playing } from "./pptxPlay";
import type { MorphPairs } from "./pptxMorphPairs";
import { textBodyOf, type TaggedSlide } from "./pptxTag";

/** A stage slide and its tagged shapes. */
export interface MorphSide {
  el: HTMLElement;
  tagged: TaggedSlide;
}

export interface MorphOptions {
  /** The slide in px. */
  w: number;
  h: number;
  /** The transition's duration, ms. */
  dur: number;
  maxMs?: number;
}

/**
 * The Morph's clock as a cubic Bézier: PowerPoint's film of `v5-m2`'s 2 s
 * Morph (a paired shape's centre, 20 samples) within 0.0022 of p; `v5-m7`'s
 * 0.5 s within 0.004 and its 4 s within 0.004 (one dropped film frame
 * aside). A short ease in, a long ease out.
 */
export const MORPH_EASE = [0.218, 0.056, 0.369, 1.028] as const;
export const MORPH_EASING = `cubic-bezier(${MORPH_EASE.join(", ")})`;
/** A shape with no partner on the incoming slide is gone by this p… */
export const LEAVE_BY = 1 / 3;
/** …and one with no partner on the outgoing slide starts at this p. */
export const ARRIVE_FROM = 2 / 3;
/** Longest a Morph plays. */
export const MORPH_MAX_MS = 20_000;
/** Past these the Morph is not played (the stage fades the slide). */
export const MORPH_PLAY_CAPS = {
  /** Shapes taking part: pairs, leaving and arriving shapes together. */
  shapes: 256,
  /** Animations started. */
  animations: 1024,
  /** Copies of outgoing drawings put on the incoming slide. */
  copies: 128,
  /** Nodes in one copied drawing. */
  copyNodes: 4096,
  /** Filtered nodes repainted every frame inside shapes that scale as a whole. */
  repaint: 64,
} as const;

/**
 * How long, at least, every animation stands on its exact landed values
 * before the landing, ms. WebKit draws a shape's text through another path
 * when it stands a hair off a right angle (a resting shape turned
 * 0.00001deg more moves its label a device px: 378 px of `v5-m3`'s `Turn`
 * label differ, measured in a WKWebView), and the clock's last frames stand
 * that hair off (it overshoots 1 by less than 0.001 before it ends): so the
 * last frames would differ from the landed picture. The values reach the
 * end at p = `holdAt(dur)` instead of 1 (at most 0.01 % sooner, or one
 * frame's worth of a short Morph) and hold.
 */
export const HOLD_MS = 20;

/** The p at which every animation stands on its landed values (`HOLD_MS`). */
export function holdAt(dur: number): number {
  const h = Math.min(0.9999, morphClock(1 - HOLD_MS / dur));
  return Number.isFinite(h) ? Math.max(0.9, h) : 0.9999;
}

/**
 * Keyframes reaching their last values at `h` and holding them to the end.
 * `end` overrides values for the hold alone (a cross-fade's blend mode and
 * isolation, which change how WebKit draws a shape's edge row even at
 * their final values: they go back to the element's own there).
 */
export function holdFrames(frames: readonly Keyframe[], h: number, end?: Keyframe): Keyframe[] {
  const n = frames.length;
  if (n === 0) return [];
  const at = frames.map((f, i) => (typeof f.offset === "number" ? f.offset : n === 1 ? 1 : i / (n - 1)));
  const out: Keyframe[] = frames.map((f, i) => ({ ...f, offset: at[i]! * h }));
  const last = { ...frames[n - 1]! };
  delete last.offset;
  if (end !== undefined) out.push({ ...last, ...end, offset: h });
  out.push({ ...last, ...end, offset: 1 });
  return out;
}

/**
 * Opacity and `translate` play through registered custom properties that
 * the element's own `opacity` and `translate` read, as V4's grows and turns
 * do through `--pptx-sx`/`--pptx-turn`. Played on the properties themselves
 * the engine runs them on the compositor, and WebKit draws a turned element
 * in a layer of its own differently from the slide at rest: the corpus
 * deck's `!!Hero` (45 degrees) at its final values with a paused
 * `translate` or `opacity` animation on it differs from the landed picture
 * in 1,399 px (max 95, its label and outline); with the same animation on
 * a custom property, 0 (WKWebView window captures). The offsets are
 * numbers of px, the unit put on where `translate` reads them: WebKit
 * zooms a registered `<length>` once when it computes it and again where
 * it is used, so under the show's `zoom` fit the shape went twice as far.
 */
const MORPH_PROPS = [
  ["--pptx-mo", "<number>", "1"],
  ["--pptx-mx", "<number>", "0"],
  ["--pptx-my", "<number>", "0"],
] as const;
let morphReady: boolean | null = null;

function morphProps(): boolean {
  if (morphReady !== null) return morphReady;
  if (typeof CSS === "undefined" || typeof CSS.registerProperty !== "function") return (morphReady = false);
  let ok = true;
  for (const [name, syntax, initialValue] of MORPH_PROPS) {
    try {
      CSS.registerProperty({ name, syntax, inherits: false, initialValue });
    } catch (e) {
      // Registered already (a second copy of this module): the same definition.
      if (!(e instanceof DOMException && e.name === "InvalidModificationError")) ok = false;
    }
  }
  return (morphReady = ok);
}

/** What an element's `translate` reads while `playMorph` plays it. */
export const MORPH_TRANSLATE = "calc(var(--pptx-mx) * 1px) calc(var(--pptx-my) * 1px)";

/** Keyframes with `opacity` and `translate` (px) moved onto the custom
 *  properties `playMorph` plays them through (`none` is 0 0). */
export function morphKeyframes(frames: readonly Keyframe[]): Keyframe[] {
  return frames.map(({ opacity, translate, ...f }) => {
    const out: Keyframe = { ...f };
    if (opacity !== undefined && opacity !== null) out["--pptx-mo"] = String(opacity);
    if (translate !== undefined && translate !== null) {
      const [x = "0px", y = "0px"] = String(translate) === "none" ? [] : String(translate).trim().split(/\s+/);
      const n = (v: string) => {
        const k = Number.parseFloat(v);
        return String(Number.isFinite(k) ? k : 0);
      };
      out["--pptx-mx"] = n(x);
      out["--pptx-my"] = n(y);
    }
    return out;
  });
}

/** p at `tau` (0–1 of the duration): the clock `MORPH_EASING` plays. */
export function morphClock(tau: number): number {
  if (!(tau > 0)) return 0;
  if (tau >= 1) return 1;
  const [x1, y1, x2, y2] = MORPH_EASE;
  const bx = (s: number) => 3 * (1 - s) * (1 - s) * s * x1 + 3 * (1 - s) * s * s * x2 + s * s * s;
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 40; i++) {
    const mid = (lo + hi) / 2;
    if (bx(mid) < tau) lo = mid;
    else hi = mid;
  }
  const s = (lo + hi) / 2;
  return 3 * (1 - s) * (1 - s) * s * y1 + 3 * (1 - s) * s * s * y2 + s * s * s;
}

/** The turn from `from` to `to` degrees the short way, in (-180, 180]. */
export function shortTurn(from: number, to: number): number {
  const d = to - from;
  if (!Number.isFinite(d)) return 0;
  const r = ((((d + 180) % 360) + 360) % 360) - 180;
  return r === -180 ? 180 : r;
}

// --- the plan (pure) ------------------------------------------------------------------

/** A tagged shape as the plan sees it, in its slide's draw order. */
export interface MorphView {
  id: string;
  /** On screen in its slide's state (not hidden by a build). */
  shown: boolean;
  /** What it draws (`drawingSig`): a pair by `!!` name whose drawings differ cross-fades. */
  sig: string;
}

export interface MorphPlan {
  /** Pairs drawn moving: `cross` when both drawings cross-fade. */
  moves: { from: string; to: string; cross: boolean }[];
  /** Outgoing shapes fading out, in their draw order, each with the incoming
   *  shape it is drawn just above (null: below every incoming shape). */
  leave: { id: string; above: string | null }[];
  /** Incoming shapes fading in. */
  arrive: string[];
}

/**
 * Which shape does what. A pair with an end not drawn (no tagged element)
 * or not on screen is no pair: the end on screen fades. A shape the pairs
 * don't name fades too. Null when there is no pair to move or past
 * `MORPH_PLAY_CAPS.shapes`.
 */
export function planMorph(from: readonly MorphView[], to: readonly MorphView[], pairs: MorphPairs): MorphPlan | null {
  const F = new Map(from.map((v) => [v.id, v]));
  const T = new Map(to.map((v) => [v.id, v]));
  const partner = new Map<string, { to: string; cross: boolean }>();
  const taken = new Set<string>();
  for (const p of pairs.pairs) {
    const a = F.get(p.from);
    const b = T.get(p.to);
    if (a === undefined || b === undefined || !a.shown || !b.shown || partner.has(p.from) || taken.has(p.to)) continue;
    partner.set(p.from, { to: p.to, cross: p.by === "name" && a.sig !== b.sig });
    taken.add(p.to);
  }
  if (partner.size === 0) return null;
  const plan: MorphPlan = { moves: [], leave: [], arrive: [] };
  let above: string | null = null;
  for (const v of from) {
    const p = partner.get(v.id);
    if (p !== undefined) {
      plan.moves.push({ from: v.id, to: p.to, cross: p.cross });
      above = p.to;
    } else if (v.shown) plan.leave.push({ id: v.id, above });
  }
  // The incoming slide's order for the pairs (it draws them).
  const order = new Map(to.map((v, i) => [v.id, i]));
  plan.moves.sort((a, b) => order.get(a.to)! - order.get(b.to)!);
  for (const v of to) if (v.shown && !taken.has(v.id)) plan.arrive.push(v.id);
  if (plan.moves.length + plan.leave.length + plan.arrive.length > MORPH_PLAY_CAPS.shapes) return null;
  return plan;
}

/** A shape's box on screen in slide px: centre, size, and the angle it stands at. */
export interface MorphBox {
  cx: number;
  cy: number;
  w: number;
  h: number;
  turn: number;
}

/** The inline values a drawn shape stands on (the renderer's, and its state's). */
export interface ShapeStyle {
  left: string;
  top: string;
  width: string;
  height: string;
  translate: string;
  scale: string;
  rotate: string;
  transform: string;
}

/** Bounds every value a file can push to the screen. */
const LIMIT = { px: 1e5, scale: 1000, deg: 1e6 };
const fin = (n: number, lo: number, hi: number, fallback: number) => (Number.isFinite(n) ? Math.min(hi, Math.max(lo, n)) : fallback);
const r3 = (n: number) => Math.round(n * 1000) / 1000;

function px(v: string): number {
  const t = v.trim();
  return t.endsWith("px") ? Number.parseFloat(t) : Number.NaN;
}

/** `translate`: x and y px (none: 0 0); null when it isn't px. */
export function translateOf(v: string): [number, number] | null {
  const t = v.trim();
  if (t === "" || t === "none") return [0, 0];
  const m = /^(-?[0-9.eE+-]+)px(?:\s+(-?[0-9.eE+-]+)px)?$/.exec(t);
  if (m === null) return null;
  const x = Number(m[1]);
  const y = m[2] === undefined ? 0 : Number(m[2]);
  return Number.isFinite(x) && Number.isFinite(y) ? [x, y] : null;
}

/** `scale`: x and y (none: 1 1). */
export function scaleOf(v: string): [number, number] {
  const t = v.trim();
  if (t === "" || t === "none") return [1, 1];
  const [a, b = a] = t.split(/\s+/).map(Number);
  return [fin(a ?? 1, 0, LIMIT.scale, 1), fin(b ?? 1, 0, LIMIT.scale, 1)];
}

/** `rotate` in degrees (none: 0). */
export function turnOf(v: string): number {
  const t = v.trim();
  if (t === "" || t === "none") return 0;
  const m = /^(-?[0-9.eE+-]+)(deg|turn|rad)?$/.exec(t);
  if (m === null) return 0;
  const n = Number(m[1]);
  const deg = m[2] === "turn" ? n * 360 : m[2] === "rad" ? (n * 180) / Math.PI : n;
  return fin(deg, -LIMIT.deg, LIMIT.deg, 0);
}

/** The angle the renderer's own `transform` turns a shape (its rotations; flips turn nothing). */
export function transformTurn(v: string): number {
  let deg = 0;
  for (const m of v.matchAll(/rotate\(\s*(-?[0-9.eE+-]+)deg\s*\)/g)) deg += Number(m[1]);
  return fin(deg, -LIMIT.deg, LIMIT.deg, 0);
}

/**
 * Where a shape stands: its layout box moved by its `translate`, grown by
 * its `scale` about its centre, turned by its `transform` and `rotate`.
 * Null when its layout box isn't in px.
 */
export function shapeBox(s: ShapeStyle): MorphBox | null {
  const [L, T, W, H] = [px(s.left), px(s.top), px(s.width), px(s.height)];
  if (![L, T, W, H].every(Number.isFinite) || W < 0 || H < 0) return null;
  const t = translateOf(s.translate) ?? [0, 0];
  const [sx, sy] = scaleOf(s.scale);
  return {
    cx: fin(L + W / 2 + t[0], -LIMIT.px, LIMIT.px, 0),
    cy: fin(T + H / 2 + t[1], -LIMIT.px, LIMIT.px, 0),
    w: fin(W * sx, 0, LIMIT.px, 0),
    h: fin(H * sy, 0, LIMIT.px, 0),
    turn: transformTurn(s.transform) + turnOf(s.rotate),
  };
}

/** How an element plays its way along a pair's path. */
export type MorphMode = "box" | "whole";

/**
 * The two keyframes (p = 0 and p = 1) that put an element standing on
 * `own` at `a` and then at `b`, its displayed angle going `a.turn` to
 * `a.turn + turn` (the short way, `shortTurn`). `box`: its layout box plays
 * (left, top, width, height: drawn at every size); `whole`: `translate` and
 * `scale` play on its layout box. Its own `rotate` plays when it turns.
 */
export function pathFrames(mode: MorphMode, own: ShapeStyle, a: MorphBox, b: MorphBox, turn: number, anchor: "start" | "end"): [Keyframe, Keyframe] | null {
  const [L, T, W, H] = [px(own.left), px(own.top), px(own.width), px(own.height)];
  if (![L, T, W, H].every(Number.isFinite)) return null;
  const t = translateOf(own.translate);
  if (t === null) return null;
  // Whole circles off the element's own `rotate` at the end it stands on
  // (`anchor`) would spin it there: they go.
  const base = transformTurn(own.transform);
  let [r0, r1] = [a.turn - base, a.turn + turn - base];
  const circles = Math.round((turnOf(own.rotate) - (anchor === "end" ? r1 : r0)) / 360);
  [r0, r1] = [r0 + 360 * circles, r1 + 360 * circles];
  const at = (q: MorphBox, angle: number): Keyframe => {
    const f: Keyframe = {};
    if (mode === "box") {
      f.left = `${r3(fin(q.cx - q.w / 2 - t[0], -LIMIT.px, LIMIT.px, L))}px`;
      f.top = `${r3(fin(q.cy - q.h / 2 - t[1], -LIMIT.px, LIMIT.px, T))}px`;
      f.width = `${r3(fin(q.w, 0, LIMIT.px, W))}px`;
      f.height = `${r3(fin(q.h, 0, LIMIT.px, H))}px`;
    } else {
      f.translate = `${r3(fin(q.cx - (L + W / 2), -LIMIT.px, LIMIT.px, t[0]))}px ${r3(fin(q.cy - (T + H / 2), -LIMIT.px, LIMIT.px, t[1]))}px`;
      // A shape with no width or height can't be grown to one: it stays.
      const kx = W > 0 ? q.w / W : 1;
      const ky = H > 0 ? q.h / H : 1;
      f.scale = `${r3(fin(kx, 0.001, LIMIT.scale, 1))} ${r3(fin(ky, 0.001, LIMIT.scale, 1))}`;
    }
    if (turn !== 0) f.rotate = `${r3(fin(angle, -LIMIT.deg, LIMIT.deg, 0))}deg`;
    return f;
  };
  return [at(a, r0), at(b, r1)];
}

/** Opacity keyframes in p: a leaving shape, an arriving one, a cross-fade's two drawings. */
export function fadeFrames(kind: "leave" | "arrive" | "out" | "in", opacity: number): Keyframe[] {
  const o = fin(opacity, 0, 1, 1);
  switch (kind) {
    case "leave":
      return [
        { offset: 0, opacity: o },
        { offset: LEAVE_BY, opacity: 0 },
        { offset: 1, opacity: 0 },
      ];
    case "arrive":
      return [
        { offset: 0, opacity: 0 },
        { offset: ARRIVE_FROM, opacity: 0 },
        { offset: 1, opacity: o },
      ];
    case "out":
      return [
        { offset: 0, opacity: o },
        { offset: 1, opacity: 0 },
      ];
    case "in":
      return [
        { offset: 0, opacity: 0 },
        { offset: 1, opacity: o },
      ];
  }
}

// --- the DOM side ---------------------------------------------------------------------

type Styled = HTMLElement | SVGElement;

/**
 * Every inline value and attribute the Morph sets on elements it doesn't
 * own, kept the first time and put back exactly (with its priority, and
 * the `style` attribute dropped again where there was none), so the stage's
 * own record (`pptxPlay.ts`'s `kept`) still finds what it left.
 */
class Kept {
  #props: { el: Styled; prop: string; value: string; priority: string }[] = [];
  #attrs: { el: Element; name: string; value: string | null }[] = [];
  #styled = new Map<Styled, boolean>();
  #seen = new Set<string>();
  #ids = new WeakMap<Element, number>();
  #n = 0;
  #key(el: Element, k: string): string {
    let id = this.#ids.get(el);
    if (id === undefined) this.#ids.set(el, (id = this.#n++));
    return `${id}|${k}`;
  }
  style(el: Styled, prop: string, value: string): void {
    if (!this.#styled.has(el)) this.#styled.set(el, el.hasAttribute("style"));
    const key = this.#key(el, `s:${prop}`);
    if (!this.#seen.has(key)) {
      this.#seen.add(key);
      this.#props.push({ el, prop, value: el.style.getPropertyValue(prop), priority: el.style.getPropertyPriority(prop) });
    }
    el.style.setProperty(prop, value);
  }
  attr(el: Element, name: string, value: string): void {
    const key = this.#key(el, `a:${name}`);
    if (!this.#seen.has(key)) {
      this.#seen.add(key);
      this.#attrs.push({ el, name, value: el.getAttribute(name) });
    }
    el.setAttribute(name, value);
  }
  restore(): void {
    for (const p of this.#props.splice(0).reverse()) {
      if (p.value === "") p.el.style.removeProperty(p.prop);
      else p.el.style.setProperty(p.prop, p.value, p.priority);
    }
    for (const a of this.#attrs.splice(0).reverse()) {
      if (a.value === null) a.el.removeAttribute(a.name);
      else a.el.setAttribute(a.name, a.value);
    }
    for (const [el, had] of this.#styled) if (!had && el.style.cssText === "") el.removeAttribute("style");
    this.#styled.clear();
    this.#seen.clear();
  }
}

function styleOf(el: HTMLElement): ShapeStyle {
  const s = el.style;
  return { left: s.left, top: s.top, width: s.width, height: s.height, translate: s.translate, scale: s.scale, rotate: s.rotate, transform: s.transform };
}

/** On screen in its slide's state: a build hides with `opacity: 0` and `inert`. */
function shownEl(el: HTMLElement): boolean {
  return !el.hasAttribute("inert") && el.style.opacity.trim() !== "0";
}

/** What a shape draws, to tell a `!!` pair of one drawing from one of two:
 *  its elements, its paths' commands (not their numbers: a size is no
 *  change of drawing) and its words. */
export function drawingSig(el: Element): string {
  const parts: string[] = [];
  let n = 0;
  for (const e of Array.from(el.querySelectorAll("*"))) {
    if (++n > 512) break;
    const tag = e.tagName.toLowerCase();
    parts.push(tag === "path" ? `path:${(e.getAttribute("d") ?? "").replace(/[^A-Za-z]/g, "")}` : tag);
  }
  return `${parts.join(",")}|${(el.textContent ?? "").slice(0, 4096)}`;
}

/**
 * The element can be drawn at any size by its layout box: each child is
 * an SVG whose view box is its size (stretched to the box), a picture that
 * fills it, or its text body. A shape holding a grow (`scale`) plays whole.
 */
function boxable(el: HTMLElement): boolean {
  const sc = el.style.scale.trim();
  if (sc !== "" && sc !== "none" && sc !== "1" && sc !== "1 1") return false;
  const body = textBodyOf(el);
  for (const c of Array.from(el.children)) {
    if (c === body) continue;
    const tag = c.tagName.toLowerCase();
    if (tag === "svg") {
      const vb = (c.getAttribute("viewBox") ?? "").trim().split(/[\s,]+/).map(Number);
      const [w, h] = [Number(c.getAttribute("width")), Number(c.getAttribute("height"))];
      if (vb.length !== 4 || vb[0] !== 0 || vb[1] !== 0 || !(Math.abs(vb[2]! - w) < 0.01 && Math.abs(vb[3]! - h) < 0.01)) return false;
      continue;
    }
    if (tag === "img" && (c as HTMLElement).style.width === "100%" && (c as HTMLElement).style.height === "100%") continue;
    return false;
  }
  return true;
}

/** Leaf text spans (the runs the renderer draws). */
function runs(el: Element): HTMLElement[] {
  return Array.from(el.querySelectorAll<HTMLElement>("span")).filter((s) => s.querySelector("span") === null);
}

const isColor = (v: string) => /^rgba?\([^()]*\)$/.test(v.trim());

/** Where a text body's text grows about: its anchor and alignment. */
function textAnchor(body: HTMLElement): string {
  const cs = getComputedStyle(body);
  const para = body.firstElementChild instanceof HTMLElement ? getComputedStyle(body.firstElementChild) : null;
  const align = para?.textAlign ?? "left";
  const x = align === "center" ? "50%" : align === "right" || align === "end" ? `calc(100% - ${cs.paddingRight})` : cs.paddingLeft;
  const j = cs.justifyContent;
  const y = j === "center" ? "50%" : j === "flex-end" || j === "end" ? `calc(100% - ${cs.paddingBottom})` : cs.paddingTop;
  return `${x} ${y}`;
}

/** Whether this engine adds layers (`plus-lighter`: Chrome 100, Safari 15.4). */
function additive(): boolean {
  return typeof CSS !== "undefined" && typeof CSS.supports === "function" && CSS.supports("mix-blend-mode", "plus-lighter");
}

/**
 * Play a Morph from `from` to `to` (both attached to the stage's slot, the
 * incoming one visible, the outgoing one `visibility: hidden` inline, each
 * holding its build state). Null when it can't be played as a Morph (past
 * the cap, nothing to pair, an error while planning): the caller fades
 * instead.
 */
export function playMorph(from: MorphSide, to: MorphSide, pairs: MorphPairs, opts: MorphOptions): Playing | null {
  const dur = Math.min(opts.dur, opts.maxMs ?? MORPH_MAX_MS, MORPH_MAX_MS);
  if (!(dur > 0) || typeof to.el.animate !== "function") return null;
  const kept = new Kept();
  const added: Element[] = [];
  const anims: Animation[] = [];
  const grouped: { el: HTMLElement; group: HTMLElement }[] = [];
  let approximate = false;
  const undo = () => {
    for (const a of anims.splice(0)) {
      try {
        a.cancel();
      } catch {
        // An element already let go.
      }
    }
    kept.restore();
    // A shape taken into a cross-fade's group goes back where the group stands.
    for (const { el, group } of grouped.splice(0)) if (group.parentNode !== null) group.before(el);
    for (const e of added.splice(0)) e.remove();
  };
  try {
    const view = (side: MorphSide): MorphView[] =>
      Array.from(side.tagged.shapes, ([id, s]) => ({
        id,
        shown: s.el.parentElement === side.el && shownEl(s.el),
        // Read only for a pair by `!!` name: a slide of thousands of shapes is not walked for it.
        get sig() {
          return drawingSig(s.el);
        },
      }));
    const plan = planMorph(view(from), view(to), pairs);
    if (plan === null) return null;
    const timing: KeyframeAnimationOptions = { duration: dur, fill: "both", easing: MORPH_EASING };
    const painted = paintedProps();
    let copies = 0;
    const h = holdAt(dur);
    const viaProps = morphProps();
    const animate = (el: Styled, frames: Keyframe[], end?: Keyframe): void => {
      if (anims.length >= MORPH_PLAY_CAPS.animations) throw new Error("morph: past the animation cap");
      let list = holdFrames(frames, h, end);
      if (viaProps) {
        if (list.some((f) => f.opacity !== undefined)) kept.style(el, "opacity", "var(--pptx-mo)");
        if (list.some((f) => f.translate !== undefined)) kept.style(el, "translate", MORPH_TRANSLATE);
        list = morphKeyframes(list);
      }
      anims.push(el.animate(list, timing));
    };
    const copy = (el: HTMLElement): HTMLElement => {
      if (++copies > MORPH_PLAY_CAPS.copies || el.getElementsByTagName("*").length > MORPH_PLAY_CAPS.copyNodes) throw new Error("morph: past the copy cap");
      const c = el.cloneNode(true) as HTMLElement;
      // A copy is no shape of the incoming slide: nothing may find it by its tags.
      for (const e of [c, ...Array.from(c.querySelectorAll("[data-sid], [data-para]"))]) {
        e.removeAttribute("data-sid");
        e.removeAttribute("data-para");
      }
      c.setAttribute("inert", "");
      c.setAttribute("aria-hidden", "true");
      return c;
    };
    const opacityOf = (el: Element) => {
      const n = Number.parseFloat(getComputedStyle(el).opacity);
      return Number.isFinite(n) ? n : 1;
    };
    // The first incoming shape drawn on the slide: what leaves from below every incoming shape goes before it.
    const firstTo = Array.from(to.tagged.shapes.values()).find((s) => s.el.parentElement === to.el)?.el ?? null;

    /** A box-mode shape's drawn parts → the stretched copy's, which a colour blend plays on too. */
    const stretched = new Map<SVGElement, SVGElement>();

    /** Play an element along a pair's path (`self`: the element is the
     *  incoming shape's own, whose inline values are kept and put back). */
    const ride = (el: HTMLElement, a: MorphBox, b: MorphBox, turn: number, self: boolean, whole = false): void => {
      const mode: MorphMode = !whole && boxable(el) ? "box" : "whole";
      const own = styleOf(el);
      const frames = pathFrames(mode, own, a, b, turn, self ? "end" : "start");
      if (frames === null) throw new Error("morph: no layout box");
      if (self) {
        // The last frame is the element's own inline values, exactly.
        const last = frames[1];
        if (mode === "box") Object.assign(last, { left: own.left, top: own.top, width: own.width, height: own.height });
        else Object.assign(last, { translate: own.translate === "" ? "0px 0px" : own.translate, scale: own.scale === "" ? "1 1" : own.scale });
        if (last.rotate !== undefined) last.rotate = own.rotate === "" ? "0deg" : own.rotate;
      }
      const set = self ? (e: Styled, p: string, v: string) => kept.style(e, p, v) : (e: Styled, p: string, v: string) => e.style.setProperty(p, v);
      let list: Keyframe[] = frames;
      if (painted) {
        if (mode === "whole") set(el, "scale", "var(--pptx-sx) var(--pptx-sy)");
        if (turn !== 0) set(el, "rotate", "var(--pptx-turn)");
        list = paintedKeyframes(frames);
      }
      animate(el, list);
      if (mode === "box") {
        // The drawing stretches to the box, its outlines at their width:
        // drawn by a copy of each SVG (`preserveAspectRatio="none"`), the
        // element's own SVG hidden under it. In the hold the two swap, so the
        // last frames are the SVG as it rests: an attribute can't be animated
        // back, and `none` alone on a resting line (its view box a float
        // digit off its size) moves 145 px of it in WebKit.
        for (const svg of Array.from(el.children).filter((c): c is SVGSVGElement => c.tagName.toLowerCase() === "svg")) {
          const wide = svg.cloneNode(true) as SVGSVGElement;
          wide.setAttribute("preserveAspectRatio", "none");
          wide.setAttribute("aria-hidden", "true");
          svg.after(wide);
          added.push(wide);
          animate(
            wide,
            [
              { width: "100%", height: "100%", opacity: 1 },
              { width: "100%", height: "100%", opacity: 1 },
            ],
            { opacity: 0 },
          );
          animate(svg, [{ opacity: 0 }, { opacity: 0 }], { opacity: opacityOf(svg) });
          const own = drawnShapes(svg);
          const theirs = drawnShapes(wide);
          if (own.length === theirs.length) own.forEach((s, i) => stretched.set(s, theirs[i]!));
          for (const s of theirs) {
            const cs = getComputedStyle(s);
            if (cs.stroke === "none" || cs.stroke === "") continue;
            animate(s, [{ vectorEffect: "non-scaling-stroke" } as Keyframe, { vectorEffect: "non-scaling-stroke" } as Keyframe]);
          }
        }
      } else {
        // WebKit keeps an SVG filter's first picture while its element scales: repaint it each frame.
        let n = 0;
        for (const f of Array.from(el.querySelectorAll<SVGElement>("[filter]"))) {
          if (++n > MORPH_PLAY_CAPS.repaint) break;
          const o = opacityOf(f);
          animate(f, [{ opacity: o }, { opacity: o * 0.9999 }, { opacity: o }]);
        }
      }
    };

    /**
     * A cross-fade drawn inside the incoming shape's own element: the
     * outgoing drawing, stretched to that element's box, under its own, so
     * both ride the one path as one shape (PowerPoint stretches both with
     * the box: `v5-m5` D, "Alpha beta" drawn 0.75 + 0.25p wide). The
     * incoming drawing is added to the outgoing one (`plus-lighter`, the
     * element isolated): where they overlap the shape stays solid instead of
     * letting the slide show through two half-faded layers. Words that stay
     * the same are drawn once, the incoming shape's, turning with it (the
     * corpus deck's `!!Hero`); words that change cross-fade above both
     * bodies. False where the outgoing shape isn't drawn by stretchable parts.
     */
    const crossInside = (a: HTMLElement, b: HTMLElement): boolean => {
      if (!additive() || !boxable(a)) return false;
      const c = copy(a);
      const aText = textBodyOf(c);
      const bText = textBodyOf(b);
      const words = a.textContent ?? "";
      const same = words.trim() !== "" && words === (b.textContent ?? "");
      aText?.remove();
      for (const prop of ["transform", "translate", "scale", "rotate", "opacity"]) c.style.removeProperty(prop);
      Object.assign(c.style, { left: "0px", top: "0px", width: "100%", height: "100%" });
      for (const svg of Array.from(c.children)) {
        if (svg.tagName.toLowerCase() !== "svg") continue;
        svg.setAttribute("preserveAspectRatio", "none");
        (svg as SVGElement).style.setProperty("width", "100%");
        (svg as SVGElement).style.setProperty("height", "100%");
      }
      const drawn = Array.from(b.children).filter((e): e is Styled => e !== bText && (e instanceof HTMLElement || e instanceof SVGElement));
      b.insertBefore(c, b.firstChild);
      added.push(c);
      animate(c, fadeFrames("out", opacityOf(a)));
      animate(b, [{ isolation: "isolate" }, { isolation: "isolate" }], { isolation: "auto" });
      for (const e of drawn) {
        const o = opacityOf(e);
        animate(
          e,
          [
            { mixBlendMode: "plus-lighter", opacity: 0 },
            { mixBlendMode: "plus-lighter", opacity: o },
          ],
          { mixBlendMode: "normal" },
        );
      }
      if (!same && aText !== null) {
        // The outgoing words keep their own layout (its box's size), stretched with the rest.
        const [aw, ah, bw, bh] = [px(a.style.width), px(a.style.height), px(b.style.width), px(b.style.height)];
        if ([aw, ah, bw, bh].every((v) => Number.isFinite(v) && v > 0)) {
          Object.assign(aText.style, { width: `${r3(aw)}px`, height: `${r3(ah)}px`, transformOrigin: "0px 0px", transform: `scale(${r3(fin(bw / aw, 0.001, LIMIT.scale, 1))}, ${r3(fin(bh / ah, 0.001, LIMIT.scale, 1))})` });
        }
        if (bText !== null) b.insertBefore(aText, bText);
        else b.append(aText);
        added.push(aText);
        animate(aText, fadeFrames("out", 1));
        if (bText !== null) animate(bText, fadeFrames("in", opacityOf(bText)));
      }
      return true;
    };

    // The background: the outgoing slide's, over the incoming one's, fading out.
    const fb = getComputedStyle(from.el);
    const tb = getComputedStyle(to.el);
    const BG = ["background-color", "background-image", "background-size", "background-position", "background-repeat", "background-origin", "background-clip"];
    if (BG.some((p) => fb.getPropertyValue(p) !== tb.getPropertyValue(p))) {
      const bg = document.createElement("div");
      bg.setAttribute("aria-hidden", "true");
      bg.style.setProperty("position", "absolute");
      bg.style.setProperty("inset", "0");
      bg.style.setProperty("pointer-events", "none");
      for (const p of BG) bg.style.setProperty(p, fb.getPropertyValue(p));
      to.el.insertBefore(bg, to.el.firstChild);
      added.push(bg);
      animate(bg, fadeFrames("out", 1));
    }
    // The outgoing slide's own background shapes (master and layout) aren't drawn.
    if (from.el.children.length > from.tagged.shapes.size) approximate = true;

    for (const m of plan.moves) {
      const a = from.tagged.shapes.get(m.from)!.el;
      const b = to.tagged.shapes.get(m.to)!.el;
      const A = shapeBox(styleOf(a));
      const B = shapeBox(styleOf(b));
      if (A === null || B === null) throw new Error("morph: no box");
      const turn = shortTurn(A.turn, B.turn);
      const still = Math.abs(A.cx - B.cx) < 0.01 && Math.abs(A.cy - B.cy) < 0.01 && Math.abs(A.w - B.w) < 0.01 && Math.abs(A.h - B.h) < 0.01 && Math.abs(turn) < 0.01;
      if (m.cross) {
        approximate = true;
        if (crossInside(a, b)) {
          if (!still) ride(b, A, B, turn, true, true);
          continue;
        }
        const c = copy(a);
        // Both drawings in one isolated group, the incoming one added to the
        // outgoing one (`plus-lighter`): where they overlap the shape stays
        // solid, as PowerPoint's morph does, instead of letting the slide
        // show through two half-faded layers. The group is a static box: it
        // is no containing block, so both stay placed by the slide.
        if (additive()) {
          const group = document.createElement("div");
          group.setAttribute("aria-hidden", "true");
          b.before(group);
          added.push(group);
          group.append(c, b);
          grouped.push({ el: b, group });
          animate(group, [{ isolation: "isolate" }, { isolation: "isolate" }], { isolation: "auto" });
          animate(b, [{ mixBlendMode: "plus-lighter" }, { mixBlendMode: "plus-lighter" }], { mixBlendMode: "normal" });
        } else {
          to.el.insertBefore(c, b);
          added.push(c);
        }
        if (!still) {
          // PowerPoint stretches both drawings of a cross-fade with the box,
          // words and all (`v5-m5` D: "Alpha beta" drawn 0.75 + 0.25p wide).
          ride(c, A, B, turn, false, true);
          ride(b, A, B, turn, true, true);
        }
        animate(c, fadeFrames("out", opacityOf(a)));
        animate(b, fadeFrames("in", opacityOf(b)));
        continue;
      }
      // A shape that stands still and keeps its colours isn't touched: its text stays as drawn.
      if (!still) ride(b, A, B, turn, true);
      // Colours blend: fills and outlines part by part, text run by run.
      const fa = drawnShapes(a);
      const fbs = drawnShapes(b);
      if (fa.length === fbs.length) {
        fa.forEach((s, i) => {
          const t = fbs[i]!;
          const [ca, cb] = [getComputedStyle(s), getComputedStyle(t)];
          for (const prop of ["fill", "stroke"] as const) {
            const [x, y] = [ca.getPropertyValue(prop), cb.getPropertyValue(prop)];
            if (x !== y && isColor(x) && isColor(y)) {
              animate(t, [{ [prop]: x }, { [prop]: y }]);
              const w = stretched.get(t);
              if (w !== undefined) animate(w, [{ [prop]: x }, { [prop]: y }]);
            }
          }
        });
      } else approximate = true;
      const ra = runs(a);
      const rb = runs(b);
      if (ra.length === rb.length && rb.length > 0) {
        let ratio: number | null = null;
        ra.forEach((s, i) => {
          const t = rb[i]!;
          const [ca, cb] = [getComputedStyle(s), getComputedStyle(t)];
          if (ca.color !== cb.color && isColor(ca.color) && isColor(cb.color)) animate(t, [{ color: ca.color }, { color: cb.color }]);
          const k = Number.parseFloat(ca.fontSize) / Number.parseFloat(cb.fontSize);
          ratio = ratio === null || Math.abs(ratio - k) < 1e-3 ? k : Number.NaN;
        });
        // A text size that changes scales the body about its text's anchor (drawn at each size).
        const body = textBodyOf(b);
        const k = ratio ?? 1;
        if (body !== null && Number.isFinite(k) && k > 0 && Math.abs(k - 1) > 1e-3) {
          const kk = r3(fin(k, 0.001, LIMIT.scale, 1));
          kept.style(body, "transform-origin", textAnchor(body));
          if (painted) {
            kept.style(body, "scale", "var(--pptx-sx) var(--pptx-sy)");
            animate(body, paintedKeyframes([{ scale: `${kk} ${kk}` }, { scale: "1 1" }]));
          } else animate(body, [{ scale: `${kk} ${kk}` }, { scale: "1 1" }]);
        } else if (ratio !== null && !Number.isFinite(k)) approximate = true;
      } else if (ra.length !== rb.length) approximate = true;
    }

    // Leaving shapes: copies, each just above the incoming shape it was drawn
    // above (above its cross-fade's group when it has one: never inside it).
    const outer = (el: Element): Element => grouped.find((g) => g.el === el)?.group ?? el;
    const lastAt = new Map<string | null, Element>();
    for (const l of plan.leave) {
      const a = from.tagged.shapes.get(l.id)!.el;
      const c = copy(a);
      const prev = lastAt.get(l.above);
      const anchor = prev ?? (l.above === null ? null : outer(to.tagged.shapes.get(l.above)!.el));
      if (anchor === null) to.el.insertBefore(c, firstTo === null ? null : outer(firstTo));
      else anchor.after(c);
      lastAt.set(l.above, c);
      added.push(c);
      animate(c, fadeFrames("leave", opacityOf(a)));
    }
    for (const id of plan.arrive) {
      const b = to.tagged.shapes.get(id)!.el;
      animate(b, fadeFrames("arrive", opacityOf(b)));
    }
  } catch {
    // Never a half-played slide: whatever was started comes off, and the stage fades instead.
    undo();
    return null;
  }

  let resolve!: () => void;
  const finished = new Promise<void>((r) => (resolve = r));
  let done = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const land = () => {
    if (done) return;
    done = true;
    if (timer !== undefined) clearTimeout(timer);
    // One task: animations off, inline values back, copies gone.
    try {
      undo();
    } finally {
      resolve();
    }
  };
  timer = setTimeout(land, dur);
  return { finished, finish: land, approximate };
}
