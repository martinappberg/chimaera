import JSZip from "jszip";
import { describe, expect, it } from "vitest";
import { motionNotes } from "./pptxMotion";
import { parseTimeline, type Effect, type GoldenSlide, type SlideTimeline } from "./pptxTiming";
import { transitionName } from "./pptxTransition";
import {
  clip,
  DeckMarks,
  effectLabel,
  isAnimated,
  marksTitle,
  marksWords,
  rowWords,
  seconds,
  shapeIndex,
  sideLabel,
  slideMarks,
  TIMELINE_CAPS,
  timelineModel,
  transitionWords,
  type NodeLike,
  type TimelineRow,
} from "./pptxTimelineRows";

/**
 * The timeline rail's rows against the timing corpus: every slide of every
 * deck lists exactly its golden's steps, in order, in the contract's words.
 * What the rail looks like, its hover outline and its jumps are verified live.
 */

type NodeFs = {
  readFileSync(path: URL): Uint8Array;
  readFileSync(path: URL, encoding: "utf8"): string;
  readdirSync(path: URL): string[];
};
const fs = (globalThis as unknown as { process: { getBuiltinModule(id: "node:fs"): NodeFs } }).process.getBuiltinModule("node:fs");
const CORPUS = new URL("./fixtures/pptx-timing/", import.meta.url);
const DECKS = fs
  .readdirSync(new URL("decks/", CORPUS))
  .filter((n) => n.endsWith(".pptx"))
  .map((n) => n.slice(0, -5))
  .sort();

interface CorpusSlide {
  deck: string;
  n: number;
  golden: GoldenSlide;
  timeline: SlideTimeline;
}

async function corpus(): Promise<CorpusSlide[]> {
  const out: CorpusSlide[] = [];
  for (const deck of DECKS) {
    const zip = await JSZip.loadAsync(fs.readFileSync(new URL(`decks/${deck}.pptx`, CORPUS)));
    const golden = JSON.parse(fs.readFileSync(new URL(`goldens/${deck}.json`, CORPUS), "utf8")) as { slides: GoldenSlide[] };
    for (const [i, g] of golden.slides.entries()) {
      out.push({ deck, n: i + 1, golden: g, timeline: parseTimeline(await zip.file(g.part)!.async("string")) });
    }
  }
  return out;
}

function caseTimeline(name: string): SlideTimeline {
  return parseTimeline(fs.readFileSync(new URL(`cases/${name}.xml`, CORPUS), "utf8"));
}

/** A golden effect as a row words it. */
function goldenLabel(e: GoldenSlide["steps"][number][number]): string {
  const word = new Map([
    ["entr", "entrance"],
    ["exit", "exit"],
    ["emph", "emphasis"],
    ["path", "path"],
  ]);
  if (e.effect === "other") return e.class !== null && word.has(e.class) ? `other ${word.get(e.class)}` : "other";
  return e.dir === null ? e.effect : `${e.effect} ${e.class === "exit" ? "to" : "from"} ${e.dir}`;
}

function rowKey(r: TimelineRow): string | null {
  const t = r.target;
  if (t === null) return null;
  return t.bg ? `${t.spid}:bg` : t.para !== null ? `${t.spid}:p${t.para[0]}-${t.para[1]}` : t.spid;
}

describe("the rail's rows on the corpus", async () => {
  const slides = await corpus();

  it("covers every deck", () => {
    expect(new Set(slides.map((s) => s.deck)).size).toBe(DECKS.length);
    expect(slides.length).toBeGreaterThan(70);
  });

  it("each slide lists its golden's steps: one group a click, one row an effect, in order", () => {
    for (const s of slides) {
      const where = `${s.deck} slide ${s.n}`;
      const m = timelineModel(s.timeline);
      expect(m.more, where).toBe(0);
      expect(m.clicks, where).toBe(s.golden.steps.length - 1);
      // Every step is a group, the entry step too (it is the state before the first click).
      expect(m.groups.map((g) => g.click), where).toEqual(s.golden.steps.map((_, k) => k));
      for (const [k, step] of s.golden.steps.entries()) {
        const rows = m.groups[k]!.rows;
        expect(rows.map((r) => `${r.effect}${r.side === "" ? "" : ` ${r.side}`}`), `${where} click ${k}`).toEqual(step.map(goldenLabel));
        expect(rows.map((r) => r.trigger), `${where} click ${k}`).toEqual(step.map((e) => e.trigger));
        expect(rows.map((r) => r.start), `${where} click ${k}`).toEqual(step.map((e) => e.start));
        expect(rows.map((r) => r.dur), `${where} click ${k}`).toEqual(step.map((e) => e.dur));
        expect(rows.map(rowKey), `${where} click ${k}`).toEqual(step.map((e) => e.target));
      }
      expect(m.interactive.length, where).toBe(s.golden.interactive);
      expect(m.approximate, where).toBe(s.golden.approximate ?? null);
    }
  });

  it("row ids are unique on a slide", () => {
    for (const s of slides) {
      const m = timelineModel(s.timeline);
      const ids = [...m.groups, ...m.interactive.flatMap((q) => q.groups)].flatMap((g) => g.rows.map((r) => r.id));
      expect(new Set(ids).size, `${s.deck} slide ${s.n}`).toBe(ids.length);
    }
  });

  it("an effect's own delay is what its start adds to PowerPoint's layout of the step: laid out again, every start comes back", () => {
    let after = 0;
    for (const s of slides) {
      for (const g of timelineModel(s.timeline).groups) {
        let groupStart = 0;
        let groupEnd = 0;
        for (const [i, r] of g.rows.entries()) {
          const where = `${s.deck} slide ${s.n} ${r.id}`;
          expect(r.delay, where).not.toBeNull();
          expect(r.delay!, where).toBeGreaterThanOrEqual(0);
          if (i > 0 && r.trigger !== "with") groupStart = groupEnd;
          expect(groupStart + r.delay!, where).toBe(r.start);
          if (r.dur !== null) groupEnd = Math.max(groupEnd, r.start + r.dur);
          if (r.trigger === "after") after += 1;
        }
        expect(g.span, `${s.deck} slide ${s.n} click ${g.click}`).toBe(groupEnd);
      }
    }
    // The corpus has effects after the previous (`triggers`), so the rule is exercised.
    expect(after).toBeGreaterThan(2);
  });

  it("a start PowerPoint's layout doesn't give is an own delay; one before its group can't be one", () => {
    const step = slides.find((s) => s.deck === "triggers" && s.n === 1)!.timeline.steps[1]!;
    // A (click, 0–500), B (with), C (after, from 500): B held back 250, C 400.
    const held = [step[0]!, { ...step[1]!, start: 250 }, { ...step[2]!, start: 1150 }];
    const rows = timelineModel({ steps: [[], held], transition: null, interactive: [], builds: [], approximate: null }).groups[1]!.rows;
    expect(rows.map((r) => r.delay)).toEqual([0, 250, 400]);
    expect(rows.map((r) => rowWords(r, null))).toEqual([
      "fade-in, #2, not on this slide, on click, 0.5s",
      "fade-in, #3, not on this slide, with the previous, 0.25s later, 0.5s",
      "fade-in, #4, not on this slide, after the previous, 0.4s later, 0.5s",
    ]);
    // An "after" that starts before what came before it has ended: no delay says that; its start does.
    const early = timelineModel({ steps: [[], [step[0]!, { ...step[2]!, start: 100 }]], transition: null, interactive: [], builds: [], approximate: null }).groups[1]!.rows[1]!;
    expect(early.delay).toBeNull();
    expect(rowWords(early, null)).toContain("after the previous, at 0.1s");
  });

  it("a row carries the player's own note, and no other: what the dots' tooltip lists for the slide", () => {
    for (const s of slides) {
      const rows = timelineModel(s.timeline).groups.flatMap((g) => g.rows);
      const effects = s.timeline.steps.flat();
      const noted = new Set(rows.flatMap((r, i) => (r.note === null ? [] : [`${effects[i]!.name}: ${r.note}`])));
      expect([...noted].sort(), `${s.deck} slide ${s.n}`).toEqual([...motionNotes(s.timeline.steps)].sort());
    }
  });

  it("the transition row and the thumbnail's marks say what the golden's transition is", () => {
    const names = new Map<string, (string | null)[]>();
    for (const s of slides) {
      const m = timelineModel(s.timeline);
      const marks = slideMarks(s.timeline);
      const tr = s.golden.transition;
      const where = `${s.deck} slide ${s.n}`;
      expect(m.transition === null, where).toBe(tr === null);
      expect(marks.transition, where).toBe(m.transition?.name ?? null);
      expect(marks.morph, where).toBe(tr?.kind === "morph");
      expect(m.transition?.dur ?? null, where).toBe(tr?.dur ?? null);
      expect(m.transition?.advanceAfter ?? null, where).toBe(tr?.advanceAfter ?? null);
      expect(marks.clicks, where).toBe(s.golden.steps.length - 1);
      expect(marks.effects, where).toBe(s.golden.steps.reduce((n, st) => n + st.length, 0));
      expect(isAnimated(marks), where).toBe(tr !== null || marks.effects > 0);
      names.set(s.deck, [...(names.get(s.deck) ?? []), marks.transition]);
    }
    expect(names.get("transitions")).toEqual([null, "fade", "fade through black", "push", "push up", "wipe right", "cut", "checkerboard", "fade"]);
    expect(names.get("transition-kinds")).toEqual([
      null,
      "cover right-down",
      "uncover left-up",
      "split in",
      "split",
      "split vertical in",
      "split vertical",
      "cut through black",
      "random bars vertical",
      "box in",
      "box",
      "other right",
      "other",
    ]);
    expect(names.get("morph")).toEqual([null, "morph by object", "morph by word", "morph by character"]);
  });

  it("a transition the viewer fades says so; Morph by word says it plays by object", () => {
    const of = (deck: string, n: number) => timelineModel(slides.find((s) => s.deck === deck && s.n === n)!.timeline).transition!;
    expect(of("transitions", 2).note).toBeNull();
    expect(of("transitions", 8).note).toBe("this slide's checkerboard transition plays as a fade");
    // Random bars and box are drawn as PowerPoint draws them: no note.
    for (const n of [9, 10, 11]) expect(of("transition-kinds", n).note, `transition-kinds ${n}`).toBeNull();
    expect(transitionWords(of("transition-kinds", 9))).toBe("random bars vertical, 1s");
    expect(of("transition-kinds", 12).note).toBe("this slide's transition plays as a fade");
    expect(of("morph", 2).note).toBeNull();
    expect(of("morph", 3).note).toBe("this slide's Morph by word plays by object");
    expect(transitionWords(of("triggers", 3))).toBe("fade, 2s, moves on by itself after 3s");
    expect(transitionWords(of("transitions", 8))).toBe("checkerboard, 2s, this slide's checkerboard transition plays as a fade");
  });

  it("reads as the contract words it: sides, paragraphs, starts and lengths", () => {
    const named = (names: Record<string, string>) => shapeIndex(Object.entries(names).map(([id, name]) => ({ id, name, nodeType: "shape", textBody: { paragraphs: [{ runs: [{ text: "First point" }] }] } })));
    const groups = (deck: string, n: number, names: Record<string, string> = {}) => timelineModel(slides.find((s) => s.deck === deck && s.n === n)!.timeline, named(names)).groups;
    const tr = groups("triggers", 1, { 2: "A", 3: "B", 4: "C", 5: "D" });
    expect(tr[1]!.rows.map((r) => rowWords(r, tr[1]!.click))).toEqual([
      "click 1: fade-in, A, on click, 0.5s",
      "click 1: fade-in, B, with the previous, 0.5s",
      "click 1: fade-in, C, after the previous, 0.5s",
    ]);
    expect(rowWords(tr[2]!.rows[0]!, 2)).toBe("click 2: fly-in from left, D, on click, 2s");
    const entry = groups("triggers", 2, { 2: "OnLoad", 3: "ThenThis" })[0]!;
    expect(entry.rows.map((r) => rowWords(r, 0))).toEqual([
      "before the first click: fade-in, OnLoad, with the previous, 0.5s",
      "before the first click: wipe-in from left, ThenThis, after the previous, 0.5s",
    ]);
    const para = groups("paragraphs", 2, { 2: "Body" })[1]!;
    expect(para.rows.map((r) => `${r.effect} ${r.side} ${r.name} ${r.part}`)).toEqual(["wipe-in from left Body ¶1", "wipe-in from bottom Body ¶2", "wipe-in from bottom Body ¶3"]);
    expect(rowWords(para.rows[0]!, 1)).toBe("click 1: wipe-in from left, Body, paragraph 1 (“First point”), on click, 0.5s");
    // A shape the deck doesn't name goes by its id; one that isn't there says so.
    const bare = groups("triggers", 1, { 2: "" })[1]!;
    expect(rowWords(bare.rows[0]!, 1)).toBe("click 1: fade-in, #2, on click, 0.5s");
    expect(rowWords(bare.rows[1]!, 1)).toBe("click 1: fade-in, #3, not on this slide, with the previous, 0.5s");
    // Transparency never ends; an effect outside the vocabulary goes by its class.
    const emph = groups("exits-emphasis", 2, { 4: "Transparency" })[3]!;
    expect(rowWords(emph.rows[0]!, 3)).toBe("click 3: transparency, Transparency, on click, until the slide ends");
    const boomerang = groups("entrances", 4)[6]!;
    expect(boomerang.rows[0]!.effect).toBe("other entrance");
    expect(boomerang.rows[0]!.kind).toBe("in");
  });
});

describe("what the corpus's cases add", () => {
  it("a sequence a shape's click starts is its own group, never a click", () => {
    const t = caseTimeline("interactive-trigger");
    const names = shapeIndex([
      { id: "2", name: "Button", nodeType: "shape" },
      { id: "3", name: "Panel", nodeType: "shape" },
    ]);
    const m = timelineModel(t, names);
    expect(m.clicks).toBe(2);
    expect(m.interactive).toHaveLength(1);
    const seq = m.interactive[0]!;
    expect(seq.groups.every((g) => g.click === null)).toBe(true);
    expect(seq.groups.flatMap((g) => g.rows).length).toBe(t.interactive[0]!.steps.flat().length);
    // Named when the shape is on the slide, by id when it isn't.
    const who = t.interactive[0]!.trigger!;
    expect(seq.trigger).toBe(names.get(who)?.name ?? `#${who}`);
    expect(rowWords(seq.groups[0]!.rows[0]!, seq.groups[0]!.click)).not.toMatch(/click \d/);
    expect(slideMarks(t).interactive).toBe(1);
  });

  it("a deck's strings stay text of a bounded length, whatever they are", () => {
    const t = caseTimeline("hostile-strings");
    const long = "x".repeat(5000);
    const names = shapeIndex(t.steps.flat().flatMap((e) => (e.target === null ? [] : [{ id: e.target.spid, name: `<img src=x onerror=alert(1)>${long}`, nodeType: "shape" }])));
    const m = timelineModel(t, names);
    for (const r of m.groups.flatMap((g) => g.rows)) {
      expect(Array.from(r.name).length).toBeLessThanOrEqual(TIMELINE_CAPS.name);
      expect(r.effect.length).toBeLessThan(40);
    }
    expect(() => timelineModel(caseTimeline("over-nesting"))).not.toThrow();
    expect(timelineModel(caseTimeline("over-nesting")).approximate).toBe("too-deep");
  });

  it("a timeline past the cap lists the cap's worth and counts the rest", () => {
    const t = caseTimeline("interactive-trigger");
    const step = t.steps[1]!;
    const big: SlideTimeline = { ...t, steps: [[], ...Array.from({ length: 180 }, () => [...step, ...step])] };
    const m = timelineModel(big);
    const listed = m.groups.reduce((n, g) => n + g.rows.length, 0);
    expect(listed).toBe(TIMELINE_CAPS.rows);
    expect(m.more).toBe(180 * 2 * step.length + t.interactive[0]!.steps.flat().length - TIMELINE_CAPS.rows);
    expect(m.clicks).toBe(180);
    // No click is listed empty: the rail stops at the last click it has rows for.
    expect(m.groups.slice(1).every((g) => g.rows.length > 0)).toBe(true);
    expect(m.interactive).toEqual([]);
    // Asked for more, it lists more: here the rest, the sequence a shape starts last.
    const next = timelineModel(big, new Map(), 2 * TIMELINE_CAPS.rows);
    expect(next.more).toBe(0);
    expect(next.groups.length).toBe(181);
    expect(next.groups.reduce((n, g) => n + g.rows.length, 0)).toBe(360);
    expect(next.interactive).toHaveLength(1);
    const some = timelineModel(big, new Map(), TIMELINE_CAPS.rows + 10);
    expect(some.more).toBe(m.more - 10);
    expect(timelineModel(big, new Map(), -5).more).toBe(180 * 2 * step.length + t.interactive[0]!.steps.flat().length);
  });
});

describe("an effect the viewer plays as a fade", () => {
  const fallbacks = JSON.parse(fs.readFileSync(new URL("fallbacks.json", CORPUS), "utf8")) as { filters: { filter: string }[] };
  const base = caseTimeline("interactive-trigger").steps[1]![0]!;
  const withFilter = (filter: string): Effect => ({
    ...base,
    dur: 500,
    behaviours: [
      ...base.behaviours,
      { kind: "effect", filter, transition: "in", prLst: null, target: base.target, delay: 0, dur: 500, repeatCount: 1000, autoRev: false, accel: 0, decel: 0, additive: null, fill: null, attrs: [] },
    ],
  });
  const noteFor = (filter: string) => timelineModel({ steps: [[], [withFilter(filter)]], transition: null, interactive: [], builds: [], approximate: null }).groups[1]!.rows[0]!.note;

  it("says so on its row, for every filter `fallbacks.json` lists and no drawn one", () => {
    expect(fallbacks.filters.length).toBeGreaterThan(0);
    for (const f of fallbacks.filters) expect(noteFor(`${f.filter}(fromTop)`), f.filter).toBe(`plays as a fade (${f.filter})`);
    for (const drawn of ["wipe(left)", "circle(in)", "dissolve", "fade"]) expect(noteFor(drawn), drawn).toBeNull();
  });
});

describe("names", () => {
  it("an effect by the contract's name, its side as from or to", () => {
    const e = caseTimeline("interactive-trigger").steps[1]![0]!;
    const both = (x: Effect) => [effectLabel(x), sideLabel(x)];
    expect(both({ ...e, name: "fly-in", dir: "left", presetClass: "entr" })).toEqual(["fly-in", "from left"]);
    expect(both({ ...e, name: "wipe-out", dir: "top", presetClass: "exit" })).toEqual(["wipe-out", "to top"]);
    expect(both({ ...e, name: "spin", dir: null, presetClass: "emph" })).toEqual(["spin", ""]);
    expect(effectLabel({ ...e, name: "other", dir: null, presetClass: "emph" })).toBe("other emphasis");
    // A class the file made up is never shown.
    expect(effectLabel({ ...e, name: "other", dir: null, presetClass: "<b>constructor</b>" })).toBe("other");
    expect(effectLabel({ ...e, name: "other", dir: null, presetClass: "__proto__" })).toBe("other");
  });

  it("a transition by the ribbon's name; a direction the file made up is left out", () => {
    const tr = { kind: "push" as const, dir: "u", orient: null, dur: 500, advanceAfter: null, advanceOnClick: true, morph: null, element: "push" };
    expect(transitionName(tr)).toBe("push up");
    expect(transitionName({ ...tr, dir: "<script>" })).toBe("push");
    expect(transitionName({ ...tr, dir: "constructor" })).toBe("push");
    expect(transitionName({ ...tr, kind: "other", dir: null, element: "<script>" })).toBe("other");
    expect(transitionName({ ...tr, kind: "pull", dir: "d" })).toBe("uncover down");
    expect(transitionName({ ...tr, kind: "none", dir: null })).toBe("none");
  });

  it("times print short", () => {
    expect([0, 500, 2000, 1250, 1234.4, 60000, -5, NaN].map(seconds)).toEqual(["0s", "0.5s", "2s", "1.25s", "1.234s", "60s", "0s", ""]);
  });

  it("clips by character, one space for any run of white space", () => {
    expect(clip("  Title\n\t 1 ", 60)).toBe("Title 1");
    expect(clip("abcdef", 4)).toBe("abc…");
    expect(Array.from(clip("😀".repeat(100), 10)).length).toBe(10);
    expect(clip("x".repeat(1_000_000), 8)).toBe("xxxxxxx…");
    // Text past the first cut still shows as cut; trailing white space alone doesn't.
    expect(clip(`a${" ".repeat(300)}b`, 60)).toBe("a…");
    expect(clip(`${" ".repeat(300)}Title`, 60)).toBe("…");
    expect(clip(`Title${" ".repeat(300)}`, 60)).toBe("Title");
  });

  it("a thumbnail's tooltip: the transition, then the builds", () => {
    const base = { transition: null, morph: false, transitionDur: 0, advanceAfter: null, clicks: 0, effects: 0, interactive: 0 };
    expect(marksWords(base)).toEqual({ transition: "", builds: "" });
    expect(marksWords({ ...base, transition: "fade", transitionDur: 2000, advanceAfter: 3000 })).toEqual({ transition: "fade 2s, moves on by itself after 3s", builds: "" });
    expect(marksWords({ ...base, clicks: 1, effects: 1 }).builds).toBe("1 click");
    expect(marksWords({ ...base, clicks: 3, effects: 5 }).builds).toBe("3 clicks (5 effects)");
    expect(marksWords({ ...base, effects: 2 }).builds).toBe("2 effects as the slide opens");
    expect(marksWords({ ...base, clicks: 2, effects: 2, interactive: 1 }).builds).toBe("2 clicks, 1 shape with effects on a click");
    expect(marksTitle({ ...base, transition: "morph by object", morph: true, transitionDur: 1500, clicks: 2, effects: 2 })).toBe("morph by object 1.5s · 2 clicks");
    expect(marksTitle({ ...base, transition: "fade", transitionDur: 2000, clicks: 1, effects: 1 }, ", ")).toBe("fade 2s, 1 click");
    expect(marksTitle(base)).toBe("");
    expect(isAnimated(base)).toBe(false);
    expect(isAnimated({ ...base, advanceAfter: 1000 })).toBe(true);
    expect(isAnimated({ ...base, interactive: 1 })).toBe(true);
  });
});

describe("the slide's shapes by id", () => {
  /** A raw XML node as the renderer hands a group's members over. */
  interface Xml {
    localName: string;
    exists(): boolean;
    attr(n: string): string | undefined;
    child(n: string): Xml;
    children(n?: string): Xml[];
  }
  const none: Xml = { localName: "", exists: () => false, attr: () => undefined, child: () => none, children: () => [] };
  function xml(localName: string, attrs: Record<string, string> = {}, kids: Xml[] = []): Xml {
    return {
      localName,
      exists: () => true,
      attr: (n) => attrs[n],
      child: (n) => kids.find((k) => k.localName === n) ?? none,
      children: (n) => (n === undefined ? kids : kids.filter((k) => k.localName === n)),
    };
  }
  const member = (el: string, nv: string, id: string, name: string, kids: Xml[] = []) => xml(el, {}, [xml(nv, {}, [xml("cNvPr", { id, name })]), ...kids]);

  const nodes: NodeLike[] = [
    { id: "2", name: "  Title\n1 ", nodeType: "shape", textBody: { paragraphs: [{ runs: [{ text: "First " }, { text: "point" }] }, { runs: [] }] } },
    {
      id: "7",
      name: "Group 6",
      nodeType: "group",
      children: [
        member("sp", "nvSpPr", "8", "Inner A"),
        member("grpSp", "nvGrpSpPr", "9", "Nested", [xml("grpSpPr"), member("pic", "nvPicPr", "10", "Deep picture"), member("sp", "nvSpPr", "2", "Same id as the title")]),
        member("sp", "nvSpPr", "not-an-id", "Bad id"),
      ],
    },
    { id: "2", name: "Repeated", nodeType: "shape" },
    { id: "__proto__", name: "Hostile", nodeType: "shape" },
  ];

  it("names top-level shapes and group members, each by the shape it is drawn in", () => {
    const got = shapeIndex(nodes);
    expect([...got.keys()].sort()).toEqual(["10", "2", "7", "8", "9"]);
    expect(got.get("2")).toMatchObject({ name: "Title 1", top: "2", path: [] });
    expect(got.get("2")!.para(0)).toBe("First point");
    expect(got.get("2")!.para(1)).toBe("");
    expect(got.get("2")!.para(99)).toBe("");
    expect(got.get("8")).toMatchObject({ name: "Inner A", top: "7", path: [{ at: 0, of: 3 }] });
    expect(got.get("10")).toMatchObject({ name: "Deep picture", top: "7", path: [{ at: 1, of: 3 }, { at: 0, of: 2 }] });
    expect(got.get("7")!.para(0)).toBe("");
  });

  it("rows name a member by its own name and say where it is drawn", () => {
    const t = caseTimeline("interactive-trigger");
    const e = t.steps[1]![0]!;
    const aim = (spid: string): Effect => ({ ...e, target: { spid, bg: false, para: null } });
    const para: Effect = { ...e, target: { spid: "2", bg: false, para: [0, 0] } };
    const m = timelineModel({ ...t, interactive: [], steps: [[], [aim("10"), aim("404"), para, { ...e, target: null }]] }, shapeIndex(nodes));
    const rows = m.groups[1]!.rows;
    expect(rows.map((r) => [r.name, r.top, r.part, r.text])).toEqual([
      ["Deep picture", "7", "", ""],
      ["#404", null, "", ""],
      ["Title 1", "2", "¶1", "First point"],
      ["", null, "", ""],
    ]);
    expect(rowWords(rows[1]!, 1)).toContain("#404, not on this slide");
    expect(rowWords(rows[2]!, 1)).toContain("Title 1, paragraph 1 (“First point”)");
    expect(rowWords(rows[3]!, null)).toContain("no target");
  });

  it("is bounded and never throws on a model it can't read", () => {
    const many: NodeLike[] = Array.from({ length: TIMELINE_CAPS.shapes + 50 }, (_, i) => ({ id: String(i + 1), name: `S${i}`, nodeType: "shape" }));
    expect(shapeIndex(many).size).toBe(TIMELINE_CAPS.shapes);
    const bad = [{ id: "1", name: "G", nodeType: "group", children: [null, 5, { child: () => { throw new Error("no"); }, attr: () => undefined, exists: () => true, localName: "sp" }] }] as unknown as NodeLike[];
    expect(() => shapeIndex(bad)).not.toThrow();
  });
});

describe("a deck's marks, read a few slides at a time", async () => {
  const slides = (await corpus()).filter((s) => s.deck === "transitions");
  const parts = slides.map((s) => ({ slidePath: s.golden.part }));

  it("reads nearest the current slide first, stops at its budget, and goes on where it stopped", () => {
    const marks = new DeckMarks();
    const asked: number[] = [];
    let clock = 0;
    const timeline = (i: number) => {
      asked.push(i);
      clock += 4;
      return slides[i]!.timeline;
    };
    expect(marks.read(parts, 4, timeline, 10, () => clock)).toBe(true);
    // 4 ms a slide against 10 ms: three slides, then it yields.
    expect(asked).toEqual([4, 5, 3]);
    expect(marks.of(parts[4]!.slidePath)?.transition).toBe("push up");
    expect(marks.of(parts[0]!.slidePath)).toBeNull();
    while (marks.read(parts, 4, timeline, 10, () => clock)) clock += 100;
    expect([...asked].sort((a, b) => a - b)).toEqual(parts.map((_, i) => i));
    expect(marks.animated).toBe(true);
    expect(parts.map((p) => marks.of(p.slidePath)?.transition ?? null)).toEqual([null, "fade", "fade through black", "push", "push up", "wipe right", "cut", "checkerboard", "fade"]);
  });

  it("reads the whole deck from a place past its end", () => {
    const marks = new DeckMarks();
    expect(marks.read(parts, 99, (i) => slides[i]!.timeline, 1000)).toBe(false);
    expect(parts.every((p) => marks.of(p.slidePath) !== null)).toBe(true);
    expect(new DeckMarks().read([], 3, () => null, 10)).toBe(false);
  });

  it("always reads one slide a call, however small the budget", () => {
    const marks = new DeckMarks();
    let n = 0;
    while (marks.read(parts, 0, (i) => slides[i]!.timeline, 0, () => 5)) n += 1;
    expect(n).toBe(parts.length - 1);
  });

  it("forgets one slide, a whole deck, and a slide it can't read has no marks", () => {
    const marks = new DeckMarks();
    const none = [{ slidePath: "a" }, { slidePath: "b" }];
    expect(marks.read(none, 0, (i) => (i === 0 ? null : (() => { throw new Error("no"); })()), 50)).toBe(false);
    expect(marks.animated).toBe(false);
    expect(marks.of("a")).toMatchObject({ transition: null, clicks: 0 });
    marks.read(parts, 0, (i) => slides[i]!.timeline, 1000);
    expect(marks.animated).toBe(true);
    for (const p of parts) marks.forget(p.slidePath);
    marks.forget("never read");
    expect(marks.animated).toBe(false);
    expect(marks.of(parts[1]!.slidePath)).toBeNull();
    marks.read(parts, 0, (i) => slides[i]!.timeline, 1000);
    // A redrawn slide is read at once: the only animated slide, edited, never leaves the deck unanimated.
    const one = new DeckMarks();
    one.put("x", slides[1]!.timeline);
    expect(one.animated).toBe(true);
    one.put("x", slides[1]!.timeline);
    expect(one.animated).toBe(true);
    one.put("x", slides[0]!.timeline);
    expect(one.animated).toBe(false);
    one.put("x", null);
    expect(one.of("x")).toMatchObject({ clicks: 0 });
    marks.reset();
    expect(marks.animated).toBe(false);
    expect(marks.of(parts[1]!.slidePath)).toBeNull();
  });
});
