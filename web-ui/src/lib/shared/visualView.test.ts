import { afterEach, describe, expect, it, vi } from "vitest";
import { focusedVisual, visualView, visibleBox } from "./visualView";

class Rect {
  constructor(readonly left: number, readonly top: number, readonly width: number, readonly height: number) {}
  get right() { return this.left + this.width; }
  get bottom() { return this.top + this.height; }
}

function viewer(bounds: Rect, parentElement: HTMLElement | null = null) {
  return {
    parentElement,
    getBoundingClientRect: () => bounds,
    toggleAttribute: vi.fn(),
    closest: () => null,
    contains: (child: HTMLElement) => child.parentElement?.getBoundingClientRect() === bounds,
    querySelector: () => null,
  } as unknown as HTMLElement;
}

function setup(...nodes: HTMLElement[]) {
  vi.stubGlobal("DOMRect", Rect);
  vi.stubGlobal("innerWidth", 800);
  vi.stubGlobal("innerHeight", 600);
  vi.stubGlobal("getComputedStyle", () => ({ overflowX: "hidden", overflowY: "hidden", visibility: "visible" }));
  vi.stubGlobal("document", {
    querySelector: (selector: string) => selector === ".pane.focused .layer.active" ? { querySelectorAll: () => nodes } : null,
  });
}

describe("focused visual content", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("clips to both the scrolling container and the window", () => {
    setup();
    const panel = viewer(new Rect(-10, 25, 600, 750));
    expect(visibleBox(viewer(new Rect(-30, -10, 950, 870), panel))).toEqual(new Rect(0, 25, 590, 575));
    expect(visibleBox(viewer(new Rect(605, 100, 120, 60), panel))).toBeNull();
  });

  it("requires a host registration even if document content mimics a viewer", () => {
    const node = viewer(new Rect(30, 20, 400, 250));
    setup(node);
    expect(focusedVisual()).toBeNull();
    const action = visualView(node, { label: "one" });
    action.update({ label: "two" });
    expect(focusedVisual()?.info.label).toBe("two");
    action.destroy();
    expect(focusedVisual()).toBeNull();
  });

  it("prefers a marked embedded viewer over the largest preview or the extension shell", () => {
    const shell = viewer(new Rect(0, 0, 800, 600));
    const large = viewer(new Rect(0, 0, 500, 500), shell);
    const small = viewer(new Rect(500, 0, 200, 200), shell);
    setup(shell, large, small);
    for (const node of [shell, large, small]) visualView(node, { label: "registered" });
    expect(focusedVisual()?.node).toBe(large);
    const mark = { closest: () => small };
    Object.assign(shell, { querySelector: () => mark });
    Object.assign(small, { querySelector: () => mark });
    expect(focusedVisual()?.node).toBe(small);
    Object.assign(small, { closest: () => shell });
    expect(focusedVisual()?.node).toBe(large);
  });
});
