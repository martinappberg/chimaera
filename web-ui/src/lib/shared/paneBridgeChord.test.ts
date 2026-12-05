/**
 * The pane bridge's chord rule (`crates/chimaera-core/src/pane_bridge.js`,
 * the block between its `<chord-rule>` marks): which keys typed in a page
 * shown in a pane view go on to the workbench. The bridge is one script the
 * shell injects, so the block is read from its source and run as it ships.
 */
import { describe, expect, it } from "vitest";
import source from "../../../../crates/chimaera-core/src/pane_bridge.js?raw";

interface Chord {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  altGraph: boolean;
}

interface FakeNode {
  nodeType: number;
  localName: string;
  type?: string;
  isContentEditable?: boolean;
  shadowRoot?: { activeElement: FakeNode | null } | null;
}

interface ChordRule {
  relays(e: Chord, inText: boolean, mac: boolean): boolean;
  editable(
    e: { composedPath?: () => FakeNode[]; target?: FakeNode | null },
    doc: { designMode: string; activeElement: FakeNode | null; queryCommandEnabled?: (command: string) => boolean },
  ): boolean;
}

const block = /\/\/ <chord-rule>\n([\s\S]*?)\/\/ <\/chord-rule>/.exec(source);
if (block === null) throw new Error("pane_bridge.js has no <chord-rule> block");
const rule = new Function(`${block[1]}\nreturn chordRule;`)() as ChordRule;

/** "Ctrl+Shift+ArrowLeft" → the chord's fields. */
function chord(text: string): Chord {
  const parts = text.split("+");
  const key = parts.pop() ?? "";
  const has = (m: string): boolean => parts.includes(m);
  return {
    key,
    metaKey: has("Meta"),
    ctrlKey: has("Ctrl"),
    altKey: has("Alt"),
    shiftKey: has("Shift"),
    altGraph: has("AltGr"),
  };
}

const WIN = false;
const MAC = true;
const relays = (text: string, inText: boolean, mac: boolean): boolean => rule.relays(chord(text), inText, mac);

describe("the pane bridge's chord rule", () => {
  it("passes the workbench's chords on from a page", () => {
    for (const c of ["Ctrl+Shift+ArrowLeft", "Ctrl+Shift+Alt+ArrowUp", "Ctrl+Shift+Backspace", "Ctrl+t", "Ctrl+w"]) {
      expect(relays(c, false, WIN), c).toBe(true);
    }
    for (const c of ["Ctrl+Shift+T", "Ctrl+,", "Ctrl+k", "Alt+Shift+A", "F5", "Ctrl+Shift+P"]) {
      expect(relays(c, false, WIN), c).toBe(true);
      // The focus being in a text field changes nothing for these.
      expect(relays(c, true, WIN), c).toBe(true);
    }
    for (const c of ["Meta+ArrowLeft", "Meta+Backspace", "Meta+t", "Meta+w", "Meta+Ctrl+1", "Meta+Shift+p"]) {
      expect(relays(c, false, MAC), c).toBe(true);
    }
  });

  it("leaves a text field its caret, selection and delete chords", () => {
    const windows = [
      "Ctrl+ArrowLeft",
      "Ctrl+ArrowRight",
      "Ctrl+Shift+ArrowLeft",
      "Ctrl+Shift+ArrowRight",
      "Ctrl+Shift+ArrowUp",
      "Ctrl+Shift+Alt+ArrowLeft",
      "Ctrl+Home",
      "Ctrl+Shift+End",
      "Ctrl+Backspace",
      "Ctrl+Shift+Backspace",
      "Ctrl+Delete",
    ];
    for (const c of windows) expect(relays(c, true, WIN), c).toBe(false);
    for (const c of ["Meta+ArrowLeft", "Meta+Shift+ArrowRight", "Meta+ArrowUp", "Meta+Backspace", "Meta+Delete"]) {
      expect(relays(c, true, MAC), c).toBe(false);
    }
  });

  it("leaves a text field undo, redo and paste", () => {
    for (const c of ["Ctrl+Shift+Z", "Ctrl+y", "Ctrl+Shift+V"]) expect(relays(c, true, WIN), c).toBe(false);
    for (const c of ["Meta+Shift+z", "Meta+Shift+v"]) expect(relays(c, true, MAC), c).toBe(false);
    // Outside a text field they are chords like any other.
    expect(relays("Ctrl+Shift+Z", false, WIN)).toBe(true);
    expect(relays("Ctrl+y", false, WIN)).toBe(true);
    // ⌘Y is no text edit on macOS.
    expect(relays("Meta+y", true, MAC)).toBe(true);
  });

  it("keeps select-all, the clipboard and undo with the page everywhere", () => {
    for (const key of ["a", "c", "v", "x", "z", "A"]) {
      expect(relays(`Ctrl+${key}`, false, WIN), key).toBe(false);
      expect(relays(`Meta+${key}`, false, MAC), key).toBe(false);
      expect(relays(`Ctrl+${key}`, true, WIN), key).toBe(false);
    }
  });

  it("never passes on a plain key, a modifier alone, or an AltGr character", () => {
    for (const c of ["a", "ArrowLeft", "Shift+ArrowLeft", "Enter", "Backspace"]) {
      expect(relays(c, false, WIN), c).toBe(false);
      expect(relays(c, true, MAC), c).toBe(false);
    }
    for (const c of ["Ctrl+Control", "Ctrl+Shift+Shift", "Meta+Meta", "Alt+Alt", "Ctrl+Alt+AltGraph"]) {
      expect(relays(c, false, WIN), c).toBe(false);
      expect(relays(c, false, MAC), c).toBe(false);
    }
    // AltGr+Q types @ on a German layout: Ctrl+Alt to Windows.
    expect(relays("Ctrl+Alt+AltGr+@", false, WIN)).toBe(false);
    expect(relays("Ctrl+Alt+q", false, WIN)).toBe(true);
  });

  it("keeps macOS as it was for Option, function keys and ⌘⌥ chords", () => {
    // Option types characters there; a function key stays with the page.
    expect(relays("Alt+a", false, MAC)).toBe(false);
    expect(relays("Alt+Shift+A", false, MAC)).toBe(false);
    expect(relays("F5", false, MAC)).toBe(false);
    // ⌘⌥ chords go on, whatever the AltGraph state says there.
    expect(relays("Meta+Alt+[", false, MAC)).toBe(true);
    expect(relays("Meta+Alt+AltGr+[", false, MAC)).toBe(true);
    expect(relays("Meta+Alt+ArrowLeft", false, MAC)).toBe(true);
  });
});

function el(localName: string, more: Partial<FakeNode> = {}): FakeNode {
  return { nodeType: 1, localName, isContentEditable: false, shadowRoot: null, ...more };
}

describe("the pane bridge's text-field test", () => {
  const at = (target: FakeNode, active: FakeNode | null = target, designMode = "off"): boolean =>
    rule.editable({ composedPath: () => [target, el("body")] }, { designMode, activeElement: active });

  it("knows inputs, text areas and editable content", () => {
    expect(at(el("textarea"))).toBe(true);
    expect(at(el("input", { type: "text" }))).toBe(true);
    expect(at(el("input", { type: "search" }))).toBe(true);
    expect(at(el("input", { type: "number" }))).toBe(true);
    expect(at(el("div", { isContentEditable: true }))).toBe(true);
    expect(at(el("body"), el("body"), "on")).toBe(true);
  });

  it("does not take a button, a checkbox or the page itself for one", () => {
    expect(at(el("input", { type: "checkbox" }))).toBe(false);
    expect(at(el("input", { type: "BUTTON" }))).toBe(false);
    expect(at(el("button"))).toBe(false);
    expect(at(el("body"))).toBe(false);
    expect(at(el("a"))).toBe(false);
    expect(rule.editable({ target: el("div") }, { designMode: "off", activeElement: null })).toBe(false);
  });

  it("finds a text field inside shadow roots", () => {
    // Open root: the event's path starts at the inner field.
    const inner = el("input", { type: "text" });
    expect(at(inner, el("my-field", { shadowRoot: { activeElement: inner } }))).toBe(true);
    // The path stops at the host (a listener outside sees it retargeted):
    // the focused element is followed through the open roots.
    const host = el("my-form", { shadowRoot: { activeElement: el("my-field", { shadowRoot: { activeElement: inner } }) } });
    expect(at(host, host)).toBe(true);
    // An open root with a button focused inside is no text field.
    const plain = el("my-toolbar", { shadowRoot: { activeElement: el("button") } });
    expect(at(plain, plain)).toBe(false);
  });

  // A closed root shows neither the target nor the focus inside it: both
  // read as the host. The document says whether its selection is in
  // editable text.
  const asked: string[] = [];
  const behind = (host: FakeNode, caretInText: boolean): boolean =>
    rule.editable(
      { composedPath: () => [host, el("body")] },
      {
        designMode: "off",
        activeElement: host,
        queryCommandEnabled: (command) => {
          asked.push(command);
          return caretInText;
        },
      },
    );

  it("asks the document about a host whose root is closed", () => {
    // A field in a closed root, on a custom element and on a plain div.
    expect(behind(el("fancy-input"), true)).toBe(true);
    expect(behind(el("div"), true)).toBe(true);
    expect(behind(el("span"), true)).toBe(true);
    // A button in a closed root, a focusable div, a custom element that is
    // no field: the caret is in no text.
    expect(behind(el("fancy-button"), false)).toBe(false);
    expect(behind(el("div"), false)).toBe(false);
    expect(behind(el("x-plain"), false)).toBe(false);
    expect(new Set(asked)).toEqual(new Set(["insertText"]));
  });

  it("asks nothing where no root can be", () => {
    asked.length = 0;
    // The caret a field kept after a press on a button is no answer for
    // the button, a link, a checkbox or the page itself.
    expect(behind(el("button"), true)).toBe(false);
    expect(behind(el("a"), true)).toBe(false);
    expect(behind(el("input", { type: "checkbox" }), true)).toBe(false);
    expect(behind(el("body"), true)).toBe(false);
    // An open root answers for itself.
    expect(behind(el("my-toolbar", { shadowRoot: { activeElement: null } }), true)).toBe(false);
    expect(asked).toEqual([]);
  });

  it("takes a custom element for a field when the document cannot say", () => {
    const closed = el("fancy-input");
    expect(at(closed, closed)).toBe(true);
    const div = el("div");
    expect(at(div, div)).toBe(false);
    const throws = {
      designMode: "off",
      activeElement: closed,
      queryCommandEnabled: (): boolean => {
        throw new Error("gone");
      },
    };
    expect(rule.editable({ composedPath: () => [closed] }, throws)).toBe(true);
  });
});
