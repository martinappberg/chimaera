/**
 * What a `ui/1` screen's nodes share (the host `PluginScreen` provides it
 * through context) and the pure pieces its nodes use: tones, the node set
 * this client draws, the built-in actions, and the prose diff.
 * Design: docs/design/plugin-platform-plan.md §3; every node and prop:
 * docs/agent-guides/plugins.md ("Screens").
 */
import { getContext, setContext } from "svelte";
import type { DotState } from "../../shared/ui/tone";

export type Tone = "neutral" | "accent" | "good" | "warn" | "bad";

export function tone(v: unknown): Tone {
  return v === "accent" || v === "good" || v === "warn" || v === "bad" ? v : "neutral";
}

/** Every node type this client draws. Anything else draws its `fallback`,
 *  else a quiet placeholder with its children. */
export const KNOWN_NODES: ReadonlySet<string> = new Set([
  "stack", "row", "grid", "split", "tabs", "section", "card", "divider",
  "text", "heading", "markdown", "code", "keyvalue", "badge", "status", "icon", "progress", "empty", "callout",
  "list", "table", "file", "link", "image", "slides",
  "button", "toggle", "select", "segmented", "textfield", "form",
  "editor", "pdf", "diagnostics", "diff", "log", "web", "signin",
]);

/** Actions the client carries out itself; a plugin names them on a button. */
export const BUILTIN_ACTIONS: ReadonlySet<string> = new Set([
  "save-to-workspace", "open-file", "open-view", "open-url", "copy", "ask-agent", "install-tool",
]);

/** What a screen's nodes may ask of their host. */
export interface ScreenCtx {
  ws: string;
  wsRoot: string | null;
  plugin: string;
  view: string;
  /** A file view's file (workspace-relative); null for any other view. */
  file: string | null;
  /** Run a node's action (the plugin's, or a built-in one). */
  act(action: string, payload: unknown, extra?: { form?: Record<string, unknown>; value?: unknown }): Promise<void>;
  /** A workspace path or `output:<path>`, made absolute. */
  resolve(ref: string): Promise<string>;
  /** A list or table's next page, through the plugin's `query`. */
  query(name: string, args: unknown): Promise<unknown>;
  /** Whether an action is in flight (inputs hold still meanwhile). */
  readonly busy: boolean;
}

const KEY = Symbol("plugin-screen");

export function provideScreen(ctx: ScreenCtx): void {
  setContext(KEY, ctx);
}

export function useScreen(): ScreenCtx {
  return getContext<ScreenCtx>(KEY);
}

/** A form's fields, collected by the inputs inside it. `dirty` names the
 *  fields the user changed since the form last sent or ran anything: a
 *  redraw (the plugin's `invalidate`) keeps what they typed instead of the
 *  tree's `value`, unless the plugin changed that value (`seeded` is the
 *  last one each field was drawn with). */
export interface FormCtx {
  values: Record<string, unknown>;
  dirty: Record<string, boolean>;
  seeded: Record<string, unknown>;
}

/** What field `name` of `form` shows when a tree draws it with `incoming`:
 *  the user's own text while they changed it and the plugin didn't (a
 *  redraw), else the plugin's value, which then clears `dirty` (a Reset, a
 *  Fill, a pushed update). `valid` says whether a kept value still fits
 *  (a select's option the plugin removed doesn't). Updates `form`. */
export function seedField(form: FormCtx, name: string, incoming: unknown, valid: (v: unknown) => boolean = () => true): unknown {
  const changedByPlugin = name in form.seeded && !sameValue(form.seeded[name], incoming);
  form.seeded[name] = incoming;
  if (form.dirty[name] === true && !changedByPlugin && valid(form.values[name])) return form.values[name];
  delete form.dirty[name];
  form.values[name] = incoming;
  return incoming;
}

/** A select's or segmented switch's option values (`[{value}]` or bare). */
export function optionValues(options: unknown): string[] {
  return (Array.isArray(options) ? options : []).map((o) =>
    typeof o === "object" && o !== null ? str((o as Record<string, unknown>).value) : str(o),
  );
}

function sameValue(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  try {
    return JSON.stringify(a) === JSON.stringify(b);
  } catch {
    return false;
  }
}

const FORM = Symbol("plugin-form");

export function provideForm(f: FormCtx): void {
  setContext(FORM, f);
}

export function useForm(): FormCtx | undefined {
  return getContext<FormCtx | undefined>(FORM);
}

/** `v` as an array of nodes (anything else: none). */
export function nodes(v: unknown): { type: string; [k: string]: unknown }[] {
  return Array.isArray(v)
    ? v.filter((n): n is { type: string } => typeof n === "object" && n !== null && typeof (n as { type?: unknown }).type === "string")
    : [];
}

export function str(v: unknown, fallback = ""): string {
  return typeof v === "string" ? v : typeof v === "number" || typeof v === "boolean" ? String(v) : fallback;
}

// --- cards, rows, menus ---------------------------------------------------------

/** The states a status, a card's `status` and a list row's mark share. */
export type State = "idle" | "busy" | "ok" | "warn" | "bad";

export function state(v: unknown): State | null {
  return v === "idle" || v === "busy" || v === "ok" || v === "warn" || v === "bad" ? v : null;
}

/** What leads a list row: its `state` in the app's dot vocabulary (idle a
 *  ring: waiting; busy the accent dot: running; warn the warn dot), with
 *  ok a check (finished) and bad an x (failed); else nothing. */
export type Mark = ({ kind: "dot"; dot: DotState } | { kind: "icon"; icon: string; tone: Tone }) & {
  /** The mark in words, for a screen reader: the mark itself is drawn only. */
  word: string;
};

const STATE_WORD: Record<State, string> = {
  idle: "waiting",
  busy: "running",
  ok: "finished",
  warn: "needs attention",
  bad: "failed",
};

export function rowMark(item: Record<string, unknown> | null | undefined): Mark | null {
  const s = state(item?.state);
  if (s === null) return null;
  const word = STATE_WORD[s];
  if (s === "ok") return { kind: "icon", icon: "check", tone: "accent", word };
  if (s === "bad") return { kind: "icon", icon: "x", tone: "bad", word };
  return { kind: "dot", dot: stateDot(s), word };
}

/** A card's `badges` with words: one without text draws nothing. */
export function cardBadges(v: unknown): { text: string; tone: Tone }[] {
  if (!Array.isArray(v)) return [];
  return v.flatMap((b) => {
    const r = (typeof b === "object" && b !== null ? b : {}) as Record<string, unknown>;
    const text = str(r.text).trim();
    return text === "" ? [] : [{ text, tone: tone(r.tone) }];
  });
}

/** The keys a node's children are drawn under. A child's own `id` (a
 *  string) keeps its state (open or closed, typed text) with it when the
 *  plugin adds, drops or reorders nodes around it; without one, or when an
 *  earlier sibling already took that `id`, it goes by position. The type is
 *  part of the key, so a node of another type there mounts afresh. */
export function childKeys(list: readonly { type: string; [k: string]: unknown }[]): string[] {
  const taken = new Set<string>();
  return list.map((c, i) => {
    if (typeof c.id === "string" && c.id !== "") {
      const k = `#${c.id}:${c.type}`;
      if (!taken.has(k)) {
        taken.add(k);
        return k;
      }
    }
    return `${i}:${c.type}`;
  });
}

/** A state as the shared dot draws it (`shared/ui/Dot.svelte`): ok and busy
 *  the accent dot (live, connected), warn and bad theirs, idle the ring. */
export function stateDot(s: State): DotState {
  return s === "ok" || s === "busy" ? "on" : s === "warn" ? "warn" : s === "bad" ? "bad" : "off";
}

/** A card's `status`: its words, after a dot in its state's tone (idle
 *  hollow) when it has a `state`. */
export function cardStatus(v: unknown): { text: string; state: State | null } | null {
  if (typeof v !== "object" || v === null) return null;
  const r = v as Record<string, unknown>;
  const text = str(r.text);
  return text === "" ? null : { text, state: state(r.state) };
}

/** A card's `menu` rows (`[{label, action, payload?, tone?}]`): rows without a
 *  label or an action are dropped; `tone: "bad"` marks a destructive one. */
export interface MenuRow {
  label: string;
  action: string;
  payload: unknown;
  danger: boolean;
}

export function menuRows(v: unknown): MenuRow[] {
  return (Array.isArray(v) ? v : []).flatMap((o) => {
    if (typeof o !== "object" || o === null) return [];
    const r = o as Record<string, unknown>;
    const label = str(r.label);
    const action = str(r.action);
    return label === "" || action === "" ? [] : [{ label, action, payload: r.payload ?? null, danger: r.tone === "bad" }];
  });
}

/** A form's secondary action (`cancel`: `{label, action, payload?}`), or
 *  null when it has no label or no action. */
export function formSecondary(v: unknown): { label: string; action: string; payload: unknown } | null {
  if (typeof v !== "object" || v === null) return null;
  const r = v as Record<string, unknown>;
  const label = str(r.label);
  const action = str(r.action);
  return label === "" || action === "" ? null : { label, action, payload: r.payload ?? null };
}

/** Whether a `card` draws as a header with a body (any of the props that
 *  need one); without them it keeps the plain titled box. */
export function richCard(node: Record<string, unknown>): boolean {
  return (
    node.collapsible === true ||
    typeof node.subtitle === "string" ||
    cardStatus(node.status) !== null ||
    (Array.isArray(node.badges) && node.badges.length > 0) ||
    nodes(node.actions).length > 0 ||
    menuRows(node.menu).length > 0
  );
}

/** Whether a disclosure (a collapsible card, a section) is open after the
 *  plugin draws it with `collapsed`: the user's own choice holds while the
 *  plugin keeps sending the same `collapsed`; a different one wins. `was` is
 *  the `collapsed` it was last drawn with (undefined: the first draw). */
export function disclosureOpen(open: boolean, was: unknown, collapsed: unknown): boolean {
  const now = collapsed === true;
  if (was === undefined) return !now;
  return (was === true) === now ? open : !now;
}

// --- the diff node ------------------------------------------------------------

export type DiffOp = { kind: "same" | "add" | "del"; text: string };

/** Longest-common-subsequence ops over `a` and `b` (tokens), bounded:
 *  past `MAX` tokens either side it falls back to "all removed, all added". */
function lcs(a: string[], b: string[]): DiffOp[] {
  const MAX = 2000;
  if (a.length > MAX || b.length > MAX) {
    return [...a.map((text) => ({ kind: "del" as const, text })), ...b.map((text) => ({ kind: "add" as const, text }))];
  }
  const n = a.length;
  const m = b.length;
  const dp: Uint16Array[] = Array.from({ length: n + 1 }, () => new Uint16Array(m + 1));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const out: DiffOp[] = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ kind: "same", text: a[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ kind: "del", text: a[i++] });
    } else {
      out.push({ kind: "add", text: b[j++] });
    }
  }
  while (i < n) out.push({ kind: "del", text: a[i++] });
  while (j < m) out.push({ kind: "add", text: b[j++] });
  return out;
}

/** One line of a diff: a kept, added or removed line, or (prose) a changed
 *  paragraph with its words marked. */
export type DiffLine =
  | { kind: "same" | "add" | "del"; text: string }
  | { kind: "change"; words: DiffOp[] };

/**
 * Lines compared, and in `prose` mode a removed line followed by an added
 * one is compared word by word, so a rewrapped or lightly edited paragraph
 * is not marked whole.
 */
export function diffLines(before: string, after: string, prose: boolean): DiffLine[] {
  const ops = lcs(before.split("\n"), after.split("\n"));
  const out: DiffLine[] = [];
  for (let k = 0; k < ops.length; k++) {
    const op = ops[k];
    const next = ops[k + 1];
    if (prose && op.kind === "del" && next?.kind === "add") {
      out.push({ kind: "change", words: lcs(op.text.split(/(\s+)/), next.text.split(/(\s+)/)) });
      k++;
      continue;
    }
    out.push(op);
  }
  return out;
}
