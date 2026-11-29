/**
 * A slide's animation as the timeline rail lists it (`PptxTimeline.svelte`),
 * and what a thumbnail's marks say of it. Pure: it only reads what
 * `pptxTiming.ts` parsed; nothing here writes a deck or changes a timeline.
 *
 * The rail shows what PowerPoint's Animation Pane would, in order: the
 * slide's transition, what runs when the slide opens (step 0), then each
 * click with its effects and how each starts, and last the sequences a
 * click on a shape starts (R20), which are not part of the click order.
 *
 * One vocabulary: an effect is named by the contract's name (`fly-in`,
 * README "The effect vocabulary") with its side as `from left` / `to left`;
 * a transition by `transitionName`; what plays other than PowerPoint would
 * by the note the player itself gives (`effectMotion`, `transitionNote`).
 *
 * Every string a deck supplies (a shape's name, a paragraph's words) is
 * hostile: cut to `TIMELINE_CAPS` here and only ever rendered as text. A
 * slide can hold 2,000 effects (R21); the rail lists `TIMELINE_CAPS.rows`
 * and says how many more there are.
 */

import { effectMotion, type Geom } from "./pptxMotion";
import { transitionNote } from "./pptxStage.svelte";
import type { Approximate, Effect, SlideTimeline, Target, Transition, Trigger } from "./pptxTiming";
import { transitionName } from "./pptxTransition";

export const TIMELINE_CAPS = {
  /** Effect rows listed for one slide at first, and with each "more" (the
   *  player's own budget is 300 effects a click; a slide holds 2,000 at most, R21). */
  rows: 300,
  /** Characters of a shape's name. */
  name: 60,
  /** Characters of a paragraph's words. */
  text: 48,
  /** Shapes indexed on one slide, group members included. */
  shapes: 4000,
  /** Group nesting followed for names. */
  depth: 8,
} as const;

/** Cut to `max` characters with `…`, whitespace runs made one space. */
export function clip(s: string, max: number): string {
  // Cut first: a megabyte of name is never scanned whole.
  const head = s.slice(0, max * 4);
  const flat = head.replace(/\s+/g, " ").trim();
  const chars = Array.from(flat);
  if (chars.length > max) return `${chars.slice(0, max - 1).join("")}…`;
  // What the first cut dropped still shows as cut, unless it was only white space.
  return head.length < s.length && s.slice(head.length, head.length + 4096).trim() !== "" ? `${chars.slice(0, max - 1).join("")}…` : flat;
}

/** Milliseconds as the timeline prints them: `0.5s`, `2s`, `1.25s` (at
 *  most three decimals, as the PowerPoint extension's timeline text). */
export function seconds(ms: number): string {
  if (!Number.isFinite(ms)) return "";
  const v = Math.round(Math.max(0, ms)) / 1000;
  return `${String(Number(v.toFixed(3)))}s`;
}

// --- shapes ------------------------------------------------------------------------

/** A shape an effect can name: a slide's own top-level shape, or a member
 *  of one of its groups. */
export interface RailShape {
  /** Its name, cut; "" when the deck gives none. */
  name: string;
  /** The top-level shape it is drawn in (its own id when it is one). */
  top: string;
  /** Where it sits inside that shape's groups, a level each: its place
   *  among the group's members and how many there are (empty for a
   *  top-level shape). The renderer draws one element a member, in order. */
  path: { at: number; of: number }[];
  /** Paragraph `n`'s words, cut; "" when it has none or isn't text. */
  para(n: number): string;
}

/** The renderer's raw XML node, as far as a group's members are read. */
interface XmlLike {
  readonly localName: string;
  child(name: string): XmlLike;
  attr(name: string): string | undefined;
  exists(): boolean;
  children?(name?: string): XmlLike[];
}

/** A slide node, as far as names are read (`SlideNode`, structurally). */
export interface NodeLike {
  id: string;
  name: string;
  nodeType: string;
  textBody?: { paragraphs?: readonly { runs?: readonly { text?: string }[] }[] };
  /** A group's members, as the renderer keeps them: raw XML. */
  children?: readonly unknown[];
}

const NV = ["nvSpPr", "nvPicPr", "nvCxnSpPr", "nvGrpSpPr", "nvGraphicFramePr"];
/** What the renderer keeps as a group's members (its `parseGroupNode`). */
const MEMBERS: ReadonlySet<string> = new Set(["sp", "pic", "grpSp", "graphicFrame", "cxnSp"]);
const SPID = /^[0-9]{1,10}$/;
const noPara = (): string => "";

function xmlId(el: XmlLike): { id: string; name: string } | null {
  for (const nv of NV) {
    const c = el.child(nv);
    if (!c.exists()) continue;
    const pr = c.child("cNvPr");
    const id = pr.attr("id");
    return id === undefined ? null : { id, name: pr.attr("name") ?? "" };
  }
  return null;
}

function isXml(v: unknown): v is XmlLike {
  const o = v as Partial<XmlLike> | null;
  return typeof o === "object" && o !== null && typeof o.child === "function" && typeof o.attr === "function" && typeof o.exists === "function";
}

/**
 * The slide's shapes by id: its own top-level shapes (`slide.nodes`) and,
 * under each group, its members to `TIMELINE_CAPS.depth`. PowerPoint
 * animates a group as a whole, but a file written by anything else may
 * name a member, and the rail should still say which shape that is. An id
 * that repeats keeps the shape drawn first; never throws.
 */
export function shapeIndex(nodes: readonly NodeLike[]): Map<string, RailShape> {
  const out = new Map<string, RailShape>();
  let seen = 0;
  const add = (id: string, shape: RailShape): void => {
    if (SPID.test(id) && !out.has(id)) out.set(id, shape);
  };
  const members = (list: readonly unknown[], top: string, path: RailShape["path"]): void => {
    for (const [i, c] of list.entries()) {
      if ((seen += 1) > TIMELINE_CAPS.shapes) return;
      if (!isXml(c)) continue;
      const got = xmlId(c);
      const here = [...path, { at: i, of: list.length }];
      if (got !== null) add(got.id, { name: clip(got.name, TIMELINE_CAPS.name), top, path: here, para: noPara });
      if (c.localName === "grpSp" && here.length < TIMELINE_CAPS.depth && typeof c.children === "function") {
        members(c.children().filter((k) => MEMBERS.has(k.localName)), top, here);
      }
    }
  };
  try {
    for (const n of nodes) {
      if ((seen += 1) > TIMELINE_CAPS.shapes) break;
      const paras = n.textBody?.paragraphs;
      add(n.id, {
        name: clip(n.name, TIMELINE_CAPS.name),
        top: n.id,
        path: [],
        para: paras === undefined ? noPara : (k) => clip((paras[k]?.runs ?? []).map((r) => r.text ?? "").join(""), TIMELINE_CAPS.text),
      });
    }
    // Members after every top-level shape: a slide's own shape keeps its id.
    for (const n of nodes) if (n.nodeType === "group" && Array.isArray(n.children)) members(n.children, n.id, []);
  } catch {
    // A model that can't be read names fewer shapes.
  }
  return out;
}

// --- rows --------------------------------------------------------------------------

export type RowKind = "in" | "out" | "emphasis" | "path" | "other";

export interface TimelineRow {
  /** Unique on the slide. */
  id: string;
  trigger: Trigger;
  /** Its own delay after it is started, ms; null when the file's start
   *  isn't one PowerPoint's own layout of the step gives (then `start` says when). */
  delay: number | null;
  /** From the start of its click, ms. */
  start: number;
  /** ms; null: it never ends (PowerPoint's "until the slide ends"). */
  dur: number | null;
  /** `fly-in`, `spin`, `other entrance`. */
  effect: string;
  /** A fly's or a wipe's side: `from left`, `to top`; "" otherwise. */
  side: string;
  kind: RowKind;
  target: Target | null;
  /** The shape's name; `#7` when the deck names none; "" without a target. */
  name: string;
  /** `¶2`, `¶2–4`, `background`; "" for the whole shape. */
  part: string;
  /** The paragraph's words, cut; "" otherwise. */
  text: string;
  /** The top-level shape the target is drawn in; null when it isn't on the slide. */
  top: string | null;
  /** Why it plays other than PowerPoint would; null when it plays as written. */
  note: string | null;
}

export interface TimelineGroup {
  /** The state its rows show: `states[click]` (0: before the first click);
   *  null for a sequence a shape's click starts. */
  click: number | null;
  /** When its last effect ends, ms from its start (0 when nothing has a length). */
  span: number;
  rows: TimelineRow[];
}

export interface TimelineTransition {
  /** `fade`, `push up`, `morph by object`. */
  name: string;
  morph: boolean;
  /** ms */
  dur: number;
  /** The show moves on by itself after this long, ms. */
  advanceAfter: number | null;
  advanceOnClick: boolean;
  /** Why it plays other than PowerPoint would. */
  note: string | null;
}

export interface TimelineModel {
  transition: TimelineTransition | null;
  /** Before the first click, then each click, in order. */
  groups: TimelineGroup[];
  /** What a click on a shape starts, by that shape. */
  interactive: { trigger: string; top: string | null; target: Target | null; groups: TimelineGroup[] }[];
  /** Clicks on the slide. */
  clicks: number;
  /** Effects past the cap, not listed. */
  more: number;
  approximate: Approximate | null;
}

const CLASS_WORD: ReadonlyMap<string, string> = new Map([
  ["entr", "entrance"],
  ["exit", "exit"],
  ["emph", "emphasis"],
  ["path", "path"],
]);

function kindOf(e: Effect): RowKind {
  if (e.presetClass === "entr") return "in";
  if (e.presetClass === "exit") return "out";
  if (e.presetClass === "emph") return "emphasis";
  if (e.presetClass === "path") return "path";
  return e.sets === "visible" ? "in" : e.sets === "hidden" ? "out" : "other";
}

/** The effect by the contract's name; one outside the vocabulary by its
 *  class (`other entrance`), never by a string the file made up. */
export function effectLabel(e: Effect): string {
  if (e.name !== "other") return e.name;
  const word = e.presetClass === null ? undefined : CLASS_WORD.get(e.presetClass);
  return word === undefined ? "other" : `other ${word}`;
}

/** A fly's or a wipe's side, as the extension's timeline text says it:
 *  `from left` coming in, `to left` going out. */
export function sideLabel(e: Effect): string {
  return e.dir === null || e.name === "other" ? "" : `${e.presetClass === "exit" ? "to" : "from"} ${e.dir}`;
}

function partOf(t: Target): string {
  if (t.bg) return "background";
  if (t.para === null) return "";
  const [a, b] = t.para;
  return a === b ? `¶${a + 1}` : `¶${a + 1}–${b + 1}`;
}

const UNIT: Geom = { ppt_x: 0.5, ppt_y: 0.5, ppt_w: 0.25, ppt_h: 0.25 };

/** The player's own note on an effect, without the effect's name before it. */
function noteOf(e: Effect): string | null {
  let n: string | null;
  try {
    n = effectMotion(e, () => UNIT).note;
  } catch {
    return null;
  }
  if (n === null) return null;
  const lead = `${e.name}: `;
  return n.startsWith(lead) ? n.slice(lead.length) : n;
}

function rowsOf(step: readonly Effect[], id: string, shapes: ReadonlyMap<string, RailShape>, room: number): { rows: TimelineRow[]; span: number } {
  const rows: TimelineRow[] = [];
  // PowerPoint lays a step out in groups: a `with` starts with its group,
  // anything else starts a new one when all before it has ended (the
  // extension's `lay_out`); what a start adds to that is the effect's own delay.
  let groupStart = 0;
  let groupEnd = 0;
  for (const [i, e] of step.entries()) {
    if (i > 0 && e.trigger !== "with") groupStart = groupEnd;
    const own = e.start - groupStart;
    if (e.dur !== null) groupEnd = Math.max(groupEnd, e.start + e.dur);
    if (rows.length >= room) continue;
    const t = e.target;
    const shape = t === null ? undefined : shapes.get(t.spid);
    rows.push({
      id: `${id}.${i}`,
      trigger: e.trigger,
      delay: own >= 0 ? own : null,
      start: e.start,
      dur: e.dur,
      effect: effectLabel(e),
      side: sideLabel(e),
      kind: kindOf(e),
      target: t,
      name: t === null ? "" : shape === undefined || shape.name === "" ? `#${t.spid}` : shape.name,
      part: t === null ? "" : partOf(t),
      text: t === null || t.para === null || shape === undefined ? "" : shape.para(t.para[0]),
      top: shape?.top ?? null,
      note: noteOf(e),
    });
  }
  return { rows, span: groupEnd };
}

function transitionRow(tr: Transition | null): TimelineTransition | null {
  if (tr === null) return null;
  // An empty `p:transition` only matters for what it says of moving on.
  if (tr.kind === "none" && tr.advanceAfter === null && tr.advanceOnClick) return null;
  return {
    name: transitionName(tr),
    morph: tr.kind === "morph",
    dur: tr.dur,
    advanceAfter: tr.advanceAfter,
    advanceOnClick: tr.advanceOnClick,
    note: tr.kind === "none" ? null : transitionNote(tr),
  };
}

/**
 * The rail's rows for a slide's timeline. `shapes` names the targets
 * (`shapeIndex`); without it rows carry ids. At most `rows` effects are
 * listed, main sequence first; `more` counts the rest (the rail asks for
 * the next `TIMELINE_CAPS.rows` when the person does).
 */
export function timelineModel(timeline: SlideTimeline, shapes: ReadonlyMap<string, RailShape> = new Map(), rows: number = TIMELINE_CAPS.rows): TimelineModel {
  let room = Math.max(0, rows);
  let total = 0;
  const groups: TimelineGroup[] = [];
  for (const [k, step] of timeline.steps.entries()) {
    total += step.length;
    if (k > 0 && room <= 0) continue;
    const { rows, span } = rowsOf(step, `m${k}`, shapes, room);
    room -= rows.length;
    // A click past the cap with nothing listed is left out whole.
    if (k === 0 || rows.length > 0) groups.push({ click: k, span, rows });
  }
  const interactive: TimelineModel["interactive"] = [];
  for (const [s, seq] of timeline.interactive.entries()) {
    const shape = seq.trigger === null ? undefined : shapes.get(seq.trigger);
    const own: TimelineGroup[] = [];
    for (const [k, step] of seq.steps.entries()) {
      total += step.length;
      if (room <= 0) continue;
      const { rows, span } = rowsOf(step, `i${s}.${k}`, shapes, room);
      room -= rows.length;
      if (rows.length > 0) own.push({ click: null, span, rows });
    }
    if (own.length === 0) continue;
    interactive.push({
      trigger: seq.trigger === null ? "" : shape === undefined || shape.name === "" ? `#${seq.trigger}` : shape.name,
      top: shape?.top ?? null,
      target: seq.trigger === null ? null : { spid: seq.trigger, bg: false, para: null },
      groups: own,
    });
  }
  const listed = groups.reduce((n, g) => n + g.rows.length, 0) + interactive.reduce((n, q) => n + q.groups.reduce((m, g) => m + g.rows.length, 0), 0);
  return {
    transition: transitionRow(timeline.transition),
    groups,
    interactive,
    clicks: Math.max(0, timeline.steps.length - 1),
    more: total - listed,
    approximate: timeline.approximate,
  };
}

// --- words -------------------------------------------------------------------------

/** How a row starts, in words: `on click`, `with the previous`, `after the
 *  previous`, with its own delay (`, 0.5s later`). */
export function startWords(row: TimelineRow): string {
  const how = row.trigger === "click" ? "on click" : row.trigger === "with" ? "with the previous" : "after the previous";
  if (row.delay === null) return `${how}, at ${seconds(row.start)}`;
  return row.delay > 0 ? `${how}, ${seconds(row.delay)} later` : how;
}

/** How long a row lasts, in words ("" for an effect with no length). */
export function durWords(row: TimelineRow): string {
  if (row.dur === null) return "until the slide ends";
  return row.dur > 0 ? seconds(row.dur) : "";
}

/** A row's target in words: `Body, paragraph 2 ("First point")`. */
export function targetWords(row: TimelineRow): string {
  if (row.target === null) return "no target";
  const t = row.target;
  let part = "";
  if (t.bg) part = ", background";
  else if (t.para !== null) part = t.para[0] === t.para[1] ? `, paragraph ${t.para[0] + 1}` : `, paragraphs ${t.para[0] + 1} to ${t.para[1] + 1}`;
  const said = row.text === "" ? "" : ` (“${row.text}”)`;
  return `${row.name}${part}${said}${row.top === null ? ", not on this slide" : ""}`;
}

/** The whole row as one line, for its tooltip and its accessible name;
 *  `click`: the click it belongs to, said first (null: left out). */
export function rowWords(row: TimelineRow, click: number | null): string {
  const where = click === null ? "" : click === 0 ? "before the first click: " : `click ${click}: `;
  const parts = [`${where}${row.effect}${row.side === "" ? "" : ` ${row.side}`}`, targetWords(row), startWords(row), durWords(row), row.note ?? ""];
  return parts.filter((p) => p !== "").join(", ");
}

/** The transition as one line: `fade, 2s, moves on by itself after 3s`. */
export function transitionWords(tr: TimelineTransition): string {
  const parts = [
    tr.name === "none" ? "" : `${tr.name}${tr.dur > 0 ? `, ${seconds(tr.dur)}` : ""}`,
    tr.advanceAfter === null ? "" : `moves on by itself after ${seconds(tr.advanceAfter)}`,
    tr.advanceOnClick ? "" : "a click doesn't move on",
    tr.note ?? "",
  ];
  return parts.filter((p) => p !== "").join(", ");
}

// --- a thumbnail's marks -----------------------------------------------------------

/** What a slide's thumbnail marks: small enough to keep for every slide. */
export interface SlideMarks {
  /** The transition's name, when it has one that shows (`none` doesn't). */
  transition: string | null;
  morph: boolean;
  /** ms */
  transitionDur: number;
  advanceAfter: number | null;
  /** Clicks on the slide. */
  clicks: number;
  /** Effects in the click order, those run as the slide opens included. */
  effects: number;
  /** Sequences a click on a shape starts. */
  interactive: number;
}

export function slideMarks(timeline: SlideTimeline): SlideMarks {
  const tr = timeline.transition;
  const shows = tr !== null && tr.kind !== "none";
  return {
    transition: shows ? transitionName(tr) : null,
    morph: tr?.kind === "morph",
    transitionDur: shows ? tr.dur : 0,
    advanceAfter: tr?.advanceAfter ?? null,
    clicks: Math.max(0, timeline.steps.length - 1),
    effects: timeline.steps.reduce((n, s) => n + s.length, 0),
    interactive: timeline.interactive.length,
  };
}

/** Whether a slide has anything the rail or a mark would show. */
export function isAnimated(m: SlideMarks): boolean {
  return m.transition !== null || m.advanceAfter !== null || m.effects > 0 || m.interactive > 0;
}

const count = (n: number, one: string, many: string): string => `${n} ${n === 1 ? one : many}`;

/** What a thumbnail's marks say, in two parts: its transition and its
 *  builds (each "" when the slide has none). */
export function marksWords(m: SlideMarks): { transition: string; builds: string } {
  const tr = [
    m.transition === null ? "" : `${m.transition}${m.transitionDur > 0 ? ` ${seconds(m.transitionDur)}` : ""}`,
    m.advanceAfter === null ? "" : `moves on by itself after ${seconds(m.advanceAfter)}`,
  ];
  const builds = [
    m.clicks > 0 ? `${count(m.clicks, "click", "clicks")}${m.effects !== m.clicks ? ` (${count(m.effects, "effect", "effects")})` : ""}` : m.effects > 0 ? `${count(m.effects, "effect", "effects")} as the slide opens` : "",
    m.interactive > 0 ? `${count(m.interactive, "shape", "shapes")} with effects on a click` : "",
  ];
  const join = (parts: string[]) => parts.filter((p) => p !== "").join(", ");
  return { transition: join(tr), builds: join(builds) };
}

/** A thumbnail's tooltip: `fade 2s · 3 clicks (5 effects)`; "" without
 *  marks. `sep` joins the two parts (a comma reads better aloud). */
export function marksTitle(m: SlideMarks, sep = " · "): string {
  const w = marksWords(m);
  return [w.transition, w.builds].filter((p) => p !== "").join(sep);
}

/**
 * Every slide's marks for the deck version on screen, read a few slides at
 * a time (a deck can hold a thousand slides, each with half a megabyte of
 * timing): the view calls `read` from a timer until it says there is no
 * more. Only the marks are kept, a few numbers a slide.
 */
export class DeckMarks {
  #marks = new Map<string, SlideMarks>();
  #animated = 0;

  /** A new deck version. */
  reset(): void {
    this.#marks = new Map();
    this.#animated = 0;
  }

  /** One slide part changed: it is read again. */
  forget(path: string): void {
    const was = this.#marks.get(path);
    if (was === undefined) return;
    if (isAnimated(was)) this.#animated -= 1;
    this.#marks.delete(path);
  }

  /** One slide part redrawn from edited XML: its marks are read at once
   *  (the deck never looks unanimated between an edit and the next read). */
  put(path: string, timeline: SlideTimeline | null): void {
    this.forget(path);
    const m = timeline === null ? NO_MARKS : slideMarks(timeline);
    this.#marks.set(path, m);
    if (isAnimated(m)) this.#animated += 1;
  }

  /** A slide's marks; null until it is read. */
  of(path: string): SlideMarks | null {
    return this.#marks.get(path) ?? null;
  }

  /** Some slide read so far has an animation or a transition. */
  get animated(): boolean {
    return this.#animated > 0;
  }

  /**
   * Read slides not read yet, the nearest to slide `from` first, until
   * `budgetMs` has passed (at least one a call). `timeline` gives slide
   * `i`'s timeline (null: nothing to read). True when slides are left.
   */
  read(slides: readonly { slidePath: string }[], from: number, timeline: (i: number) => SlideTimeline | null, budgetMs: number, now: () => number = () => performance.now()): boolean {
    const until = now() + budgetMs;
    let did = false;
    // A place past the deck's end (a deck re-read with fewer slides) still reads every slide.
    from = Math.min(Math.max(0, from), Math.max(0, slides.length - 1));
    for (let d = 0; d < slides.length; d++) {
      for (const i of d === 0 ? [from] : [from + d, from - d]) {
        const sl = slides[i];
        if (sl === undefined || this.#marks.has(sl.slidePath)) continue;
        if (did && now() >= until) return true;
        let t: SlideTimeline | null = null;
        try {
          t = timeline(i);
        } catch {
          // A slide that can't be read has no marks.
        }
        const m = t === null ? NO_MARKS : slideMarks(t);
        this.#marks.set(sl.slidePath, m);
        if (isAnimated(m)) this.#animated += 1;
        did = true;
      }
    }
    return false;
  }
}

const NO_MARKS: SlideMarks = { transition: null, morph: false, transitionDur: 0, advanceAfter: null, clicks: 0, effects: 0, interactive: 0 };
