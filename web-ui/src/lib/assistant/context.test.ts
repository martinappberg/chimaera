import { describe, expect, it } from "vitest";
import { composeAssistantMessage, composeContext, parseAssistantMessage, SELECTION_MAX, type AssistantContext } from "./context";

const empty: AssistantContext = { focused: null, open: [], selection: null, agents: [] };

describe("composeAssistantMessage", () => {
  it("sends the words alone when the window knows nothing", () => {
    expect(composeAssistantMessage(empty, "what changed?")).toBe("what changed?");
    expect(parseAssistantMessage("what changed?")).toBeNull();
  });

  it("puts the block before the words and gives the words back", () => {
    const ctx: AssistantContext = {
      focused: "file paper.pdf",
      open: ["agent QC figures (s-1a2b3c4d)"],
      selection: { where: "paper.pdf, p. 3 region", text: "", image: true },
      agents: [{ id: "s-1a2b3c4d", name: "QC\nfigures", state: "working" }],
    };
    const text = composeAssistantMessage(ctx, "what is the dashed line?\n\nand the axis?");
    expect(text.split("\n")[0]).toBe("[workspace context: what the user's window shows right now]");
    expect(text).toContain("agents: QC figures (s-1a2b3c4d, working)");
    expect(text).toContain("selected in paper.pdf, p. 3 region (the selected region is attached as an image):");
    const back = parseAssistantMessage(text);
    expect(back?.body).toBe("what is the dashed line?\n\nand the axis?");
    expect(back?.lines[0]).toBe("focused: file paper.pdf");
  });

  it("asks for an answer that fits a small card, and says nothing of a roomy one", () => {
    expect(composeAssistantMessage({ ...empty, room: "small" }, "why?")).toContain("answer space: a small card");
    expect(composeAssistantMessage({ ...empty, room: "large" }, "why?")).not.toContain("answer space");
    expect(composeAssistantMessage({ ...empty, room: "large" }, "why?")).toContain("answer shape: open with one short sentence");
    expect(composeAssistantMessage(empty, "why?")).toBe("why?");
  });

  it("quotes a selection line by line and cuts a long one", () => {
    const ctx: AssistantContext = { ...empty, selection: { where: "notes.md", text: "one\ntwo", image: false } };
    expect(composeContext(ctx)).toContain("selected in notes.md:\n> one\n> two\n[end of context]");
    const long: AssistantContext = { ...empty, selection: { where: "a", text: "x".repeat(SELECTION_MAX + 50), image: false } };
    expect(composeContext(long)).toContain(`${"x".repeat(SELECTION_MAX)}…`);
  });

  it("distinguishes recently closed conversations from live chats with a finished turn", () => {
    const block = composeContext({
      ...empty, workspace: "Lab · 2 agents", recent: ["Prior\nrun"],
      agents: [
        { id: "a", name: "Analysis", state: "turn finished just now, unread" },
        { id: "b", name: "Figures", state: "waiting for your input" },
      ],
    });
    expect(block).toContain("workspace: Lab · 2 agents");
    expect(block).toContain("Analysis (a, turn finished just now, unread)");
    expect(block).toContain("Figures (b, waiting for your input)");
    expect(block).toContain("recently closed: Prior run");
  });

  it("names how many open views it left out", () => {
    const ctx: AssistantContext = { ...empty, open: Array.from({ length: 15 }, (_, i) => `file ${i}`) };
    expect(composeContext(ctx)).toContain("· and 3 more");
  });

  it("leaves a message that only looks like one alone", () => {
    expect(parseAssistantMessage("[workspace context] hello")).toBeNull();
  });
});
