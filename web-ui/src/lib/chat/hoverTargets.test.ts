import { describe, expect, it } from "vitest";
import { HoverTargets, refFragment } from "./hoverTargets";

describe("refFragment", () => {
  it("keeps a link's own fragment, else names the lines", () => {
    expect(refFragment({ path: "notes.md" }, "notes.md#Results")).toBe("Results");
    expect(refFragment({ path: "paper.pdf" }, "paper.pdf#page=3")).toBe("page=3");
    expect(refFragment({ path: "src/a.rs", line: 12 })).toBe("L12");
    expect(refFragment({ path: "src/a.rs", line: 12, endLine: 20 })).toBe("L12-L20");
    expect(refFragment({ path: "src/a.rs", line: 12 }, "src/a.rs")).toBe("L12");
    expect(refFragment({ path: "notes.md" }, "notes.md#")).toBeNull();
    expect(refFragment({ path: "notes.md" })).toBeNull();
  });
  it("names the slide a path written in prose points at", () => {
    expect(refFragment({ path: "deck.pptx", at: { slide: 3, click: 2 } })).toBe("slide=3&click=2");
    expect(refFragment({ path: "deck.pptx", at: { slideId: 257 } })).toBe("slide=id:257");
    expect(refFragment({ path: "deck.pptx", at: { slideId: 257, click: 0 } })).toBe("slide=id:257&click=0");
    // A click with no slide names none: the deck's first slide, as drawn.
    expect(refFragment({ path: "deck.pptx", at: { click: 2 } })).toBeNull();
    expect(refFragment({ path: "paper.pdf", at: { page: 3 } })).toBeNull();
  });
});

describe("a target previewed only while it is small", () => {
  const el = (width: number) => ({ getBoundingClientRect: () => ({ width }) }) as unknown as Element;
  it("previews a narrow tile and not one drawn as large as the preview", () => {
    const reg = new HoverTargets();
    const tile = el(195);
    const half = el(298.5);
    const lone = el(625);
    for (const e of [tile, half, lone]) reg.set(e, { path: "/w/deck.pptx", fragment: "slide=2&click=1", below: 260 });
    expect(reg.targetOf(tile)?.target).toMatchObject({ kind: "file", fragment: "slide=2&click=1" });
    expect(reg.targetOf(half)).toBeNull();
    expect(reg.targetOf(lone)).toBeNull();
    // Without the rule a target previews at any width (a chip, a path link).
    const chip = el(900);
    reg.set(chip, { path: "/w/deck.pptx", fragment: null });
    expect(reg.targetOf(chip)).not.toBeNull();
  });
});

describe("HoverTargets", () => {
  it("answers only for elements it was given, escaping the path", () => {
    const reg = new HoverTargets();
    const el = {} as Element;
    const forged = {} as Element;
    reg.set(el, { path: "/scratch/run#2/50% plan.md", fragment: "Results", note: "changed after this turn" });
    expect(reg.targetOf(el)).toEqual({
      target: { kind: "file", target: "/scratch/run%232/50%25%20plan.md#Results", fragment: "Results", byName: false },
      note: "changed after this turn",
    });
    expect(reg.targetOf(forged)).toBeNull();
    reg.delete(el);
    expect(reg.targetOf(el)).toBeNull();
  });
});
