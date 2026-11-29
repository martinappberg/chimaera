import { describe, expect, it } from "vitest";
import type { Transition, TransitionKind } from "./pptxTiming";
import { BOX_EDGE, fieldShare, GROW_EDGE } from "./pptxMotion";
import { pathShare, playTransition, TRANSITION_MAX_FRAMES, transitionPlan, transitionPlayed, TRANSITION_MAX_MS, type TransitionTrack } from "./pptxTransition";
import { barSamples, DISSOLVE_FADE, dissolveStarts } from "./pptxTransitionPatterns";

/**
 * The transition plans against what PowerPoint's own films showed
 * (`v5-t1` to `v5-t5`, `v6-t1` to `v6-t3`, read frame by frame; a film's
 * start is fitted, its px are 1920 to the slide's width): each plan's keyframes
 * are sampled here as an engine would (offsets, per-frame easing, two
 * frames at one offset) and compared with the film's measured numbers.
 */

const tr = (kind: TransitionKind, more: Partial<Transition> = {}): Transition => ({
  kind, dir: null, orient: null, dur: 2000, advanceAfter: null, advanceOnClick: true, morph: null, element: kind, ...more,
});
const W = 1280;
const H = 720;

// --- sampling keyframes ---------------------------------------------------------

function bezier(x1: number, y1: number, x2: number, y2: number): (x: number) => number {
  return (x) => {
    let t = x;
    for (let i = 0; i < 40; i++) {
      const bx = 3 * (1 - t) ** 2 * t * x1 + 3 * (1 - t) * t * t * x2 + t ** 3 - x;
      const dx = 3 * (1 - t) ** 2 * x1 + 6 * (1 - t) * t * (x2 - x1) + 3 * t * t * (1 - x2);
      t = Math.min(1, Math.max(0, t - bx / (Math.abs(dx) < 1e-9 ? 1e-9 : dx)));
    }
    return 3 * (1 - t) ** 2 * t * y1 + 3 * (1 - t) * t * t * y2 + t ** 3;
  };
}
function ease(e: unknown): (x: number) => number {
  if (e === undefined || e === "linear") return (x) => x;
  if (e === "step-end") return (x) => (x >= 1 ? 1 : 0);
  const m = /^cubic-bezier\(([^)]*)\)$/.exec(String(e));
  if (m === null) throw new Error(`easing ${String(e)}`);
  const [a, b, c, d] = m[1]!.split(",").map(Number);
  return bezier(a!, b!, c!, d!);
}
/** Frames with their offsets filled in as Web Animations spaces them. */
function spaced(frames: Keyframe[]): (Keyframe & { offset: number })[] {
  const n = frames.length;
  return frames.map((f, i) => ({ ...f, offset: typeof f.offset === "number" ? f.offset : n === 1 ? 1 : i / (n - 1) }));
}
/** A property's value at `tau`: numbers (and `Xpx Ypx` lists) interpolated, anything else discrete. */
function sample(track: TransitionTrack, prop: string, tau: number): string | number {
  const fs = spaced(track.frames).filter((f) => f[prop] !== undefined);
  if (tau >= 1) return fs[fs.length - 1]![prop] as string | number;
  let i = 0;
  while (i < fs.length - 2 && fs[i + 1]!.offset <= tau) i++;
  const a = fs[i]!;
  const b = fs[i + 1] ?? a;
  const span = b.offset - a.offset;
  const x = span <= 0 ? 1 : ease(a.easing)((tau - a.offset) / span);
  const va = a[prop];
  const vb = b[prop];
  if (typeof va === "number" && typeof vb === "number") return va + (vb - va) * x;
  const na = nums(String(va));
  const nb = nums(String(vb));
  if (na.length > 0 && na.length === nb.length && String(va).replace(/-?[\d.]+/g, "#") === String(vb).replace(/-?[\d.]+/g, "#")) {
    let k = 0;
    return String(va).replace(/-?[\d.]+/g, () => {
      const v = na[k]! + (nb[k]! - na[k]!) * x;
      k++;
      return String(v);
    });
  }
  return x < 0.5 ? (va as string) : (vb as string);
}
const nums = (s: string): number[] => (s.match(/-?[\d.]+/g) ?? []).map(Number);
const track = (plan: TransitionTrack[] | null, target: TransitionTrack["target"]): TransitionTrack => {
  const t = plan?.find((p) => p.target === target);
  if (t === undefined) throw new Error(`no ${target} track`);
  return t;
};
const xy = (v: string | number): [number, number] => {
  const [x, y] = nums(String(v));
  return [x!, y!];
};

/** How much of the incoming slide a mask shows at (x, y), from the plan's
 *  own layers: each gradient's stops, its box at `tau`, composited. */
function maskAt(t: TransitionTrack, tau: number, x: number, y: number): number {
  if (sample(t, "maskImage", tau) === "none") return 1;
  const images = String(sample(t, "maskImage", Math.min(tau, 0.999999))).split(/,\s*(?=linear-gradient)/);
  const pos = nums(String(sample(t, "maskPosition", tau)));
  const size = nums(String(sample(t, "maskSize", tau)));
  const ops = String(t.frames[0]!.maskComposite).split(",").map((s) => s.trim());
  const alphas = images.map((img, i) => {
    const [px, py, sw, sh] = [pos[2 * i]!, pos[2 * i + 1]!, size[2 * i]!, size[2 * i + 1]!];
    if (x < px || x >= px + sw || y < py || y >= py + sh) return 0;
    const to = /^linear-gradient\(to (\w+)/.exec(img)?.[1];
    if (to === undefined) return 1;
    const s = to === "right" ? x - px : to === "left" ? px + sw - x : to === "bottom" ? y - py : py + sh - y;
    const stops = [...img.matchAll(/rgba\(0,0,0,([\d.]+)\) (-?[\d.]+)px/g)].map((m) => [Number(m[2]), Number(m[1])] as const);
    if (s <= stops[0]![0]) return stops[0]![1];
    for (let k = 1; k < stops.length; k++) if (s <= stops[k]![0]) {
      const [s0, a0] = stops[k - 1]!;
      const [s1, a1] = stops[k]!;
      return a0 + ((a1 - a0) * (s - s0)) / (s1 - s0);
    }
    return stops[stops.length - 1]![1];
  });
  // Bottom layer first, each composited onto what lies below it.
  let acc = alphas[alphas.length - 1]!;
  for (let i = alphas.length - 2; i >= 0; i--) {
    const a = alphas[i]!;
    acc = ops[i] === "exclude" ? a * (1 - acc) + acc * (1 - a) : a + acc * (1 - a);
  }
  return acc;
}

const smoothstep = (x: number) => {
  const c = Math.min(1, Math.max(0, x));
  return c * c * (3 - 2 * c);
};

// --- tests ----------------------------------------------------------------------

const KINDS: TransitionKind[] = [
  "none", "fade", "fade-black", "cut", "cut-black", "blinds", "checker", "circle", "comb", "cover", "diamond", "dissolve", "newsflash",
  "plus", "pull", "push", "random", "randomBar", "split", "strips", "wedge", "wheel", "wipe", "zoom", "morph", "other",
];

describe("the contract's played-as-a-fade list (fixtures/pptx-timing/fallbacks.json)", () => {
  type NodeFs = { readFileSync(path: URL): Uint8Array };
  const fs = (globalThis as unknown as { process: { getBuiltinModule(id: "node:fs"): NodeFs } }).process.getBuiltinModule("node:fs");
  const file = JSON.parse(new TextDecoder().decode(fs.readFileSync(new URL("./fixtures/pptx-timing/fallbacks.json", import.meta.url)))) as {
    transitions: { kind: string; reason: string }[];
  };
  const listed = file.transitions.map((t) => t.kind);

  it("lists exactly the kinds that play as a fade, each with a reason", () => {
    const fades = KINDS.filter((k) => transitionPlayed(tr(k)).as === "fade");
    expect([...listed].sort()).toEqual([...fades].sort());
    for (const t of file.transitions) expect(t.reason.length, t.kind).toBeGreaterThan(20);
    expect(new Set(listed).size).toBe(listed.length);
  });

  it("cuts none and cut; draws the rest; a fade's note is plain and names PowerPoint's kind", () => {
    expect(transitionPlayed(tr("none"))).toEqual({ as: "cut", note: null });
    expect(transitionPlayed(tr("cut"))).toEqual({ as: "cut", note: null });
    for (const k of ["fade", "fade-black", "cut-black", "push", "wipe", "cover", "pull", "split", "circle", "diamond", "plus", "zoom", "strips", "wedge", "wheel", "dissolve", "randomBar", "comb", "newsflash"] as const) {
      expect(transitionPlayed(tr(k))).toEqual({ as: "motion", note: null });
    }
    expect(transitionPlayed(tr("blinds")).note).toBe("this slide's blinds transition plays as a fade");
    expect(transitionPlayed(tr("checker")).note).toBe("this slide's checkerboard transition plays as a fade");
    // A file's own element name never reaches the note.
    expect(transitionPlayed(tr("other", { element: "<b>vortex</b>" })).note).toBe("this slide's transition plays as a fade");
  });
});

describe("transitionPlan, against PowerPoint's films", () => {
  it("fade: the incoming slide on smoothstep over 1–99% (v5-t1 fade from 1.021 s: share 0.068 at 1.353 s, 0.444 at 1.947, 0.743 at 2.343)", () => {
    const to = track(transitionPlan(tr("fade"), W, H), "to");
    expect(sample(to, "opacity", 0)).toBe(0);
    expect(sample(to, "opacity", 1)).toBe(1);
    expect(sample(to, "opacity", 0.5)).toBeCloseTo(0.5, 6);
    for (const [t, film] of [[1.353, 0.068], [1.947, 0.444], [2.343, 0.743]] as const) {
      const tau = (t - 1.021) / 2;
      expect(sample(to, "opacity", tau)).toBeCloseTo(smoothstep((tau - 0.01) / 0.98), 4);
      expect(Math.abs((sample(to, "opacity", tau) as number) - film)).toBeLessThan(0.02);
    }
  });

  it("fade through black: out by 48.5%, black to 51.5%, in by 99%; the black gone on the last frame", () => {
    const plan = transitionPlan(tr("fade-black"), W, H);
    const [from, to, black] = [track(plan, "from"), track(plan, "to"), track(plan, "black")];
    expect(sample(from, "opacity", 0)).toBe(1);
    expect(sample(from, "opacity", 0.25)).toBeCloseTo(1 - smoothstep((0.25 - 0.01) / 0.475), 4);
    expect(sample(from, "opacity", 0.49)).toBe(0);
    expect(sample(to, "opacity", 0.51)).toBe(0);
    expect(sample(to, "opacity", 0.75)).toBeCloseTo(smoothstep((0.75 - 0.515) / 0.475), 4);
    expect(sample(to, "opacity", 1)).toBe(1);
    expect(sample(black, "opacity", 0.5)).toBe(1);
    expect(sample(black, "opacity", 1)).toBe(0);
    expect((sample(black, "zIndex", 0.5) as number) < (sample(from, "zIndex", 0.5) as number)).toBe(true);
  });

  it("cut through black: the outgoing slide for the first half, black for the second (v5-t1: 1.02 s and 0.99 s of a 2 s; v5-t5: 0.26 s of 0.5, 2.01 s of 4)", () => {
    const plan = transitionPlan(tr("cut-black"), W, H);
    const [from, to] = [track(plan, "from"), track(plan, "to")];
    expect(sample(from, "visibility", 0.499)).toBe("visible");
    expect(sample(from, "visibility", 0.5)).toBe("hidden");
    expect(sample(to, "opacity", 0.999)).toBe(0);
    expect(sample(to, "opacity", 1)).toBe(1);
  });

  it("push: both slides together, even acceleration then deceleration (v5-t1 push left: 0.125 at a quarter, 0.875 at three quarters)", () => {
    for (const [dir, v] of [[null, [-1, 0]], ["l", [-1, 0]], ["r", [1, 0]], ["u", [0, -1]], ["d", [0, 1]]] as const) {
      const plan = transitionPlan(tr("push", { dir }), W, H);
      const [from, to] = [track(plan, "from"), track(plan, "to")];
      for (const [tau, p] of [[0, 0], [0.25, 0.125], [0.5, 0.5], [0.75, 0.875], [1, 1]] as const) {
        const f = xy(sample(from, "translate", tau));
        const t = xy(sample(to, "translate", tau));
        expect(f[0]).toBeCloseTo(v[0] * W * p, 1);
        expect(f[1]).toBeCloseTo(v[1] * H * p, 1);
        // The incoming slide's edge stays on the outgoing one's.
        expect(t[0] - f[0]).toBeCloseTo(-v[0] * W, 1);
        expect(t[1] - f[1]).toBeCloseTo(-v[1] * H, 1);
      }
      expect(sample(from, "visibility", 0.5)).toBe("visible");
    }
  });

  it("cover: only the incoming slide moves, on the film's path, shaded until its last frame", () => {
    const plan = transitionPlan(tr("cover"), W, H);
    const [from, to, shade] = [track(plan, "from"), track(plan, "to"), track(plan, "shade")];
    expect(from.frames.some((f) => "translate" in f)).toBe(false);
    expect(xy(sample(to, "translate", 0))).toEqual([W, 0]);
    // v5-t2 cover left: 1036.7 of 1920 px in at 2.047 s, 0.4975 of the time from its start.
    expect(1 - xy(sample(to, "translate", 0.4975))[0] / W).toBeCloseTo(1036.7 / 1920, 2);
    expect(xy(sample(to, "translate", 1))).toEqual([0, 0]);
    expect(sample(shade, "translate", 0.3)).toBe(sample(to, "translate", 0.3));
    expect(sample(shade, "opacity", 0.999)).toBe(1);
    expect(sample(shade, "opacity", 1)).toBe(0);
    expect((sample(shade, "zIndex", 0.5) as number) > (sample(to, "zIndex", 0.5) as number)).toBe(true);
    // Vertical and diagonal moves have their own paths.
    expect(xy(sample(track(transitionPlan(tr("cover", { dir: "u" }), W, H), "to"), "translate", 0))).toEqual([0, H]);
    const rd = track(transitionPlan(tr("cover", { dir: "rd" }), W, H), "to");
    expect(xy(sample(rd, "translate", 0))).toEqual([-W, -H]);
    // v5-t2 cover right-down, from 16.397 s: 0.4500 of the way at 16.897 s.
    const [x, y] = xy(sample(rd, "translate", (16.897 - 16.397) / 2));
    expect(Math.abs(1 + x / W - 0.45)).toBeLessThan(0.004);
    expect(Math.abs(1 + y / H - 0.4531)).toBeLessThan(0.004);
  });

  it("uncover: only the outgoing slide moves, off the incoming one", () => {
    const plan = transitionPlan(tr("pull", { dir: "u" }), W, H);
    const [from, to] = [track(plan, "from"), track(plan, "to")];
    expect(to.frames.some((f) => "translate" in f)).toBe(false);
    expect(xy(sample(from, "translate", 0))).toEqual([0, 0]);
    expect(xy(sample(from, "translate", 1))).toEqual([0, -H]);
    expect((sample(from, "zIndex", 0.5) as number) > (sample(to, "zIndex", 0.5) as number)).toBe(true);
    // The diagonal is gone at 46% of the time (v5-t2 uncover left-up).
    const lu = track(transitionPlan(tr("pull", { dir: "lu" }), W, H), "from");
    expect(xy(sample(lu, "translate", 0.47))).toEqual([-W, -H]);
  });

  it("the paths' tables: monotone, 0 to 1", () => {
    for (const t of ["coverH", "coverV", "coverDiagX", "coverDiagY", "uncoverH", "uncoverV", "uncoverDiagX", "uncoverDiagY"] as const) {
      let last = 0;
      for (let i = 0; i <= 200; i++) {
        const p = pathShare(t, i / 200);
        expect(p).toBeGreaterThanOrEqual(last);
        last = p;
      }
      expect(pathShare(t, 0)).toBe(0);
      expect(pathShare(t, 1)).toBe(1);
      expect(pathShare(t, Number.NaN)).toBe(0);
    }
  });

  it("wipe: a smoothstep edge 0.983 slide wide, its centre from -0.5 to 1.5 at constant speed (v5-t1, v5-t5)", () => {
    for (const dir of ["l", "r", "u", "d"] as const) {
      const to = track(transitionPlan(tr("wipe", { dir }), W, H), "to");
      const L = dir === "l" || dir === "r" ? W : H;
      // A point `u` from the side the wipe starts on.
      const at = (u: number) => (dir === "l" ? [W - u, H / 2] : dir === "r" ? [u, H / 2] : dir === "u" ? [W / 2, H - u] : [W / 2, u]) as [number, number];
      for (const tau of [0, 0.1, 0.25, 0.5, 0.75, 0.9, 1]) {
        for (const f of [0.001, 0.25, 0.5, 0.75, 0.999]) {
          const want = smoothstep(((-0.5 + 2 * tau) - f) / 0.983 + 0.5);
          expect(Math.abs(maskAt(to, tau, ...at(f * L)) - want), `${dir} tau ${tau} at ${f}`).toBeLessThan(0.004);
        }
      }
    }
  });

  it("split: the wipe's edge on each half, out from the centre or in from the edges (v5-t2: 0.492 wide, centre -0.25 to 0.75)", () => {
    for (const orient of [null, "vert"]) for (const dir of [null, "in"]) {
      const to = track(transitionPlan(tr("split", { orient, dir }), W, H), "to");
      const L = orient === "vert" ? W : H;
      const at = (u: number, side: 1 | -1) => (orient === "vert" ? [W / 2 + side * u, H / 3] : [W / 3, H / 2 + side * u]) as [number, number];
      for (const tau of [0, 0.2, 0.5, 0.8, 1]) {
        for (const f of [0.0005, 0.1, 0.25, 0.4, 0.4995]) {
          // `f`: from the centre line, in slide lengths.
          const c = -0.25 + tau;
          const want = dir === "in" ? smoothstep((c - (0.5 - f)) / 0.4915 + 0.5) : smoothstep((c - f) / 0.4915 + 0.5);
          for (const side of [1, -1] as const) expect(Math.abs(maskAt(to, tau, ...at(f * L, side)) - want), `${orient} ${dir} tau ${tau} at ${f} ${side}`).toBeLessThan(0.004);
        }
      }
    }
  });

  it("every track's last frame is the landed picture", () => {
    for (const k of KINDS) for (const dir of [null, "l", "u", "rd", "in"]) {
      const plan = transitionPlan(tr(k, { dir }), W, H);
      if (plan === null) continue;
      for (const t of plan) {
        const last = spaced(t.frames).filter((f) => f.offset === 1).pop()!;
        if (t.target === "to") {
          if (last.opacity !== undefined) expect(last.opacity).toBe(1);
          if (last.translate !== undefined) expect(xy(last.translate as string)).toEqual([0, 0]);
          if (last.maskImage !== undefined) expect(last.maskImage).toBe("none");
          if (last.scale !== undefined) expect(last.scale).toBe("1 1");
          if (last.rotate !== undefined) expect(last.rotate).toBe("0deg");
          if (t.pattern !== undefined) expect(last.mask).toBeUndefined();
        }
        // A comb strip's outgoing copy has gone a whole slide on.
        if (t.target === "from" && t.strip !== undefined) expect(Math.abs(xy(last.translate as string)[0]) + Math.abs(xy(last.translate as string)[1])).toBeGreaterThan(H - 1);
        if (t.target === "black" || t.target === "shade") expect(last.opacity, `${k} ${t.target}`).toBe(0);
      }
    }
  });

  it("anything else in the file is the element's default, never reaches CSS, and every plan is bounded", () => {
    const hostile = ['"); background: url(x)', "<b>", "lu;", "x999", ""];
    for (const k of KINDS) for (const dir of hostile) for (const orient of hostile) {
      const plan = transitionPlan(tr(k, { dir, orient }), W, H);
      if (plan === null) continue;
      const text = JSON.stringify(plan);
      for (const h of hostile) if (h.length > 2) expect(text.includes(h)).toBe(false);
      for (const t of plan) expect(t.frames.length).toBeLessThanOrEqual(TRANSITION_MAX_FRAMES + 1);
      expect(plan.length).toBeLessThanOrEqual(21);
    }
    expect(JSON.stringify(transitionPlan(tr("push", { dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("push"), W, H)));
    expect(JSON.stringify(transitionPlan(tr("cover", { dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("cover", { dir: "l" }), W, H)));
    expect(JSON.stringify(transitionPlan(tr("split", { orient: "nope", dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("split"), W, H)));
    for (const [w, h] of [[0, 720], [1280, Number.NaN], [-1, 5], [Number.POSITIVE_INFINITY, 720]]) expect(transitionPlan(tr("push"), w!, h!)).toBeNull();
    expect(transitionPlan(tr("cut"), W, H)).toBeNull();
  });
});

// --- the kinds PowerPoint draws as shapes, patterns and moves --------------------

/** How much a single-gradient mask frame shows at (x, y) on the slide
 *  (`maskPosition` is the mask's corner past the slide's). */
function gradientAt(f: Keyframe, x: number, y: number): number {
  if (f.maskImage === "none") return 1;
  const [W, H] = nums(String(f.maskSize));
  const [ox, oy] = nums(String(f.maskPosition));
  [x, y] = [x - ox!, y - oy!];
  const g = String(f.maskImage);
  const stops = [...g.matchAll(/rgba\(0,0,0,([0-9.]+)\) (-?[0-9.]+)(px|deg)/g)].map((m) => [Number(m[2]), Number(m[1])] as const);
  let pos: number;
  const lin = /^linear-gradient\((-?[0-9.]+)deg/.exec(g);
  const rad = /^radial-gradient\(([0-9.]+)px ([0-9.]+)px at ([0-9.]+)px ([0-9.]+)px/.exec(g);
  const con = /^conic-gradient\(from 0deg at ([0-9.]+)px ([0-9.]+)px/.exec(g);
  if (lin !== null) {
    const a = (Number(lin[1]) * Math.PI) / 180;
    const len = Math.abs(W! * Math.sin(a)) + Math.abs(H! * Math.cos(a));
    pos = len / 2 + (x - W! / 2) * Math.sin(a) - (y - H! / 2) * Math.cos(a);
  } else if (rad !== null) {
    const [rx, ry, cx, cy] = rad.slice(1).map(Number) as [number, number, number, number];
    pos = Math.hypot((x - cx) / rx, (y - cy) / ry) * rx;
  } else {
    const [cx, cy] = con!.slice(1).map(Number) as [number, number];
    pos = (Math.atan2(x - cx, cy - y) * 180) / Math.PI;
    if (pos < 0) pos += 360;
  }
  if (pos <= stops[0]![0]) return stops[0]![1];
  for (let i = 1; i < stops.length; i++) {
    const [p0, a0] = stops[i - 1]!;
    const [p1, a1] = stops[i]!;
    if (pos <= p1) return p1 > p0 ? a0 + ((a1 - a0) * (pos - p0)) / (p1 - p0) : a1;
  }
  return stops[stops.length - 1]![1];
}
/** The incoming slide's mask frame nearest `tau` (frames are drawn whole, stepped). */
function frameAt(t: TransitionTrack, tau: number): Keyframe & { offset: number } {
  const fs = spaced(t.frames);
  let best = fs[0]!;
  for (const f of fs) if (Math.abs(f.offset - tau) < Math.abs(best.offset - tau)) best = f;
  return best;
}
/** A film's edge at the frame nearest `tau`: moved on at the film's own measured speed (per duration). */
const atFrame = (t: TransitionTrack, tau: number, value: number, speed: number): [Keyframe, number] => {
  const f = frameAt(t, tau);
  return [f, value + (f.offset - tau) * speed];
};
/** A point `r` film px (1920 to the slide's width) from the centre, at `deg` clockwise from 12 o'clock. */
const polar = (r: number, deg: number): [number, number] => {
  const k = W / 1920;
  const a = (deg * Math.PI) / 180;
  return [W / 2 + r * k * Math.sin(a), H / 2 - r * k * Math.cos(a)];
};
/** A point at a squared-up angle (the slide stretched to a square) and a share of the way to the edge. */
const squared = (deg: number, f = 0.5): [number, number] => {
  const a = (deg * Math.PI) / 180;
  return [W / 2 + (f * W * Math.sin(a)) / 2, H / 2 - (f * H * Math.cos(a)) / 2];
};

describe("shapes that grow from the centre (v5-t3, v6-t1 to v6-t3)", () => {
  it("circle: round, its edge a third of the half diagonal, through the corners at the end (v5-t3 from 19.438 s: 0.9/0.5/0.1 at 238.7/349.7/459.8 px at 20.163 s)", () => {
    const to = track(transitionPlan(tr("circle"), W, H), "to");
    const tau = (20.163 - 19.438) / 2;
    for (const [r, film] of [[238.7, 0.9], [349.7, 0.5], [459.8, 0.1]] as const) {
      // The film's edge moves 733 px a second.
      const [f, at] = atFrame(to, tau, r, 1466);
      // The same at every angle: a circle, not the slide's ellipse.
      for (const deg of [0, 45, 90, 160]) expect(Math.abs(gradientAt(f, ...polar(at, deg)) - film), `${r} ${deg}`).toBeLessThan(0.03);
    }
    expect(gradientAt(frameAt(to, 0), W / 2, H / 2)).toBeLessThan(0.01);
    expect(gradientAt(frameAt(to, 0.99), 1, 1)).toBeGreaterThan(0.95);
    // Drawn at 60 frames a second.
    expect(to.frames.length).toBe(121);
  });

  it("diamond and plus: pictures of the exact share, a third of the way wide (v5-t3: diamond 0.9/0.5/0.1 at 502.8/693.9/887.3 px across at 0.3955; plus 0.9/0.5/0.1 at 250.2/346.3/443.2 px at 0.395)", () => {
    for (const [kind, film] of [["diamond", [[502.8, 0.9], [693.9, 0.5], [887.3, 0.1]]], ["plus", [[250.2, 0.9], [346.3, 0.5], [443.2, 0.1]]]] as const) {
      const plan = transitionPlan(tr(kind), W, H)!;
      const to = track(plan, "to");
      expect(to.pattern).toEqual({ kind: "field", horizontal: false, out: false, shape: kind });
      const tau = 0.395;
      expect(Math.abs((frameAt(to, tau).mask as number) - tau)).toBeLessThan(0.01);
      // Along the middle (diamond), and down the plus's upright arm.
      for (const [x, want] of film) expect(Math.abs(fieldShare(kind, 0.5 + x / 1920, kind === "diamond" ? 0.5 : 0.05, 1, 1, tau) - want), `${kind} ${x}`).toBeLessThan(0.03);
    }
    // A diamond reaches the corners; a plus's arms run the whole slide.
    expect(fieldShare("diamond", 0.75, 0.75, 1, 1, 0.5)).toBeCloseTo(0.5, 6);
    expect(fieldShare("plus", 0.5, 0.001, 1, 1, 0.3)).toBe(1);
    expect(GROW_EDGE).toEqual({ feather: 1 / 3, smooth: true });
  });

  it("box: an edge 7.4% of the half width, closing over the first half (in) or opening over the second (out) (v5-t3, v6-t1, v6-t2: the middle 0.968 s from the centre to the edge in a 2 s box, 1.935 s in 4 s)", () => {
    const f = BOX_EDGE.feather;
    const out = track(transitionPlan(tr("zoom"), W, H), "to");
    const inn = track(transitionPlan(tr("zoom", { dir: "in" }), W, H), "to");
    expect(out.pattern?.shape).toBe("box-out");
    expect(inn.pattern?.shape).toBe("box-in");
    // Where the edge's middle (half shown) stands across the slide, a share of the half width.
    const middle = (shape: "box-in" | "box-out", q: number) => {
      let [lo, hi] = [0, 1.2];
      for (let i = 0; i < 40; i++) {
        const m = (lo + hi) / 2;
        const s = fieldShare(shape, 0.5 + m / 2, 0.5, 1, 1, q);
        if ((s > 0.5) === (shape === "box-out")) lo = m;
        else hi = m;
      }
      return lo;
    };
    // Out: nothing until the middle sets off at half time; v6-t1: on the centre at 0.4985, at the edge at 0.9835.
    const qOut = (tau: number) => (tau - 1 / (2 + f)) / ((1 + f) / (2 + f));
    expect(frameAt(out, 0.4).mask).toBe(0);
    for (const [tau, level] of [[0.4985, 0], [0.9835, 1]] as const) {
      expect(Math.abs((frameAt(out, tau).mask as number) - qOut(frameAt(out, tau).offset))).toBeLessThan(1e-4);
      expect(Math.abs(middle("box-out", qOut(tau)) - level), `out ${tau}`).toBeLessThan(0.006);
    }
    // In: the mirror image, the outgoing slide inside the box: at the edge at 0.0145, on the centre at 0.4985.
    const qIn = (tau: number) => tau / ((1 + f) / (2 + f));
    for (const [tau, level] of [[0.0145, 1], [0.4985, 0]] as const) expect(Math.abs(middle("box-in", qIn(tau)) - level), `in ${tau}`).toBeLessThan(0.01);
    expect(frameAt(inn, 0.6).mask).toBe(1);
    expect(fieldShare("box-in", 0.5, 0.5, 1, 1, 1)).toBe(1);
  });

  it("wedge: both ways from 12 o'clock by the squared-up angle, the edge 60° wide (v5-t3 from 48.080 s: 0.9/0.5/0.1 at 51.2°/69.4°/87.4° at 48.907 s)", () => {
    const to = track(transitionPlan(tr("wedge"), W, H), "to");
    const tau = (48.907 - 48.08) / 2;
    for (const [deg, film] of [[51.2, 0.9], [69.4, 0.5], [87.4, 0.1]] as const) {
      // The film's edges move 120° a second.
      const [f, at] = atFrame(to, tau, deg, 240);
      expect(Math.abs(gradientAt(f, ...squared(at)) - film), `${deg}`).toBeLessThan(0.04);
      expect(Math.abs(gradientAt(f, ...squared(360 - at)) - film), `${-deg}`).toBeLessThan(0.04);
    }
  });

  it("wheel: each sector swept clockwise from its spoke, the edge a ninth of it (v5-t3 1 spoke: 0.9/0.5/0.1 at 67.4°/79.3°/91.4° at 0.2485; v6-t3 4 spokes: 0.5 at 39.6° of each at 0.4455)", () => {
    const one = track(transitionPlan(tr("wheel", { spokes: 1 }), W, H), "to");
    for (const [deg, film] of [[67.4, 0.9], [79.3, 0.5], [91.4, 0.1]] as const) {
      // One spoke sweeps 200° a second, four 50°.
      const [f, at] = atFrame(one, 0.2485, deg, 400);
      expect(Math.abs(gradientAt(f, ...squared(at)) - film), `${deg}`).toBeLessThan(0.04);
    }
    // Hard on the spoke: just before 12 o'clock is still the outgoing slide.
    expect(gradientAt(frameAt(one, 0.2485), ...squared(359))).toBe(0);
    // No `spokes` is the element's default, 4.
    for (const four of [transitionPlan(tr("wheel"), W, H), transitionPlan(tr("wheel", { spokes: 4 }), W, H)]) {
      const t = track(four, "to");
      const [f, at] = atFrame(t, 0.4455, 39.6, 100);
      for (const sector of [0, 90, 180, 270]) expect(Math.abs(gradientAt(f, ...squared(sector + at)) - 0.5), `${sector}`).toBeLessThan(0.04);
    }
    expect(JSON.stringify(transitionPlan(tr("wheel", { spokes: 99 }), W, H))).toBe(JSON.stringify(transitionPlan(tr("wheel", { spokes: 8 }), W, H)));
  });
});

describe("strips: the wipe's edge along the slide's diagonal (v5-t3, v6-t1: four corners)", () => {
  it("starts at the corner `dir` points away from; v5-t3 strips ld from 54.218 s: 0.75/0.5/0.25/0.1 at -772.8/-454.7/-136/107.1 px along the diagonal at 54.978 s", () => {
    const tau = (54.978 - 54.218) / 2;
    // The diagonal squared up: from the top right (ld) the edge stays parallel to the other diagonal.
    const n = (() => {
      const [ax, ay] = [-1 / 1920, 1 / 1080];
      const k = Math.hypot(ax, ay);
      return [ax / k, ay / k] as const;
    })();
    const to = track(transitionPlan(tr("strips", { dir: "ld" }), W, H), "to");
    for (const [u0, film] of [[-772.8, 0.75], [-454.7, 0.5], [-136, 0.25], [107.1, 0.1]] as const) {
      // The film's edge moves 1886 px a second.
      const [f, u] = atFrame(to, tau, u0, 3772);
      // Along the diagonal, and off it along the edge: the same.
      for (const off of [0, 200]) {
        const k = W / 1920;
        const [x, y] = [W / 2 + (u * n[0] - off * n[1]) * k, H / 2 + (u * n[1] + off * n[0]) * k];
        expect(Math.abs(gradientAt(f, x, y) - film), `${u0} ${off}`).toBeLessThan(0.03);
      }
    }
    // Each corner: shown there first, last at the opposite one.
    for (const [dir, [cx, cy]] of [[null, [W, H]], ["lu", [W, H]], ["ru", [0, H]], ["ld", [W, 0]], ["rd", [0, 0]]] as const) {
      const t = track(transitionPlan(tr("strips", { dir }), W, H), "to");
      expect(gradientAt(frameAt(t, 0.5), cx * 0.98 + (W - cx) * 0.02, cy * 0.98 + (H - cy) * 0.02), `${dir}`).toBeGreaterThan(0.98);
      expect(gradientAt(frameAt(t, 0.5), W - cx * 0.98 - (W - cx) * 0.02, H - cy * 0.98 - (H - cy) * 0.02), `${dir}`).toBeLessThan(0.02);
    }
  });
});

describe("dissolve and random bars: PowerPoint's own fixed patterns", () => {
  it("dissolve: 54 × 42 cells, each fading over an eighth, its start among the first seven eighths, spread evenly (four films agree within 0.0015)", () => {
    const s = dissolveStarts();
    expect(s.length).toBe(54 * 42);
    const sorted = [...s].sort((a, b) => a - b);
    expect(sorted[0]!).toBeGreaterThanOrEqual(0);
    expect(sorted.at(-1)!).toBeLessThanOrEqual(1 - DISSOLVE_FADE + 1e-6);
    for (const q of [0.25, 0.5, 0.75]) expect(Math.abs(sorted[Math.floor(q * s.length)]! - q * (1 - DISSOLVE_FADE))).toBeLessThan(0.05);
    const to = track(transitionPlan(tr("dissolve"), W, H), "to");
    expect(to.pattern).toEqual({ kind: "cells", horizontal: false, out: false });
    expect(to.levels).toBe(120);
  });

  it("random bars: each sample fades over half the duration or more, across the height (horizontal) or the width (vertical)", () => {
    for (const [horizontal, n] of [[true, 540], [false, 960]] as const) {
      const { start, length } = barSamples(horizontal);
      expect(start.length).toBe(n);
      expect(Math.min(...length)).toBeGreaterThan(0.45);
      expect(Math.max(...start.map((u, i) => u + length[i]!))).toBeLessThan(1.1);
    }
    expect(track(transitionPlan(tr("randomBar"), W, H), "to").pattern).toEqual({ kind: "lines", horizontal: true, out: false });
    expect(track(transitionPlan(tr("randomBar", { dir: "vert" }), W, H), "to").pattern).toEqual({ kind: "lines", horizontal: false, out: false });
  });
});

describe("comb and news flash: moves (v5-t3, v6-t1 to v6-t3)", () => {
  it("comb across: 7 strips of the outgoing slide slide off alternately right and left, the bottom one first, each on x², uncovering the incoming slide where it stands (v5-t3: the bottom strip from 0.0232 for 0.6293 of 2 s, the middle from 0.167, the top from 0.3085)", () => {
    const plan = transitionPlan(tr("comb"), W, H)!;
    const strips = plan.filter((t) => t.strip !== undefined);
    expect(strips.length).toBe(7);
    expect(strips.every((t) => t.target === "from")).toBe(true);
    // The incoming slide never moves.
    expect(plan.filter((t) => t.target === "to").every((t) => t.frames.every((f) => f.translate === undefined))).toBe(true);
    const share = (t: TransitionTrack, tau: number) => Math.abs(xy(sample(t, "translate", tau))[0]) / W;
    const begins = strips.map((t) => spaced(t.frames)[1]!.offset);
    expect(Math.abs(begins[6]! - 0.0232)).toBeLessThan(0.002);
    expect(Math.abs(begins[3]! - 0.167)).toBeLessThan(0.002);
    expect(Math.abs(begins[0]! - 0.3085)).toBeLessThan(0.003);
    // The bottom strip half way off at 58.224 s (from 57.288 s): x².
    expect(Math.abs(share(strips[6]!, (58.224 - 57.288) / 2) - 0.5)).toBeLessThan(0.01);
    expect(Math.abs(spaced(strips[6]!.frames)[2]!.offset - begins[6]! - 0.6293)).toBeLessThan(0.002);
    // The top strip's slide goes right (the incoming one shows from the left); the next one's left.
    expect(xy(sample(strips[0]!, "translate", 1))[0]).toBe(W);
    expect(xy(sample(strips[1]!, "translate", 1))[0]).toBe(-W);
    expect(xy(sample(strips[0]!, "translate", 0))).toEqual([0, 0]);
  });

  it("comb down: 10 strips, the leftmost's slide going up, all from 1/6 for 0.4714 of the duration (v6-t1: 0.167 and 0.4715); a 4:3 slide's across strips move faster, by √(w/h) (v6-t3: 0.5445)", () => {
    const strips = transitionPlan(tr("comb", { dir: "vert" }), W, H)!.filter((t) => t.strip !== undefined);
    expect(strips.length).toBe(10);
    for (const t of strips) {
      const f = spaced(t.frames);
      expect(f[1]!.offset).toBeCloseTo(1 / 6, 3);
      expect(f[2]!.offset - f[1]!.offset).toBeCloseTo(0.4714, 3);
    }
    expect(xy(sample(strips[0]!, "translate", 1))[1]).toBe(-H);
    expect(xy(sample(strips[1]!, "translate", 1))[1]).toBe(H);
    const narrow = transitionPlan(tr("comb"), 960, 720)!.filter((t) => t.strip !== undefined);
    const f = spaced(narrow[3]!.frames);
    expect(Math.abs(f[2]!.offset - f[1]!.offset - 0.5445)).toBeLessThan(0.002);
  });

  it("news flash: the incoming slide from nothing at an even pace, turned 402.5° back to upright, fading in as 1 − (1 − t)³ (v5-t3: 0.876 opaque at 0.508)", () => {
    const plan = transitionPlan(tr("newsflash"), W, H)!;
    const fade = plan.find((t) => t.target === "to" && t.painted !== true)!;
    const turn = plan.find((t) => t.painted === true)!;
    expect(sample(turn, "scale", 0.5)).toBe("0.5 0.5");
    expect(nums(String(sample(turn, "rotate", 0.25)))[0]).toBeCloseTo(402.5 * 0.75, 6);
    for (const tau of [0.2, 0.508, 0.8]) expect(sample(fade, "opacity", tau) as number).toBeCloseTo(1 - (1 - tau) ** 3, 3);
    expect(Math.abs((sample(fade, "opacity", 0.508) as number) - 0.876)).toBeLessThan(0.01);
    expect(track(plan, "from").frames.every((f) => f.translate === undefined)).toBe(true);
  });
});

// --- playing, on stand-in elements ------------------------------------------------

interface FakeAnim {
  frames: Keyframe[];
  opts: KeyframeAnimationOptions;
  cancelled: boolean;
  cancel(): void;
}
function fakeEl(slot?: FakeSlot, throws = false) {
  const anims: FakeAnim[] = [];
  const el = {
    anims,
    parentElement: slot ?? null,
    animate(frames: Keyframe[], opts: KeyframeAnimationOptions) {
      if (throws) throw new Error("no");
      const a: FakeAnim = { frames, opts, cancelled: false, cancel() { a.cancelled = true; } };
      anims.push(a);
      return a;
    },
  };
  return el;
}
type FakeSlot = ReturnType<typeof fakeSlot>;
function fakeSlot() {
  const children: ReturnType<typeof fakeLayer>[] = [];
  const slot = {
    children,
    ownerDocument: { createElement: () => fakeLayer(slot) },
    appendChild(c: ReturnType<typeof fakeLayer>) {
      children.push(c);
      c.attached = true;
    },
  };
  return slot;
}
function fakeLayer(slot: { children: unknown[] }) {
  const layer = {
    attached: false,
    style: { cssText: "" },
    dataset: {} as Record<string, string>,
    anims: [] as FakeAnim[],
    setAttribute() {},
    animate(frames: Keyframe[], opts: KeyframeAnimationOptions) {
      const a: FakeAnim = { frames, opts, cancelled: false, cancel() { a.cancelled = true; } };
      layer.anims.push(a);
      return a;
    },
    remove() {
      layer.attached = false;
      slot.children.splice(slot.children.indexOf(layer), 1);
    },
  };
  return layer;
}
const swapOf = (slot: FakeSlot, throws = false) => {
  const from = fakeEl(slot);
  const to = fakeEl(slot, throws);
  return { from, to, swap: { from: from as unknown as HTMLElement, to: to as unknown as HTMLElement, w: W, h: H } };
};

describe("playTransition", () => {
  it("plays on fill-both animations of its duration, adds its layer, and lands everything in one go; finish is idempotent", async () => {
    const slot = fakeSlot();
    const { from, to, swap } = swapOf(slot);
    const p = playTransition(swap, tr("cover", { dur: 1500 }));
    expect(to.anims[0]!.opts).toMatchObject({ duration: 1500, fill: "both" });
    expect(from.anims.length).toBe(1);
    expect(slot.children.length).toBe(1);
    const shade = slot.children[0]!;
    // The shade is drawn at the veil's opacity, its last frame gone.
    expect(shade.anims[0]!.frames[1]!.opacity).toBeCloseTo(0.023, 6);
    expect(shade.anims[0]!.frames.at(-1)!.opacity).toBe(0);
    p.finish();
    expect([...from.anims, ...to.anims, ...shade.anims].every((a) => a.cancelled)).toBe(true);
    expect(slot.children.length).toBe(0);
    p.finish();
    await p.finished;
  });

  it("lands at once under reduced motion, a zero duration, a cut, or an error while planning", async () => {
    for (const [t, o, throws] of [
      [tr("push"), { reduced: true }, false],
      [tr("push", { dur: 0 }), {}, false],
      [tr("cut"), {}, false],
      [tr("fade-black"), {}, true],
    ] as const) {
      const slot = fakeSlot();
      const { from, to, swap } = swapOf(slot, throws);
      const p = playTransition(swap, t, o);
      await p.finished;
      expect([...from.anims, ...to.anims].every((a) => a.cancelled)).toBe(true);
      expect(slot.children.length).toBe(0);
    }
  });

  it("comb plays strips of copies of the outgoing slide, untagged and inert, all gone at the landing", async () => {
    type Node = { tag: string; attrs: Map<string, string>; style: Record<string, string>; kids: Node[]; anims: FakeAnim[]; parent: Node | null };
    const node = (tag: string): Node => ({ tag, attrs: new Map(), style: {}, kids: [], anims: [], parent: null });
    const api = (n: Node): Record<string, unknown> => ({
      get style() { return n.style; },
      dataset: {},
      setAttribute: (k: string, v: string) => void n.attrs.set(k, v),
      removeAttribute: (k: string) => void n.attrs.delete(k),
      getElementsByTagName: () => ({ length: n.kids.length }),
      querySelectorAll: () => n.kids.filter((k) => k.attrs.has("data-sid")).map(api),
      cloneNode: () => {
        const c = node(n.tag);
        c.attrs = new Map(n.attrs);
        c.kids = n.kids.map((k) => ({ ...k, attrs: new Map(k.attrs) }));
        c.style = { ...n.style };
        return api(c);
      },
      appendChild: (k: { __n: Node }) => {
        k.__n.parent = n;
        n.kids.push(k.__n);
      },
      remove: () => {
        if (n.parent !== null) n.parent.kids.splice(n.parent.kids.indexOf(n), 1);
        n.parent = null;
      },
      animate: (frames: Keyframe[], opts: KeyframeAnimationOptions) => {
        const a: FakeAnim = { frames, opts, cancelled: false, cancel() { a.cancelled = true; } };
        n.anims.push(a);
        return a;
      },
      get parentElement() { return n.parent === null ? null : api(n.parent); },
      get ownerDocument() { return { createElement: (t: string) => api(node(t)) }; },
      __n: n,
    });
    const slot = node("div");
    const from = node("div");
    from.style.visibility = "hidden";
    from.kids.push({ ...node("svg"), attrs: new Map([["data-sid", "4"]]) });
    const to = node("div");
    for (const s of [from, to]) {
      s.parent = slot;
      slot.kids.push(s);
    }
    const p = playTransition({ from: api(from) as unknown as HTMLElement, to: api(to) as unknown as HTMLElement, w: W, h: H }, tr("comb"));
    const strips = slot.kids.slice(2);
    expect(strips.length).toBe(7);
    for (const st of strips) {
      expect(st.style.cssText).toContain("overflow:hidden");
      const copy = st.kids[0]!;
      // A copy of the outgoing slide, shown, untagged, out of the way of input.
      expect(copy.style.visibility).toBe("visible");
      expect(copy.attrs.get("inert")).toBe("");
      expect(copy.kids.every((k) => !k.attrs.has("data-sid"))).toBe(true);
      expect(st.anims.length).toBe(1);
    }
    // The original keeps its tag.
    expect(from.kids[0]!.attrs.get("data-sid")).toBe("4");
    p.finish();
    await p.finished;
    expect(slot.kids.length).toBe(2);
    expect(strips.every((st) => st.anims.every((a) => a.cancelled))).toBe(true);
  });

  it("caps the duration, and is safe on slides let go", async () => {
    const { to, swap } = swapOf(fakeSlot());
    const p = playTransition(swap, tr("wipe", { dur: 60_000 }));
    expect(to.anims[0]!.opts.duration).toBe(TRANSITION_MAX_MS);
    p.finish();
    const { to: to2, swap: swap2 } = swapOf(fakeSlot());
    const q = playTransition(swap2, tr("fade", { dur: 60_000 }), { maxMs: 3000 });
    expect(to2.anims[0]!.opts.duration).toBe(3000);
    // A deck re-read detaches the slides first: cancel on them still lands.
    to2.anims[0]!.cancel = () => {
      throw new Error("detached");
    };
    q.finish();
    await q.finished;
    const orphan = fakeEl();
    const r = playTransition({ from: fakeEl() as unknown as HTMLElement, to: orphan as unknown as HTMLElement, w: W, h: H }, tr("fade"));
    await r.finished;
    expect(orphan.anims.length).toBe(0);
  });
});
