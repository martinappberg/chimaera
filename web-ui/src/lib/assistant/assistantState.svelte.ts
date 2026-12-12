/**
 * chi's window state: whether it is open, whether it is attached as the
 * window's side pane or floats as a card, where a dragged-out card sits, and
 * the one way in for a question asked from elsewhere (the reply box's side
 * question, the shortcut).
 *
 * Closed, chi is one glyph in the rail's footer (`App.svelte`,
 * `[data-chi-home]`) and nothing else. Per window, like the rail's state: open lives for the
 * tab's life (`sessionStorage`); attached and the dragged place across
 * restarts (`localStorage`). A question snapshots what the window shows at
 * the moment it is asked — the selection is gone a tick later — through the
 * provider the app registers.
 */

import type { VoiceCall } from "./voiceCall.svelte";
import type { AssistantContext } from "./context";
import { takeHandedRange } from "../shared/reference";

/** Closed (the corner glyph only), the floating card, or the side pane. */
export type AssistantForm = "closed" | "card" | "pane";

/** Where a dragged-out card sits: a distance from the nearer edge on each
 *  axis, so it keeps its corner when the window resizes. */
export interface AssistantPlace {
  h: "left" | "right";
  x: number;
  v: "top" | "bottom";
  y: number;
}

/** What the window shows right now, for one question. */
export interface AssistantSnapshot {
  ctx: AssistantContext;
  /** The selected region's pixels (an image or PDF region), if any. */
  image: Blob | null;
  /** A live region is valid only while the originating preview is focused. */
  region?: boolean;
  /** A few words for the card's faint line ("paper.pdf · selection"). */
  label: string;
  /** The focused view's kind, for the mark beside that line. */
  focus?: AssistantFocus | null;
}

export type AssistantFocus =
  | { kind: "file"; path: string }
  | { kind: "folder" }
  | { kind: "session"; session: "shell" | "agent"; agentKind: string | null }
  | { kind: "other" };

export interface AssistantAsk {
  /** Bumps per ask, so the same words asked twice are two asks. */
  n: number;
  words: string;
  snapshot: AssistantSnapshot;
}

const OPEN_KEY = "chimaera.assistant.open";
const ATTACHED_KEY = "chimaera.assistant.attached";
const PLACE_KEY = "chimaera.assistant.place";
const EMPTY: AssistantSnapshot = {
  ctx: { focused: null, open: [], selection: null, agents: [] },
  image: null,
  label: "",
};

function readFlag(store: () => Storage, key: string): boolean {
  try {
    return store().getItem(key) === "1";
  } catch {
    return false;
  }
}
function writeFlag(store: () => Storage, key: string, on: boolean): void {
  try {
    if (on) store().setItem(key, "1");
    else store().removeItem(key);
  } catch {
    // unpersisted: this window still honours it
  }
}

function readPlace(): AssistantPlace | null {
  try {
    const v = JSON.parse(localStorage.getItem(PLACE_KEY) ?? "null") as Partial<AssistantPlace> | null;
    if (
      v !== null &&
      (v.h === "left" || v.h === "right") &&
      (v.v === "top" || v.v === "bottom") &&
      typeof v.x === "number" &&
      typeof v.y === "number" &&
      Number.isFinite(v.x) &&
      Number.isFinite(v.y)
    ) {
      return { h: v.h, x: Math.max(0, v.x), v: v.v, y: Math.max(0, v.y) };
    }
  } catch {
    // unreadable: the default below
  }
  return null;
}

class AssistantUi {
  /** A floating card never reopens by itself on reload; an attached pane is
   *  part of the window's layout and does. */
  open = $state(readFlag(() => localStorage, ATTACHED_KEY) && readFlag(() => sessionStorage, OPEN_KEY));
  /** Never persisted. Both presentations share this window's audio connection. */
  voice = $state.raw<VoiceCall | null>(null);
  voiceError = $state<string | null>(null);
  /** The floating card can hold a quote or explicitly remove a selection. */
  cardContext?: () => AssistantSnapshot;
  get offerSelection(): boolean { return this.available && !(this.open && this.voice); }
  attached = $state(readFlag(() => localStorage, ATTACHED_KEY));
  /** Null: the card hangs under its corner glyph. */
  place = $state<AssistantPlace | null>(readPlace());
  /** A question waiting for the mounted surface to send it. */
  ask = $state<AssistantAsk | null>(null);
  /** Bumps when the card should take the keyboard (a summon). */
  focus = $state(0);
  /** This window has an assistant to ask (on, in a workspace, not a
   *  detached pane): the gate for every way in from elsewhere. */
  available = $state(false);
}

export const assistantUi = new AssistantUi();

/** Where a card opened from a selection sits (by the selection), until it
 *  is moved or closed. Never kept. */
export const assistantNear = $state<{ at: { x: number; y: number } | null }>({ at: null });
/** Whether chi's conversation shows the agent's own header row (model,
 *  mode, effort): off unless asked for from the "…" menu. */
export const assistantControls = $state({ shown: false });

let provider: (() => AssistantSnapshot) | null = null;
let asks = 0;

/** The app says what the window shows; null when it unmounts. */
export function setAssistantContextProvider(fn: (() => AssistantSnapshot) | null): void {
  provider = fn;
}

export function setAssistantAvailable(on: boolean): void {
  if (assistantUi.available !== on) assistantUi.available = on;
}

// A selection handed to the attached chi stays marked where it was made
// (the composer taking the keyboard ends the page's selection). The card
// keeps its own (`Assistant.svelte`), under the same highlight name.
type RangeSet = { add(r: Range): void; delete(r: Range): boolean; size: number };
let marked: Range | null = null;
/** What the marked passage is (its place and text), kept with the mark so
 *  it can follow kai from the pane to the card. */
let markedAs: AssistantSnapshot | null = null;
/** A held passage on its way between the card and the pane: left by the
 *  one that goes, taken by the other if it shows up at once (the two swap
 *  within a frame or two; the order they see `attached` change in is not
 *  ours to rely on). */
type Carried = { range: Range | null; snapshot: AssistantSnapshot; at: number; ws: string };
/** Where the user's pick of kai's agent is remembered. */
export const AGENT_KEY = "chimaera.assistant.agent";
const carry = $state<{ c: Carried | null }>({ c: null });
const CARRY_MS = 1500;
/** Read in an effect: true while a passage waits to be taken. */
export function assistantPassageWaiting(): boolean {
  return carry.c !== null;
}
function markSet(make: boolean): { registry: Map<string, RangeSet>; set: RangeSet } | null {
  const registry = typeof CSS !== "undefined" ? (CSS as { highlights?: Map<string, RangeSet> }).highlights : undefined;
  const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => RangeSet }).Highlight;
  if (registry === undefined || Highlight === undefined) return null;
  const set = registry.get("chi-reference") ?? (make ? new Highlight() : null);
  return set === null ? null : { registry, set };
}
export function dropAssistantMark(): void {
  const range = marked;
  marked = null;
  markedAs = null;
  const m = markSet(false);
  if (range === null || m === null) return;
  m.set.delete(range);
  if (m.set.size === 0) m.registry.delete("chi-reference");
}
/** Something else is selected now than what is marked. */
export function assistantMarkStale(): boolean {
  const sel = document.getSelection();
  if (marked === null || sel === null || sel.isCollapsed) return false;
  return sel.toString() !== marked.toString();
}
export function holdAssistantMark(as?: AssistantSnapshot, range?: Range): void {
  dropAssistantMark();
  const given = range ?? takeHandedRange();
  const sel = document.getSelection();
  if (given === null && (sel === null || sel.rangeCount === 0 || sel.isCollapsed)) return;
  const m = markSet(true);
  if (m === null) return;
  marked = given ?? sel!.getRangeAt(0).cloneRange();
  markedAs = as ?? assistantSnapshot();
  // A passage of a chat's transcript goes into the docked composer as a
  // quote tag, and the tag keeps it marked (`chat/ReplyMarks.svelte`: found
  // again after a reload or a remount, which a held range is not). It is
  // still held here, unpainted, so it can follow kai to the card.
  const at = marked.startContainer;
  if ((at instanceof Element ? at : at.parentElement)?.closest("[data-block-uid]") != null) return;
  m.set.add(marked);
  m.registry.set("chi-reference", m.set);
}
/** The card or the pane goes while holding a passage: it is left for the
 *  other to take. */
export function leaveAssistantPassage(range: Range | null, snapshot: AssistantSnapshot | null, ws: string): void {
  if (snapshot === null || snapshot.ctx.selection === null) return;
  carry.c = { range, snapshot, at: Date.now(), ws };
}
/** The pane goes: its mark is let go, and left for the card. */
export function releaseAssistantMark(ws: string): void {
  leaveAssistantPassage(marked, markedAs, ws);
  dropAssistantMark();
}
/** Only within the workspace it was held in: a question must never carry
 *  another workspace's passage. */
export function takeCarriedPassage(ws: string): Carried | null {
  const c = carry.c;
  carry.c = null;
  return c !== null && c.ws === ws && Date.now() - c.at < CARRY_MS ? c : null;
}
/** The pane arrives where the card just held a passage: it is marked and
 *  quoted into the composer, as a passage handed over docked is. */
export function adoptCarriedPassage(ws: string): void {
  const c = takeCarriedPassage(ws);
  if (c === null) return;
  if (c.range !== null) holdAssistantMark(c.snapshot, c.range);
  assistantUi.ask = { n: ++asks, words: "", snapshot: c.snapshot };
}

/** The mounted card's way of closing (animated, the keyboard handed back). */
let leaver: (() => void) | null = null;
export function setAssistantLeaver(fn: (() => void) | null): void {
  leaver = fn;
}

export function assistantSnapshot(): AssistantSnapshot {
  return provider?.() ?? EMPTY;
}

export function assistantForm(): AssistantForm {
  return !assistantUi.open ? "closed" : assistantUi.attached ? "pane" : "card";
}

export function setAssistantOpen(open: boolean, hideVoice = false): void {
  const voice = assistantUi.voice;
  if (!open && !hideVoice) voice?.end();
  else voice?.setHidden(!open);
  if (assistantUi.open === open) return;
  assistantUi.open = open;
  if (!open) {
    assistantNear.at = null;
    assistantUi.voiceError = null;
  }
  writeFlag(() => sessionStorage, OPEN_KEY, open);
}

/** Attach it as the window's side pane, or let it float again. */
export function setAssistantAttached(attached: boolean): void {
  if (assistantUi.attached === attached) return;
  assistantUi.attached = attached;
  writeFlag(() => localStorage, ATTACHED_KEY, attached);
}

/** A dragged-out card's place; null sends it back under its glyph. */
export function setAssistantPlace(place: AssistantPlace | null): void {
  assistantNear.at = null;
  assistantUi.place = place;
  try {
    if (place === null) localStorage.removeItem(PLACE_KEY);
    else localStorage.setItem(PLACE_KEY, JSON.stringify(place));
  } catch {
    // unpersisted
  }
}

/** The shortcut and the corner glyph: open it with the keyboard in it, or
 *  close it. */
export function summonAssistant(): void {
  if (assistantUi.open) {
    // The card closes itself (its own way out); the pane just goes.
    if (assistantUi.voice) setAssistantOpen(false, true);
    else if (leaver !== null && !assistantUi.attached) leaver();
    else setAssistantOpen(false);
    return;
  }
  setAssistantOpen(true);
  assistantUi.focus += 1;
}

/** Open it with the keyboard in it (already open: take the keyboard and
 *  what the window shows now). */
export function openAssistant(near?: { x: number; y: number }): void {
  if (near !== undefined && !assistantUi.attached) assistantNear.at = near;
  setAssistantOpen(true);
  assistantUi.focus += 1;
}

/** Ask from elsewhere (the reply box): the card opens and sends `words`
 *  with what the window shows now. */
export function askAssistant(words: string, about?: { where: string; text: string; label: string }): void {
  const text = words.trim();
  // No words with a passage: chi opens holding the passage, ready for them.
  if ((text === "" && about === undefined) || !assistantUi.available) {
    takeHandedRange();
    return;
  }
  let snapshot = assistantSnapshot();
  // The passage the question was typed against: the live selection is gone
  // by the time the reply box hands it over.
  if (about !== undefined) {
    snapshot = {
      ctx: { ...snapshot.ctx, selection: { where: about.where, text: about.text, image: false } },
      image: null,
      label: `${about.label} · selection`,
    };
  }
  // Docked, the pane has no mark of its own: keep the passage marked here
  // (the card takes the handed range itself when it takes the question).
  if (about !== undefined && assistantUi.attached) holdAssistantMark(snapshot);
  setAssistantOpen(true);
  assistantUi.ask = { n: ++asks, words: text, snapshot };
}

/** The surface took the waiting question. */
export function takeAssistantAsk(): AssistantAsk | null {
  const ask = assistantUi.ask;
  assistantUi.ask = null;
  return ask;
}
