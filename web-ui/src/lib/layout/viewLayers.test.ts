import { compile } from "svelte/compiler";
import { describe, expect, it } from "vitest";
import paneViews from "./PaneViews.svelte?raw";
import {
  activateTab, defaultLayout, detachTab, dropTab, dropTabAtRootEdge, findPane,
  movePane, moveTabDirection, openFile, openSession, panes, setPaneFont, splitPane,
  toggleZoom, type Layout,
} from "./layout";
import { viewLayers } from "./viewLayers";

const sessions = new Map([
  ["shell", { ui: "term" as const }],
  ["agent", { ui: "chat" as const }],
]);

function show(layout: Layout, recent: string[] = [], dirty = new Set<string>()) {
  return viewLayers(panes(layout.root), layout.zoomedPaneId, recent, sessions, dirty);
}

describe("window view lifetime", () => {
  it("parks the other pane on zoom and never opens its cold tabs on restore", () => {
    let l = openFile(openFile(defaultLayout(), "/cold"), "/deck.pptx");
    l = openSession(splitPane(l, l.focusedPaneId, "row"), "agent");
    const before = show(l);
    const zoomed = show(toggleZoom(l), before.recent);
    expect(zoomed.layers.map(({ key, active, mounted }) => [key, active, mounted])).toEqual([
      ["f:/cold", false, false],
      ["f:/deck.pptx", false, true],
      ["s:agent", true, true],
    ]);
    expect(show(l, zoomed.recent)).toEqual(before);
    expect(show(toggleZoom(l)).recent).toEqual(["s:agent"]);
  });

  it("carries parked tabs through a merge and drops their keys on close", () => {
    let l = openFile(defaultLayout(), "/notes");
    const left = l.focusedPaneId;
    l = openSession(splitPane(l, left, "row"), "agent");
    const before = show(l);
    l = openFile(l, "/deck");
    const right = l.focusedPaneId;
    const split = show(l, before.recent);
    l = movePane(l, right, left, "center");
    const merged = show(l, split.recent);
    expect(merged.layers.map((v) => [v.key, v.pane.id, v.mounted, v.active])).toEqual([
      ["f:/notes", left, true, false],
      ["s:agent", left, true, false],
      ["f:/deck", left, true, true],
    ]);
    expect(show(detachTab(l, left, 1), merged.recent).recent).not.toContain("s:agent");
  });

  it("parks PTYs in the pool while retaining chats and moved file views", () => {
    let l = openSession(defaultLayout(), "agent");
    const chat = show(l);
    l = openSession(l, "shell");
    const both = show(l, chat.recent);
    expect(both.recent).toEqual(["s:agent"]);
    l = openFile(l, "/deck");
    const opened = show(l, both.recent);
    expect(opened.layers.map((v) => v.mounted)).toEqual([true, false, true]);
    l = moveTabDirection(l, "right");
    const moved = show(l, opened.recent);
    expect(moved.layers.find((v) => v.key === "f:/deck")?.pane.id).toBe(l.focusedPaneId);
    expect(moved.layers.filter((v) => v.active).map((v) => v.key)).toEqual(["s:shell", "f:/deck"]);
    expect(show(toggleZoom(l), moved.recent).layers[1].mounted).toBe(false);
  });

  it("bounds each pane independently, keeps dirty files, and never resurrects evictions", () => {
    let l = defaultLayout();
    const left = l.focusedPaneId;
    const dirty = new Set(["/0"]);
    let live = show(l);
    for (let i = 0; i < 10; i++) {
      l = openFile(l, "/" + i);
      live = show(l, live.recent, dirty);
    }
    expect(live.recent).toHaveLength(8);
    expect(live.recent).toContain("f:/0");
    expect(live.recent).not.toContain("f:/1");
    l = openFile(splitPane(l, left, "col"), "/other");
    live = show(l, live.recent, dirty);
    expect(live.recent).toHaveLength(9);
    l = movePane(l, l.focusedPaneId, left, "center");
    live = show(l, live.recent, dirty);
    expect(live.recent).toHaveLength(8);
    expect(live.recent).toContain("f:/0");
    expect(live.recent).not.toContain("f:/3");
    l = detachTab(l, left, 10);
    live = show(l, live.recent, dirty);
    expect(live.recent).toHaveLength(7);
    expect(show(activateTab(l, left, 3), live.recent, dirty).recent[0]).toBe("f:/3");
  });

  it("moves a last tab to a new edge with its pane identity and pins it", () => {
    let l = openFile(defaultLayout(), "/notes");
    const left = l.focusedPaneId;
    l = openFile(splitPane(l, left, "row"), "/deck", true);
    const id = l.focusedPaneId;
    l = setPaneFont(l, id, 17);
    const tab = findPane(l.root, id)!.tabs[0];
    for (const moved of [dropTab(l, tab, left, "bottom"), dropTabAtRootEdge(l, tab, "top")]) {
      expect(findPane(moved.root, id)).toMatchObject({ number: 2, fontSize: 17 });
      expect(findPane(moved.root, id)!.tabs[0]).toEqual({ surface: "file", path: "/deck" });
    }
    expect(dropTabAtRootEdge(l, tab, "right")).toBe(l);
  });
});

// Every session push plans new layer objects. A view's props must read its
// fields through deriveds: read straight off the layer, they re-ran every
// effect in every view, and a terminal lost focus under the user's typing.
it("feeds each view values, not the layer object a push replaces", () => {
  const { code } = compile(paneViews, { filename: "PaneViews.svelte", generate: "client" }).js;
  const body = code.slice(code.lastIndexOf("$.each("));
  for (const field of ["key", "pane", "tab", "active", "mounted"]) {
    expect(body).toMatch(new RegExp(`const ${field} = \\$\\.derived\\(`));
  }
  // Nothing past those reads the layer itself.
  expect(body.replace(/const \w+ = \$\.derived\(.*\);/g, "")).not.toContain("$.get(layer)");
});
