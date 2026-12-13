import type { LayoutNode, PaneNode, SplitNode } from "./layout";

export const DIVIDER_PX = 8;

// A coordinate is a fraction of the stage plus a fixed pixel correction
// for the dividers. CSS resolves it on resize, including during a kai or
// sidebar drag. No ResizeObserver or per-frame pane measurements.
interface Edge {
  fraction: number;
  px: number;
}

interface Box {
  top: Edge;
  right: Edge;
  bottom: Edge;
  left: Edge;
}

const start = { fraction: 0, px: 0 };
const end = { fraction: 1, px: 0 };

function divide(a: Edge, b: Edge, ratio: number): [Edge, Edge] {
  const fraction = a.fraction + (b.fraction - a.fraction) * ratio;
  const px = a.px + (b.px - a.px - DIVIDER_PX) * ratio;
  return [{ fraction, px }, { fraction, px: px + DIVIDER_PX }];
}

function length(edge: Edge, fromEnd = false): string {
  const percent = (fromEnd ? 1 - edge.fraction : edge.fraction) * 100;
  const px = fromEnd ? -edge.px : edge.px;
  return px === 0 ? `${percent}%` : `calc(${percent}% + ${px}px)`;
}

function inset(box: Box): string {
  return [length(box.top), length(box.right, true), length(box.bottom, true), length(box.left)].join(" ");
}

/** Only the model is recursive. A pane has one stable parent throughout
 * splits, collapses and whole-pane moves, including while zoomed. */
export function paneGeometry(root: LayoutNode) {
  const cells: { pane: PaneNode; inset: string }[] = [];
  const dividers: { split: SplitNode; bounds: string }[] = [];
  function visit(node: LayoutNode, box: Box): void {
    if (node.type === "pane") {
      cells.push({ pane: node, inset: inset(box) });
      return;
    }
    const row = node.dir === "row";
    const near = row ? "left" : "top";
    const far = row ? "right" : "bottom";
    const [a, b] = divide(box[near], box[far], node.ratio);
    dividers.push({ split: node, bounds: inset(box) });
    visit(node.a, { ...box, [far]: a });
    visit(node.b, { ...box, [near]: b });
  }
  visit(root, { top: start, right: end, bottom: end, left: start });
  // Match numbered keyboard navigation. Reordering DOM siblings can reload
  // iframes even if Svelte keeps the component instance.
  cells.sort((a, b) => (a.pane.number ?? 0) - (b.pane.number ?? 0));
  return { cells, dividers };
}

/** A divider drag replaces the ancestors of a pane on every frame.
 * Keep that geometry-only change out of view loading and retention. */
export function createPaneList() {
  let previous: PaneNode[] = [];
  return (cells: readonly { pane: PaneNode }[]): PaneNode[] => {
    if (cells.length !== previous.length || cells.some(({ pane }, i) => pane !== previous[i])) {
      previous = cells.map(({ pane }) => pane);
    }
    return previous;
  };
}
