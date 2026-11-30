/**
 * An agent's open items: decisions it made on the user's behalf and the
 * questions it left open while it keeps working (the chimaera MCP
 * `open_items` tool, design record docs/design/dashboard-redesign-plan.md).
 * Notes, never blocking: agreeing needs nothing, disagreeing is a reply.
 *
 * The daemon journals the whole list each time (a level-set, like `plan`)
 * and stamps `raised_ms` / `updated_ms`; the chat roster carries the same
 * objects. This module is pure and shared: the chat store, its Open card and
 * the dashboard all read items through `parseOpenItems`, so the three cannot
 * disagree about what a list holds.
 */

import { formatMessageTimestamp } from "../shared/time";

export interface OpenItem {
  id: string;
  question: string;
  why: string;
  pick: string;
  because: string;
  otherwise: string | null;
  raisedMs: number;
  updatedMs: number;
}

/** The daemon's own bound (`OPEN_ITEMS_CAP`); a longer list is refused there. */
export const OPEN_ITEMS_MAX = 5;

/** Field bounds, a little past the daemon's (`OPEN_ITEM_*`): a defense
 *  against an old or foreign journal, not a second validation. */
const ID_MAX = 64;
const LINE_MAX = 160;
const TEXT_MAX = 320;

function text(value: unknown, max: number): string {
  return typeof value === "string" ? value.trim().slice(0, max) : "";
}

function stamp(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
}

/** Items from the wire (`items` of an `open_items` event, or a roster row's
 *  `open_items`): tolerant of junk and unknown fields, items without an id or
 *  a question dropped, the first of a repeated id kept (rows key by id), at
 *  most {@link OPEN_ITEMS_MAX}. A wrapper object with `items` is read too. */
export function parseOpenItems(raw: unknown): OpenItem[] {
  const list = Array.isArray(raw)
    ? raw
    : raw !== null && typeof raw === "object" && Array.isArray((raw as { items?: unknown }).items)
      ? ((raw as { items: unknown[] }).items)
      : [];
  const out: OpenItem[] = [];
  const seen = new Set<string>();
  for (const entry of list) {
    if (out.length >= OPEN_ITEMS_MAX) break;
    if (entry === null || typeof entry !== "object") continue;
    const e = entry as Record<string, unknown>;
    const id = text(e.id, ID_MAX);
    const question = text(e.question, LINE_MAX);
    if (id === "" || question === "" || seen.has(id)) continue;
    seen.add(id);
    const otherwise = text(e.otherwise, TEXT_MAX);
    const raisedMs = stamp(e.raised_ms ?? e.raisedMs);
    const updatedMs = Math.max(raisedMs, stamp(e.updated_ms ?? e.updatedMs));
    out.push({
      id,
      question,
      why: text(e.why, TEXT_MAX),
      pick: text(e.pick, LINE_MAX),
      because: text(e.because, TEXT_MAX),
      otherwise: otherwise === "" ? null : otherwise,
      raisedMs,
      updatedMs,
    });
  }
  return out;
}

/** A stable key for an item's row (ids are unique after parsing). */
export function openItemKey(item: OpenItem): string {
  return item.id;
}

/** An item's words, stamps aside: what "its text changed" compares. */
function wording(item: OpenItem): string {
  return JSON.stringify([item.question, item.why, item.pick, item.because, item.otherwise]);
}

export type OpenMarkerLabel = "Left open" | "Updated";

/** What a new list adds to the transcript against the previous one: a "Left
 *  open" line for each id that is new, an "Updated" line for each whose words
 *  changed, nothing for an item restated as it was. In the new list's order.
 *  A comparison of two lists only (the dashboard's "changed since"): the
 *  chat's transcript lines come from the daemon's stamps, `openItemMarks`. */
export function openItemChanges(
  previous: readonly OpenItem[],
  next: readonly OpenItem[],
): { item: OpenItem; label: OpenMarkerLabel }[] {
  const before = new Map(previous.map((item) => [item.id, wording(item)]));
  const out: { item: OpenItem; label: OpenMarkerLabel }[] = [];
  for (const item of next) {
    const was = before.get(item.id);
    if (was === undefined) out.push({ item, label: "Left open" });
    else if (was !== wording(item)) out.push({ item, label: "Updated" });
  }
  return out;
}

/** How far a stamp may sit from its event's journal time and still be that
 *  event's own: the daemon stamps an item and journals it at once, so only
 *  clock steps and serialization separate the two. */
export const OPEN_MARK_SLACK_MS = 30_000;

/** The key a transcript line is known by: the item and the stamp it marks. */
export function openMarkKey(id: string, stampMs: number): string {
  return `${id}\u0000${stampMs}`;
}

/** The transcript lines an `open_items` event at journal time `tsMs` adds,
 *  decided from the daemon's stamps alone, never from the previous list: a
 *  "Left open" line when `raisedMs` is this event's own (within
 *  {@link OPEN_MARK_SLACK_MS} of `tsMs`) and no line marks it yet; an
 *  "Updated" line likewise for `updatedMs` once it is past `raisedMs`. A list
 *  carried over a restart, restated, or first seen after its raise was
 *  trimmed adds nothing, so live, replayed and truncated journals agree. */
export function openItemMarks(
  items: readonly OpenItem[],
  tsMs: number,
  seen: ReadonlySet<string>,
): { item: OpenItem; label: OpenMarkerLabel; stampMs: number }[] {
  const own = (ms: number) => ms > 0 && tsMs > 0 && Math.abs(ms - tsMs) <= OPEN_MARK_SLACK_MS;
  const out: { item: OpenItem; label: OpenMarkerLabel; stampMs: number }[] = [];
  for (const item of items) {
    if (own(item.raisedMs) && !seen.has(openMarkKey(item.id, item.raisedMs))) {
      out.push({ item, label: "Left open", stampMs: item.raisedMs });
    }
    if (item.updatedMs > item.raisedMs && own(item.updatedMs) && !seen.has(openMarkKey(item.id, item.updatedMs))) {
      out.push({ item, label: "Updated", stampMs: item.updatedMs });
    }
  }
  return out;
}

/** A transcript marker's line: "Left open · Which batch correction?". */
export function openMarkerText(marker: { label: string; question: string }): string {
  return `${marker.label} · ${marker.question}`;
}

/** The marker blocks' shape, as much of it as the lookup needs. */
interface MarkerLike {
  kind: string;
  uid: number;
  itemId?: unknown;
  label?: unknown;
  stampMs?: unknown;
}

/** Where each current item's transcript lines are (uids): `first`, the "Left
 *  open" line of its current raise (`raisedMs`); `latest`, its newest line
 *  since that raise. Either is absent when its line is not in `blocks` (it
 *  was trimmed from a long chat, or the raise predates this journal). One
 *  pass over the blocks. */
export function openMarkerUids(
  blocks: readonly MarkerLike[],
  items: readonly OpenItem[],
): Map<string, { first?: number; latest?: number }> {
  const raised = new Map(items.map((item) => [item.id, item.raisedMs]));
  const out = new Map<string, { first?: number; latest?: number }>();
  for (const item of items) out.set(item.id, {});
  for (const block of blocks) {
    if (block.kind !== "open_marker" || typeof block.itemId !== "string") continue;
    const since = raised.get(block.itemId);
    const stampMs = typeof block.stampMs === "number" ? block.stampMs : 0;
    if (since === undefined || stampMs < since) continue;
    const at = out.get(block.itemId)!;
    if (block.label === "Left open" && stampMs === since) at.first = block.uid;
    at.latest = block.uid;
  }
  return out;
}

export type OpenJump = "first" | "latest";

/** The links into the transcript an item's row offers, in order: "raised 40m
 *  ago" and "updated 12m ago" once its text changed, else "raised 12m ago".
 *  Times through the chat's one timestamp ladder (`shared/time.ts`). */
export function openJumpLinks(item: OpenItem, nowMs: number): { which: OpenJump; text: string }[] {
  // A journal without stamps says the verb alone, never "1970".
  const ago = (verb: string, ms: number) => {
    if (ms <= 0) return verb;
    const label = formatMessageTimestamp(ms, nowMs);
    return `${verb} ${label === "now" ? "just now" : label}`;
  };
  const raised = { which: "first" as const, text: ago("raised", item.raisedMs) };
  if (item.updatedMs > item.raisedMs) return [raised, { which: "latest", text: ago("updated", item.updatedMs) }];
  return [raised];
}

/** The folded card's one line: the first item's question. */
export function openSummary(items: readonly OpenItem[]): string {
  return items[0]?.question ?? "";
}

/** Why a link into the transcript cannot go: its line was trimmed from a
 *  long chat (ChatFind's own words for it). */
export const TRIMMED_REASON = "Earlier history has been trimmed.";
