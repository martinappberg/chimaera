import { describe, expect, it } from "vitest";
import { parseJobQuestion, signinHeading } from "./signin";

describe("parseJobQuestion", () => {
  it("reads a question, a kind it doesn't know as a secret, and nothing else", () => {
    expect(parseJobQuestion({ id: "q-1", kind: "confirm", text: "Continue (yes/no)?", program: "ssh" })).toEqual({
      id: "q-1",
      kind: "confirm",
      text: "Continue (yes/no)?",
      program: "ssh",
    });
    expect(parseJobQuestion({ id: "q-2", kind: "future", text: "Code:" })?.kind).toBe("secret");
    expect(parseJobQuestion({ id: "q-3", kind: "notice", text: "Touch your key" })?.kind).toBe("notice");
    for (const bad of [null, undefined, "q", {}, { id: "", text: "x" }, { id: "q", text: 3 }]) {
      expect(parseJobQuestion(bad)).toBeNull();
    }
  });
});

describe("signinHeading", () => {
  it("always names the program and that the plugin runs it", () => {
    expect(signinHeading({ kind: "secret", program: "ssh" })).toBe("ssh, run by this plugin, asks you to sign in");
    expect(signinHeading({ kind: "confirm", program: "ssh" })).toBe("ssh, run by this plugin, asks you to confirm");
    expect(signinHeading({ kind: "notice", program: "ssh" })).toBe("ssh, run by this plugin, asks for your attention");
    expect(signinHeading({ kind: "secret", program: " " })).toBe("A program, run by this plugin, asks you to sign in");
  });
});
