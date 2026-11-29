import { afterEach, describe, expect, it, vi } from "vitest";
import type { MaskSet } from "./pptxPlay";
import type { Transition } from "./pptxTiming";

/**
 * A pattern transition plays its pictures only once every one of them is
 * loaded (`MaskSet.ready`): in Chrome a picture's first paint as a mask was
 * blank, half the frames of a dissolve, and in WebKit nothing showed until
 * the end. Otherwise it fades.
 */
const sets: { ready: boolean } = { ready: false };
vi.mock("./pptxPlay", async (orig) => {
  const real = await orig<typeof import("./pptxPlay")>();
  return {
    ...real,
    maskImages: (): MaskSet => ({ urls: Array.from({ length: 13 }, (_, i) => `url("blob:t/${i}")`), size: [1280, 720], offset: [0, 0], repeat: false, ready: sets.ready }),
    retainMasks: () => {},
    releaseMasks: () => {},
  };
});
const { playTransition } = await import("./pptxTransition");

const tr = (kind: Transition["kind"]): Transition => ({ kind, dir: null, orient: null, dur: 2000, advanceAfter: null, advanceOnClick: true, morph: null, element: kind });
function stage() {
  const frames: Keyframe[][] = [];
  const el = (slot: unknown) => ({
    parentElement: slot,
    style: {},
    setAttribute() {},
    removeAttribute() {},
    ownerDocument: { head: null },
    animate(f: Keyframe[]) {
      frames.push(f);
      return { cancel() {} };
    },
  });
  const slot = {};
  return { frames, swap: { from: el(slot) as unknown as HTMLElement, to: el(slot) as unknown as HTMLElement, w: 1280, h: 720 } };
}

afterEach(() => {
  sets.ready = false;
});

describe("pattern transitions and their pictures", () => {
  for (const kind of ["dissolve", "randomBar", "diamond", "plus", "zoom"] as const) {
    it(`${kind}: a fade while its pictures aren't loaded, the pictures once they are`, () => {
      const before = stage();
      playTransition(before.swap, tr(kind)).finish();
      const masks = (fs: Keyframe[][]) => fs.flat().filter((f) => typeof f.maskImage === "string" && f.maskImage !== "none").length;
      expect(masks(before.frames)).toBe(0);
      expect(before.frames.flat().some((f) => typeof f.opacity === "number" && f.opacity > 0 && f.opacity < 1)).toBe(false);
      sets.ready = true;
      const after = stage();
      playTransition(after.swap, tr(kind)).finish();
      expect(masks(after.frames)).toBeGreaterThan(10);
    });
  }
});
