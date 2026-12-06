import { describe, expect, it } from "vitest";
import { appMenuSections, nextAltAlone, opensAppMenu, PAGE_ITEMS, rowLabels, stepRow, typeAhead, type AppMenuEntry, type AppMenuItem } from "./appMenu";

const items = (entries: AppMenuEntry[]): AppMenuItem[] => entries.filter((e): e is AppMenuItem => e !== "separator");
const find = (id: string, ctx = { settings: true, paste: true, pageItems: true }): AppMenuItem => {
  for (const s of appMenuSections(ctx)) {
    const hit = items(s.entries).find((i) => i.id === id);
    if (hit !== undefined) return hit;
  }
  throw new Error(`no ${id}`);
};

describe("appMenuSections", () => {
  it("has the native menu bar's sections and items, in order", () => {
    const sections = appMenuSections({ settings: true, paste: true, pageItems: true });
    expect(sections.map((s) => s.label)).toEqual(["File", "Edit", "View", "Window", "Help"]);
    expect(sections.map((s) => items(s.entries).map((i) => i.label))).toEqual([
      ["New Window", "New Terminal", "New Agent", "Close View", "Close Window", "Settings…", "Quit Chimaera"],
      ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"],
      ["Reload Window", "Toggle Full Screen"],
      ["Minimize", "Maximize"],
      ["Chimaera on GitHub", "Report an Issue…", "Release Notes", "Check for Updates…", "About"],
    ]);
  });

  it("disables Settings where the shell says so (a login-node terminal window)", () => {
    expect(find("settings").enabled).toBe(true);
    expect(find("settings", { settings: false, paste: true, pageItems: true }).enabled).toBe(false);
  });

  it("disables the page's items in a window whose page doesn't run them", () => {
    const ctx = { settings: true, paste: true, pageItems: false };
    for (const id of PAGE_ITEMS) expect(find(id, ctx).enabled).toBe(false);
    expect(find("close-window", ctx).enabled).toBe(true);
    expect(find("quit", ctx).enabled).toBe(true);
    // Help's pages are the shell's (`menu_action`), usable from any window.
    for (const id of ["help-github", "help-issue", "help-release-notes"]) {
      expect(PAGE_ITEMS.has(id as AppMenuItem["id"])).toBe(false);
      expect(find(id, ctx).enabled).toBe(true);
    }
  });

  it("disables menu Paste in a remote window and says why", () => {
    const paste = find("paste", { settings: true, paste: false, pageItems: true });
    expect(paste.enabled).toBe(false);
    expect(paste.hint).toMatch(/Ctrl\+V/);
    expect(find("paste").hint).toBeUndefined();
  });

  it("offers full screen with F11, which the shell toggles", () => {
    expect(find("fullscreen").enabled).toBe(true);
    expect(find("fullscreen").shortcut).toBe("F11");
  });

  it("shows the Windows chords for the shell's own items", () => {
    expect(find("close-window").shortcut).toBe("Alt+F4");
    expect(find("undo").shortcut).toBe("Ctrl+Z");
    expect(find("redo").shortcut).toBe("Ctrl+Y");
    expect(find("minimize").shortcut).toBe("");
  });
});

describe("menu keyboard", () => {
  const entries: AppMenuEntry[] = [
    { id: "undo", label: "Undo", shortcut: "", enabled: true },
    "separator",
    { id: "cut", label: "Cut", shortcut: "", enabled: false },
    { id: "copy", label: "Copy", shortcut: "", enabled: true },
    { id: "paste", label: "Paste", shortcut: "", enabled: true },
  ];

  it("steps over separators and disabled rows, wrapping", () => {
    expect(stepRow(entries, -1, 1)).toBe(0);
    expect(stepRow(entries, -1, -1)).toBe(4);
    expect(stepRow(entries, 0, 1)).toBe(3);
    expect(stepRow(entries, 4, 1)).toBe(0);
    expect(stepRow(entries, 0, -1)).toBe(4);
    expect(stepRow([], -1, 1)).toBe(-1);
    expect(stepRow(["separator"], -1, 1)).toBe(-1);
  });

  it("type-ahead finds the next usable row by its first letter", () => {
    const labels = rowLabels(entries);
    expect(labels).toEqual(["Undo", null, null, "Copy", "Paste"]);
    expect(typeAhead(labels, -1, "c")).toBe(3);
    expect(typeAhead(labels, 3, "C")).toBe(3);
    expect(typeAhead(labels, 0, "p")).toBe(4);
    expect(typeAhead(labels, 4, "u")).toBe(0);
    expect(typeAhead(labels, 0, "x")).toBe(-1);
    expect(typeAhead(labels, 0, " ")).toBe(-1);
    expect(typeAhead(labels, 0, "Enter")).toBe(-1);
  });
});

describe("opensAppMenu", () => {
  const key = (type: string, k: string, mods: Partial<KeyboardEvent> = {}) =>
    ({ type, key: k, ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, ...mods }) as KeyboardEvent;

  it("opens on a bare F10 press", () => {
    expect(opensAppMenu(key("keydown", "F10"), false)).toBe(true);
    expect(opensAppMenu(key("keydown", "F10", { shiftKey: true }), false)).toBe(false);
    expect(opensAppMenu(key("keyup", "F10"), false)).toBe(false);
  });

  it("opens on Alt released with nothing between", () => {
    expect(opensAppMenu(key("keyup", "Alt"), true)).toBe(true);
    expect(opensAppMenu(key("keyup", "Alt"), false)).toBe(false);
    expect(opensAppMenu(key("keyup", "Alt", { ctrlKey: true }), true)).toBe(false);
    expect(opensAppMenu(key("keydown", "Alt"), true)).toBe(false);
  });

  /** Alt is alone at its key-up after these events, from rest. */
  const aloneAfter = (...events: KeyboardEvent[]) => events.reduce((alone, e) => nextAltAlone(alone, e), false);

  it("counts Alt alone only with nothing pressed or released between", () => {
    expect(aloneAfter(key("keydown", "Alt", { altKey: true }), key("keyup", "Alt"))).toBe(true);
    // Auto-repeat keeps it.
    expect(aloneAfter(key("keydown", "Alt"), key("keydown", "Alt", { repeat: true }), key("keyup", "Alt"))).toBe(true);
    // Alt+Tab, Alt+F4 and the like.
    expect(aloneAfter(key("keydown", "Alt"), key("keydown", "Tab"), key("keyup", "Tab"), key("keyup", "Alt"))).toBe(false);
  });

  it("never counts Left Alt+Shift, the input-language switch, in either order", () => {
    // Shift down, Alt down, Shift up, Alt up.
    expect(
      aloneAfter(
        key("keydown", "Shift", { shiftKey: true }),
        key("keydown", "Alt", { shiftKey: true, altKey: true }),
        key("keyup", "Shift", { altKey: true }),
        key("keyup", "Alt"),
      ),
    ).toBe(false);
    // Alt down, Shift down, Shift up, Alt up.
    expect(
      aloneAfter(
        key("keydown", "Alt", { altKey: true }),
        key("keydown", "Shift", { shiftKey: true, altKey: true }),
        key("keyup", "Shift", { altKey: true }),
        key("keyup", "Alt"),
      ),
    ).toBe(false);
  });
});
