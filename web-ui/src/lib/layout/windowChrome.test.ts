import { describe, expect, it } from "vitest";
import type { LayoutNode } from "./layout";
import { titleBarPanes, titleBarRole, windowsShell } from "./windowChrome";

const pane = (id: string): LayoutNode => ({ type: "pane", id, tabs: [], active: 0 });
const split = (dir: "row" | "col", a: LayoutNode, b: LayoutNode): LayoutNode => ({ type: "split", id: `s-${dir}`, dir, ratio: 0.5, a, b });

describe("titleBarPanes", () => {
  it("one pane is the whole row and its corner", () => {
    const panes = titleBarPanes(pane("p1"));
    expect([...panes.top]).toEqual(["p1"]);
    expect(panes.corner).toBe("p1");
  });

  it("side by side: both are in the row, the right one under the buttons", () => {
    const panes = titleBarPanes(split("row", pane("l"), pane("r")));
    expect([...panes.top].sort()).toEqual(["l", "r"]);
    expect(panes.corner).toBe("r");
  });

  it("stacked: only the top pane is in the row", () => {
    const panes = titleBarPanes(split("col", pane("t"), pane("b")));
    expect([...panes.top]).toEqual(["t"]);
    expect(panes.corner).toBe("t");
  });

  it("a right column split: its top pane holds the corner, the bottom one stays out", () => {
    const panes = titleBarPanes(split("row", pane("l"), split("col", pane("rt"), pane("rb"))));
    expect([...panes.top].sort()).toEqual(["l", "rt"]);
    expect(panes.corner).toBe("rt");
  });

  it("a docked side panel holds the corner: every top pane stays in the row, none under the buttons", () => {
    const panes = titleBarPanes(split("row", pane("l"), split("col", pane("rt"), pane("rb"))), true);
    expect([...panes.top].sort()).toEqual(["l", "rt"]);
    expect(panes.corner).toBe("");
    expect(titleBarRole(panes, "rt")).toBe("top");
    expect(titleBarRole(panes, "l")).toBe("top");
  });

  it("one pane beside a docked side panel: in the row, not the corner", () => {
    const panes = titleBarPanes(pane("p1"), true);
    expect([...panes.top]).toEqual(["p1"]);
    expect(titleBarRole(panes, "p1")).toBe("top");
  });
});

describe("titleBarRole", () => {
  const panes = titleBarPanes(split("row", pane("l"), split("col", pane("rt"), pane("rb"))));

  it("names each pane's part in the row", () => {
    expect(titleBarRole(panes, "l")).toBe("top");
    expect(titleBarRole(panes, "rt")).toBe("corner");
    expect(titleBarRole(panes, "rb")).toBeNull();
  });

  it("no row (not the Windows app, Home, focus mode): no roles", () => {
    expect(titleBarRole(null, "l")).toBeNull();
  });
});

it("is not the Windows shell outside the native app", () => {
  expect(windowsShell).toBe(false);
});
