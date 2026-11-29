/**
 * A slide's transition played between two drawn stage slides: the outgoing
 * one and the incoming one, stacked in the stage's slot.
 *
 * Everything a transition shows rides on Web Animations with `fill: "both"`
 * (the outgoing slide's `visibility`, both slides' stacking, opacity,
 * `translate` and masks, and the layers it adds to the slot: a black one,
 * a shade): at the end, or on `finish()`, they are cancelled and the added
 * layers removed, in one task, so the picture is the incoming slide alone
 * and nothing is left inline.
 *
 * What each kind draws, and every number below, was read off PowerPoint's
 * own exported films (PowerPoint for Mac 16.115, decks `v5-t1`, `v5-t2`,
 * `v5-t5`: flat-coloured slides, every edge and blend measured per frame):
 * - fade: the incoming slide's opacity on smoothstep over 1–99% of the
 *   duration (worst 3.2 colour levels at 0.5, 2 and 4 s);
 * - fade through black: the outgoing slide fades out over 1–48.5%, black
 *   to 51.5%, the incoming one fades in to 99%, each on smoothstep;
 * - cut through black: the outgoing slide stays for the first half, black
 *   for the second, then the incoming one;
 * - push: both slides move together, accelerating evenly to the middle
 *   and decelerating evenly after it (SMIL accel 0.5 / decel 0.5; 0.7 px
 *   RMS on a 1920 px film), at 0.5, 2 and 4 s alike;
 * - cover and uncover (`pull`): only the moving slide moves, on the paths
 *   in `TABLES`; while it moves PowerPoint draws it 2.3% darker (`SHADE`),
 *   until the landing;
 * - wipe and split: a soft edge as wide as the slide (`WIPE_BAND`) moving
 *   at constant speed, its profile smoothstep (`BAND_STOPS`).
 * Everything else plays as a fade (`fallbacks.json`, `transitionPlayed`).
 *
 * Only the slides' own `translate`, `opacity`, `visibility`, `z-index`
 * and masks animate, never an ancestor's transform (the show's fit is CSS
 * `zoom`: a scaled ancestor made WebKit re-rasterize every label).
 */

import type { Playing } from "./pptxPlay";
import type { Transition, TransitionKind } from "./pptxTiming";

/** The two slides of a change, as the stage holds them: both attached to
 *  the slot at (0, 0), `w`×`h` slide px, the incoming one visible and the
 *  outgoing one `visibility: hidden` inline. */
export interface SlideSwap {
  from: HTMLElement;
  to: HTMLElement;
  w: number;
  h: number;
}

export interface TransitionOptions {
  /** No motion: the change cuts. */
  reduced?: boolean;
  /** Longest a transition plays before it lands. */
  maxMs?: number;
}

/** Longest a transition plays. */
export const TRANSITION_MAX_MS = 20_000;

// --- what PowerPoint draws ------------------------------------------------------

/** Kinds drawn as PowerPoint draws them. `morph` is drawn by its pairs
 *  (`pptxMorph.ts`); handed here, it fades, as PowerPoint's own fallback. */
const DRAWN: ReadonlySet<TransitionKind> = new Set<TransitionKind>(["fade", "fade-black", "cut-black", "push", "wipe", "cover", "pull", "split", "morph"]);

/** The name PowerPoint's ribbon gives a kind played as a fade. */
const FADE_NAMES: Partial<Record<TransitionKind, string>> = {
  blinds: "blinds",
  checker: "checkerboard",
  circle: "circle",
  comb: "comb",
  diamond: "diamond",
  dissolve: "dissolve",
  newsflash: "news flash",
  plus: "plus",
  random: "random",
  randomBar: "random bars",
  strips: "strips",
  wedge: "wedge",
  wheel: "wheel",
  zoom: "box",
};

/** The ribbon's name where it isn't the kind's own (the contract's prose:
 *  "fade through black", "uncover (`p:pull`)", "checkerboard (`p:checker`)").
 *  Its own list, not `FADE_NAMES`': a kind keeps its name when it is drawn. */
const KIND_NAMES: Partial<Record<TransitionKind, string>> = {
  "fade-black": "fade through black",
  "cut-black": "cut through black",
  pull: "uncover",
  checker: "checkerboard",
  newsflash: "news flash",
  randomBar: "random bars",
  zoom: "box",
};

/** Where a transition travels, by its `dir` or `orient` as written (R14):
 *  the direction of travel, as the player moves it (`VECTORS`). */
const DIR_WORDS: ReadonlyMap<string, string> = new Map([
  ["l", "left"],
  ["r", "right"],
  ["u", "up"],
  ["d", "down"],
  ["lu", "left-up"],
  ["ru", "right-up"],
  ["ld", "left-down"],
  ["rd", "right-down"],
  ["in", "in"],
  ["out", "out"],
  ["horz", "horizontal"],
  ["vert", "vertical"],
]);

/**
 * A transition in the words the viewer uses for it everywhere (the bar's
 * note, the timeline rail, a thumbnail's tooltip): the ribbon's name for
 * its kind, then its orientation and direction as written, `morph` with
 * its option. A kind R14 doesn't name is `other`: the file's own element
 * name is never shown (it is the file's to choose).
 */
export function transitionName(tr: Transition): string {
  if (tr.kind === "morph") return tr.morph === "byWord" ? "morph by word" : tr.morph === "byChar" ? "morph by character" : "morph by object";
  const words = [KIND_NAMES[tr.kind] ?? tr.kind];
  for (const v of [tr.orient, tr.dir]) {
    const w = v === null ? undefined : DIR_WORDS.get(v);
    if (w !== undefined) words.push(w);
  }
  return words.join(" ");
}

/** How the viewer plays a transition: as PowerPoint draws it (`motion`),
 *  at once (`cut`), or as a fade, with why. */
export function transitionPlayed(tr: Transition): { as: "motion" | "cut" | "fade"; note: string | null } {
  if (tr.kind === "none" || tr.kind === "cut") return { as: "cut", note: null };
  if (DRAWN.has(tr.kind)) return { as: "motion", note: null };
  const name = FADE_NAMES[tr.kind];
  return { as: "fade", note: name === undefined ? "this slide's transition plays as a fade" : `this slide's ${name} transition plays as a fade` };
}

/** smoothstep, 3x² − 2x³, exactly: a cubic Bézier whose x runs evenly. */
const SMOOTH = "cubic-bezier(0.333333, 0, 0.666667, 1)";
/** x² and 1 − (1 − x)², exactly, the halves of push's even acceleration. */
const EASE_IN_QUAD = "cubic-bezier(0.333333, 0, 0.666667, 0.333333)";
const EASE_OUT_QUAD = "cubic-bezier(0.333333, 0.666667, 0.666667, 1)";

/** A fade's smoothstep starts and ends this share of the duration inside it. */
const FADE_MARGIN = 0.01;
/** Fade through black: black alone for this share either side of the middle. */
const BLACK_GAP = 0.015;
/** How dark PowerPoint draws a covering or uncovering slide while it moves:
 *  the films read 216,122,27 for 221,126,28 and 122 for 125, a black veil
 *  of 2.3% (`v5-t2`, every cover and uncover; push draws none). */
const SHADE = 0.023;
/** A wipe's soft edge, in slide lengths along its travel (0.983 at 0.5, 2
 *  and 4 s, every direction); a split's is half of it on each side. */
const WIPE_BAND = 0.983;
/** Stops of the smoothstep a soft edge is drawn with (linear between). */
const BAND_STOPS = 16;

/**
 * Where the moving slide of a cover or uncover stands, as a share of its
 * travel, at each hundredth of the duration (linear between): PowerPoint's
 * films, every frame of `v5-t2` with its start read off the frame its shade
 * steps on or off (a 3.068 s cycle), pooled per family and checked against
 * each frame (worst 6 px, at most 2.1 px RMS on 1920 px). A horizontal and
 * a vertical move differ; `v5-t5` shows a 0.5 s cover on the 2 s path. The
 * diagonals' paths are their own, x and y apart: covers from `lu` and `rd`
 * (both agree to 2 px; `ld` and `ru` take theirs, unfilmed), uncovers from
 * `lu` alone, which leaves the slide at 46% of the duration still moving.
 */
const TABLES = {
  coverH: [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0.0001, 0.0032, 0.0061, 0.0093, 0.013, 0.0166, 0.0207, 0.0255, 0.0302, 0.0355, 0.0404, 0.0456, 0.0509,
    0.0564, 0.0629, 0.0694, 0.0757, 0.0846, 0.0927, 0.1032, 0.1129, 0.1234, 0.1376, 0.1539, 0.1696, 0.1879, 0.207, 0.2295, 0.2525, 0.2775,
    0.3025, 0.3315, 0.3618, 0.3927, 0.4243, 0.4544, 0.4874, 0.5187, 0.5491, 0.5814, 0.6122, 0.6422, 0.6737, 0.701, 0.728, 0.7514, 0.7743,
    0.7981, 0.8192, 0.8349, 0.8517, 0.867, 0.8808, 0.8923, 0.9034, 0.9132, 0.9231, 0.9301, 0.9377, 0.9443, 0.9498, 0.955, 0.9596, 0.9635,
    0.9675, 0.9717, 0.9758, 0.9791, 0.9821, 0.9853, 0.9872, 0.9891, 0.991, 0.9926, 0.9947, 0.9954, 0.9963, 0.9975, 0.9983, 0.9988, 0.9989,
    0.999, 0.9992, 0.9993, 0.9994, 0.9996, 0.9997, 0.9999, 1,
  ],
  coverV: [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0.0001, 0.0024, 0.0047, 0.0069, 0.0093, 0.0127, 0.0178, 0.0214, 0.0273, 0.0318, 0.0376, 0.0434, 0.0503,
    0.056, 0.0637, 0.0706, 0.0796, 0.0878, 0.0971, 0.107, 0.1188, 0.1295, 0.1412, 0.1573, 0.1742, 0.1917, 0.2091, 0.229, 0.2523, 0.2755,
    0.3002, 0.3269, 0.3546, 0.386, 0.4149, 0.4464, 0.4761, 0.5073, 0.538, 0.5706, 0.6007, 0.6318, 0.6606, 0.6911, 0.7177, 0.7445, 0.7668,
    0.7916, 0.8129, 0.8334, 0.8498, 0.8639, 0.8778, 0.8917, 0.9024, 0.9119, 0.9209, 0.9308, 0.9367, 0.9421, 0.948, 0.9533, 0.9582, 0.9618,
    0.9668, 0.9702, 0.9738, 0.9769, 0.9803, 0.9835, 0.9869, 0.9881, 0.9894, 0.9906, 0.9933, 0.9945, 0.9957, 0.9967, 0.9979, 0.9982, 0.9983,
    0.9983, 0.9984, 0.9986, 0.9989, 0.9991, 0.9993, 0.9995, 0.9998, 1,
  ],
  coverDiagX: [
    0, 0, 0, 0.0056, 0.0171, 0.0284, 0.041, 0.0529, 0.0689, 0.0848, 0.1026, 0.1203, 0.139, 0.1604, 0.1823, 0.2041, 0.2265, 0.2491, 0.2748,
    0.2988, 0.323, 0.3484, 0.3742, 0.4016, 0.4261, 0.4504, 0.477, 0.5032, 0.5286, 0.5537, 0.5781, 0.6039, 0.6267, 0.6516, 0.6731, 0.6947,
    0.7154, 0.7358, 0.7556, 0.7731, 0.7898, 0.8067, 0.8201, 0.8334, 0.8448, 0.856, 0.8663, 0.8747, 0.8812, 0.8878, 0.8942, 0.9013, 0.9072,
    0.9126, 0.918, 0.9233, 0.9281, 0.9331, 0.9376, 0.9424, 0.9466, 0.9499, 0.9539, 0.958, 0.9611, 0.9643, 0.9669, 0.9694, 0.973, 0.9749,
    0.9778, 0.9795, 0.9817, 0.9836, 0.985, 0.9871, 0.9881, 0.9898, 0.9917, 0.9921, 0.9934, 0.9951, 0.9955, 0.9959, 0.9963, 0.9968, 0.9972,
    0.9976, 0.998, 0.9984, 0.9988, 0.9993, 0.9997, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
  coverDiagY: [
    0, 0, 0.0014, 0.0139, 0.0264, 0.0388, 0.0507, 0.062, 0.0771, 0.0937, 0.1113, 0.1284, 0.1474, 0.1685, 0.1905, 0.212, 0.2343, 0.2569, 0.2814,
    0.3048, 0.3293, 0.3544, 0.3795, 0.4057, 0.4306, 0.4536, 0.4811, 0.507, 0.5318, 0.5572, 0.5812, 0.605, 0.6292, 0.6545, 0.6748, 0.6963,
    0.7165, 0.737, 0.7564, 0.7734, 0.7894, 0.8069, 0.8216, 0.835, 0.8449, 0.8557, 0.8662, 0.8746, 0.8814, 0.888, 0.8943, 0.9007, 0.9067,
    0.9122, 0.9169, 0.9234, 0.9283, 0.9328, 0.9371, 0.9417, 0.9458, 0.9488, 0.9538, 0.9571, 0.9611, 0.9641, 0.9668, 0.9701, 0.9721, 0.975,
    0.9772, 0.9787, 0.9816, 0.9841, 0.9849, 0.987, 0.9886, 0.9902, 0.9915, 0.9922, 0.993, 0.9937, 0.9939, 0.996, 0.9972, 0.9983, 0.9995, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
  uncoverH: [
    0, 0.0004, 0.0008, 0.001, 0.001, 0.0017, 0.0025, 0.0038, 0.005, 0.0063, 0.0082, 0.0101, 0.0121, 0.0149, 0.0178, 0.0212, 0.0242, 0.0276,
    0.032, 0.037, 0.0415, 0.0468, 0.0513, 0.0579, 0.0643, 0.0704, 0.077, 0.0837, 0.0911, 0.0995, 0.1071, 0.1159, 0.126, 0.137, 0.1474, 0.1594,
    0.1735, 0.1893, 0.2049, 0.2222, 0.2409, 0.261, 0.2833, 0.3065, 0.3317, 0.3577, 0.3845, 0.4119, 0.4412, 0.469, 0.4997, 0.5281, 0.558,
    0.5871, 0.615, 0.6428, 0.6713, 0.6971, 0.7224, 0.7442, 0.7675, 0.7898, 0.8095, 0.8247, 0.841, 0.857, 0.8691, 0.8814, 0.8921, 0.9022,
    0.9123, 0.9198, 0.927, 0.9337, 0.9406, 0.9469, 0.9521, 0.9581, 0.9633, 0.9687, 0.9732, 0.9778, 0.982, 0.9867, 0.9904, 0.9931, 0.9963,
    0.9994, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
  uncoverV: [
    0, 0.0003, 0.0006, 0.0009, 0.0012, 0.0015, 0.0017, 0.0018, 0.0019, 0.002, 0.0037, 0.0057, 0.0069, 0.0081, 0.0093, 0.0116, 0.0153, 0.0178,
    0.0208, 0.0242, 0.0286, 0.0331, 0.0379, 0.0422, 0.0481, 0.053, 0.0593, 0.064, 0.071, 0.0783, 0.0855, 0.093, 0.1024, 0.1119, 0.1223, 0.1325,
    0.1464, 0.1612, 0.1788, 0.1942, 0.2133, 0.2344, 0.2582, 0.283, 0.3072, 0.3342, 0.3646, 0.3945, 0.4232, 0.4529, 0.485, 0.5177, 0.5487,
    0.579, 0.609, 0.6398, 0.6691, 0.6967, 0.7228, 0.7486, 0.7712, 0.7949, 0.8165, 0.833, 0.848, 0.8646, 0.8785, 0.8923, 0.9014, 0.912, 0.9212,
    0.93, 0.9363, 0.9423, 0.9493, 0.9553, 0.9598, 0.9642, 0.9687, 0.9725, 0.9759, 0.9792, 0.9824, 0.986, 0.9886, 0.9908, 0.992, 0.9947, 0.996,
    0.9971, 0.9982, 0.9993, 1, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
  uncoverDiagX: [
    0, 0, 0, 0, 0, 0.0025, 0.0069, 0.0107, 0.0152, 0.0206, 0.0278, 0.0358, 0.0459, 0.0561, 0.0665, 0.0788, 0.093, 0.1121, 0.1357, 0.1624,
    0.1992, 0.2397, 0.2855, 0.3385, 0.3951, 0.4536, 0.512, 0.5704, 0.6277, 0.6838, 0.7305, 0.7716, 0.8049, 0.8335, 0.8601, 0.8805, 0.8998,
    0.9173, 0.931, 0.9438, 0.955, 0.9654, 0.9747, 0.9835, 0.9919, 0.9977, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
  uncoverDiagY: [
    0, 0, 0, 0, 0, 0.0037, 0.0081, 0.0118, 0.0163, 0.0215, 0.0292, 0.0377, 0.0477, 0.0584, 0.0695, 0.0814, 0.0952, 0.1146, 0.1382, 0.1649,
    0.2014, 0.2416, 0.2872, 0.3385, 0.3926, 0.4504, 0.5079, 0.565, 0.6205, 0.6746, 0.7204, 0.7607, 0.7934, 0.8214, 0.8475, 0.869, 0.889,
    0.9069, 0.9211, 0.9343, 0.946, 0.9569, 0.9659, 0.9736, 0.9819, 0.9948, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
  ],
} as const satisfies Record<string, readonly number[]>;

export type PathTable = keyof typeof TABLES;

/** Share of a cover's or uncover's travel at `tau` of its duration. */
export function pathShare(table: PathTable, tau: number): number {
  const t = TABLES[table];
  const n = t.length - 1;
  const x = Math.min(1, Math.max(0, Number.isFinite(tau) ? tau : 0)) * n;
  const i = Math.min(n - 1, Math.floor(x));
  return t[i]! + (t[i + 1]! - t[i]!) * (x - i);
}

const smoothstep = (x: number): number => {
  const c = Math.min(1, Math.max(0, x));
  return c * c * (3 - 2 * c);
};

// --- the plan (pure) ------------------------------------------------------------

/** Which element a track animates: a slide, or a layer it adds to the slot
 *  (`black`: opaque black; `shade`: black, at `SHADE` over the moving slide). */
export type TrackTarget = "from" | "to" | "black" | "shade";

export interface TransitionTrack {
  target: TrackTarget;
  frames: Keyframe[];
}

/** One `Keyframe` property value as the plan wrote it. */
type Frame = Record<string, string | number | null>;

/** Directions as written (ECMA-376 `ST_TransitionEightDirectionType`):
 *  where the moving slide travels. Anything else is the element's default. */
const VECTORS: ReadonlyMap<string, readonly [number, number]> = new Map([
  ["l", [-1, 0]],
  ["r", [1, 0]],
  ["u", [0, -1]],
  ["d", [0, 1]],
  ["lu", [-1, -1]],
  ["ld", [-1, 1]],
  ["ru", [1, -1]],
  ["rd", [1, 1]],
]);
const SIDES = new Set(["l", "r", "u", "d"]);

const round2 = (n: number): number => Math.round(n * 100) / 100;
const pxs = (x: number, y: number): string => `${round2(x)}px ${round2(y)}px`;

function fadePlan(): TransitionTrack[] {
  const m = FADE_MARGIN;
  return [
    { target: "from", frames: [{ visibility: "visible", zIndex: 0 }, { visibility: "visible", zIndex: 0 }] },
    {
      target: "to",
      frames: [
        { offset: 0, opacity: 0, zIndex: 1 },
        { offset: m, opacity: 0, zIndex: 1, easing: SMOOTH },
        { offset: 1 - m, opacity: 1, zIndex: 1 },
        { offset: 1, opacity: 1, zIndex: 1 },
      ],
    },
  ];
}

/** A layer shown for the whole change and gone on its last frame (the
 *  landing never shows it: the last frame is the landed picture). */
function untilTheEnd(extra: Frame): Keyframe[] {
  return [
    { offset: 0, opacity: 1, easing: "step-end", ...extra },
    { offset: 1, opacity: 0, ...extra },
  ];
}

function fadeBlackPlan(): TransitionTrack[] {
  const m = FADE_MARGIN;
  const g = BLACK_GAP;
  return [
    { target: "black", frames: untilTheEnd({ zIndex: 1 }) },
    {
      target: "from",
      frames: [
        { offset: 0, visibility: "visible", opacity: 1, zIndex: 2 },
        { offset: m, visibility: "visible", opacity: 1, zIndex: 2, easing: SMOOTH },
        { offset: 0.5 - g, visibility: "visible", opacity: 0, zIndex: 2 },
        { offset: 1, visibility: "visible", opacity: 0, zIndex: 2 },
      ],
    },
    {
      target: "to",
      frames: [
        { offset: 0, opacity: 0, zIndex: 3 },
        { offset: 0.5 + g, opacity: 0, zIndex: 3, easing: SMOOTH },
        { offset: 1 - m, opacity: 1, zIndex: 3 },
        { offset: 1, opacity: 1, zIndex: 3 },
      ],
    },
  ];
}

function cutBlackPlan(): TransitionTrack[] {
  // Two keyframes at one offset: the value changes exactly there.
  return [
    { target: "black", frames: untilTheEnd({ zIndex: 1 }) },
    {
      target: "from",
      frames: [
        { offset: 0, visibility: "visible", zIndex: 2 },
        { offset: 0.5, visibility: "visible", zIndex: 2 },
        { offset: 0.5, visibility: "hidden", zIndex: 2 },
        { offset: 1, visibility: "hidden", zIndex: 2 },
      ],
    },
    { target: "to", frames: [{ offset: 0, opacity: 0, zIndex: 3, easing: "step-end" }, { offset: 1, opacity: 1, zIndex: 3 }] },
  ];
}

function pushPlan(v: readonly [number, number], w: number, h: number): TransitionTrack[] {
  const [dx, dy] = [v[0] * w, v[1] * h];
  const moves = (from: [number, number], z: number, extra: Frame): Keyframe[] => [
    { offset: 0, translate: pxs(from[0], from[1]), zIndex: z, easing: EASE_IN_QUAD, ...extra },
    { offset: 0.5, translate: pxs(from[0] + dx / 2, from[1] + dy / 2), zIndex: z, easing: EASE_OUT_QUAD, ...extra },
    { offset: 1, translate: pxs(from[0] + dx, from[1] + dy), zIndex: z, ...extra },
  ];
  return [
    { target: "from", frames: moves([0, 0], 0, { visibility: "visible" }) },
    { target: "to", frames: moves([-dx, -dy], 1, {}) },
  ];
}

/** A cover (the incoming slide moves in over the outgoing one) or an
 *  uncover (the outgoing one moves off the incoming one), on its table. */
function slidePlan(v: readonly [number, number], w: number, h: number, uncover: boolean): TransitionTrack[] {
  const diagonal = v[0] !== 0 && v[1] !== 0;
  const straight: PathTable = v[0] !== 0 ? (uncover ? "uncoverH" : "coverH") : uncover ? "uncoverV" : "coverV";
  // A diagonal's x and y keep their own pace (the films: a cover's y leads its x by up to 1%).
  const [tx, ty] = diagonal ? (uncover ? (["uncoverDiagX", "uncoverDiagY"] as const) : (["coverDiagX", "coverDiagY"] as const)) : [straight, straight];
  const [dx, dy] = [v[0] * w, v[1] * h];
  // The incoming slide comes from one travel back; the outgoing one goes one travel on.
  const [x0, y0] = uncover ? [0, 0] : [-dx, -dy];
  const [px, py] = [TABLES[tx], TABLES[ty]];
  const end = pxs(x0 + dx, y0 + dy);
  const path = (extra: Frame): Keyframe[] => px.map((p, i) => ({ offset: i / (px.length - 1), translate: pxs(x0 + dx * p, y0 + dy * py[i]!), ...extra }));
  const moving: TrackTarget = uncover ? "from" : "to";
  const still: TrackTarget = uncover ? "to" : "from";
  const shade = path({ zIndex: 2, opacity: 1 });
  shade.push({ offset: 1, translate: end, zIndex: 2, opacity: 0 });
  return [
    { target: still, frames: [{ zIndex: 0, visibility: "visible" }, { zIndex: 0, visibility: "visible" }] },
    { target: moving, frames: path({ zIndex: 1, visibility: "visible" }) },
    { target: "shade", frames: shade },
  ];
}

/** A soft edge's stops: smoothstep from 0 at `start` px to 1 at `start + band` px. */
function bandStops(start: number, band: number): string {
  const stops: string[] = [];
  for (let i = 0; i <= BAND_STOPS; i++) {
    const s = i / BAND_STOPS;
    stops.push(`rgba(0,0,0,${Math.round(smoothstep(s) * 10000) / 10000}) ${round2(start + band * s)}px`);
  }
  return stops.join(", ");
}

/** One mask layer: a gradient on a box whose position and size move
 *  linearly from the first frame to the last. */
interface MaskLayer {
  image: string;
  pos: [[number, number], [number, number]];
  size: [[number, number], [number, number]];
  composite: "add" | "exclude";
}

const sideOf = (dir: string | null): string => (dir !== null && SIDES.has(dir) ? dir : "l");

/**
 * Wipe: a band `WIPE_BAND` slide lengths wide, its centre from half a
 * length before the side it starts from to one and a half past it, at
 * constant speed. Drawn as one gradient on a box twice the travel long
 * that slides; nothing but its position moves.
 */
function wipeLayers(dir: string | null, w: number, h: number): MaskLayer[] {
  const side = sideOf(dir);
  const horizontal = side === "l" || side === "r";
  const L = horizontal ? w : h;
  const band = WIPE_BAND * L;
  const B = 2 * L;
  // `lead`: distance from the starting side to where the band reaches 0.
  const lead = (tau: number) => (-0.5 + 2 * tau) * L + band / 2;
  // The box's end at `lead`, its gradient from there: 0, the band, then 1.
  const toward = side === "l" ? "to right" : side === "r" ? "to left" : side === "u" ? "to bottom" : "to top";
  const image = `linear-gradient(${toward}, ${bandStops(0, band)})`;
  const start = (tau: number): number => {
    const e = lead(tau);
    // The box's top-left corner along the travel axis.
    return side === "l" ? w - e : side === "u" ? h - e : e - B;
  };
  const corner = (tau: number): [number, number] => (horizontal ? [start(tau), 0] : [0, start(tau)]);
  const size: [number, number] = horizontal ? [B, h] : [w, B];
  return [{ image, pos: [corner(0), corner(1)], size: [size, size], composite: "add" }];
}

/**
 * Split: the wipe's band and pace on each half, from the centre line out
 * (`out`, the default) or from both edges in. Each half is a gradient on
 * a box that ends at the centre line, so the halves never overlap and add
 * exactly; closing in is the complement of opening out (a full layer
 * excluding it), so both are drawn by boxes that only grow or shrink.
 */
function splitLayers(orient: string | null, dir: string | null, w: number, h: number): MaskLayer[] {
  const vertical = orient === "vert";
  const closing = dir === "in";
  const L = vertical ? w : h;
  const half = L / 2;
  const band = (WIPE_BAND / 2) * L;
  // Past the band's far end, so a box never shrinks to nothing.
  const K = Math.max(1, 0.01 * L);
  // The band's centre from the centre line: opening, from -¼ to ¾ of the
  // length; closing, the complement's, from ¾ to -¼.
  const centre = (tau: number) => (closing ? 0.75 - tau : -0.25 + tau) * L;
  const extent = (tau: number) => centre(tau) + band / 2 + K;
  const halfLayer = (first: boolean): MaskLayer => {
    // `first`: the half before the centre line (top, or left), whose box
    // grows away from it; the other's sits at it and grows on.
    const toward = vertical ? (first ? "to right" : "to left") : first ? "to bottom" : "to top";
    const at = (tau: number): [number, number] => {
      const a = first ? half - extent(tau) : half;
      return vertical ? [a, 0] : [0, a];
    };
    const size = (tau: number): [number, number] => (vertical ? [extent(tau), h] : [w, extent(tau)]);
    return { image: `linear-gradient(${toward}, rgba(0,0,0,0) 0px, ${bandStops(K, band)})`, pos: [at(0), at(1)], size: [size(0), size(1)], composite: "add" };
  };
  const layers = [halfLayer(true), halfLayer(false)];
  if (!closing) return layers;
  const full: MaskLayer = { image: "linear-gradient(#000, #000)", pos: [[0, 0], [0, 0]], size: [[w, h], [w, h]], composite: "exclude" };
  return [full, ...layers];
}

function maskPlan(layers: MaskLayer[]): TransitionTrack[] {
  const frame = (k: 0 | 1): Keyframe => ({
    offset: k,
    zIndex: 1,
    maskImage: layers.map((l) => l.image).join(", "),
    maskPosition: layers.map((l) => pxs(l.pos[k][0], l.pos[k][1])).join(", "),
    maskSize: layers.map((l) => pxs(l.size[k][0], l.size[k][1])).join(", "),
    maskRepeat: layers.map(() => "no-repeat").join(", "),
    maskComposite: layers.map((l) => l.composite).join(", "),
  });
  return [
    { target: "from", frames: [{ visibility: "visible", zIndex: 0 }, { visibility: "visible", zIndex: 0 }] },
    // The last frame is unmasked: the landed picture, with no seam where the halves meet.
    { target: "to", frames: [frame(0), frame(1), { offset: 1, zIndex: 1, maskImage: "none" }] },
  ];
}

/**
 * What a transition animates on a `w`×`h` slide: each track's keyframes,
 * over the whole duration (offsets 0–1). Null when it plays as a cut.
 * Pure; bounded whatever the input (at most `TABLES`' 101 frames a track).
 */
export function transitionPlan(tr: Transition, w: number, h: number): TransitionTrack[] | null {
  if (transitionPlayed(tr).as === "cut") return null;
  if (!(w > 0 && h > 0 && Number.isFinite(w) && Number.isFinite(h))) return null;
  switch (tr.kind) {
    case "fade-black":
      return fadeBlackPlan();
    case "cut-black":
      return cutBlackPlan();
    case "push":
      return pushPlan(VECTORS.get(sideOf(tr.dir))!, w, h);
    case "cover":
    case "pull":
      return slidePlan(VECTORS.get(tr.dir ?? "") ?? VECTORS.get("l")!, w, h, tr.kind === "pull");
    case "wipe":
      return maskPlan(wipeLayers(tr.dir, w, h));
    case "split":
      return maskPlan(splitLayers(tr.orient, tr.dir, w, h));
    default:
      return fadePlan();
  }
}

// --- playing --------------------------------------------------------------------

/** A layer added to the slot: absolute at the slides' place, never hit. */
function addLayer(slot: HTMLElement, target: "black" | "shade", w: number, h: number): HTMLElement {
  const el = slot.ownerDocument.createElement("div");
  el.setAttribute("aria-hidden", "true");
  el.dataset.pptxTransition = target;
  // Invisible unless its animation shows it.
  el.style.cssText = `position:absolute;left:0;top:0;width:${w}px;height:${h}px;background:#000;opacity:0;pointer-events:none`;
  slot.appendChild(el);
  return el;
}

/** The shade's opacity: the veil's, held by the keyframes' 0–1. */
function shaded(frames: Keyframe[]): Keyframe[] {
  return frames.map((f) => (typeof f.opacity === "number" ? { ...f, opacity: f.opacity * SHADE } : f));
}

/** Play `tr` from `swap.from` to `swap.to`. `finish()` lands at once. */
export function playTransition(swap: SlideSwap, tr: Transition, opts: TransitionOptions = {}): Playing {
  let resolve!: () => void;
  const finished = new Promise<void>((r) => (resolve = r));
  const anims: Animation[] = [];
  const added: HTMLElement[] = [];
  let done = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const land = (): void => {
    if (done) return;
    done = true;
    if (timer !== undefined) clearTimeout(timer);
    for (const a of anims) {
      try {
        a.cancel();
      } catch {
        // An animation on a slide already let go.
      }
    }
    for (const el of added) el.remove();
    resolve();
  };
  const playing: Playing = { finished, finish: land, approximate: false };
  const cap = opts.maxMs ?? TRANSITION_MAX_MS;
  const duration = Math.min(Math.max(0, Number.isFinite(tr.dur) ? tr.dur : 0), Number.isFinite(cap) ? Math.max(0, cap) : TRANSITION_MAX_MS);
  if (opts.reduced === true || !(duration > 0) || typeof swap.to.animate !== "function") {
    land();
    return playing;
  }
  try {
    const plan = transitionPlan(tr, swap.w, swap.h);
    const slot = swap.to.parentElement;
    if (plan === null || slot === null) {
      land();
      return playing;
    }
    const timing: KeyframeAnimationOptions = { duration, fill: "both", easing: "linear" };
    const layers = new Map<TrackTarget, HTMLElement>();
    for (const track of plan) {
      let el: HTMLElement;
      if (track.target === "from") el = swap.from;
      else if (track.target === "to") el = swap.to;
      else {
        el = layers.get(track.target) ?? addLayer(slot, track.target, swap.w, swap.h);
        if (!layers.has(track.target)) {
          layers.set(track.target, el);
          added.push(el);
        }
      }
      anims.push(el.animate(track.target === "shade" ? shaded(track.frames) : track.frames, timing));
    }
    timer = setTimeout(land, duration);
  } catch {
    land();
  }
  return playing;
}
