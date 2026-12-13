import { describe, expect, it } from "vitest";
import { defaultLayout, movePaneToRootEdge, setRatio, splitPane } from "./layout";
import { createPaneList, paneGeometry } from "./paneGeometry";

describe("stable pane geometry", () => {
  it("charges the fixed divider before splitting each axis, including nested rows", () => {
    let l = defaultLayout();
    const id = l.focusedPaneId;
    l = splitPane(l, id, "row");
    const outer = l.root.id;
    l = splitPane(l, id, "row");
    l = splitPane(l, id, "col");
    const { cells, dividers } = paneGeometry(l.root);
    expect(dividers[0].split.id).toBe(outer);
    expect(dividers.map((d) => d.bounds)).toEqual([
      "0% 0% 0% 0%",
      "0% calc(50% + 4px) 0% 0%",
      "0% calc(75% + 6px) 0% 0%",
    ]);
    expect(cells.map((c) => c.inset)).toEqual([
      "0% calc(75% + 6px) calc(50% + 4px) 0%",
      "0% 0% 0% calc(50% + 4px)",
      "0% calc(50% + 4px) 0% calc(25% + 2px)",
      "calc(50% + 4px) calc(75% + 6px) 0% 0%",
    ]);
  });

  it("keeps DOM order on a move and the view list itself through a resize", () => {
    let l = defaultLayout();
    const first = l.focusedPaneId;
    l = splitPane(l, first, "row");
    const list = createPaneList();
    const before = list(paneGeometry(l.root).cells);
    const resized = paneGeometry(setRatio(l, l.root.id, 0.25).root);
    expect(resized.cells.map((c) => c.inset)).toEqual([
      "0% calc(75% + 2px) 0% 0%",
      "0% 0% 0% calc(25% + 6px)",
    ]);
    expect(list(resized.cells)).toBe(before);
    const moved = paneGeometry(movePaneToRootEdge(l, first, "right").root);
    expect(moved.cells.map((c) => c.pane.id)).toEqual(before.map((p) => p.id));
    expect(moved.cells[0].inset).toBe("0% 0% 0% calc(50% + 4px)");
  });
});
