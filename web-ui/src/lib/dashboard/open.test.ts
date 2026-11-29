import { describe, expect, it } from "vitest";
import type { Session } from "../workspace/sessions";
import { foldCount, openNotes } from "./open";

function item(id: string, updated: number) {
  return {
    id,
    question: `Which ${id}?`,
    why: "It matters.",
    pick: "A",
    because: "It is faster.",
    raised_ms: 1,
    updated_ms: updated,
  };
}

function chat(over: Partial<Session>): Session {
  return {
    id: "a",
    name: "a",
    cwd: "/w",
    cols: 80,
    rows: 24,
    created_at: 1,
    alive: true,
    exit_status: null,
    title: null,
    workspace_id: "w",
    kind: "agent",
    agent_state: "running",
    agent_title: null,
    ui: "chat",
    ...over,
  };
}

describe("openNotes", () => {
  it("gathers every live chat's items, newest first, named by the chat", () => {
    const notes = openNotes(
      [
        chat({ id: "a", display_name: "fix normalization", open_items: [item("batch", 10), item("cells", 30)] }),
        chat({ id: "b", open_items: [item("batch", 20)] }),
      ],
      "w",
      new Map([["b", "methods draft"]]),
    );
    expect(notes.map((n) => [n.source, n.item.id])).toEqual([
      ["fix normalization", "cells"],
      ["methods draft", "batch"],
      ["fix normalization", "batch"],
    ]);
    expect(new Set(notes.map((n) => n.key)).size).toBe(3);
  });

  it("skips the Mastermind, dead chats, terminals and other workspaces", () => {
    const items = [item("x", 1)];
    const notes = openNotes(
      [
        chat({ id: "mm", mastermind: true, open_items: items }),
        chat({ id: "dead", alive: false, open_items: items }),
        chat({ id: "tui", ui: "term", open_items: items }),
        chat({ id: "far", workspace_id: "x", open_items: items }),
      ],
      "w",
      new Map(),
    );
    expect(notes).toEqual([]);
  });
});

describe("foldCount", () => {
  it("shows four, never a lone one behind a fold", () => {
    expect(foldCount(3, false)).toBe(3);
    expect(foldCount(5, false)).toBe(5);
    expect(foldCount(6, false)).toBe(4);
    expect(foldCount(6, true)).toBe(6);
  });
});
