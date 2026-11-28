import { describe, expect, it } from "vitest";
import {
  ARRIVE_FROM,
  fadeFrames,
  HOLD_MS,
  holdAt,
  holdFrames,
  LEAVE_BY,
  MORPH_EASING,
  MORPH_PLAY_CAPS,
  morphKeyframes,
  morphClock,
  pathFrames,
  planMorph,
  playMorph,
  scaleOf,
  shapeBox,
  shortTurn,
  transformTurn,
  translateOf,
  turnOf,
  type MorphBox,
  type MorphView,
  type ShapeStyle,
} from "./pptxMorph";
import type { MorphPairs } from "./pptxMorphPairs";
import type { TaggedSlide } from "./pptxTag";

/**
 * The pure half of Morph: which shape does what, the clock, the path an
 * element plays and its bounds. How it looks is checked live against
 * PowerPoint's own film (the study decks `v5-m2`…`v5-m7`, `v5-t4`).
 */

const v = (id: string, shown = true, sig = "s"): MorphView => ({ id, shown, sig });
const pairs = (p: [string, string, "name" | "look" | "kind"][], leave: string[] = [], arrive: string[] = []): MorphPairs => ({
  pairs: p.map(([from, to, by]) => ({ from, to, by })),
  leave,
  arrive,
});

describe("morphClock", () => {
  // PowerPoint's film of `v5-m2`'s 2 s Morph: a paired shape's share of its way
  // against the share of the duration.
  const film: [number, number][] = [
    [0.028, 0.01], [0.077, 0.056], [0.127, 0.129], [0.176, 0.216], [0.226, 0.309], [0.275, 0.403], [0.324, 0.494],
    [0.374, 0.579], [0.424, 0.655], [0.474, 0.723], [0.523, 0.783], [0.572, 0.833], [0.622, 0.876], [0.671, 0.911],
    [0.721, 0.939], [0.77, 0.961], [0.819, 0.978], [0.869, 0.989], [0.919, 0.996], [0.969, 0.999],
  ];

  it("is the film's clock within 0.003", () => {
    for (const [tau, p] of film) expect(Math.abs(morphClock(tau) - p)).toBeLessThan(0.003);
  });

  it("starts at 0, ends at 1, and holds past either end", () => {
    expect(morphClock(0)).toBe(0);
    expect(morphClock(1)).toBe(1);
    expect(morphClock(-3)).toBe(0);
    expect(morphClock(7)).toBe(1);
    expect(morphClock(Number.NaN)).toBe(0);
  });

  it("is the easing the animations play", () => {
    expect(MORPH_EASING).toBe("cubic-bezier(0.218, 0.056, 0.369, 1.028)");
  });
});

describe("shortTurn", () => {
  it("takes the short way", () => {
    // The film's `Turn`: 0 to 270 degrees goes through -30 and -65 to -90.
    expect(shortTurn(0, 270)).toBe(-90);
    expect(shortTurn(270, 0)).toBe(90);
    expect(shortTurn(10, 350)).toBe(-20);
    expect(shortTurn(-170, 170)).toBe(-20);
    expect(shortTurn(0, 720 + 45)).toBe(45);
  });

  it("goes the positive way at exactly half a circle, and nowhere on hostile numbers", () => {
    expect(shortTurn(0, 180)).toBe(180);
    expect(shortTurn(0, -180)).toBe(180);
    expect(shortTurn(0, Number.NaN)).toBe(0);
    expect(shortTurn(Number.POSITIVE_INFINITY, 0)).toBe(0);
  });
});

describe("planMorph", () => {
  it("moves pairs, fades the rest, and keeps the incoming slide's order for pairs", () => {
    const plan = planMorph([v("1"), v("2"), v("3")], [v("12"), v("11"), v("14")], pairs([["1", "11", "look"], ["2", "12", "kind"]], ["3"], ["14"]))!;
    expect(plan.moves).toEqual([
      { from: "2", to: "12", cross: false },
      { from: "1", to: "11", cross: false },
    ]);
    expect(plan.leave).toEqual([{ id: "3", above: "12" }]);
    expect(plan.arrive).toEqual(["14"]);
  });

  it("puts a leaving shape just above the pair drawn before it (below every incoming shape when none is)", () => {
    const plan = planMorph([v("a"), v("b"), v("c"), v("d")], [v("B"), v("D")], pairs([["b", "B", "look"], ["d", "D", "look"]], ["a", "c"]))!;
    expect(plan.leave).toEqual([
      { id: "a", above: null },
      { id: "c", above: "B" },
    ]);
  });

  it("cross-fades a `!!` pair only where the drawings differ", () => {
    const plan = planMorph([v("1", true, "rect"), v("2", true, "rect")], [v("11", true, "ellipse"), v("12", true, "rect")], pairs([["1", "11", "name"], ["2", "12", "name"]]))!;
    expect(plan.moves.map((m) => m.cross)).toEqual([true, false]);
    // A pair by look or kind is one drawing whatever the signatures say.
    const same = planMorph([v("1", true, "a")], [v("11", true, "b")], pairs([["1", "11", "kind"]]))!;
    expect(same.moves[0]!.cross).toBe(false);
  });

  it("treats a pair with a hidden end as no pair: the end on screen fades, the hidden one stays hidden", () => {
    const plan = planMorph([v("1", false), v("2")], [v("11"), v("12", false), v("13")], pairs([["1", "11", "look"], ["2", "12", "look"]], [], ["13"]));
    // No pair is left to move: the stage fades the slide.
    expect(plan).toBeNull();
    const withPair = planMorph([v("1", false), v("2"), v("3")], [v("11"), v("12", false), v("13")], pairs([["1", "11", "look"], ["2", "12", "look"], ["3", "13", "look"]]))!;
    expect(withPair.moves).toEqual([{ from: "3", to: "13", cross: false }]);
    expect(withPair.leave).toEqual([{ id: "2", above: null }]);
    expect(withPair.arrive).toEqual(["11"]);
  });

  it("treats a pair with an end that isn't drawn as no pair, and never throws on ids it doesn't know", () => {
    const plan = planMorph([v("1"), v("2")], [v("11"), v("12")], pairs([["1", "11", "look"], ["2", "99", "look"], ["98", "12", "look"]], ["77"], ["66"]))!;
    expect(plan.moves).toEqual([{ from: "1", to: "11", cross: false }]);
    expect(plan.leave).toEqual([{ id: "2", above: "11" }]);
    expect(plan.arrive).toEqual(["12"]);
  });

  it("pairs a shape once, whatever the pairs repeat", () => {
    const plan = planMorph([v("1"), v("2")], [v("11")], pairs([["1", "11", "look"], ["2", "11", "look"], ["1", "11", "look"]]))!;
    expect(plan.moves).toEqual([{ from: "1", to: "11", cross: false }]);
    expect(plan.leave).toEqual([{ id: "2", above: "11" }]);
  });

  it("fades shapes the pairs don't name", () => {
    const plan = planMorph([v("1"), v("5")], [v("11"), v("15")], pairs([["1", "11", "look"]]))!;
    expect(plan.leave.map((l) => l.id)).toEqual(["5"]);
    expect(plan.arrive).toEqual(["15"]);
  });

  it("is null with nothing to pair and past the cap", () => {
    expect(planMorph([v("1")], [v("2")], pairs([], ["1"], ["2"]))).toBeNull();
    const n = MORPH_PLAY_CAPS.shapes;
    const from = Array.from({ length: n }, (_, i) => v(`f${i}`));
    const to = [v("t0"), v("t1")];
    expect(planMorph(from, to, pairs([["f0", "t0", "look"]]))).toBeNull();
    expect(planMorph(from.slice(0, n - 2), to, pairs([["f0", "t0", "look"]]))).not.toBeNull();
  });
});

const style = (o: Partial<ShapeStyle>): ShapeStyle => ({ left: "0px", top: "0px", width: "100px", height: "50px", translate: "", scale: "", rotate: "", transform: "", ...o });

describe("shapeBox", () => {
  it("is the layout box moved, grown and turned by what the state holds", () => {
    expect(shapeBox(style({ left: "10px", top: "20px", width: "100px", height: "50px" }))).toEqual({ cx: 60, cy: 45, w: 100, h: 50, turn: 0 });
    expect(shapeBox(style({ translate: "5px -7px", scale: "1.5 2", rotate: "30deg", transform: "rotate(270deg) scaleX(-1)" }))).toEqual({ cx: 55, cy: 18, w: 150, h: 100, turn: 300 });
    expect(shapeBox(style({ rotate: "0.25turn" }))!.turn).toBe(90);
  });

  it("is null without a px layout box, and bounded on hostile numbers", () => {
    expect(shapeBox(style({ left: "auto" }))).toBeNull();
    expect(shapeBox(style({ width: "-5px" }))).toBeNull();
    const b = shapeBox(style({ left: "1e300px", scale: "1e9 NaN", rotate: "1e300deg" }))!;
    expect(b.cx).toBe(1e5);
    expect(b.w).toBe(100 * 1000);
    expect(b.h).toBe(50);
    expect(Math.abs(b.turn)).toBeLessThanOrEqual(1e6);
  });

  it("reads the individual properties as the browser writes them", () => {
    expect(translateOf("")).toEqual([0, 0]);
    expect(translateOf("none")).toEqual([0, 0]);
    expect(translateOf("12px")).toEqual([12, 0]);
    expect(translateOf("1.5px -2px")).toEqual([1.5, -2]);
    expect(translateOf("10%")).toBeNull();
    expect(scaleOf("2")).toEqual([2, 2]);
    expect(scaleOf("none")).toEqual([1, 1]);
    expect(turnOf("-45deg")).toBe(-45);
    expect(turnOf("bogus")).toBe(0);
    expect(transformTurn("rotate(90deg) rotate(-30deg) scaleY(-1)")).toBe(60);
  });
});

describe("pathFrames", () => {
  const A: MorphBox = { cx: 100, cy: 100, w: 200, h: 100, turn: 0 };
  const B: MorphBox = { cx: 700, cy: 400, w: 400, h: 200, turn: 270 };

  it("plays a box element's layout box from the outgoing box to its own", () => {
    const own = style({ left: "500px", top: "300px", width: "400px", height: "200px" });
    const [f0, f1] = pathFrames("box", own, A, B, 0, "end")!;
    expect(f0).toEqual({ left: "0px", top: "50px", width: "200px", height: "100px" });
    expect(f1).toEqual({ left: "500px", top: "300px", width: "400px", height: "200px" });
  });

  it("keeps an element's own translate out of its layout box", () => {
    const own = style({ left: "490px", top: "300px", width: "400px", height: "200px", translate: "10px 0px" });
    const [f0, f1] = pathFrames("box", own, A, B, 0, "end")!;
    expect(f0.left).toBe("-10px");
    expect(f1.left).toBe("490px");
  });

  it("plays a whole element on translate and scale", () => {
    const own = style({ left: "500px", top: "300px", width: "400px", height: "200px" });
    const [f0, f1] = pathFrames("whole", own, A, B, 0, "end")!;
    expect(f0).toEqual({ translate: "-600px -300px", scale: "0.5 0.5" });
    expect(f1).toEqual({ translate: "0px 0px", scale: "1 1" });
  });

  it("turns the short way and lands on the element's own rotate, whole circles dropped", () => {
    // The incoming shape stands at 270 through its own transform.
    const own = style({ left: "500px", top: "300px", width: "400px", height: "200px", transform: "rotate(270deg)" });
    const turn = shortTurn(A.turn, B.turn);
    const [f0, f1] = pathFrames("box", own, A, B, turn, "end")!;
    // Shown at 270 + 90 = 0 at the start, 270 + 0 at the end.
    expect(f0.rotate).toBe("90deg");
    expect(f1.rotate).toBe("0deg");
    // An outgoing copy stands on its own angle at the start.
    const copy = style({ rotate: "10deg" });
    const [c0, c1] = pathFrames("whole", copy, { ...A, turn: 10 }, B, shortTurn(10, 270), "start")!;
    expect(c0.rotate).toBe("10deg");
    expect(c1.rotate).toBe("-90deg");
  });

  it("bounds what a file can push to the screen", () => {
    const huge: MorphBox = { cx: 1e300, cy: -1e300, w: 1e300, h: 0, turn: 0 };
    const [f0] = pathFrames("whole", style({}), huge, B, 0, "end")!;
    expect(f0.translate).toBe("100000px -100000px");
    expect(f0.scale).toBe("1000 0.001");
    expect(pathFrames("box", style({ width: "auto" }), A, B, 0, "end")).toBeNull();
    expect(pathFrames("box", style({ translate: "3em" }), A, B, 0, "end")).toBeNull();
  });
});

describe("fadeFrames", () => {
  it("fades a leaving shape out by p = 1/3 and an arriving one in from p = 2/3, as the film does", () => {
    expect(fadeFrames("leave", 0.8)).toEqual([
      { offset: 0, opacity: 0.8 },
      { offset: LEAVE_BY, opacity: 0 },
      { offset: 1, opacity: 0 },
    ]);
    expect(fadeFrames("arrive", 1)).toEqual([
      { offset: 0, opacity: 0 },
      { offset: ARRIVE_FROM, opacity: 0 },
      { offset: 1, opacity: 1 },
    ]);
    // The last frame of anything that stays is its own opacity.
    expect(fadeFrames("in", 0.5).at(-1)).toEqual({ offset: 1, opacity: 0.5 });
    expect(fadeFrames("out", Number.NaN)[0]).toEqual({ offset: 0, opacity: 1 });
  });
});

describe("holdFrames", () => {
  it("reaches the last values at h and holds them, the offsets in between scaled", () => {
    expect(holdFrames([{ opacity: 1 }, { offset: 1 / 3, opacity: 0 }, { opacity: 0.5 }], 0.9)).toEqual([
      { opacity: 1, offset: 0 },
      { opacity: 0, offset: 0.3 },
      { opacity: 0.5, offset: 0.9 },
      { opacity: 0.5, offset: 1 },
    ]);
  });

  it("switches what `end` names at h, and only for the hold", () => {
    expect(holdFrames([{ mixBlendMode: "plus-lighter", opacity: 0 }, { mixBlendMode: "plus-lighter", opacity: 1 }], 0.99, { mixBlendMode: "normal" })).toEqual([
      { mixBlendMode: "plus-lighter", opacity: 0, offset: 0 },
      { mixBlendMode: "plus-lighter", opacity: 1, offset: 0.99 },
      { mixBlendMode: "normal", opacity: 1, offset: 0.99 },
      { mixBlendMode: "normal", opacity: 1, offset: 1 },
    ]);
    expect(holdFrames([], 0.9)).toEqual([]);
  });
});

describe("morphKeyframes", () => {
  it("moves opacity and translate onto the properties the element reads", () => {
    expect(morphKeyframes([{ offset: 0, opacity: 0.5, translate: "3px -4px", left: "1px" }, { offset: 1, opacity: 1, translate: "none" }])).toEqual([
      { offset: 0, left: "1px", "--pptx-mo": "0.5", "--pptx-mx": "3", "--pptx-my": "-4" },
      { offset: 1, "--pptx-mo": "1", "--pptx-mx": "0", "--pptx-my": "0" },
    ]);
    expect(morphKeyframes([{ translate: "7px" }])).toEqual([{ "--pptx-mx": "7", "--pptx-my": "0" }]);
  });
});

describe("holdAt", () => {
  it("holds at least the last HOLD_MS, reaching the end at most 0.01 % sooner (10 % for a Morph of a few ms)", () => {
    for (const dur of [500, 1500, 2000, 4000, 20000]) {
      const h = holdAt(dur);
      expect(h).toBeLessThanOrEqual(0.9999);
      expect(morphClock(1 - HOLD_MS / dur)).toBeGreaterThanOrEqual(h);
    }
    expect(holdAt(2000)).toBe(0.9999);
    expect(holdAt(5)).toBe(0.9);
    expect(holdAt(Number.NaN)).toBe(0.9);
  });
});

describe("playMorph", () => {
  const tagged: TaggedSlide = { shapes: new Map(), fellBack: false, paraMismatches: 0 };
  const side = { el: {} as HTMLElement, tagged };

  it("is null where nothing can play (no duration, no Web Animations)", () => {
    expect(playMorph(side, side, pairs([]), { w: 100, h: 100, dur: 0 })).toBeNull();
    expect(playMorph(side, side, pairs([]), { w: 100, h: 100, dur: 2000 })).toBeNull();
    expect(playMorph(side, side, pairs([]), { w: 100, h: 100, dur: Number.NaN })).toBeNull();
  });
});
