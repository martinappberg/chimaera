import { describe, expect, it } from "vitest";
import { matrixParts, rotateDeg, scaleParts, turnedBounds, unionBoxes, type MarkBox } from "./pptxTimelineMark";

/**
 * The outline's arithmetic. Finding the target's elements and measuring
 * them on the stage is verified live, in both engines.
 */

describe("computed values", () => {
  it("reads a 2D transform, and a flat matrix3d", () => {
    expect(matrixParts("none")).toBeNull();
    expect(matrixParts("matrix(0.5, 0, 0, 0.5, 10, 20)")).toEqual({ a: 0.5, b: 0, c: 0, d: 0.5 });
    expect(matrixParts("matrix3d(0, 1, 0, 0, -1, 0, 0, 0, 0, 0, 1, 0, 5, 6, 0, 1)")).toEqual({ a: 0, b: 1, c: -1, d: 0 });
    // Tilted out of the page, or with perspective: not a box on the slide.
    expect(matrixParts("matrix3d(1, 0, 0.5, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)")).toBeNull();
    expect(matrixParts("matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, -0.002, 0, 0, 0, 1)")).toBeNull();
    expect(matrixParts("matrix(1, 0, 0)")).toBeNull();
    expect(matrixParts("matrix(a, b, c, d, e, f)")).toBeNull();
  });

  it("reads rotate and scale as the engines print them", () => {
    expect(rotateDeg("none")).toBe(0);
    expect(rotateDeg("30deg")).toBe(30);
    expect(rotateDeg("-90deg")).toBe(-90);
    expect(rotateDeg("0.5turn")).toBe(180);
    expect(rotateDeg("3.141592653589793rad")).toBeCloseTo(180);
    expect(rotateDeg("x 30deg")).toBeNull();
    expect(rotateDeg("1 0 0 30deg")).toBeNull();
    expect(scaleParts("none")).toEqual([1, 1]);
    expect(scaleParts("1.5")).toEqual([1.5, 1.5]);
    expect(scaleParts("1.5 2")).toEqual([1.5, 2]);
    expect(scaleParts("1.5 2 1")).toEqual([1.5, 2]);
    expect(scaleParts("big")).toBeNull();
  });
});

describe("boxes", () => {
  it("a turned box's bounds", () => {
    expect(turnedBounds(100, 40, 0)).toEqual({ w: 100, h: 40 });
    const q = turnedBounds(100, 40, 90);
    expect(q.w).toBeCloseTo(40);
    expect(q.h).toBeCloseTo(100);
    const d = turnedBounds(100, 100, 45);
    expect(d.w).toBeCloseTo(141.42, 1);
  });

  it("one box is itself; none is nothing", () => {
    const b: MarkBox = { cx: 10, cy: 20, w: 30, h: 40, deg: 15 };
    expect(unionBoxes([b])).toBe(b);
    expect(unionBoxes([])).toBeNull();
  });

  it("upright boxes join into their bounding box", () => {
    expect(
      unionBoxes([
        { cx: 50, cy: 10, w: 100, h: 20, deg: 0 },
        { cx: 50, cy: 30, w: 100, h: 20, deg: 0 },
        { cx: 30, cy: 50, w: 60, h: 20, deg: 0 },
      ]),
    ).toEqual({ cx: 50, cy: 30, w: 100, h: 60, deg: 0 });
  });

  it("paragraphs of a turned shape join in the shape's own frame", () => {
    // Two lines stacked along a shape turned 90°: on screen they sit side by side.
    const got = unionBoxes([
      { cx: 110, cy: 50, w: 100, h: 20, deg: 90 },
      { cx: 90, cy: 50, w: 100, h: 20, deg: 90 },
    ])!;
    expect(got.deg).toBe(90);
    expect(got.w).toBeCloseTo(100);
    expect(got.h).toBeCloseTo(40);
    expect(got.cx).toBeCloseTo(100);
    expect(got.cy).toBeCloseTo(50);
  });

  it("boxes turned differently join by their bounds, upright", () => {
    const got = unionBoxes([
      { cx: 0, cy: 0, w: 100, h: 20, deg: 90 },
      { cx: 100, cy: 0, w: 20, h: 20, deg: 0 },
    ])!;
    expect(got.deg).toBe(0);
    expect(got.w).toBeCloseTo(120);
    expect(got.h).toBeCloseTo(100);
    expect(got.cx).toBeCloseTo(50);
  });
});
