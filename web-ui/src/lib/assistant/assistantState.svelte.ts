/**
 * The floating assistant's window state: how it shows (hidden, a puck, the
 * open card), where the user put it, and the one way in for a question asked
 * from elsewhere (the reply box's side question, the shortcut).
 *
 * Per window, like the rail's state: the form lives for the tab's life
 * (`sessionStorage`), the place across restarts (`localStorage`). A question
 * snapshots what the window shows at the moment it is asked — the selection
 * is gone a tick later — through the provider the app registers.
 */

import type { AssistantContext } from "./context";

export type AssistantForm = "hidden" | "puck" | "card";

/** Where it sits: a distance from the nearer edge on each axis, so it keeps
 *  its corner when the window resizes. */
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
  /** A few words for the card's faint line ("paper.pdf · selection"). */
  label: string;
}

export interface AssistantAsk {
  /** Bumps per ask, so the same words asked twice are two asks. */
  n: number;
  words: string;
  snapshot: AssistantSnapshot;
}

const FORM_KEY = "chimaera.assistant.form";
const PLACE_KEY = "chimaera.assistant.place";
// Clear of a chat pane's send button, which owns the very corner.
const DEFAULT_PLACE: AssistantPlace = { h: "right", x: 16, v: "bottom", y: 96 };
const EMPTY: AssistantSnapshot = {
  ctx: { focused: null, open: [], selection: null, agents: [] },
  image: null,
  label: "",
};

function readForm(): AssistantForm {
  try {
    const v = sessionStorage.getItem(FORM_KEY);
    // A card never reopens by itself on reload: it comes back as the puck.
    if (v === "hidden") return "hidden";
  } catch {
    // storage blocked: the default below
  }
  return "puck";
}

function readPlace(): AssistantPlace {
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
  return DEFAULT_PLACE;
}

class AssistantUi {
  form = $state<AssistantForm>(readForm());
  place = $state<AssistantPlace>(readPlace());
  /** A question waiting for the mounted surface to send it. */
  ask = $state<AssistantAsk | null>(null);
  /** Bumps when the card should take the keyboard (a summon). */
  focus = $state(0);
  /** This window has an assistant to ask (on, in a workspace, not a
   *  detached pane): the gate for every way in from elsewhere. */
  available = $state(false);
}

export const assistantUi = new AssistantUi();

let provider: (() => AssistantSnapshot) | null = null;
let asks = 0;

/** The app says what the window shows; null when it unmounts. */
export function setAssistantContextProvider(fn: (() => AssistantSnapshot) | null): void {
  provider = fn;
}

export function setAssistantAvailable(on: boolean): void {
  if (assistantUi.available !== on) assistantUi.available = on;
}

export function assistantSnapshot(): AssistantSnapshot {
  return provider?.() ?? EMPTY;
}

export function setAssistantForm(form: AssistantForm): void {
  if (assistantUi.form === form) return;
  assistantUi.form = form;
  try {
    sessionStorage.setItem(FORM_KEY, form);
  } catch {
    // unpersisted: this window still honours it
  }
}

export function setAssistantPlace(place: AssistantPlace): void {
  assistantUi.place = place;
  try {
    localStorage.setItem(PLACE_KEY, JSON.stringify(place));
  } catch {
    // unpersisted
  }
}

/** The shortcut: bring the card up with the keyboard in it, or put an open
 *  card away to the puck. */
export function summonAssistant(): void {
  if (assistantUi.form === "card") {
    setAssistantForm("puck");
    return;
  }
  setAssistantForm("card");
  assistantUi.focus += 1;
}

/** Ask from elsewhere (the reply box): the card opens and sends `words`
 *  with what the window shows now. */
export function askAssistant(words: string, about?: { where: string; text: string; label: string }): void {
  const text = words.trim();
  if (text === "" || !assistantUi.available) return;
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
  setAssistantForm("card");
  assistantUi.ask = { n: ++asks, words: text, snapshot };
}

/** The surface took the waiting question. */
export function takeAssistantAsk(): AssistantAsk | null {
  const ask = assistantUi.ask;
  assistantUi.ask = null;
  return ask;
}
