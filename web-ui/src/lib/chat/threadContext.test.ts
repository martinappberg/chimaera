import { describe, expect, it } from "vitest";
import { parseThreadContext } from "./threadContext";

const head =
  '[context from "Fix the parser" (s-1a2b) — where the conversation this thread was started from stood, oldest first; background, not a request. read_agent s-1a2b shows more.]';

describe("thread context", () => {
  it("parses a block followed by the user's words", () => {
    const text = `${head}\n> user: why does it fail?\n> assistant: the lexer drops [brackets]\n[end of context]\n\nWrite a test for it.\nThen fix it.`;
    expect(parseThreadContext(text)).toEqual({
      name: "Fix the parser",
      lines: ["user: why does it fail?", "assistant: the lexer drops [brackets]"],
      body: "Write a test for it.\nThen fix it.",
    });
  });

  it("parses a block that ends with an instruction and no first message", () => {
    const text = `[context from "A" (s-9) — oldest first.]\n> user: hi\n[end of context: read it and wait for the user's message]`;
    expect(parseThreadContext(text)).toEqual({ name: "A", lines: ["user: hi"], body: "" });
  });

  it("takes an empty name and no quoted lines", () => {
    expect(parseThreadContext('[context from "" (s-1) — x]\n[end of context]')).toEqual({
      name: "",
      lines: [],
      body: "",
    });
  });

  it("returns null for anything else", () => {
    expect(parseThreadContext("hello")).toBeNull();
    expect(parseThreadContext("[context from the page]\n> x\n[end of context]")).toBeNull();
    // A line inside that is not quoted.
    expect(parseThreadContext(`${head}\n> user: a\nstray\n[end of context]\n\nhi`)).toBeNull();
    // No end line.
    expect(parseThreadContext(`${head}\n> user: a`)).toBeNull();
    // Words straight after the end, with no blank line.
    expect(parseThreadContext(`${head}\n> user: a\n[end of context]\nhi`)).toBeNull();
    // Words after the instruction form.
    expect(parseThreadContext(`${head}\n> user: a\n[end of context: wait]\n\nhi`)).toBeNull();
    // A first line that never closes.
    expect(parseThreadContext('[context from "A (s-1) — x\n[end of context]')).toBeNull();
  });
});
