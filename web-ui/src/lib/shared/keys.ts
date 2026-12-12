/**
 * The chord engine: every app keybinding as data. An ACTION carries a default
 * chord string; the user overrides it (or disables it with "") through the
 * `keys.*` settings, and picks the base modifier with `keys.modifier`. This
 * module is pure — no settings imports (schema.ts derives the `keys.*`
 * settings FROM this registry, so an import the other way would cycle);
 * keybindings.ts joins the registry with the live settings.
 *
 * Chord strings are "+"-joined tokens, modifiers first, one key token last:
 *   "Mod+e"  "Mod2+Enter"  "Mod+Alt+["  "Meta+Shift+r"  "Mod+Arrow"
 * `Mod` is the user-selected base modifier (Cmd on macOS / Ctrl+Shift
 * elsewhere under "auto"); `Mod2` stacks the second layer on top (Shift,
 * or Alt when the base already spends Shift). Concrete modifier names
 * (Meta/Ctrl/Alt/Shift) pin a chord regardless of the modifier setting —
 * captures from the rebinding UI are stored concrete. The "Arrow" key token
 * is a wildcard for all four arrows; the matcher reports which one fired.
 *
 * Policy invariant: the terminal owns bare Ctrl on every platform, so no
 * modifier option resolves to Ctrl alone. Native pane-tab cycling uses
 * Ctrl+Tab / Ctrl+Shift+Tab; browsers own those, so use Mod+Alt+[ / ].
 */

interface NavigatorUAData {
  platform?: string;
}

/** The host platform matches: User-Agent Client Hints first, else `navigator.platform`. */
function platformIs(hint: RegExp, legacy: RegExp): boolean {
  if (typeof navigator === "undefined") return false;
  const uaData = (navigator as Navigator & { userAgentData?: NavigatorUAData }).userAgentData;
  if (uaData?.platform !== undefined && uaData.platform !== "") return hint.test(uaData.platform);
  return legacy.test(navigator.platform);
}

export const isMac: boolean = platformIs(/mac/i, /mac|iphone|ipad/i);
export const isWindows: boolean = platformIs(/windows/i, /^win/i);

// Keep this registry independent of native.ts's API/settings imports. The
// shell installs its global bridge before loading the daemon-served bundle.
const nativeTabs = typeof window !== "undefined" && Boolean((window as { __TAURI__?: unknown }).__TAURI__);

// --- the action registry -----------------------------------------------------

export type ModifierSetting = "auto" | "cmd" | "ctrl-shift" | "alt";

export interface ActionDef {
  /** Registry id; the settings key is `keys.<id>`. */
  id: string;
  /** Row title in the settings UI ("Close view"). */
  label: string;
  /** One-line description for the settings row. */
  description: string;
  /** Default chord string ("" = unbound by default). */
  def: string;
  /** Arrow-set actions bind all four arrows at once ("…+Arrow"). */
  arrowSet?: boolean;
}

/**
 * Rebindable actions, in match priority order (when two bindings collide on
 * the same chord, the earlier action wins). Pane focus (Mod+1–9), the reference
 * chord, and the terminal font chords (Mod +/−/0) are spec-pinned and are
 * not listed here.
 */
export const ACTIONS = [
  {
    id: "find",
    label: "Find in Current Pane",
    description: "Find text in the active terminal, conversation, or document. Quick Open finds files by name.",
    def: "Mod+f",
  },
  {
    id: "picker",
    label: "Open Folder Picker",
    description: "Toggle the workspace folder picker.",
    def: "Mod+o",
  },
  {
    id: "quickOpen",
    label: "Quick Open",
    description: "Toggle the files + sessions palette.",
    def: "Mod+p",
  },
  {
    id: "settings",
    label: "Open Settings",
    description: "Open this settings surface.",
    def: "Mod+,",
  },
  {
    id: "newPane",
    label: "New Empty Pane",
    description: "Create an empty pane: first beside the original, then below the focused pane. Browsers may reserve Cmd+N for a new window.",
    def: "Mod+n",
  },
  {
    id: "fileBack",
    label: "Previous Document",
    description: "Go back through links followed in the active document view.",
    def: "Mod+[",
  },
  {
    id: "fileForward",
    label: "Next Document",
    description: "Go forward through the active document view's link history.",
    def: "Mod+]",
  },
  {
    id: "newTerminal",
    label: "New Terminal",
    description: "Start a shell in the focused pane's workspace.",
    def: "Mod+e",
  },
  {
    id: "newAgent",
    label: "New Agent",
    description: "Start the default agent.",
    def: "Mod2+e",
  },
  {
    id: "newBrowser",
    label: "New Browser Pane",
    description: "Open a live web app (Jupyter, Streamlit, …) through the daemon's proxy.",
    def: "Mod2+b",
  },
  {
    id: "splitRight",
    label: "Split Right",
    description: "Split the focused pane horizontally.",
    def: "Mod+d",
  },
  {
    id: "splitDown",
    label: "Split Down",
    description: "Split the focused pane vertically.",
    def: "Mod2+d",
  },
  {
    id: "closeView",
    label: "Close View",
    description:
      "Close the focused pane's active tab (a pane closes with its last tab). The native app also binds ⌘W (Ctrl+W elsewhere, except in a terminal on Windows) in its menu; browsers reserve ⌘W/⌘T for themselves, so those only work in the app.",
    def: "Mod+Backspace",
  },
  {
    id: "zoom",
    label: "Zoom Pane",
    description: "Toggle the focused pane full-stage.",
    def: "Mod2+Enter",
  },
  {
    id: "focusMode",
    label: "Focus Mode",
    description: "Hide or show the sidebar.",
    def: "Mod+b",
  },
  {
    id: "mastermind",
    label: "kai",
    description: "Open or close kai, the workspace assistant.",
    def: "Mod+j",
  },
  {
    id: "cyclePrev",
    label: "Previous Tab",
    description: "Activate the previous tab in the focused pane.",
    def: nativeTabs ? "Ctrl+Shift+Tab" : "Mod+Alt+[",
  },
  {
    id: "cycleNext",
    label: "Next Tab",
    description: "Activate the next tab in the focused pane.",
    def: nativeTabs ? "Ctrl+Tab" : "Mod+Alt+]",
  },
  {
    id: "focusArrows",
    label: "Move Pane Focus",
    description:
      "Switch focus to the neighboring pane (all four arrows) — the spatial cousin of Mod+1–9. Works from terminals and the chat composer (which keeps the arrows for its caret when no pane lies that way); other text fields keep them for the caret.",
    def: "Mod+Arrow",
    arrowSet: true,
  },
  {
    id: "moveTab",
    label: "Move Tab to Pane",
    description:
      "Carry the focused pane's active tab into the neighboring pane (all four arrows).",
    def: "Mod2+Arrow",
    arrowSet: true,
  },
  {
    id: "cycleAgents",
    label: "Next Agent",
    description:
      "Open the next agent in the sidebar's agents list, wrapping at the end. From anywhere else it opens the first one.",
    // Control joins ⌘ like the numbered tab moves (⌃⌘1–9). Elsewhere `Mod` is
    // already Ctrl+Shift, and a third modifier is too much for a chord this
    // frequent, so it is the concrete Alt+Shift pair, independent of the base.
    def: isMac ? "Mod+Ctrl+a" : "Alt+Shift+a",
  },
  {
    id: "cycleTerminals",
    label: "Next Terminal",
    description:
      "Open the next terminal in the sidebar's terminals list, wrapping at the end. From anywhere else it opens the first one.",
    def: isMac ? "Mod+Ctrl+t" : "Alt+Shift+t",
  },
  {
    id: "dictate",
    label: "Dictate",
    description:
      "Start or stop voice dictation in the focused chat composer (the mic button). Elsewhere the keys pass through untouched.",
    // The Codex app's own Dictate chord on macOS. Elsewhere `Mod` is
    // Ctrl+Shift, so this chord would be Split Right: unbound by default there.
    def: isMac ? "Ctrl+Shift+d" : "",
  },
] as const satisfies readonly ActionDef[];

export type ActionId = (typeof ACTIONS)[number]["id"];

export const ACTION_BY_ID: ReadonlyMap<string, ActionDef> = new Map(
  ACTIONS.map((a) => [a.id, a]),
);

// --- chord parsing & matching ------------------------------------------------

export interface ParsedChord {
  meta: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  /** Normalized key token; "Arrow" is the four-arrow wildcard. */
  key: string;
}

/** The concrete modifiers `Mod` stands for under a modifier setting. */
export function resolveMod(setting: ModifierSetting): Pick<ParsedChord, "meta" | "ctrl" | "alt" | "shift"> {
  switch (setting) {
    case "cmd":
      return { meta: true, ctrl: false, alt: false, shift: false };
    case "ctrl-shift":
      return { meta: false, ctrl: true, alt: false, shift: true };
    case "alt":
      return { meta: false, ctrl: false, alt: true, shift: false };
    case "auto":
      return isMac
        ? { meta: true, ctrl: false, alt: false, shift: false }
        : { meta: false, ctrl: true, alt: false, shift: true };
  }
}

/** Numbered tab moves add Control to Cmd, avoiding macOS's screenshot chords.
 * Other modifier settings retain their existing second layer. */
export function paneMoveChord(key: string | number, setting: ModifierSetting): string {
  const m = resolveMod(setting);
  return `Mod+${m.meta ? "Ctrl" : m.shift ? "Alt" : "Shift"}+${key}`;
}

export function resolvePaneMoveMod(setting: ModifierSetting): ReturnType<typeof resolveMod> {
  const m = resolveMod(setting);
  if (m.meta) m.ctrl = true;
  else if (m.shift) m.alt = true;
  else m.shift = true;
  return m;
}

const NAMED_KEYS = new Set([
  "Enter",
  "Backspace",
  "Delete",
  "Escape",
  "Space",
  "Tab",
  "Home",
  "End",
  "PageUp",
  "PageDown",
  "Arrow",
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
]);

function isKeyToken(t: string): boolean {
  if (/^[a-z0-9[\],.;'`/\\=-]$/.test(t)) return true;
  if (/^F([1-9]|1[0-2])$/.test(t)) return true;
  return NAMED_KEYS.has(t);
}

/**
 * Parse a chord string under a modifier setting. Returns null when the
 * string is not a valid chord (settings sanitize rejects those). A chord
 * needs at least one of Meta/Ctrl/Alt — Shift alone would collide with
 * typing — except for F-keys, which may bind bare.
 */
export function parseChord(chord: string, setting: ModifierSetting): ParsedChord | null {
  if (chord === "") return null;
  const parts = chord.split("+");
  const key = parts.pop();
  if (key === undefined || !isKeyToken(key)) return null;
  const out: ParsedChord = { meta: false, ctrl: false, alt: false, shift: false, key };
  for (const part of parts) {
    switch (part) {
      case "Mod": {
        const m = resolveMod(setting);
        out.meta ||= m.meta;
        out.ctrl ||= m.ctrl;
        out.alt ||= m.alt;
        out.shift ||= m.shift;
        break;
      }
      case "Mod2": {
        const m = resolveMod(setting);
        out.meta ||= m.meta;
        out.ctrl ||= m.ctrl;
        out.alt ||= m.alt;
        out.shift ||= m.shift;
        // The second layer: Shift, or Alt when the base already spends it.
        if (m.shift) out.alt = true;
        else out.shift = true;
        break;
      }
      case "Meta":
        out.meta = true;
        break;
      case "Ctrl":
        out.ctrl = true;
        break;
      case "Alt":
        out.alt = true;
        break;
      case "Shift":
        out.shift = true;
        break;
      default:
        return null;
    }
  }
  const fkey = /^F([1-9]|1[0-2])$/.test(out.key);
  if (!out.meta && !out.ctrl && !out.alt && !fkey) return null;
  return out;
}

/**
 * The event's key, normalized to a chord key token via the PHYSICAL key
 * where layouts shift things around (letters, digits, brackets), so a
 * binding made on QWERTY still lands elsewhere. Null for modifier-only
 * events and keys the chord grammar doesn't cover.
 */
export function eventKeyToken(e: KeyboardEvent): string | null {
  const code = e.code;
  let m = /^Key([A-Z])$/.exec(code);
  if (m !== null) return m[1].toLowerCase();
  m = /^Digit([0-9])$/.exec(code);
  if (m !== null) return m[1];
  const byCode: Record<string, string> = {
    BracketLeft: "[",
    BracketRight: "]",
    Comma: ",",
    Period: ".",
    Semicolon: ";",
    Quote: "'",
    Backquote: "`",
    Slash: "/",
    Backslash: "\\",
    Minus: "-",
    Equal: "=",
  };
  if (code in byCode) return byCode[code];
  if (e.key === " ") return "Space";
  if (/^F([1-9]|1[0-2])$/.test(e.key)) return e.key;
  if (NAMED_KEYS.has(e.key)) return e.key;
  return null;
}

export type ArrowDir = "left" | "right" | "up" | "down";

/**
 * Match an event against a parsed chord. Modifier state must match exactly
 * (a chord with Shift never fires without it, and vice versa). Returns the
 * arrow direction for wildcard-Arrow chords, "hit" otherwise, null on miss.
 */
export function matchChord(e: KeyboardEvent, c: ParsedChord): ArrowDir | "hit" | null {
  if (e.metaKey !== c.meta || e.ctrlKey !== c.ctrl || e.altKey !== c.alt || e.shiftKey !== c.shift) {
    return null;
  }
  const token = eventKeyToken(e);
  if (token === null) return null;
  if (c.key === "Arrow") {
    const dirs: Record<string, ArrowDir> = {
      ArrowLeft: "left",
      ArrowRight: "right",
      ArrowUp: "up",
      ArrowDown: "down",
    };
    return dirs[token] ?? null;
  }
  return token === c.key ? "hit" : null;
}

/**
 * A captured chord string from a keydown in the rebinding UI, concrete
 * modifiers in canonical order. Null when the event can't be a chord
 * (modifier-only, unsupported key, or no non-Shift modifier on a non-F key).
 * `arrowSet` collapses any arrow into the "Arrow" wildcard.
 */
export function captureChord(e: KeyboardEvent, arrowSet: boolean): string | null {
  let token = eventKeyToken(e);
  if (token === null) return null;
  if (arrowSet && token.startsWith("Arrow")) token = "Arrow";
  else if (!arrowSet && token === "Arrow") return null;
  const mods: string[] = [];
  if (e.ctrlKey) mods.push("Ctrl");
  if (e.altKey) mods.push("Alt");
  if (e.shiftKey) mods.push("Shift");
  if (e.metaKey) mods.push("Meta");
  const fkey = /^F([1-9]|1[0-2])$/.test(token);
  if (!e.metaKey && !e.ctrlKey && !e.altKey && !fkey) return null;
  return [...mods, token].join("+");
}

// --- display -----------------------------------------------------------------

const MAC_KEY_GLYPHS: Record<string, string> = {
  Enter: "↩",
  Backspace: "⌫",
  Delete: "⌦",
  Escape: "⎋",
  Space: "␣",
  Tab: "⇥",
  Home: "↖",
  End: "↘",
  PageUp: "⇞",
  PageDown: "⇟",
  Arrow: "←↑↓→",
  ArrowLeft: "←",
  ArrowRight: "→",
  ArrowUp: "↑",
  ArrowDown: "↓",
};

const OTHER_KEY_NAMES: Record<string, string> = {
  Arrow: "←↑↓→",
  ArrowLeft: "←",
  ArrowRight: "→",
  ArrowUp: "↑",
  ArrowDown: "↓",
};

/** Human chord label — mac symbols (⌃⌥⇧⌘E) or Ctrl+Shift+E style. */
export function displayChord(chord: string, setting: ModifierSetting): string {
  const parsed = parseChord(chord, setting);
  if (parsed === null) return chord;
  const keyLabel = parsed.key.length === 1 ? parsed.key.toUpperCase() : parsed.key;
  if (isMac) {
    return (
      (parsed.ctrl ? "⌃" : "") +
      (parsed.alt ? "⌥" : "") +
      (parsed.shift ? "⇧" : "") +
      (parsed.meta ? "⌘" : "") +
      (MAC_KEY_GLYPHS[parsed.key] ?? keyLabel)
    );
  }
  const mods = [
    parsed.ctrl ? "Ctrl" : null,
    parsed.alt ? "Alt" : null,
    parsed.shift ? "Shift" : null,
    parsed.meta ? "Meta" : null,
  ].filter((x): x is string => x !== null);
  return [...mods, OTHER_KEY_NAMES[parsed.key] ?? keyLabel].join("+");
}

/** Inline label for the base modifier ("⌘" / "Ctrl+Shift+"). */
export function modLabel(setting: ModifierSetting): string {
  const m = resolveMod(setting);
  if (isMac) {
    return (m.ctrl ? "⌃" : "") + (m.alt ? "⌥" : "") + (m.shift ? "⇧" : "") + (m.meta ? "⌘" : "");
  }
  const mods = [
    m.ctrl ? "Ctrl" : null,
    m.alt ? "Alt" : null,
    m.shift ? "Shift" : null,
    m.meta ? "Meta" : null,
  ].filter((x): x is string => x !== null);
  return mods.join("+") + "+";
}

/**
 * Chords the browser reserves for itself — a page never sees them, so a
 * binding on one only fires inside the native shell. (⌘/Ctrl W T N Q, plus
 * their Shift layers.)
 */
export function isBrowserReserved(chord: string, setting: ModifierSetting): boolean {
  const p = parseChord(chord, setting);
  if (p === null) return false;
  const primary = isMac ? p.meta && !p.ctrl && !p.alt : p.ctrl && !p.alt && !p.meta;
  return primary && ["w", "t", "n", "q"].includes(p.key);
}

// --- spec-pinned chords (not rebindable) --------------------------------------

/**
 * Display strings for the pinned chords. The reference chord is pinned to
 * Cmd/Ctrl+Shift+R; per-pane font size is pinned to Cmd/Ctrl +/−/0 (they
 * shadow browser zoom, and only fire on font-sizable panes).
 */
export const PINNED = {
  reference: isMac ? "⇧⌘R" : "Ctrl+Shift+R",
  fontPlus: isMac ? "⌘+" : "Ctrl++",
  fontMinus: isMac ? "⌘−" : "Ctrl+-",
  fontReset: isMac ? "⌘0" : "Ctrl+0",
} as const;

/**
 * Labels for the fixed gestures that take the primary modifier (code that
 * checks `metaKey || ctrlKey`): ⌘ on macOS, Ctrl elsewhere. Never "⌘" off
 * macOS: on Windows that key is the Windows key, which the OS keeps.
 */
export const PRIMARY = {
  enter: isMac ? "⌘↵" : "Ctrl+↵",
  click: isMac ? "⌘-click" : "Ctrl-click",
  save: isMac ? "⌘S" : "Ctrl+S",
  undo: isMac ? "⌘Z" : "Ctrl+Z",
  redo: isMac ? "⇧⌘Z" : "Ctrl+Y",
} as const;

/**
 * The native app's menu-bar accelerators (⌘ on macOS, Ctrl elsewhere — fixed by
 * the menu bar, independent of the base-modifier setting). These fire only
 * inside the chimaera app, because a browser reserves ⌘W/⌘T/⌘N for itself; the
 * shell "finally owns" them (see crates/chimaera-app/src/menu.rs). ⌘W/⌘T/⇧⌘T
 * are a second, browser-reserved way to reach a rebindable action above (Close
 * View / New Terminal / New Agent). On Windows the page runs them itself
 * (`menuChord`: WebView2 keeps keys from the menu), and New Window has none:
 * Ctrl+Shift+N is New Empty Pane (`Mod+n`) there. "" = no chord. Listed so the
 * settings surface can show the full map in one place — keep in sync with
 * menu.rs.
 */
export const APP_MENU = {
  closeView: isMac ? "⌘W" : "Ctrl+W",
  newTerminal: isMac ? "⌘T" : "Ctrl+T",
  newAgent: isMac ? "⇧⌘T" : "Ctrl+Shift+T",
  newWindow: isMac ? "⇧⌘N" : isWindows ? "" : "Ctrl+Shift+N",
  // F5 off macOS: Ctrl+R is the shell's reverse history search (the terminal
  // owns bare Ctrl), and Ctrl+Shift+R is the pinned reference chord there.
  // The page runs it (`windowKey`), except in a focused terminal.
  reloadWindow: isMac ? "⌘R" : "F5",
  // Windows only: the page's menu shows it (macOS draws the native item with
  // its own chord). Likewise left to a focused terminal.
  fullScreen: "F11",
} as const;

/** Bare F5 off macOS: Reload Window's menu chord there (APP_MENU). */
export function isReloadWindowKey(e: KeyboardEvent): boolean {
  return !isMac && e.key === "F5" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
}

/** Bare F11 in the Windows app: Toggle Full Screen (APP_MENU). */
export function isFullScreenKey(e: KeyboardEvent): boolean {
  return isWindows && e.key === "F11" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey;
}

export type WindowKey = "reload-window" | "fullscreen";

/**
 * The window command a bare function key runs in the native app off macOS:
 * F5 Reload Window, F11 (Windows) Toggle Full Screen. A focused terminal
 * keeps both, as it keeps Ctrl+W/Ctrl+T (`menuChord`): `mc` and `htop` bind
 * them. Both stay in the app menu, so the window can still be reloaded or
 * made full screen from there. macOS chords carry a modifier and are the
 * native menu's, never this.
 */
export function windowKey(e: KeyboardEvent, inTerminal: boolean): WindowKey | null {
  if (inTerminal) return null;
  if (isReloadWindowKey(e)) return "reload-window";
  if (isFullScreenKey(e)) return "fullscreen";
  return null;
}

/** Keyboard focus is in a terminal: xterm's helper textarea is its key sink. */
export function isTerminalKeyTarget(t: EventTarget | null): boolean {
  return (
    typeof t === "object" &&
    t !== null &&
    "classList" in t &&
    (t as Element).classList.contains("xterm-helper-textarea")
  );
}

export type MenuChord = "close-view" | "new-terminal" | "new-agent" | "settings";

/**
 * The menu action a Ctrl chord stands for, for the Windows app: WebView2 keeps
 * keystrokes from the native menu, so the page runs its accelerators itself.
 * VS Code's split: in a terminal the shell keeps Ctrl+W (delete word) and
 * Ctrl+T (transpose); Ctrl+Shift+T and Ctrl+, no shell needs, so they win
 * there too. The key is the one typed when it is a Latin letter or "," (the menu
 * follows the layout too), else the key's place, so non-Latin layouts still
 * reach it. Nothing fires mid-composition (IME).
 */
export function menuChord(e: KeyboardEvent, inTerminal: boolean): MenuChord | null {
  if (!e.ctrlKey || e.metaKey || e.altKey || e.isComposing || e.key === "Process") return null;
  // The character typed decides first: Dvorak types "w" on the Comma key.
  const key = /^[a-z,]$/i.test(e.key)
    ? e.key.toLowerCase()
    : e.code === "Comma"
      ? ","
      : /^Key([A-Z])$/.exec(e.code)?.[1].toLowerCase();
  if (key === ",") return e.shiftKey ? null : "settings";
  if (key === "t") return e.shiftKey ? "new-agent" : inTerminal ? null : "new-terminal";
  if (key === "w" && !e.shiftKey && !inTerminal) return "close-view";
  return null;
}

/** The pinned reference chord as a parsed matcher. */
export const REFERENCE_CHORD: ParsedChord = {
  meta: isMac,
  ctrl: !isMac,
  alt: false,
  shift: true,
  key: "r",
};

/**
 * Font-size / zoom chord action for `e`, when it is one: Cmd on macOS / Ctrl
 * elsewhere with +/−/0 (spec-pinned — these shadow browser zoom, so callers
 * must intercept them ONLY while a font-sizable or zoomable pane is focused;
 * everywhere else browser zoom keeps working). "+1"/-"1" = step, 0 = reset.
 *
 * Matched by the character typed, as a browser does, not the key's place:
 * on a Swedish or German layout "+" sits where a US keyboard has "−", so a
 * physical-key match zoomed the wrong way. `=` steps up too (unshifted `+`
 * on US layouts); the keypad keys count by place; `0` also by place, for
 * layouts whose top-row digits need Shift (AZERTY).
 */
export function fontChord(e: KeyboardEvent): 1 | -1 | 0 | null {
  const mod = isMac ? e.metaKey && !e.ctrlKey && !e.altKey : e.ctrlKey && !e.metaKey && !e.altKey;
  if (!mod) return null;
  switch (e.key) {
    case "+":
    case "=":
      return 1;
    case "-":
      return -1;
    case "0":
      return 0;
  }
  switch (e.code) {
    case "NumpadAdd":
    case "NumpadEqual":
      return 1;
    case "NumpadSubtract":
      return -1;
    case "Digit0":
    case "Numpad0":
      return 0;
    default:
      return null;
  }
}

/**
 * Digit 0..9 when the event carries exactly the base modifier (pane focus is
 * pinned to Mod+1–9 (Mod+0 is the font/zoom reset, `fontChord`); the digit comes
 * from the physical key so Shift-digit symbol layouts don't break it).
 * `move` matches the numbered tab-move modifier instead. Null otherwise.
 */
export function chordDigit(e: KeyboardEvent, setting: ModifierSetting, move = false): number | null {
  const m = move ? resolvePaneMoveMod(setting) : resolveMod(setting);
  if (e.metaKey !== m.meta || e.ctrlKey !== m.ctrl || e.altKey !== m.alt || e.shiftKey !== m.shift) {
    return null;
  }
  const match = /^Digit([0-9])$/.exec(e.code);
  return match === null ? null : Number.parseInt(match[1], 10);
}
