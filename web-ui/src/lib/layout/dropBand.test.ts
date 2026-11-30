import { afterEach, describe, expect, it } from "vitest";
import { BAND_MAX_FRAC, bandFraction, holdBandShares, paneBandFraction, REF_BAND_FRAC, registerPane, unregisterPane } from "./dnd";

// The "@ reference" / "link to agent" band is the drop target that means
// "into this input". Its share of the pane decides whether a release on the
// composer references a file or falls through to a tile zone (and moves the
// dragged tab into the pane).
describe("bandFraction", () => {
  it("is the fixed share where the pane shows no input area (a terminal's agent)", () => {
    expect(bandFraction(800, null)).toBe(REF_BAND_FRAC);
  });

  it("keeps the fixed share while the input area fits inside it", () => {
    // A one-line composer: 90px of an 800px pane.
    expect(bandFraction(800, 710)).toBe(REF_BAND_FRAC);
  });

  it("grows to hold a taller input area, so its top is still the band", () => {
    // A long draft with attachments: 300px of an 800px pane.
    expect(bandFraction(800, 500)).toBeCloseTo(0.375);
  });

  it("holds the input area of a short pane", () => {
    // A split-down chat: the same 120px composer is 40% of a 300px pane.
    expect(bandFraction(300, 180)).toBeCloseTo(0.4);
  });

  it("never takes more than the cap: the tile zones keep the rest", () => {
    expect(bandFraction(300, 60)).toBe(BAND_MAX_FRAC);
  });

  it("falls back to the fixed share for a pane with no height", () => {
    expect(bandFraction(0, 0)).toBe(REF_BAND_FRAC);
  });
});

describe("paneBandFraction during a drag", () => {
  const g = globalThis as Record<string, unknown>;
  const saved = g.window;
  afterEach(() => {
    g.window = saved;
  });

  /** A pane 800 px tall whose composer's top sits at `inputTop`; counts how
   *  often its subtree is queried. */
  function pane(id: string, inputTop: number) {
    const listeners = new Map<string, () => void>();
    g.window = {
      addEventListener: (t: string, f: () => void) => listeners.set(t, f),
      removeEventListener: (t: string) => listeners.delete(t),
    };
    const rect = (top: number, height: number) => ({ top, height }) as DOMRect;
    const band = { closest: () => null, getBoundingClientRect: () => rect(inputTop, 800 - inputTop) };
    const counts = { queries: 0 };
    const root = { getBoundingClientRect: () => rect(0, 800) } as unknown as HTMLElement;
    const content = {
      querySelectorAll: () => {
        counts.queries++;
        return [band];
      },
    } as unknown as HTMLElement;
    registerPane(id, { root, content, tabbar: null });
    return {
      counts,
      listeners,
      move: (top: number) => (inputTop = top),
      done: () => unregisterPane(id, root),
    };
  }

  it("measures each pane once per drag, and live outside one", () => {
    const p = pane("p-band", 500);
    expect(paneBandFraction("p-band")).toBeCloseTo(0.375);
    expect(paneBandFraction("p-band")).toBeCloseTo(0.375);
    expect(p.counts.queries).toBe(2);

    const release = holdBandShares();
    p.counts.queries = 0;
    for (let frame = 0; frame < 60; frame++) expect(paneBandFraction("p-band")).toBeCloseTo(0.375);
    expect(p.counts.queries).toBe(1);

    // A window resize measures again on the next frame.
    p.move(400);
    p.listeners.get("resize")?.();
    expect(paneBandFraction("p-band")).toBeCloseTo(0.5);
    expect(p.counts.queries).toBe(2);

    release();
    expect(p.listeners.has("resize")).toBe(false);
    p.move(500);
    expect(paneBandFraction("p-band")).toBeCloseTo(0.375);
    expect(p.counts.queries).toBe(3);
    p.done();
  });
});
