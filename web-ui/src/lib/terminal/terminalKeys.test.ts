import { describe, expect, it } from "vitest";
import { copyChord, pasteChord, wordNavigationInput } from "./terminalKeys";

const ctrlV = {
  type: "keydown", key: "v", code: "KeyV", altKey: false,
  ctrlKey: true, metaKey: false, shiftKey: false, isComposing: false,
};

describe("terminal copy chords", () => {
  const ctrlC = { ...ctrlV, key: "c", code: "KeyC" };
  it("copies on bare Ctrl+C and Ctrl+Shift+C on Windows", () => {
    expect(copyChord(ctrlC, "windows")).toBe(true);
    expect(copyChord({ ...ctrlC, shiftKey: true, key: "C" }, "windows")).toBe(true);
  });
  it("keeps bare Ctrl+C as ^C elsewhere off macOS", () => {
    expect(copyChord(ctrlC, "other")).toBe(false);
    expect(copyChord({ ...ctrlC, shiftKey: true, key: "C" }, "other")).toBe(true);
  });
  it("copies on Cmd+C on macOS, never on Ctrl+C", () => {
    expect(copyChord(ctrlC, "mac")).toBe(false);
    expect(copyChord({ ...ctrlC, ctrlKey: false, metaKey: true }, "mac")).toBe(true);
  });
  it("ignores AltGr, composition, key-up and other letters", () => {
    expect(copyChord({ ...ctrlC, altKey: true }, "windows")).toBe(false);
    expect(copyChord({ ...ctrlC, isComposing: true }, "windows")).toBe(false);
    expect(copyChord({ ...ctrlC, type: "keyup" }, "windows")).toBe(false);
    expect(copyChord(ctrlV, "windows")).toBe(false);
  });
  it("reads a non-Latin layout's C key by place", () => {
    expect(copyChord({ ...ctrlC, key: "с" }, "windows")).toBe(true);
  });
});

describe("terminal paste chords", () => {
  it("pastes on Ctrl+V and Ctrl+Shift+V on Windows, like Windows Terminal", () => {
    expect(pasteChord(ctrlV, "windows")).toBe(true);
    expect(pasteChord({ ...ctrlV, shiftKey: true, key: "V" }, "windows")).toBe(true);
  });
  it("keeps bare Ctrl+V as ^V elsewhere off macOS, and pastes on Ctrl+Shift+V", () => {
    expect(pasteChord(ctrlV, "other")).toBe(false);
    expect(pasteChord({ ...ctrlV, shiftKey: true, key: "V" }, "other")).toBe(true);
  });
  it("leaves macOS alone: Cmd+V is the browser's own paste, Ctrl+V is ^V", () => {
    for (const change of [{}, { shiftKey: true }, { ctrlKey: false, metaKey: true }])
      expect(pasteChord({ ...ctrlV, ...change }, "mac")).toBe(false);
  });
  it("follows the key typed, else the key's place", () => {
    // Dvorak: "v" typed on the Period key; QWERTY's V key types "k" there.
    expect(pasteChord({ ...ctrlV, code: "Period" }, "windows")).toBe(true);
    expect(pasteChord({ ...ctrlV, key: "k" }, "windows")).toBe(false);
    // Russian layout: "м" on the V key.
    expect(pasteChord({ ...ctrlV, key: "м" }, "windows")).toBe(true);
  });
  it("never pastes on other chords, AltGr, Cmd, composition or key up", () => {
    for (const platform of ["windows", "other"] as const) {
      for (const change of [
        { ctrlKey: false }, { ctrlKey: false, shiftKey: true }, { altKey: true },
        { metaKey: true }, { isComposing: true }, { type: "keyup" }, { type: "keypress" },
        { key: "c", code: "KeyC" }, { key: "x", code: "KeyX" },
      ]) expect(pasteChord({ ...ctrlV, shiftKey: true, ...change }, platform)).toBe(false);
    }
  });
});

const left = {
  type: "keydown", key: "ArrowLeft", altKey: true,
  ctrlKey: false, metaKey: false, shiftKey: false, isComposing: false,
};

describe("macOS terminal word navigation", () => {
  it("sends the same readline word movements locally and remotely", () => {
    expect(wordNavigationInput(left, true, "normal", false)).toBe("\x1bb");
    expect(wordNavigationInput({ ...left, key: "ArrowRight" }, true, "normal", false)).toBe("\x1bf");
  });
  it("leaves full-screen and application-cursor keys to the terminal", () => {
    expect(wordNavigationInput(left, true, "alternate", false)).toBeNull();
    expect(wordNavigationInput(left, true, "normal", true)).toBeNull();
  });
  it("preserves other platforms, modifier chords, composition, and Option characters", () => {
    expect(wordNavigationInput(left, false, "normal", false)).toBeNull();
    for (const change of [
      { altKey: false }, { ctrlKey: true }, { metaKey: true }, { shiftKey: true },
      { isComposing: true }, { type: "keyup" }, { type: "keypress" },
      { key: "ArrowUp" }, { key: "ArrowDown" }, { key: "å" }, { key: "f" }, { key: "p" },
    ]) expect(wordNavigationInput({ ...left, ...change }, true, "normal", false)).toBeNull();
  });
});
