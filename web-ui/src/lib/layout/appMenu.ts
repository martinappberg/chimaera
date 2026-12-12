/**
 * The Windows title bar's app menu: the native menu bar's File, Edit, View,
 * Window and Help as one menu behind the chimaera mark (crates/chimaera-app
 * `menu.rs` builds the same menu natively on macOS and Linux). Same items,
 * labels and enabled states; the shortcut hints are the chords that work in
 * the Windows app (`menuChord` and the Edit keys every field takes).
 *
 * Who runs an item: the page runs its own (`PAGE_ITEMS`, App's
 * `runMenuAction`, as a native click's `menu` event would), the shell the rest
 * (`menu_action`, into the handler a native click runs).
 */

import { APP_MENU } from "../shared/keys";

export type AppMenuId =
  | "new-window"
  | "new-terminal"
  | "new-agent"
  | "close-view"
  | "close-window"
  | "settings"
  | "quit"
  | "undo"
  | "redo"
  | "cut"
  | "copy"
  | "paste"
  | "select-all"
  | "reload-window"
  | "fullscreen"
  | "minimize"
  | "maximize"
  | "help-github"
  | "help-issue"
  | "help-release-notes"
  | "check-updates"
  | "about";

/** Items the page handles itself; the native menu emits them to it. */
export const PAGE_ITEMS: ReadonlySet<AppMenuId> = new Set(["new-terminal", "new-agent", "close-view", "settings"]);

export interface AppMenuItem {
  id: AppMenuId;
  label: string;
  /** The chord shown at the row's right; "" for none. */
  shortcut: string;
  enabled: boolean;
  /** Why a disabled row is disabled (its tooltip). */
  hint?: string;
}

export type AppMenuEntry = AppMenuItem | "separator";

export interface AppMenuSection {
  label: string;
  entries: AppMenuEntry[];
}

export interface AppMenuContext {
  /** Settings… opens here (the shell's `menu_state`: not a login-node terminal). */
  settings: boolean;
  /** Paste may synthesize Ctrl+V here (a local window; `menu_state`). */
  paste: boolean;
  /** The page runs `PAGE_ITEMS` (a workbench window; a terminal-only window does not). */
  pageItems: boolean;
}

/** The menu for one window. */
export function appMenuSections(ctx: AppMenuContext): AppMenuSection[] {
  const item = (id: AppMenuId, label: string, shortcut = "", enabled = true, hint?: string): AppMenuItem => ({
    id,
    label,
    shortcut,
    enabled,
    ...(hint !== undefined && !enabled ? { hint } : {}),
  });
  const page = (id: AppMenuId, label: string, shortcut: string): AppMenuItem =>
    item(id, label, shortcut, ctx.pageItems, "Not in this window");
  return [
    {
      label: "File",
      entries: [
        item("new-window", "New Window", APP_MENU.newWindow),
        "separator",
        page("new-terminal", "New Terminal", APP_MENU.newTerminal),
        page("new-agent", "New Agent", APP_MENU.newAgent),
        "separator",
        page("close-view", "Close View", APP_MENU.closeView),
        item("close-window", "Close Window", "Alt+F4"),
        "separator",
        item("settings", "Settings…", "Ctrl+,", ctx.settings && ctx.pageItems, "Not in this window"),
        "separator",
        item("quit", "Quit Chimaera"),
      ],
    },
    {
      label: "Edit",
      entries: [
        item("undo", "Undo", "Ctrl+Z"),
        item("redo", "Redo", "Ctrl+Y"),
        "separator",
        item("cut", "Cut", "Ctrl+X"),
        item("copy", "Copy", "Ctrl+C"),
        item("paste", "Paste", "Ctrl+V", ctx.paste, "Press Ctrl+V: a remote window can't paste from the menu"),
        item("select-all", "Select All", "Ctrl+A"),
      ],
    },
    {
      label: "View",
      entries: [
        item("reload-window", "Reload Window", APP_MENU.reloadWindow),
        "separator",
        // muda has no full screen on Windows: the shell toggles it
        // (menu.rs `run_for_window`), and App runs F11. F5 and F11 go to a
        // focused terminal instead (`windowKey`); these items always work.
        item("fullscreen", "Toggle Full Screen", APP_MENU.fullScreen),
      ],
    },
    {
      label: "Window",
      entries: [item("minimize", "Minimize"), item("maximize", "Maximize")],
    },
    {
      label: "Help",
      entries: [
        item("help-github", "Chimaera on GitHub"),
        item("help-issue", "Report an Issue…"),
        item("help-release-notes", "Release Notes"),
        "separator",
        item("check-updates", "Check for Updates…"),
        "separator",
        item("about", "About"),
      ],
    },
  ];
}

const usable = (entry: AppMenuEntry | undefined): entry is AppMenuItem => entry !== undefined && entry !== "separator" && entry.enabled;

/** The next usable row from `from` in steps of `delta`, wrapping; -1 when none.
 *  `from` -1 starts before the first row (or after the last for `delta` < 0). */
export function stepRow(entries: readonly AppMenuEntry[], from: number, delta: 1 | -1): number {
  const n = entries.length;
  if (n === 0) return -1;
  let i = from < 0 ? (delta > 0 ? -1 : n) : from;
  for (let k = 0; k < n; k++) {
    i = (i + delta + n) % n;
    if (usable(entries[i])) return i;
  }
  return -1;
}

/** Type-ahead: the next usable row after `from` whose label starts with
 *  `key` (one character, any case), wrapping; `from` itself only when it is
 *  the one match. -1 when nothing matches. */
export function typeAhead(labels: readonly (string | null)[], from: number, key: string): number {
  if (key.length !== 1 || key.trim() === "") return -1;
  const want = key.toLocaleLowerCase();
  const n = labels.length;
  for (let k = 1; k <= n; k++) {
    const i = (((from < 0 ? -1 : from) + k) % n + n) % n;
    const label = labels[i];
    if (label !== null && label.toLocaleLowerCase().startsWith(want)) return i;
  }
  return -1;
}

/** The labels a type-ahead searches: usable rows only. */
export function rowLabels(entries: readonly AppMenuEntry[]): (string | null)[] {
  return entries.map((entry) => (usable(entry) ? entry.label : null));
}

/**
 * Whether Alt is still "alone" after `e`: Alt went down with no other
 * modifier held, and no other key has gone down or up since. Left Alt+Shift
 * (the input-language switch) never counts, in either order. A click breaks
 * it too (the caller's pointerdown).
 */
export function nextAltAlone(altAlone: boolean, e: KeyboardEvent): boolean {
  if (e.key !== "Alt") return false;
  if (e.type === "keydown") return e.repeat ? altAlone : !e.shiftKey && !e.ctrlKey && !e.metaKey;
  return altAlone;
}

/** The keys that open the app menu: F10, or Alt pressed and released alone
 *  (`altAlone`, from `nextAltAlone`). */
export function opensAppMenu(e: KeyboardEvent, altAlone: boolean): boolean {
  if (e.type === "keydown") {
    return e.key === "F10" && !e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey;
  }
  return e.type === "keyup" && e.key === "Alt" && altAlone && !e.ctrlKey && !e.metaKey && !e.shiftKey;
}
