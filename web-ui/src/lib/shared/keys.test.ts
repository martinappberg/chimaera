import { afterEach, describe, expect, it, vi } from "vitest";
import { chordDigit, fontChord, isMac, matchChord, menuChord, paneMoveChord, parseChord } from "./keys";

function digit(modifiers: Partial<KeyboardEvent>): KeyboardEvent {
  return { code: "Digit2", key: "@", metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...modifiers } as KeyboardEvent;
}

describe("numbered pane shortcuts", () => {
  it("distinguishes the session chord from the move chord using physical digits", () => {
    const session = digit({ metaKey: true });
    const move = digit({ metaKey: true, ctrlKey: true });
    expect(chordDigit(session, "cmd")).toBe(2);
    expect(chordDigit(session, "cmd", true)).toBeNull();
    expect(chordDigit(move, "cmd")).toBeNull();
    expect(chordDigit(move, "cmd", true)).toBe(2);
  });

  it("uses Control+Cmd for every destination while leaving screenshot chords alone", () => {
    for (let n = 1; n <= 9; n++) {
      const move = digit({ metaKey: true, ctrlKey: true, code: `Digit${n}` });
      expect(chordDigit(move, "cmd", true)).toBe(n);
      expect(matchChord(move, parseChord(paneMoveChord(n, "cmd"), "cmd")!)).toBe("hit");
      expect(chordDigit(digit({ metaKey: true, shiftKey: true, code: `Digit${n}` }), "cmd", true)).toBeNull();
    }
  });

  it("uses Alt for the second layer when the base already spends Shift", () => {
    expect(chordDigit(digit({ ctrlKey: true, shiftKey: true }), "ctrl-shift")).toBe(2);
    expect(chordDigit(digit({ ctrlKey: true, shiftKey: true, altKey: true }), "ctrl-shift", true)).toBe(2);
    expect(chordDigit(digit({ ctrlKey: true, shiftKey: true }), "ctrl-shift", true)).toBeNull();
    expect(chordDigit(digit({ altKey: true, shiftKey: true }), "alt", true)).toBe(2);
  });

  it("rejects unrelated modifiers and non-digit keys", () => {
    expect(chordDigit(digit({ metaKey: true, altKey: true, shiftKey: true }), "cmd", true)).toBeNull();
    expect(chordDigit(digit({ metaKey: true, ctrlKey: true, code: "KeyQ" }), "cmd", true)).toBeNull();
  });
});

function letter(code: string, modifiers: Partial<KeyboardEvent>): KeyboardEvent {
  return { code, key: code.slice(3).toLowerCase(), metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...modifiers } as KeyboardEvent;
}

describe("agent and terminal cycle chords", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  async function chordsOn(platform: string) {
    vi.stubGlobal("window", {});
    vi.stubGlobal("navigator", { platform });
    vi.resetModules();
    const keys = await import("./keys");
    const chord = (id: string) => keys.parseChord(keys.ACTION_BY_ID.get(id)!.def, "auto")!;
    return { keys, agents: chord("cycleAgents"), terminals: chord("cycleTerminals") };
  }

  it("is Control+Cmd+A and Control+Cmd+T on macOS, and nothing wider", async () => {
    const { keys, agents, terminals } = await chordsOn("MacIntel");
    const ctrlCmd = { metaKey: true, ctrlKey: true };
    expect(keys.matchChord(letter("KeyA", ctrlCmd), agents)).toBe("hit");
    expect(keys.matchChord(letter("KeyT", ctrlCmd), terminals)).toBe("hit");
    // ⌘T is New Terminal (the app menu), ⌘A is Select All, ⌃A is the shell's line start.
    expect(keys.matchChord(letter("KeyT", { metaKey: true }), terminals)).toBeNull();
    expect(keys.matchChord(letter("KeyA", { metaKey: true }), agents)).toBeNull();
    expect(keys.matchChord(letter("KeyA", { ctrlKey: true }), agents)).toBeNull();
    expect(keys.matchChord(letter("KeyA", { ...ctrlCmd, shiftKey: true }), agents)).toBeNull();
    expect(keys.matchChord(letter("KeyT", ctrlCmd), agents)).toBeNull();
    expect(keys.displayChord("Mod+Ctrl+a", "auto")).toBe("⌃⌘A");
  });

  it.each(["Win32", "Linux x86_64"])("is Alt+Shift+A and Alt+Shift+T off macOS (%s)", async (platform) => {
    const { keys, agents, terminals } = await chordsOn(platform);
    const altShift = { altKey: true, shiftKey: true };
    expect(keys.matchChord(letter("KeyA", altShift), agents)).toBe("hit");
    expect(keys.matchChord(letter("KeyT", altShift), terminals)).toBe("hit");
    // Two modifiers, not three: neither the Ctrl+Shift base nor a third modifier fires them.
    // (Ctrl+Shift+T is the browser's reopen-tab.)
    expect(keys.matchChord(letter("KeyT", { ctrlKey: true, shiftKey: true }), terminals)).toBeNull();
    expect(keys.matchChord(letter("KeyA", { ctrlKey: true, shiftKey: true, altKey: true }), agents)).toBeNull();
    expect(keys.matchChord(letter("KeyA", { altKey: true }), agents)).toBeNull();
    expect(keys.displayChord("Alt+Shift+a", "auto")).toBe("Alt+Shift+A");
  });

  it.each(["Win32", "Linux x86_64"])("keeps the chord on Alt+Shift whatever the base modifier is (%s)", async (platform) => {
    const { keys } = await chordsOn(platform);
    for (const setting of ["auto", "cmd", "ctrl-shift", "alt"] as const) {
      for (const id of ["cycleAgents", "cycleTerminals"]) {
        const p = keys.parseChord(keys.ACTION_BY_ID.get(id)!.def, setting)!;
        expect([p.meta, p.ctrl, p.alt, p.shift], `${platform}/${setting}/${id}`).toEqual([false, false, true, true]);
      }
    }
  });

  it("collides with no other default chord under any modifier setting", async () => {
    for (const platform of ["MacIntel", "Win32", "Linux x86_64"]) {
      const { keys } = await chordsOn(platform);
      for (const setting of ["auto", "cmd", "ctrl-shift", "alt"] as const) {
        const sig = (def: string) => {
          const p = keys.parseChord(def, setting)!;
          return `${p.meta}/${p.ctrl}/${p.alt}/${p.shift}/${p.key}`;
        };
        for (const id of ["cycleAgents", "cycleTerminals"]) {
          const mine = sig(keys.ACTION_BY_ID.get(id)!.def);
          const clash = keys.ACTIONS.filter((a) => a.id !== id && a.def !== "" && sig(a.def) === mine);
          expect(clash.map((a) => a.id), `${platform}/${setting}: ${id}`).toEqual([]);
        }
      }
    }
  });
});

describe("host-specific pane-tab defaults", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it.each(["MacIntel", "Win32", "Linux x86_64"])("uses browser-deliverable chords on %s", async (platform) => {
    vi.stubGlobal("window", {});
    vi.stubGlobal("navigator", { platform });
    vi.resetModules();
    const { ACTION_BY_ID } = await import("./keys");
    expect(ACTION_BY_ID.get("cyclePrev")?.def).toBe("Mod+Alt+[");
    expect(ACTION_BY_ID.get("cycleNext")?.def).toBe("Mod+Alt+]");
  });

  it.each(["MacIntel", "Win32", "Linux x86_64"])("keeps native editor tab cycling on %s", async (platform) => {
    vi.stubGlobal("window", { __TAURI__: {} });
    vi.stubGlobal("navigator", { platform });
    vi.resetModules();
    const { ACTION_BY_ID } = await import("./keys");
    expect(ACTION_BY_ID.get("cyclePrev")?.def).toBe("Ctrl+Shift+Tab");
    expect(ACTION_BY_ID.get("cycleNext")?.def).toBe("Ctrl+Tab");
  });
});

describe("font / zoom chords match the character typed", () => {
  const ev = (key: string, code: string, mods: Partial<KeyboardEvent>) =>
    ({ key, code, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...mods }) as KeyboardEvent;
  const press = (key: string, code: string, shiftKey = false) =>
    fontChord(ev(key, code, { shiftKey, metaKey: isMac, ctrlKey: !isMac }));

  it("steps on a US layout", () => {
    expect(press("=", "Equal")).toBe(1);
    expect(press("+", "Equal", true)).toBe(1);
    expect(press("-", "Minus")).toBe(-1);
    expect(press("0", "Digit0")).toBe(0);
  });

  it("steps the right way on a Swedish layout ('+' sits on the US '-' key)", () => {
    expect(press("+", "Minus")).toBe(1);
    expect(press("-", "Slash")).toBe(-1);
  });

  it("takes the keypad keys, and 0 by place where digits need Shift", () => {
    expect(press("+", "NumpadAdd")).toBe(1);
    expect(press("=", "NumpadEqual")).toBe(1);
    expect(press("-", "NumpadSubtract")).toBe(-1);
    expect(press("à", "Digit0")).toBe(0);
  });

  it("ignores other keys and the wrong modifier", () => {
    expect(press("´", "Equal")).toBeNull();
    expect(fontChord(ev("+", "Minus", {}))).toBeNull();
  });
});

describe("Windows menu chords run in the page", () => {
  const ev = (key: string, code: string, mods: Partial<KeyboardEvent> = {}) =>
    ({ key, code, metaKey: false, ctrlKey: true, altKey: false, shiftKey: false, ...mods }) as KeyboardEvent;

  it("maps each menu chord outside a terminal", () => {
    expect(menuChord(ev("w", "KeyW"), false)).toBe("close-view");
    expect(menuChord(ev("t", "KeyT"), false)).toBe("new-terminal");
    expect(menuChord(ev("T", "KeyT", { shiftKey: true }), false)).toBe("new-agent");
    expect(menuChord(ev(",", "Comma"), false)).toBe("settings");
  });

  it("leaves Ctrl+W and Ctrl+T to a focused terminal, but not the rest", () => {
    expect(menuChord(ev("w", "KeyW"), true)).toBeNull();
    expect(menuChord(ev("t", "KeyT"), true)).toBeNull();
    expect(menuChord(ev("T", "KeyT", { shiftKey: true }), true)).toBe("new-agent");
    expect(menuChord(ev(",", "Comma"), true)).toBe("settings");
  });

  it("rejects other modifiers and other Shift layers", () => {
    expect(menuChord(ev("w", "KeyW", { ctrlKey: false }), false)).toBeNull();
    expect(menuChord(ev("w", "KeyW", { metaKey: true }), false)).toBeNull();
    // AltGr arrives as Ctrl+Alt on Windows.
    expect(menuChord(ev("t", "KeyT", { altKey: true }), false)).toBeNull();
    expect(menuChord(ev("W", "KeyW", { shiftKey: true }), false)).toBeNull();
    expect(menuChord(ev("<", "Comma", { shiftKey: true }), false)).toBeNull();
    expect(menuChord(ev("a", "KeyA"), false)).toBeNull();
  });

  it("follows the letter typed on a Latin layout, the key's place otherwise", () => {
    // Dvorak: the QWERTY "K" key types "t".
    expect(menuChord(ev("t", "KeyK"), false)).toBe("new-terminal");
    expect(menuChord(ev("y", "KeyT"), false)).toBeNull();
    // Russian: the "T" key types "е", the "W" key types "ц".
    expect(menuChord(ev("е", "KeyT"), false)).toBe("new-terminal");
    expect(menuChord(ev("ц", "KeyW"), false)).toBe("close-view");
    expect(menuChord(ev("Е", "KeyT", { shiftKey: true }), false)).toBe("new-agent");
    // Dvorak types "w" on the Comma key: Close View, never Settings, and the terminal's.
    expect(menuChord(ev("w", "Comma"), false)).toBe("close-view");
    expect(menuChord(ev("w", "Comma"), true)).toBeNull();
  });

  it("stays out of an IME composition", () => {
    expect(menuChord(ev("Process", "KeyT"), false)).toBeNull();
    expect(menuChord(ev("t", "KeyT", { isComposing: true }), false)).toBeNull();
  });

  it("takes the comma by character or by place", () => {
    // AZERTY: "," sits on the QWERTY "M" key; the Comma key types ";".
    expect(menuChord(ev(",", "KeyM"), false)).toBe("settings");
    expect(menuChord(ev(";", "Comma"), false)).toBe("settings");
    // Russian: the Comma key types "б".
    expect(menuChord(ev("б", "Comma"), false)).toBe("settings");
  });

  it("drops New Window's chord from the menu map on Windows only", async () => {
    vi.stubGlobal("window", {});
    for (const [platform, chord] of [
      ["Win32", ""],
      ["Linux x86_64", "Ctrl+Shift+N"],
      ["MacIntel", "⇧⌘N"],
    ]) {
      vi.stubGlobal("navigator", { platform });
      vi.resetModules();
      const keys = await import("./keys");
      expect(keys.isWindows).toBe(platform === "Win32");
      expect(keys.APP_MENU.newWindow).toBe(chord);
    }
    vi.unstubAllGlobals();
    vi.resetModules();
  });
});

describe("primary-modifier labels", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  async function on(platform: string) {
    vi.stubGlobal("window", {});
    vi.stubGlobal("navigator", { platform });
    vi.resetModules();
    const keys = await import("./keys");
    const schema = await import("../settings/schema");
    const modifier = schema.settingDef("keys.modifier")!;
    return { keys, schema, modifier };
  }

  it("say ⌘ on macOS and Ctrl elsewhere", async () => {
    expect((await on("MacIntel")).keys.PRIMARY).toEqual({
      enter: "⌘↵", click: "⌘-click", save: "⌘S", undo: "⌘Z", redo: "⇧⌘Z",
    });
    for (const platform of ["Win32", "Linux x86_64"]) {
      const { keys, schema } = await on(platform);
      expect(keys.PRIMARY).toEqual({
        enter: "Ctrl+↵", click: "Ctrl-click", save: "Ctrl+S", undo: "Ctrl+Z", redo: "Ctrl+Y",
      });
      const all = schema.SETTINGS.map((d) => `${d.title} ${d.description}`).join("\n");
      expect(all, platform).not.toContain("⌘+");
      expect(all, platform).not.toContain("⌘P");
    }
  });

  it("offer the Meta base modifier everywhere but Windows, where a stored one reads as Auto", async () => {
    for (const platform of ["MacIntel", "Linux x86_64"]) {
      const { schema, modifier } = await on(platform);
      expect(schema.sanitize(modifier, "cmd"), platform).toBe("cmd");
    }
    const { schema, modifier } = await on("Win32");
    expect(modifier.options?.map((o) => o.value)).toEqual(["auto", "ctrl-shift", "alt"]);
    expect(schema.sanitize(modifier, "cmd")).toBeNull();
  });
});

describe("bare F5 and F11 in the native app", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  async function on(platform: string) {
    vi.stubGlobal("window", { __TAURI__: {} });
    vi.stubGlobal("navigator", { platform });
    vi.resetModules();
    return import("./keys");
  }
  const key = (k: string, mods: Partial<KeyboardEvent> = {}) =>
    ({ key: k, code: k, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...mods }) as KeyboardEvent;

  it("runs Reload Window and Full Screen outside a terminal on Windows", async () => {
    const keys = await on("Win32");
    expect(keys.windowKey(key("F5"), false)).toBe("reload-window");
    expect(keys.windowKey(key("F11"), false)).toBe("fullscreen");
  });

  it("leaves both to a focused terminal", async () => {
    for (const platform of ["Win32", "Linux x86_64"]) {
      const keys = await on(platform);
      expect(keys.windowKey(key("F5"), true), platform).toBeNull();
      expect(keys.windowKey(key("F11"), true), platform).toBeNull();
    }
  });

  it("takes F5 but not F11 on Linux, and neither on macOS", async () => {
    const linux = await on("Linux x86_64");
    expect(linux.windowKey(key("F5"), false)).toBe("reload-window");
    expect(linux.windowKey(key("F11"), false)).toBeNull();
    const mac = await on("MacIntel");
    expect(mac.windowKey(key("F5"), false)).toBeNull();
    expect(mac.windowKey(key("F11"), false)).toBeNull();
  });

  it("takes only the bare key", async () => {
    const keys = await on("Win32");
    for (const mods of [{ ctrlKey: true }, { shiftKey: true }, { altKey: true }, { metaKey: true }]) {
      expect(keys.windowKey(key("F5", mods), false)).toBeNull();
      expect(keys.windowKey(key("F11", mods), false)).toBeNull();
    }
    expect(keys.windowKey(key("F6"), false)).toBeNull();
  });

  it("knows a terminal's key sink by xterm's helper textarea", async () => {
    const keys = await on("Win32");
    const el = (cls: string) => ({ classList: { contains: (c: string) => c === cls } }) as unknown as EventTarget;
    expect(keys.isTerminalKeyTarget(el("xterm-helper-textarea"))).toBe(true);
    expect(keys.isTerminalKeyTarget(el("cm-content"))).toBe(false);
    expect(keys.isTerminalKeyTarget(null)).toBe(false);
  });
});
