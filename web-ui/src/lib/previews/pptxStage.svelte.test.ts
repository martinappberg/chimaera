import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as play from "./pptxPlay";
import type { Playing } from "./pptxPlay";
import * as morph from "./pptxMorph";
import type { MorphPairs } from "./pptxMorphPairs";
import type { TaggedSlide } from "./pptxTag";
import { parseTimeline, buildStates, type SlideTimeline, type Transition } from "./pptxTiming";
import * as transition from "./pptxTransition";
import { FLICK_MS, playArrival, slidePalette, SlideTimings, StageMotion, ThumbMarks, transitionNote, transitionPlays, type StageSide, type Timed } from "./pptxStage.svelte";
import type { SlideMarks } from "./pptxTimelineRows";

// The players are stood in for: what plays when is this module's; how it
// looks is theirs (verified live against PowerPoint's film).
vi.mock("./pptxPlay", async (original) => ({ ...(await original<typeof import("./pptxPlay")>()), applyState: vi.fn(() => false), clearState: vi.fn(), playStep: vi.fn() }));
vi.mock("./pptxTransition", async (original) => ({ ...(await original<typeof import("./pptxTransition")>()), playTransition: vi.fn() }));
vi.mock("./pptxMorph", () => ({ playMorph: vi.fn() }));

/**
 * The click's motion apart from the view: which forward click plays, which
 * pass plays it, the click playing, the next click planned ahead, palettes
 * and timings. The stage itself (tagging, animating) is verified live.
 */

const fs = (globalThis as unknown as { process: { getBuiltinModule(id: "node:fs"): { readFileSync(p: URL, e: "utf8"): string } } }).process.getBuiltinModule("node:fs");
const CASES = new URL("./fixtures/pptx-timing/cases/", import.meta.url);

const tagged = (): TaggedSlide => ({ shapes: new Map(), fellBack: false, paraMismatches: 0 });
function playing(): { p: Playing; land: () => void; finished: number } {
  let resolve!: () => void;
  const out = { finished: 0, land: () => resolve(), p: undefined as unknown as Playing };
  out.p = { finished: new Promise<void>((r) => (resolve = r)), finish: () => (out.finished++, resolve()), approximate: false };
  return out;
}

afterEach(() => vi.useRealTimers());

describe("which forward click plays", () => {
  it("a click in the show plays; one under 400 ms after the last lands; one after a pause plays again", () => {
    const m = new StageMotion();
    m.moved({ slide: 0, build: 0 }, { slide: 0, build: 1 }, { click: true }, true, false, 1000);
    expect(m.toPlay).toEqual({ slide: 0, build: 1, from: { slide: 0, build: 0 } });
    m.moved({ slide: 0, build: 1 }, { slide: 0, build: 2 }, { click: true }, true, false, 1000 + FLICK_MS - 1);
    expect(m.toPlay).toBeNull();
    m.moved({ slide: 0, build: 2 }, { slide: 0, build: 3 }, { click: true }, true, false, 1000 + 2 * FLICK_MS + 10);
    expect(m.toPlay).toEqual({ slide: 0, build: 3, from: { slide: 0, build: 2 } });
  });

  it("an advance by itself plays without counting as a click; reduced motion, a jump and the presenter's view land", () => {
    const m = new StageMotion();
    m.moved({ slide: 0, build: 0 }, { slide: 0, build: 1 }, { click: true }, true, false, 1000);
    m.moved({ slide: 0, build: 1 }, { slide: 0, build: 2 }, { click: true, auto: true }, true, false, 1100);
    expect(m.toPlay).toEqual({ slide: 0, build: 2, from: { slide: 0, build: 1 } });
    expect(m.lastClickAt).toBe(1000);
    m.moved({ slide: 0, build: 2 }, { slide: 0, build: 3 }, { click: true }, true, true, 5000);
    expect(m.toPlay).toBeNull();
    m.moved({ slide: 0, build: 3 }, { slide: 1, build: 0 }, {}, true, false, 9000);
    expect(m.toPlay).toBeNull();
    m.moved({ slide: 1, build: 0 }, { slide: 1, build: 1 }, { click: true }, false, false, 20000);
    expect(m.toPlay).toBeNull();
  });

  it("a move lands the click that is playing", () => {
    const m = new StageMotion();
    const p = playing();
    m.started({ p: p.p, slide: 0, build: 1, tagged: tagged(), gen: "1:0" }, () => {});
    expect(m.animating).toBe(true);
    m.moved({ slide: 0, build: 1 }, { slide: 0, build: 2 }, { click: true }, true, false, 0);
    expect(p.finished).toBe(1);
    expect(m.playing).toBeNull();
    expect(m.animating).toBe(false);
  });
});

describe("which pass plays it", () => {
  it("only the pass that brought the place, and only in the show", () => {
    const m = new StageMotion();
    m.moved({ slide: 0, build: 0 }, { slide: 0, build: 1 }, { click: true }, true, false, 0);
    expect(m.pass(0, 1, true)).toEqual({ slide: 0, build: 1, from: { slide: 0, build: 0 } });
    m.toPlay = { slide: 0, build: 1, from: { slide: 0, build: 0 } };
    expect(m.pass(0, 1, true)).toBeNull();
    m.toPlay = { slide: 0, build: 2, from: { slide: 0, build: 1 } };
    expect(m.pass(0, 2, false)).toBeNull();
    expect(m.toPlay).toBeNull();
  });

  it("a click keeps playing only on its own pass: same place, version and drawing", () => {
    const m = new StageMotion();
    const t = tagged();
    m.started({ p: playing().p, slide: 2, build: 1, tagged: t, gen: "3:0" }, () => {});
    expect(m.owns(2, 1, true, false, "3:0", t)).toBe(true);
    expect(m.owns(2, 1, true, false, "3:1", t)).toBe(false);
    expect(m.owns(2, 1, true, true, "3:0", t)).toBe(false);
    expect(m.owns(2, 1, true, false, "3:0", tagged())).toBe(false);
    expect(m.owns(2, 2, true, false, "3:0", t)).toBe(false);
    expect(m.owns(2, 1, false, false, "3:0", t)).toBe(false);
  });

  it("a landed click's follow-up runs only while it is still the one playing", async () => {
    const m = new StageMotion();
    const a = playing();
    let landed = 0;
    m.started({ p: a.p, slide: 0, build: 1, tagged: tagged(), gen: "g" }, () => landed++);
    m.stop();
    await a.p.finished;
    expect(landed).toBe(0);
    const b = playing();
    m.started({ p: b.p, slide: 0, build: 2, tagged: tagged(), gen: "g" }, () => landed++);
    b.land();
    await b.p.finished;
    await Promise.resolve();
    expect(landed).toBe(1);
    expect(m.playing).toBeNull();
  });
});

describe("the next click, planned ahead", () => {
  it("is used only for its own place and version", () => {
    const m = new StageMotion();
    const p = {} as never;
    m.warmed = { slide: 1, build: 2, gen: "4:0", p };
    expect(m.prepared(1, 2, "4:0")).toBe(p);
    expect(m.prepared(1, 3, "4:0")).toBeNull();
    expect(m.prepared(1, 2, "4:1")).toBeNull();
  });

  it("is dropped on every pass, planned only after the show stands still, never while a click plays", () => {
    vi.useFakeTimers();
    const m = new StageMotion();
    m.warmed = { slide: 1, build: 2, gen: "g", p: {} as never };
    let asked = 0;
    const src = { live: () => true, next: () => (asked++, { slide: 1, build: 2 }), tagged: () => undefined, timeline: () => null, options: () => ({ w: 1280, h: 720 }) };
    m.warm("g", src, true);
    expect(m.warmed).toBeNull();
    vi.advanceTimersByTime(150);
    expect(asked).toBe(0);
    vi.advanceTimersByTime(100);
    expect(asked).toBe(1);
    m.started({ p: playing().p, slide: 0, build: 1, tagged: tagged(), gen: "g" }, () => {});
    m.warm("g", src, true);
    vi.advanceTimersByTime(500);
    expect(asked).toBe(1);
    m.stop();
    m.warm("g", src, false);
    vi.advanceTimersByTime(500);
    expect(asked).toBe(1);
  });
});

describe("palettes and timings", () => {
  it("a slide's palette is its master's theme and colour map, its override on top, kept per part", () => {
    const pres = {
      slides: [{ slidePath: "ppt/slides/slide1.xml", layoutIndex: "L1", colorMapOverride: new Map([["bg1", "dk1"]]), colorMapOverrideMode: "override" }],
      layoutToMaster: new Map([["L1", "M1"]]),
      masters: new Map([["M1", { colorMap: new Map([["bg1", "lt1"], ["tx1", "dk1"]]) }]]),
      masterToTheme: new Map([["M1", "T1"]]),
      themes: new Map([["T1", { colorScheme: new Map([["accent2", "C0504D"]]) }]]),
    } as never;
    const cache = new Map();
    const p = slidePalette(pres, 0, cache)!;
    expect(p.scheme.get("accent2")).toBe("C0504D");
    expect(p.map.get("bg1")).toBe("dk1");
    expect(p.map.get("tx1")).toBe("dk1");
    expect(slidePalette(pres, 0, cache)).toBe(p);
    expect(slidePalette(pres, 1, cache)).toBeNull();
  });

  it("a slide's timing is parsed once, on first ask, and counted for paging", () => {
    const xml = fs.readFileSync(new URL("split-any-behaviour.xml", CASES), "utf8");
    const t = new SlideTimings();
    const slides = [{ slidePath: "a", sourceXml: xml }, { slidePath: "b" }];
    t.reset(slides);
    expect(t.has("a")).toBe(false);
    expect(t.counts(slides)).toEqual([1, 1]);
    const got = t.of(slides[0], () => null)!;
    expect(got.states.length).toBe(3);
    expect(t.of(slides[0], () => null)).toBe(got);
    expect(t.counts(slides)).toEqual([3, 1]);
    expect(t.of(slides[1], () => null)).toBeNull();
    t.replace(slides[0]!, xml);
    expect(t.has("a")).toBe(false);
  });

  it("a peek reads a slide's timeline and keeps nothing: the slide is still unparsed, and parses the same after", () => {
    const xml = fs.readFileSync(new URL("split-any-behaviour.xml", CASES), "utf8");
    const t = new SlideTimings();
    const slides = [{ slidePath: "a", sourceXml: xml }, { slidePath: "b" }];
    t.reset(slides);
    const seen = t.peek(slides[0])!;
    expect(seen.steps.length).toBe(3);
    expect(t.has("a")).toBe(false);
    expect(t.counts(slides)).toEqual([1, 1]);
    const got = t.of(slides[0], () => null)!;
    expect(got.timeline).toEqual(seen);
    // Once parsed, the peek is the parsed timeline itself.
    expect(t.peek(slides[0])).toBe(got.timeline);
    expect(t.peek(slides[1])).toBeNull();
    expect(t.peek(undefined)).toBeNull();
  });
});

describe("a click onto another slide (playArrival)", () => {
  const tr = (over: Partial<Transition> = {}): Transition => ({ kind: "fade", dir: null, orient: null, dur: 700, advanceAfter: null, advanceOnClick: true, morph: null, element: "fade", ...over });
  const side = (): StageSide => ({ el: {} as HTMLElement, tagged: tagged() });
  const timedWith = (t: Transition | null): Timed => {
    const timeline = { ...parseTimeline('<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>'), transition: t };
    return { timeline, states: buildStates(timeline) };
  };
  const pairs: MorphPairs = { pairs: [{ from: "2", to: "2", by: "look" }], leave: [], arrive: [] };
  const opts = { w: 1280, h: 720 };
  let moving: ReturnType<typeof playing>;
  let step: ReturnType<typeof playing>;
  beforeEach(() => {
    vi.clearAllMocks();
    moving = playing();
    step = playing();
    vi.mocked(transition.playTransition).mockImplementation(() => moving.p);
    vi.mocked(play.playStep).mockImplementation(() => step.p);
    vi.mocked(morph.playMorph).mockImplementation(() => null);
  });

  it("which transitions play: none and cut do not, nor one without a duration", () => {
    expect(transitionPlays(null)).toBe(false);
    expect(transitionPlays(tr({ kind: "none" }))).toBe(false);
    expect(transitionPlays(tr({ kind: "cut" }))).toBe(false);
    expect(transitionPlays(tr({ dur: 0 }))).toBe(false);
    expect(transitionPlays(tr())).toBe(true);
    expect(transitionPlays(tr({ kind: "morph", morph: "byObject" }))).toBe(true);
  });

  it("Morph by word and by character say they play by object", () => {
    expect(transitionNote(null)).toBeNull();
    expect(transitionNote(tr({ kind: "morph", morph: "byObject" }))).toBeNull();
    expect(transitionNote(tr({ kind: "morph", morph: "byWord" }))).toMatch(/by word plays by object/);
    expect(transitionNote(tr({ kind: "morph", morph: "byChar" }))).toMatch(/by character plays by object/);
  });

  it("plays the transition, then the on-entry step; the slide left goes back as drawn when the transition lands", async () => {
    const from = side();
    const to = side();
    const t = timedWith(tr());
    const p = playArrival(from, to, t, null, opts);
    expect(transition.playTransition).toHaveBeenCalledTimes(1);
    expect(play.playStep).not.toHaveBeenCalled();
    expect(play.clearState).not.toHaveBeenCalled();
    let done = false;
    void p.finished.then(() => (done = true));
    moving.land();
    await Promise.resolve();
    await Promise.resolve();
    expect(play.clearState).toHaveBeenCalledWith(from.tagged);
    expect(vi.mocked(play.playStep).mock.calls[0]!.slice(0, 3)).toEqual([to.tagged, t.timeline, 0]);
    expect(done).toBe(false);
    step.land();
    await p.finished;
    expect(done).toBe(true);
  });

  it("finish() mid-transition lands on the slide's first state at once, without playing the step", async () => {
    const from = side();
    const to = side();
    const t = timedWith(tr());
    const p = playArrival(from, to, t, null, opts);
    vi.mocked(play.applyState).mockClear();
    p.finish();
    expect(moving.finished).toBe(1);
    expect(play.clearState).toHaveBeenCalledWith(from.tagged);
    expect(vi.mocked(play.applyState).mock.calls.at(-1)!.slice(0, 2)).toEqual([to.tagged, t.states[0]]);
    await p.finished;
    await Promise.resolve();
    expect(play.playStep).not.toHaveBeenCalled();
    p.finish();
    expect(moving.finished).toBe(1);
  });

  it("finish() during the on-entry step lands that step", async () => {
    const p = playArrival(side(), side(), timedWith(tr()), null, opts);
    moving.land();
    await Promise.resolve();
    await Promise.resolve();
    p.finish();
    expect(step.finished).toBe(1);
    await p.finished;
  });

  it("a Morph plays by its pairs; one that can't be played, or has no pairs, fades", () => {
    const m = playing();
    vi.mocked(morph.playMorph).mockImplementationOnce(() => m.p);
    const t = timedWith(tr({ kind: "morph", morph: "byObject", element: "morph" }));
    playArrival(side(), side(), t, pairs, opts);
    expect(morph.playMorph).toHaveBeenCalledTimes(1);
    expect(transition.playTransition).not.toHaveBeenCalled();
    // Past its cap playMorph answers null: PowerPoint's own fallback, a fade.
    playArrival(side(), side(), t, pairs, opts);
    expect(vi.mocked(transition.playTransition).mock.calls[0]![1]).toMatchObject({ kind: "fade", dur: 700 });
    // No shapes were listed for the two slides.
    playArrival(side(), side(), t, null, opts);
    expect(morph.playMorph).toHaveBeenCalledTimes(2);
    expect(transition.playTransition).toHaveBeenCalledTimes(2);
  });

  it("reduced motion and a slide without a transition go straight to the step", () => {
    playArrival(side(), side(), timedWith(tr()), null, { ...opts, reduced: true });
    expect(transition.playTransition).not.toHaveBeenCalled();
    expect(play.playStep).toHaveBeenCalledTimes(1);
    playArrival(side(), side(), timedWith(null), null, opts);
    expect(play.playStep).toHaveBeenCalledTimes(2);
  });

  it("an entry step that throws still ends the arrival, and a landing that throws still ends the playing", async () => {
    vi.mocked(play.playStep).mockImplementationOnce(() => {
      throw new Error("no");
    });
    const p = playArrival(side(), side(), timedWith(tr()), null, opts);
    moving.land();
    await p.finished;
    const m = new StageMotion();
    m.started({ p: { finished: new Promise<void>(() => {}), finish: () => { throw new Error("no"); }, approximate: false }, slide: 0, build: 1, tagged: tagged(), gen: "1:0" }, () => {});
    expect(() => m.stop()).toThrow();
    expect(m.animating).toBe(false);
    expect(m.playing).toBeNull();
  });

  it("a player that throws never leaves the slide half-way", async () => {
    vi.mocked(transition.playTransition).mockImplementationOnce(() => {
      throw new Error("no");
    });
    const p = playArrival(side(), side(), timedWith(tr()), null, opts);
    expect(play.playStep).toHaveBeenCalledTimes(1);
    step.land();
    await p.finished;
  });
});

describe("a deck's Morph pairs", () => {
  const P = 'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"';
  const sp = (id: number, x: number) =>
    `<p:sp><p:nvSpPr><p:cNvPr id="${id}" name="s${id}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="${x}" y="0"/><a:ext cx="100" cy="100"/></a:xfrm><a:prstGeom prst="rect"/></p:spPr></p:sp>`;
  const slide = (shapes: string, morphs: boolean) =>
    `<p:sld ${P}><p:cSld><p:spTree><p:nvGrpSpPr/><p:grpSpPr/>${shapes}</p:spTree></p:cSld>${morphs ? '<p:transition xmlns:p159="http://schemas.microsoft.com/office/powerpoint/2015/09/main"><p159:morph option="byObject"/></p:transition>' : ""}</p:sld>`;

  it("are listed only for a deck that has a Morph, and worked out once per pair of slides", () => {
    const t = new SlideTimings();
    const plainDeck = [{ slidePath: "a", sourceXml: slide(sp(2, 0), false) }, { slidePath: "b", sourceXml: slide(sp(7, 500), false) }];
    t.reset(plainDeck);
    expect(t.morph(plainDeck[0], plainDeck[1])).toBeNull();
    const deck = [{ slidePath: "a", sourceXml: slide(sp(2, 0), false) }, { slidePath: "b", sourceXml: slide(sp(7, 500), true) }];
    t.reset(deck);
    const got = t.morph(deck[0], deck[1])!;
    expect(got.pairs).toEqual([{ from: "2", to: "7", by: "look" }]);
    expect(t.morph(deck[0], deck[1])).toBe(got);
    expect(t.morph(undefined, deck[1])).toBeNull();
    // A slide redrawn from edited XML is listed again.
    t.replace(deck[1]!, slide(sp(7, 500) + sp(8, 900), true));
    expect(t.morph(deck[0], deck[1])!.arrive).toEqual(["8"]);
  });

  it("are listed for a Morph slide and the slide shown before it, a hidden one between skipped, and for no other", () => {
    const t = new SlideTimings();
    const hidden = slide(sp(5, 0), false).replace("<p:sld ", '<p:sld show="0" ');
    const deck = [
      { slidePath: "a", sourceXml: slide(sp(1, 0), false) },
      { slidePath: "b", sourceXml: slide(sp(2, 0), false) },
      { slidePath: "h", sourceXml: hidden },
      { slidePath: "c", sourceXml: slide(sp(3, 500), true) },
      { slidePath: "d", sourceXml: slide(sp(4, 0), false) },
    ];
    t.reset(deck);
    expect(t.morph(deck[1], deck[3])!.pairs).toEqual([{ from: "2", to: "3", by: "look" }]);
    // Neither the hidden slide nor a slide no Morph compares was read.
    expect(t.morph(deck[2], deck[3])).toBeNull();
    expect(t.morph(deck[0], deck[1])).toBeNull();
    expect(t.morph(deck[3], deck[4])).toBeNull();
  });
});

describe("ThumbMarks", () => {
  /** A stand-in `DeckMarks`: slide `i`'s marks are its timeline's clicks;
   *  reads `per` slides a pass from the start. */
  function source(per: number) {
    const marks = new Map<string, SlideMarks>();
    return {
      reset: () => marks.clear(),
      put: (path: string, t: SlideTimeline | null) => void marks.set(path, mark(t)),
      of: (path: string) => marks.get(path) ?? null,
      get animated() {
        return [...marks.values()].some((m) => m.clicks > 0);
      },
      read(slides: readonly { slidePath: string }[], _from: number, timeline: (i: number) => SlideTimeline | null): boolean {
        let n = 0;
        for (const [i, sl] of slides.entries()) {
          if (marks.has(sl.slidePath)) continue;
          if (n === per) return true;
          marks.set(sl.slidePath, mark(timeline(i)));
          n += 1;
        }
        return false;
      },
    };
  }
  const mark = (t: SlideTimeline | null): SlideMarks => ({ transition: null, morph: false, transitionDur: 0, advanceAfter: null, clicks: t === null ? 0 : t.steps.length, effects: 0, interactive: 0 });
  const timeline = (clicks: number) => ({ steps: Array.from({ length: clicks }) }) as unknown as SlideTimeline;
  const slides = ["a", "b", "c", "d", "e"].map((n) => ({ slidePath: `ppt/slides/${n}.xml` }));

  it("writes only the cells of the slides a pass read", () => {
    const src = source(2);
    // Each cell write reads that slide's marks from the source once.
    const written: string[] = [];
    const of = src.of;
    src.of = (path: string) => (written.push(path.slice(11, 12)), of(path));
    const marks = new ThumbMarks(src as never);
    marks.reset(slides);
    const t = (i: number) => (i === 3 ? timeline(2) : null);
    expect(marks.read(slides, 0, t, 6)).toBe(true);
    expect(written).toEqual(["a", "b"]);
    expect(marks.of(slides[2].slidePath)).toBeNull();
    expect(marks.animated).toBe(false);
    expect(marks.read(slides, 0, t, 6)).toBe(true);
    expect(written).toEqual(["a", "b", "c", "d"]);
    expect(marks.animated).toBe(true);
    expect(marks.of(slides[3].slidePath)?.clicks).toBe(2);
    expect(marks.read(slides, 0, t, 6)).toBe(false);
    expect(written).toEqual(["a", "b", "c", "d", "e"]);
    // A pass with nothing left to read writes nothing.
    expect(marks.read(slides, 0, t, 6)).toBe(false);
    expect(written).toHaveLength(5);
    // An edit redraws one slide: only its cell.
    marks.put(slides[1].slidePath, timeline(1));
    expect(written).toEqual(["a", "b", "c", "d", "e", "b"]);
    expect(marks.of(slides[1].slidePath)?.clicks).toBe(1);
    // Edits that remove the deck's last animations withdraw the rail at
    // once, and one that adds an animation offers it at once.
    marks.put(slides[1].slidePath, null);
    expect(marks.animated).toBe(true);
    marks.put(slides[3].slidePath, null);
    expect(marks.animated).toBe(false);
    marks.put(slides[4].slidePath, timeline(3));
    expect(marks.animated).toBe(true);
    // A new version: every slide unread again.
    marks.reset(slides);
    expect(marks.of(slides[1].slidePath)).toBeNull();
    expect(marks.of(undefined)).toBeNull();
    expect(marks.animated).toBe(false);
  });
});
