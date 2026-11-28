import { describe, expect, it } from "vitest";
import type { Transition, TransitionKind } from "./pptxTiming";
import { pathShare, playTransition, transitionPlan, transitionPlayed, TRANSITION_MAX_MS, type TransitionTrack } from "./pptxTransition";

/**
 * The transition plans against what PowerPoint's own films showed
 * (`v5-t1`, `v5-t2`, `v5-t5`, read frame by frame): each plan's keyframes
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
    for (const k of ["fade", "fade-black", "cut-black", "push", "wipe", "cover", "pull", "split"] as const) expect(transitionPlayed(tr(k))).toEqual({ as: "motion", note: null });
    expect(transitionPlayed(tr("zoom")).note).toBe("this slide's box transition plays as a fade");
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
        }
        if (t.target === "black" || t.target === "shade") expect(last.opacity, `${k} ${t.target}`).toBe(0);
      }
    }
  });

  it("anything else in the file is the element's default, never reaches CSS, and every plan is bounded", () => {
    const hostile = ['"); background: url(x)', "<b>", "lu;", "999", ""];
    for (const k of KINDS) for (const dir of hostile) for (const orient of hostile) {
      const plan = transitionPlan(tr(k, { dir, orient }), W, H);
      if (plan === null) continue;
      const text = JSON.stringify(plan);
      for (const h of hostile) if (h.length > 2) expect(text.includes(h)).toBe(false);
      for (const t of plan) expect(t.frames.length).toBeLessThanOrEqual(102);
    }
    expect(JSON.stringify(transitionPlan(tr("push", { dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("push"), W, H)));
    expect(JSON.stringify(transitionPlan(tr("cover", { dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("cover", { dir: "l" }), W, H)));
    expect(JSON.stringify(transitionPlan(tr("split", { orient: "nope", dir: "nope" }), W, H))).toBe(JSON.stringify(transitionPlan(tr("split"), W, H)));
    for (const [w, h] of [[0, 720], [1280, Number.NaN], [-1, 5], [Number.POSITIVE_INFINITY, 720]]) expect(transitionPlan(tr("push"), w!, h!)).toBeNull();
    expect(transitionPlan(tr("cut"), W, H)).toBeNull();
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
