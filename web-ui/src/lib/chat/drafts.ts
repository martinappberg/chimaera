/**
 * Per-session composer drafts. A recent chat view remains mounted across an
 * ordinary tab switch, but pane live-set eviction, moves, and page reloads can
 * still remount it. This module keys the draft to the SESSION instead, like
 * composerBus keys its insert registry.
 *
 * Text also layers into sessionStorage (the auth token's precedent) so a
 * page reload keeps it; image attachments stay in-memory only — each is
 * base64 up to 2 MB against a ~5 MB sessionStorage quota.
 */

import type { ImageAttachment } from "./images";
import { writable } from "svelte/store";

/** A reply tag saved with a draft: its short form, the whole text it stands
 *  for and, for a quoted passage, the session it was selected in (`from`). */
export interface DraftTag {
  short: string;
  whole: string;
  from?: string;
}

export interface Draft {
  text: string;
  images: ImageAttachment[];
  /** The reply tags the text holds as short forms, each with the whole text
   *  it stands for (`replyTags.ts`): saved beside the text, so a reloaded
   *  draft reads exactly as it was left. */
  tags?: DraftTag[];
}

const drafts = new Map<string, Draft>();

/** Sessions whose current composer state cannot survive a page navigation.
 *  Small text drafts are mirrored to sessionStorage; images, oversized text,
 *  and storage failures stay memory-only and must hold an asset transition. */
export const volatileChatDrafts = writable<Set<string>>(new Set());

const STORAGE_PREFIX = "chimaera.chatDraft.";
/** The tag pairs of a stored draft, beside its text (never counted as a
 *  draft of their own). */
const TAGS_PREFIX = "chimaera.chatDraftTags.";
/** A draft's tags, at most: a handful of open items and quotes. */
const MAX_TAGS = 16;
/** Per-draft sessionStorage cap: a paste larger than this survives tab
 *  switches (in-memory) but not a reload — bounded footprint over lost data. */
const MAX_STORED_TEXT = 64 * 1024;
/** Bound the key count so long-lived tabs touching many sessions can't
 *  accumulate storage without end. */
const MAX_STORED_KEYS = 24;
/** Same bound for the in-memory map — image attachments (up to ~2 MB base64
 *  each) live only here, so an unbounded map is a real memory leak over a
 *  long-lived tab that visits many sessions. */
const MAX_MEMORY_DRAFTS = 24;

function storedKeys(): string[] {
  const keys: string[] = [];
  for (let i = 0; i < sessionStorage.length; i++) {
    const k = sessionStorage.key(i);
    if (k !== null && k.startsWith(STORAGE_PREFIX)) keys.push(k);
  }
  return keys;
}

/** The store's current set, mirrored: every keystroke saves, and handing a
 *  store back even the same Set notifies every subscriber (App, each tab
 *  strip), so an unchanged answer never reaches it. */
let volatileNow = new Set<string>();
volatileChatDrafts.subscribe((current) => (volatileNow = current));

function setVolatile(sessionId: string, volatile: boolean): void {
  if (volatile === volatileNow.has(sessionId)) return;
  const next = new Set(volatileNow);
  if (volatile) next.add(sessionId);
  else next.delete(sessionId);
  volatileChatDrafts.set(next);
}

function storeText(sessionId: string, text: string): boolean {
  const key = STORAGE_PREFIX + sessionId;
  if (text.length === 0) {
    try {
      sessionStorage.removeItem(key);
    } catch {
      // There is no content to lose even when storage itself is unavailable.
    }
    return true;
  }
  try {
    if (text.length > MAX_STORED_TEXT) {
      sessionStorage.removeItem(key);
      return false;
    }
    // A draft already stored keeps its slot: only a new one counts the keys.
    const keys = sessionStorage.getItem(key) === null ? storedKeys() : [];
    if (keys.length >= MAX_STORED_KEYS && !keys.includes(key)) {
      // Over budget: sessionStorage keeps no age order, so shed arbitrary
      // other drafts — the active one is the one that matters.
      for (const k of keys.filter((k2) => k2 !== key).slice(0, keys.length - MAX_STORED_KEYS + 1)) {
        sessionStorage.removeItem(k);
        const evictedSession = k.slice(STORAGE_PREFIX.length);
        // Its tag pairs go with it: tag keys exist only beside a stored text,
        // so the text keys' bound holds them too.
        sessionStorage.removeItem(TAGS_PREFIX + evictedSession);
        // A loaded draft still exists across chat switches but no longer
        // survives navigation after the bounded persistence layer sheds it.
        if (drafts.has(evictedSession)) setVolatile(evictedSession, true);
      }
    }
    sessionStorage.setItem(key, text);
    return true;
  } catch {
    // Quota or storage disabled: the in-memory draft still covers tab switches,
    // but an asset-transition reload must wait or ask explicitly.
    return false;
  }
}

function storeTags(sessionId: string, tags: DraftTag[]): void {
  try {
    const key = TAGS_PREFIX + sessionId;
    const value = tags.length === 0 ? null : JSON.stringify(tags.slice(0, MAX_TAGS));
    // Saved per keystroke, the pairs rarely change: write only when they do.
    if (sessionStorage.getItem(key) === value) return;
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, value);
  } catch {
    // A tag whose pair is lost reads as the text it shows; nothing else.
  }
}

function storedTags(sessionId: string): DraftTag[] {
  try {
    const raw: unknown = JSON.parse(sessionStorage.getItem(TAGS_PREFIX + sessionId) ?? "[]");
    if (!Array.isArray(raw)) return [];
    return raw
      .filter((t): t is DraftTag => typeof t?.short === "string" && typeof t?.whole === "string")
      .map((t) => (typeof t.from === "string" ? { short: t.short, whole: t.whole, from: t.from } : { short: t.short, whole: t.whole }))
      .slice(0, MAX_TAGS);
  } catch {
    return [];
  }
}

/** The saved draft for a session (a reload falls back to the stored text). */
export function loadDraft(sessionId: string): Draft {
  const hit = drafts.get(sessionId);
  if (hit !== undefined) return hit;
  try {
    const text = sessionStorage.getItem(STORAGE_PREFIX + sessionId);
    if (text !== null && text.length > 0) return { text, images: [], tags: storedTags(sessionId) };
  } catch {
    // storage disabled — nothing persisted
  }
  return { text: "", images: [] };
}

/** Debounce window for mirroring live typing into sessionStorage. Keeping the
 *  in-memory map synchronous preserves tab switches/remounts immediately while
 *  avoiding synchronous WKWebView storage IPC on every keystroke. */
const STORAGE_DEBOUNCE_MS = 250;
const pendingTimers = new Map<string, ReturnType<typeof setTimeout>>();
const pendingWrites = new Map<string, { text: string; images: ImageAttachment[]; tags: DraftTag[] }>();
let flushHooked = false;

function ensureFlushListeners(): void {
  if (flushHooked || typeof window === "undefined") return;
  flushHooked = true;
  window.addEventListener("pagehide", flushAllDrafts);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") flushAllDrafts();
  });
}

function flushOne(sessionId: string): void {
  const timer = pendingTimers.get(sessionId);
  if (timer !== undefined) {
    clearTimeout(timer);
    pendingTimers.delete(sessionId);
  }
  const entry = pendingWrites.get(sessionId);
  if (entry === undefined) return;
  pendingWrites.delete(sessionId);
  const textStored = storeText(sessionId, entry.text);
  storeTags(sessionId, textStored && entry.text.length > 0 ? entry.tags : []);
  setVolatile(sessionId, entry.images.length > 0 || !textStored);
}

/** Flush any debounced draft storage writes immediately (before reload/unmount).
 *  Returns true when at least one pending write was flushed. */
export function flushAllDrafts(): boolean {
  if (pendingWrites.size === 0) return false;
  for (const id of [...pendingWrites.keys()]) flushOne(id);
  return true;
}

/** Flush a single session's debounced storage write, if one is queued. */
export function flushDraft(sessionId: string): void {
  flushOne(sessionId);
}

function updateMemoryDraft(
  sessionId: string,
  text: string,
  images: ImageAttachment[],
  tags: DraftTag[],
): void {
  if (text.length === 0 && images.length === 0) {
    drafts.delete(sessionId);
    setVolatile(sessionId, false);
  } else {
    drafts.set(sessionId, tags.length > 0 ? { text, images, tags } : { text, images });
    // Over budget: Map keeps insertion order, so shed the oldest OTHER draft
    // (the active session is the one that matters). Add-one-evict-one keeps
    // the map bounded at MAX_MEMORY_DRAFTS.
    if (drafts.size > MAX_MEMORY_DRAFTS) {
      for (const k of drafts.keys()) {
        if (k !== sessionId) {
          flushOne(k);
          drafts.delete(k);
          setVolatile(k, false);
          break;
        }
      }
    }
  }
}

/** Write-through on every draft change; an empty draft clears both layers
 *  (so a successful send leaves nothing behind). */
export function saveDraft(
  sessionId: string,
  text: string,
  images: ImageAttachment[],
  tags: DraftTag[] = [],
) {
  const timer = pendingTimers.get(sessionId);
  if (timer !== undefined) {
    clearTimeout(timer);
    pendingTimers.delete(sessionId);
  }
  pendingWrites.delete(sessionId);
  updateMemoryDraft(sessionId, text, images, tags);
  const textStored = storeText(sessionId, text);
  // Tags only beside a text that was stored: a pair without its draft is
  // an orphan key.
  storeTags(sessionId, textStored && text.length > 0 ? tags : []);
  setVolatile(sessionId, images.length > 0 || !textStored);
}

/** Live-typing draft persistence: updates the in-memory map and known
 *  reload-safety state synchronously, and debounces sessionStorage I/O off
 *  the keystroke hot path (flushing at once on clear, unmount, pagehide,
 *  tab hide, or before an asset-transition navigation). */
export function saveDraftLive(
  sessionId: string,
  text: string,
  images: ImageAttachment[],
  tags: DraftTag[] = [],
) {
  if (text.length === 0 && images.length === 0) {
    saveDraft(sessionId, text, images, tags);
    return;
  }
  updateMemoryDraft(sessionId, text, images, tags);
  // Mark known memory-only state synchronously so reload/move guards never
  // see a stale safe state during the debounce window (or while continuous
  // typing resets the timer). Clearing volatile still waits for flushOne()
  // to confirm sessionStorage accepted the text.
  if (images.length > 0 || text.length > MAX_STORED_TEXT) {
    setVolatile(sessionId, true);
  }
  ensureFlushListeners();
  pendingWrites.set(sessionId, { text, images, tags });
  const prev = pendingTimers.get(sessionId);
  if (prev !== undefined) clearTimeout(prev);
  pendingTimers.set(
    sessionId,
    setTimeout(() => flushOne(sessionId), STORAGE_DEBOUNCE_MS),
  );
}
