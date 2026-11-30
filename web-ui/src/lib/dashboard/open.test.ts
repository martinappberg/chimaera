import { describe, expect, it } from "vitest";
import type { Session } from "../workspace/sessions";
import { parseOpenItems } from "../chat/openItems";
import { addReplyTag, foldCount, openChats } from "./open";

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

describe("openChats", () => {
  it("makes one group per chat, newest activity first, items in the agent's order", () => {
    const groups = openChats(
      [
        chat({ id: "a", display_name: "fix normalization", open_items: [item("batch", 10), item("cells", 30)] }),
        chat({ id: "b", open_items: [item("batch", 20)] }),
        chat({ id: "c", open_items: [] }),
      ],
      "w",
      new Map([["b", "methods draft"]]),
    );
    expect(groups.map((g) => [g.name, g.notes.map((n) => n.item.id), g.latestMs])).toEqual([
      ["fix normalization", ["batch", "cells"], 30],
      ["methods draft", ["batch"], 20],
    ]);
    const keys = groups.flatMap((g) => [g.key, ...g.notes.map((n) => n.key)]);
    expect(new Set(keys).size).toBe(keys.length);
  });

  it("skips the Mastermind, dead chats, terminals and other workspaces", () => {
    const items = [item("x", 1)];
    const groups = openChats(
      [
        chat({ id: "mm", mastermind: true, open_items: items }),
        chat({ id: "dead", alive: false, open_items: items }),
        chat({ id: "tui", ui: "term", open_items: items }),
        chat({ id: "far", workspace_id: "x", open_items: items }),
      ],
      "w",
      new Map(),
    );
    expect(groups).toEqual([]);
  });
});

describe("foldCount", () => {
  it("shows six groups, never a lone one behind a fold", () => {
    expect(foldCount(6, false)).toBe(6);
    expect(foldCount(7, false)).toBe(7);
    expect(foldCount(8, false)).toBe(6);
    expect(foldCount(8, true)).toBe(8);
  });
});

describe("addReplyTag", () => {
  const parsed = (id: string) => parseOpenItems([item(id, 1)])[0];
  it("starts a box, adds to the same chat's box once, replaces another chat's", () => {
    const a = addReplyTag(null, "s1", [parsed("x")]);
    expect(a.items.map((i) => i.id)).toEqual(["x"]);
    const b = addReplyTag(a, "s1", [parsed("y"), parsed("x")]);
    expect(b.items.map((i) => i.id)).toEqual(["x", "y"]);
    expect(addReplyTag(b, "s1", [parsed("x")])).toBe(b);
    expect(addReplyTag(b, "s2", [parsed("z")])).toEqual({ sessionId: "s2", items: [parsed("z")] });
  });
});
