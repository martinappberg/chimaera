/**
 * A deck view's click motion, apart from its layout: which forward click
 * plays (the flick rule, reduced motion, only in the show), which pass of
 * the build-state effect plays it, the click playing now, the next click
 * planned while idle (`prepareStep`), a click onto another slide played as
 * that slide's transition and then its on-entry step (`playArrival`), and
 * each slide's theme palette. `PptxView` owns the stage and its tagged
 * slides and asks this what to do; nothing here touches layout.
 */
import { applyState, clearState, entryState, playStep, prepareStep, type Palette, type Playing, type PreparedStep, type PlayOptions } from "./pptxPlay";
import type { Deck } from "./pptxDeck";
import { playMorph } from "./pptxMorph";
import { morphPairs, morphShapes, type MorphPairs, type MorphShape } from "./pptxMorphPairs";
import type { TaggedSlide } from "./pptxTag";
import type { DeckMarks, SlideMarks } from "./pptxTimelineRows";
import { buildStates, extractTiming, parseTimeline, type BuildState, type SlideTimeline, type TimingExtract, type Transition } from "./pptxTiming";
import { playTransition, prepareTransition, transitionPlayed } from "./pptxTransition";

/** Forward clicks closer together than this land without playing (the
 *  plugin deck viewer's flick rule). */
export const FLICK_MS = 400;
/** How long the show stands still before the next click is planned. */
const WARM_MS = 200;

interface Place {
  slide: number;
  build: number;
}

/** The click playing on the stage (plain, never `$state`). */
interface PlayingClick extends Place {
  p: Playing;
  tagged: TaggedSlide;
  gen: string;
  /** The slide a transition is leaving: it keeps its state until the
   *  transition lands (`playArrival` then puts it back as drawn). */
  leaving?: TaggedSlide;
}

/** A click to play, and where it came from (another slide: a transition). */
interface ClickToPlay extends Place {
  from: Place;
}

/** What `warm` needs of the view to plan the next click. */
interface WarmSource {
  /** Still in the show, mounted, nothing playing. */
  live(): boolean;
  next(): Place | null;
  tagged(slide: number): TaggedSlide | undefined;
  timeline(slide: number): { timeline: SlideTimeline; states: NonNullable<PlayOptions["states"]> } | null;
  options(slide: number): Pick<PlayOptions, "w" | "h" | "palette">;
}

/** Slide `i`'s theme colours and colour map: what a held colour that names
 *  a scheme colour (`accent2`, `tx1`) resolves against; kept per part. */
export function slidePalette(pres: Deck["presentation"] | undefined, i: number, cache: Map<string, Palette>): Palette | null {
  const sl = pres?.slides[i];
  if (pres === undefined || sl === undefined) return null;
  const hit = cache.get(sl.slidePath);
  if (hit !== undefined) return hit;
  const masterKey = pres.layoutToMaster.get(sl.layoutIndex);
  const master = masterKey === undefined ? undefined : pres.masters.get(masterKey);
  const themeKey = masterKey === undefined ? undefined : pres.masterToTheme.get(masterKey);
  const theme = themeKey === undefined ? undefined : pres.themes.get(themeKey);
  const map = new Map(master?.colorMap ?? []);
  if (sl.colorMapOverride !== undefined && sl.colorMapOverrideMode !== "master") for (const [k, v] of sl.colorMapOverride) map.set(k, v);
  const palette: Palette = { scheme: theme?.colorScheme ?? new Map(), map };
  cache.set(sl.slidePath, palette);
  return palette;
}

export class StageMotion {
  playing: PlayingClick | null = null;
  /** The click the next state pass plays rather than lands on. */
  toPlay: ClickToPlay | null = null;
  /** The next forward click, planned while idle: a click then only starts
   *  animations. Dropped on every pass. */
  warmed: (Place & { gen: string; p: PreparedStep }) | null = null;
  /** The place the build-state pass last stood on. */
  lastPass: { slide: number; build: number | null } | null = null;
  lastClickAt = -Infinity;
  /** A click is playing: the advance timer waits for it to land. */
  animating = $state(false);
  #warmTimer: ReturnType<typeof setTimeout> | undefined;

  /** Land the click playing now, if any. */
  stop(): void {
    const p = this.playing;
    this.playing = null;
    try {
      p?.p.finish();
    } finally {
      // Whatever a landing throws, the stage is no longer playing: the
      // advance timer and the next click's plan wait on this.
      if (this.animating) this.animating = false;
    }
  }

  /** A move to `to`: only a click on in the show plays (the presenter's own
   *  view and every jump land at once); an advance by itself neither
   *  flicks nor counts as the click before the next. */
  moved(from: Place, to: Place, how: { click?: boolean; auto?: boolean }, presenting: boolean, reduced: boolean, now: number): void {
    this.stop();
    this.toPlay = null;
    if (!how.click || !presenting) return;
    let animate = !reduced;
    if (!how.auto) {
      if (now - this.lastClickAt < FLICK_MS) animate = false;
      this.lastClickAt = now;
    }
    if (animate) this.toPlay = { slide: to.slide, build: to.build, from: { slide: from.slide, build: from.build } };
  }

  /** A build-state pass at (`i`, `b`): the click it plays, if any. A click
   *  plays only on the pass that brought its place: a re-read deck, a
   *  redraw or any later pass at the same place lands. */
  pass(i: number, b: number | null, showing: boolean): ClickToPlay | null {
    const arrived = this.lastPass === null || this.lastPass.slide !== i || this.lastPass.build !== b;
    this.lastPass = { slide: i, build: b };
    const want = arrived && showing ? this.toPlay : null;
    this.toPlay = null;
    return want;
  }

  /** Whether the click playing is this very pass's (same place, version,
   *  drawing); anything else lands it. */
  owns(i: number, b: number | null, showing: boolean, editing: boolean, gen: string, tagged: TaggedSlide | undefined): boolean {
    const p = this.playing;
    return showing && p !== null && p.slide === i && p.build === b && !editing && p.gen === gen && tagged !== undefined && tagged === p.tagged;
  }

  /** The click planned ahead for (`i`, `b`) at this version, if any. */
  prepared(i: number, b: number, gen: string): PreparedStep | null {
    const w = this.warmed;
    return w !== null && w.slide === i && w.build === b && w.gen === gen ? w.p : null;
  }

  /** A click started playing; `onLanded` runs when it lands, if it is still
   *  the one playing. */
  started(mine: PlayingClick, onLanded: () => void): void {
    this.playing = mine;
    this.animating = true;
    void mine.p.finished.then(() => {
      if (this.playing !== mine) return;
      this.playing = null;
      onLanded();
    });
  }

  /** Plan the next forward click once the show stands still. */
  warm(gen: string, src: WarmSource, present: boolean): void {
    clearTimeout(this.#warmTimer);
    this.warmed = null;
    if (!present) return;
    this.#warmTimer = setTimeout(() => {
      if (!src.live() || this.playing !== null) return;
      const n = src.next();
      if (n === null) return;
      const tagged = src.tagged(n.slide);
      const t = src.timeline(n.slide);
      if (tagged === undefined || t === null) return;
      try {
        const o = src.options(n.slide);
        // A click onto another slide plays its transition first: its pictures too.
        const tr = t.timeline.transition;
        if (n.build === 0 && transitionPlays(tr)) prepareTransition(tr, o.w, o.h);
        const p = prepareStep(tagged, t.timeline, n.build, { ...o, states: t.states });
        if (p !== null) this.warmed = { slide: n.slide, build: n.build, gen, p };
      } catch {
        // Planned again at the click.
      }
    }, WARM_MS);
  }

  dispose(): void {
    clearTimeout(this.#warmTimer);
  }
}

/** A stage slide: its element in the slot and its tagged shapes. */
export interface StageSide {
  el: HTMLElement;
  tagged: TaggedSlide;
}

/** What a slide's transition plays other than PowerPoint would, for the
 *  bar's note; null when it plays as PowerPoint draws it. */
export function transitionNote(tr: Transition | null): string | null {
  if (tr === null) return null;
  if (tr.kind !== "morph") return transitionPlayed(tr).note;
  if (tr.morph === "byWord") return "this slide's Morph by word plays by object";
  if (tr.morph === "byChar") return "this slide's Morph by character plays by object";
  return null;
}

/** Whether a click onto a slide with this transition plays one. */
export function transitionPlays(tr: Transition | null): tr is Transition {
  return tr !== null && tr.dur > 0 && (tr.kind === "morph" || transitionPlayed(tr).as !== "cut");
}

/**
 * A forward click onto another slide: the incoming slide's transition (a
 * Morph by its pairs; past its cap, or without pairs, a fade), then its
 * on-entry step. The outgoing slide keeps the state it was left in until
 * the transition lands and is then put back as drawn. `finish()` lands on
 * the incoming slide's first state at once, whatever was playing.
 */
export function playArrival(from: StageSide, to: StageSide, timed: Timed, pairs: MorphPairs | null, opts: PlayOptions): Playing {
  const tr = timed.timeline.transition;
  const first = timed.states[0];
  let resolve!: () => void;
  const finished = new Promise<void>((r) => (resolve = r));
  const out: Playing = { finished, finish: () => {}, approximate: false };
  let phase: "transition" | "step" | "done" = "transition";
  let moving: Playing | null = null;
  let step: Playing | null = null;
  const leave = (): void => {
    try {
      clearState(from.tagged);
    } catch {
      // A slide already let go.
    }
  };
  const playEntry = (): void => {
    if (phase !== "transition") return;
    phase = "step";
    leave();
    try {
      step = playStep(to.tagged, timed.timeline, 0, opts);
    } catch {
      // A step that can't even land: the arrival is over all the same, or
      // the stage would wait on it for good.
      phase = "done";
      resolve();
      return;
    }
    out.approximate = step.approximate;
    const mine = step;
    void mine.finished.then(() => {
      if (phase !== "step") return;
      phase = "done";
      out.approximate = mine.approximate;
      resolve();
    });
  };
  out.finish = () => {
    if (phase === "done") return;
    const was = phase;
    phase = "done";
    try {
      moving?.finish();
      if (was === "transition") {
        leave();
        if (first !== undefined) out.approximate = applyState(to.tagged, first, opts.w, opts.h, opts.palette ?? null);
      } else if (step !== null) {
        step.finish();
        out.approximate = step.approximate;
      }
    } catch {
      // Landing must never throw into the click that asked for it.
    } finally {
      resolve();
    }
  };
  try {
    // The picture a transition arrives at: the slide before its entry step.
    applyState(to.tagged, entryState(timed.timeline), opts.w, opts.h, opts.palette ?? null);
    if (tr !== null && opts.reduced !== true) {
      // A Morph's own `approximate` (the slide left's layout shapes are not
      // drawn while it plays) is not read: the bar's note is about builds.
      if (tr.kind === "morph" && pairs !== null) moving = playMorph(from, to, pairs, { w: opts.w, h: opts.h, dur: tr.dur, maxMs: opts.maxMs });
      // A Morph that can't be played as one fades, as PowerPoint's own fallback does.
      moving ??= playTransition({ from: from.el, to: to.el, w: opts.w, h: opts.h }, tr.kind === "morph" ? { ...tr, kind: "fade" } : tr, { maxMs: opts.maxMs });
    }
  } catch {
    moving?.finish();
    moving = null;
  }
  if (moving === null) playEntry();
  else void moving.finished.then(playEntry);
  return out;
}

/** A slide's parsed timing and the state after each build. */
export interface Timed {
  timeline: SlideTimeline;
  states: BuildState[];
}

/** A slide as the timings read it (the renderer's slide). */
interface TimedSlide {
  slidePath: string;
  sourceXml?: string;
  rels?: ReadonlyMap<string, { target: string }>;
}

/** A slide part names a Morph transition: its shapes, and those of the
 *  slide shown before it, are listed (a cheap test, so a false hit only
 *  lists two slides too many). */
const MORPH_MARK = ":morph";

function shapesOf(sl: TimedSlide, xml: string): MorphShape[] {
  const rels = new Map<string, string>();
  for (const [id, r] of sl.rels ?? []) rels.set(id, r.target);
  return morphShapes(xml, rels);
}

/**
 * Every slide's timing for the deck version on screen: what each part's
 * timeline needs, cut from it at load (`extractTiming`: its timing and
 * transition, a few KB, capped), until it is parsed on first ask. The
 * whole part goes: the renderer drops its own copy once it lays the slide
 * out, and a deck's shapes can run to megabytes.
 */
export class SlideTimings {
  #parsed = new Map<string, Timed>();
  #extracts = new Map<string, TimingExtract>();
  /** A slide's shapes as Morph compares them (R34), kept only for a slide
   *  with a Morph and the slide shown before it: the slide parts
   *  themselves are let go. */
  #shapes = new Map<string, MorphShape[]>();
  #pairs = new Map<string, MorphPairs>();

  /** A new version: every slide's extract, before any is laid out (one
   *  scan a slide; the parse waits until the slide is asked for). */
  reset(slides: readonly TimedSlide[]): void {
    this.#parsed = new Map();
    this.#extracts = new Map();
    this.#shapes = new Map();
    this.#pairs = new Map();
    for (const sl of slides) if (sl.sourceXml !== undefined) this.#extracts.set(sl.slidePath, extractTiming(sl.sourceXml));
    // Only the slides a Morph compares: a deck without one costs nothing,
    // and one with a Morph on slide 40 reads two slides' shapes, not all.
    let before: TimedSlide | undefined;
    for (const sl of slides) {
      if (sl.sourceXml?.includes(MORPH_MARK) === true) {
        for (const one of [before, sl]) {
          if (one?.sourceXml !== undefined && !this.#shapes.has(one.slidePath)) this.#shapes.set(one.slidePath, shapesOf(one, one.sourceXml));
        }
      }
      if (!this.hidden(sl.slidePath)) before = sl;
    }
  }

  /** One slide part redrawn from edited XML. */
  replace(sl: TimedSlide, xml: string): void {
    this.#parsed.delete(sl.slidePath);
    this.#extracts.set(sl.slidePath, extractTiming(xml));
    this.#pairs = new Map();
    if (this.#shapes.has(sl.slidePath) || xml.includes(MORPH_MARK)) this.#shapes.set(sl.slidePath, shapesOf(sl, xml));
  }

  /** Morph's pairs from slide `prev` to slide `cur`; null when either
   *  slide's shapes were never listed or could not be (the Morph then fades). */
  morph(prev: TimedSlide | undefined, cur: TimedSlide | undefined): MorphPairs | null {
    if (prev === undefined || cur === undefined) return null;
    const a = this.#shapes.get(prev.slidePath);
    const b = this.#shapes.get(cur.slidePath);
    if (a === undefined || b === undefined) return null;
    const key = JSON.stringify([prev.slidePath, cur.slidePath]);
    let got = this.#pairs.get(key);
    if (got === undefined) this.#pairs.set(key, (got = morphPairs(a, b)));
    // A slide past R34's caps, or unreadable, has no pairs to play by.
    return got.approximate === undefined ? got : null;
  }

  /** Whether the part's own timing marks it hidden. */
  hidden(path: string): boolean {
    return this.#extracts.get(path)?.hidden === true;
  }

  has(path: string): boolean {
    return this.#parsed.has(path);
  }

  /** The slide's timing, parsed on first ask; `fallback` gives its XML
   *  where nothing was extracted (an edit's own text, the part). */
  of(sl: TimedSlide | undefined, fallback: () => string | null): Timed | null {
    if (sl === undefined) return null;
    const hit = this.#parsed.get(sl.slidePath);
    if (hit !== undefined) return hit;
    const ex = this.#extracts.get(sl.slidePath);
    let timeline: SlideTimeline;
    if (ex?.timeline != null) timeline = ex.timeline;
    else {
      const xml = ex?.source ?? fallback() ?? sl.sourceXml ?? null;
      if (xml === null) return null;
      timeline = parseTimeline(xml);
    }
    const got = { timeline, states: buildStates(timeline) };
    this.#parsed.set(sl.slidePath, got);
    // The hidden flag stays; the source is done with.
    if (ex !== undefined) this.#extracts.set(sl.slidePath, { source: null, timeline: null, hidden: ex.hidden });
    return got;
  }

  /** The slide's timeline for a look that keeps nothing (a thumbnail's
   *  marks): the parsed one where there is one, else read from the extract,
   *  which stays as it is; no states are built. Null when nothing was kept. */
  peek(sl: TimedSlide | undefined): SlideTimeline | null {
    if (sl === undefined) return null;
    const hit = this.#parsed.get(sl.slidePath);
    if (hit !== undefined) return hit.timeline;
    const ex = this.#extracts.get(sl.slidePath);
    if (ex === undefined) return null;
    return ex.timeline ?? (ex.source === null ? null : parseTimeline(ex.source));
  }

  /** Build counts per slide for `deckStep` (one where not parsed yet). */
  counts(slides: readonly TimedSlide[]): number[] {
    return slides.map((sl) => this.#parsed.get(sl.slidePath)?.states.length ?? 1);
  }
}

/** What `ThumbMarks` reads through: `DeckMarks` (`pptxTimelineRows.ts`),
 *  handed in so this module gains no import of the rail's. */
type MarksSource = Pick<DeckMarks, "reset" | "put" | "of" | "read" | "animated">;

/** One thumbnail's marks as its own reactive cell. */
class MarkCell {
  m = $state.raw<SlideMarks | null>(null);
}

/**
 * The thumbnails' marks, read a few slides at a time after a deck lands,
 * each slide's in a cell of its own: a read pass writes only the slides it
 * read, so a thumbnail re-renders when its own marks arrive, never on every
 * pass over every slide (a pass ran every 30 ms after each version, and
 * one shared counter re-ran every thumbnail's title, name and marks).
 */
export class ThumbMarks {
  readonly #marks: MarksSource;
  #cells = $state.raw(new Map<string, MarkCell>());
  /** Some slide read so far has an animation or a transition. */
  animated = $state(false);

  constructor(marks: MarksSource) {
    this.#marks = marks;
  }

  /** A new deck version: every slide unread. */
  reset(slides: readonly { slidePath: string }[]): void {
    this.#marks.reset();
    this.#cells = new Map(slides.map((sl) => [sl.slidePath, new MarkCell()]));
    this.animated = false;
  }

  /** A slide's marks; null until read. Reads only that slide's cell. */
  of(path: string | undefined): SlideMarks | null {
    return path === undefined ? null : (this.#cells.get(path)?.m ?? null);
  }

  /** One slide redrawn from edited XML: its marks at once. */
  put(path: string, timeline: SlideTimeline | null): void {
    this.#marks.put(path, timeline);
    this.#write(path);
    // An edit that adds the deck's first animation, or removes its last,
    // offers or withdraws the rail now, not at the next read pass.
    this.animated = this.#marks.animated;
  }

  /** A read pass (`DeckMarks.read`); true when slides are left. */
  read(slides: readonly { slidePath: string }[], from: number, timeline: (i: number) => SlideTimeline | null, budgetMs: number, now?: () => number): boolean {
    const got: string[] = [];
    const more = this.#marks.read(
      slides,
      from,
      (i) => {
        const sl = slides[i];
        if (sl !== undefined) got.push(sl.slidePath);
        return timeline(i);
      },
      budgetMs,
      now,
    );
    for (const p of got) this.#write(p);
    this.animated = this.#marks.animated;
    return more;
  }

  #write(path: string): void {
    const m = this.#marks.of(path);
    const cell = this.#cells.get(path);
    if (cell !== undefined) {
      cell.m = m;
      return;
    }
    // A part this version did not list: a new map, so readers see the cell.
    const made = new MarkCell();
    made.m = m;
    this.#cells = new Map(this.#cells).set(path, made);
  }
}
