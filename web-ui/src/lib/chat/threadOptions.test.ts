import { describe, expect, it } from "vitest";
import type { AgentInfo } from "../workspace/launcher";
import {
  pickThreadAgent,
  carryThreadModel,
  pickThreadModel,
  threadAgents,
  threadChoiceLine,
  threadChoiceSummary,
  threadModelLabel,
  threadStart,
} from "./threadOptions";

const agent = (id: string, extra: Partial<AgentInfo> = {}): AgentInfo =>
  ({ id, name: id.toUpperCase(), installed: true, outdated: false, chatCapable: true, models: [], ...extra }) as AgentInfo;

describe("thread options", () => {
  const agents = threadAgents([
    agent("claude", { models: [{ id: "opus", label: "Opus" }] }),
    agent("codex", { models: [{ id: "gpt-5", label: "GPT-5" }] }),
    agent("grok", { installed: false }),
    agent("cursor", { outdated: true }),
    agent("agy", { chatCapable: false }),
  ]);

  it("offers installed, current, chat-capable agents", () => {
    expect(agents.map((a) => a.id)).toEqual(["claude", "codex"]);
  });

  it("falls back to the chat's agent when the suggested one cannot run", () => {
    expect(pickThreadAgent("codex", "claude", agents)).toBe("codex");
    expect(pickThreadAgent("grok", "claude", agents)).toBe("claude");
    expect(pickThreadAgent(null, "claude", agents)).toBe("claude");
    expect(pickThreadAgent("grok", "claude", [])).toBe("grok");
  });

  it("keeps a listed model, else sends none", () => {
    const codex = agents[1];
    expect(pickThreadModel("gpt-5", codex)).toBe("gpt-5");
    expect(pickThreadModel("gpt-9", codex)).toBeNull();
    expect(pickThreadModel(null, codex)).toBeNull();
  });

  it("switching agent keeps the model only when the new agent lists it", () => {
    const codex = agents[1];
    expect(carryThreadModel("gpt-5", codex)).toBe("gpt-5");
    expect(carryThreadModel("opus", codex)).toBeNull();
    expect(carryThreadModel(null, codex)).toBeNull();
    // A list that is empty or not loaded yet never carries the old agent's model.
    expect(carryThreadModel("opus", { id: "grok", name: "GROK", models: [] })).toBeNull();
  });

  it("labels models in the agent's own words, and what none means", () => {
    expect(threadModelLabel("gpt-5", agents[1], "claude")).toBe("GPT-5");
    expect(threadModelLabel(null, agents[0], "claude")).toBe("Same as this chat");
    expect(threadModelLabel(null, agents[1], "claude")).toBe("Default");
  });

  it("builds the start request: own agent as null, empty fields left out", () => {
    expect(threadStart({ agent: "claude", model: null, worktree: false }, "claude", "  ")).toEqual({ agent: null });
    expect(threadStart({ agent: "codex", model: "gpt-5", worktree: true }, "claude", " do it ", "s1")).toEqual({
      agent: "codex",
      model: "gpt-5",
      prompt: "do it",
      suggestion: "s1",
      worktree: true,
    });
    // A suggestion the user starts as a session of its own says so; a
    // thread, and the composer's starter (no choice), say nothing.
    expect(threadStart({ agent: "claude", model: null, worktree: false, own: true }, "claude", "x")).toEqual({
      agent: null,
      prompt: "x",
      own: true,
    });
    expect(threadStart({ agent: "claude", model: null, worktree: false, own: false }, "claude", "x")).toEqual({
      agent: null,
      prompt: "x",
    });
  });

  it("asks for context only when on, and never for a session of its own", () => {
    expect(threadStart({ agent: "claude", model: null, worktree: false, context: true }, "claude", "")).toEqual({
      agent: null,
      context: true,
    });
    expect(threadStart({ agent: "claude", model: null, worktree: false, context: false }, "claude", "x")).toEqual({
      agent: null,
      prompt: "x",
    });
    expect(
      threadStart({ agent: "claude", model: null, worktree: false, own: true, context: true }, "claude", "x"),
    ).toEqual({ agent: null, prompt: "x", own: true });
  });

  it("names only what was changed from a plain start", () => {
    expect(threadChoiceSummary({ agent: "claude", model: null, worktree: false, context: false }, "claude", agents)).toBe("");
    expect(threadChoiceSummary({ agent: "codex", model: null, worktree: true, context: true }, "claude", agents)).toBe(
      "CODEX · worktree · context",
    );
    expect(threadChoiceSummary({ agent: "claude", model: "opus", worktree: false }, "claude", agents)).toBe("Opus");
    // A session of its own takes no context.
    expect(
      threadChoiceSummary({ agent: "claude", model: null, worktree: false, own: true, context: true }, "claude", agents),
    ).toBe("");
  });

  it("says what a thread will be even when nothing was changed", () => {
    expect(threadChoiceLine({ agent: "claude", model: null, worktree: false, context: false }, "claude", agents)).toEqual([
      "same model",
      "no context",
    ]);
    expect(threadChoiceLine({ agent: "codex", model: null, worktree: true, context: true }, "claude", agents)).toEqual([
      "default model",
      "worktree",
      "with context",
    ]);
    // The parent's model by name, where it is known and kept.
    expect(
      threadChoiceLine({ agent: "claude", model: null, worktree: false, context: false }, "claude", agents, "Opus 5.5"),
    ).toEqual(["Opus 5.5", "no context"]);
    expect(
      threadChoiceLine({ agent: "codex", model: null, worktree: false, context: false }, "claude", agents, "Opus 5.5"),
    ).toEqual(["default model", "no context"]);
    // Where context is not on offer it is not mentioned.
    expect(threadChoiceLine({ agent: "claude", model: "opus", worktree: false }, "claude", agents)).toEqual(["Opus"]);
  });
});
