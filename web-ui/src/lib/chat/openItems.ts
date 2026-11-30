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

/** An alternative the agent weighed against its pick: a name and an
 *  optional short note. */
export interface OpenOption {
  name: string;
  note: string | null;
}

export interface OpenItem {
  id: string;
  question: string;
  /** Context for the question ("" when the agent gave none). */
  why: string;
  pick: string;
  /** Why the pick ("" when the agent gave none). */
  because: string;
  /** The other options (0–5). An old journal's single `otherwise` sentence
   *  reads as one option named by its text. */
  options: OpenOption[];
  raisedMs: number;
  updatedMs: number;
}

/** At most this many options per item (the daemon's own bound). */
export const OPEN_OPTIONS_MAX = 5;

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
    const raisedMs = stamp(e.raised_ms ?? e.raisedMs);
    const updatedMs = Math.max(raisedMs, stamp(e.updated_ms ?? e.updatedMs));
    out.push({
      id,
      question,
      why: text(e.why, TEXT_MAX),
      pick: text(e.pick, LINE_MAX),
      because: text(e.because, TEXT_MAX),
      options: parseOptions(e),
      raisedMs,
      updatedMs,
    });
  }
  return out;
}

/** An item's options from the wire: `options: [{name, note?}]`, tolerant
 *  (a bare string is a name; junk and repeated names dropped; bounded); an
 *  old journal's `otherwise` sentence is one option named by its text. */
function parseOptions(e: Record<string, unknown>): OpenOption[] {
  const out: OpenOption[] = [];
  if (Array.isArray(e.options)) {
    for (const raw of e.options) {
      if (out.length >= OPEN_OPTIONS_MAX) break;
      const o = typeof raw === "string" ? { name: raw } : raw !== null && typeof raw === "object" ? (raw as Record<string, unknown>) : null;
      if (o === null) continue;
      const name = text(o.name, LINE_MAX);
      if (name === "" || out.some((x) => x.name === name)) continue;
      const note = text(o.note, TEXT_MAX);
      out.push({ name, note: note === "" ? null : note });
    }
  }
  if (out.length === 0) {
    const otherwise = text(e.otherwise, TEXT_MAX);
    if (otherwise !== "") out.push({ name: otherwise, note: null });
  }
  return out;
}

/** A stable key for an item's row (ids are unique after parsing). */
export function openItemKey(item: OpenItem): string {
  return item.id;
}

/** An item's words, stamps aside: what "its text changed" compares. */
function wording(item: OpenItem): string {
  return JSON.stringify([item.question, item.why, item.pick, item.because, item.options]);
}

export type OpenMarkerLabel = "Left open" | "Updated";

/** What a new list adds to the transcript against the previous one: a "Left
 *  open" line for each id that is new, an "Updated" line for each whose words
 *  changed, nothing for an item restated as it was. In the new list's order.
 *  A comparison of two lists only (the dashboard's "changed since"): the
 *  chat's turn-end block comes from `openTurnSummary`. */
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

/** An item the agent closed during a turn (`closed` on an `open_items`
 *  event): settled by its choice (`decided`), or dropped without saying,
 *  when what happened is not known. Additive on the wire, absent in older
 *  journals. */
export interface ClosedOpenItem {
  id: string;
  question: string;
  pick: string;
  because: string;
  options: OpenOption[];
  /** The agent said it went with its pick; false: it only dropped the
   *  item, so nothing is claimed about the outcome. */
  decided: boolean;
  raisedMs: number;
}

/** Closed items from the wire: tolerant like `parseOpenItems`, the first of
 *  a repeated id kept, bounded. */
export function parseClosedItems(raw: unknown): ClosedOpenItem[] {
  if (!Array.isArray(raw)) return [];
  const out: ClosedOpenItem[] = [];
  const seen = new Set<string>();
  for (const entry of raw) {
    if (out.length >= 16) break;
    if (entry === null || typeof entry !== "object") continue;
    const e = entry as Record<string, unknown>;
    const id = text(e.id, ID_MAX);
    const question = text(e.question, LINE_MAX);
    if (id === "" || question === "" || seen.has(id)) continue;
    seen.add(id);
    out.push({
      id,
      question,
      pick: text(e.pick, LINE_MAX),
      because: text(e.because, TEXT_MAX),
      options: parseOptions(e),
      decided: e.decided === true,
      raisedMs: stamp(e.raised_ms ?? e.raisedMs),
    });
  }
  return out;
}

/** One turn's open items, as its turn-end block lists them. */
export interface OpenTurnSummary {
  /** Raised or reworded in the turn and still open, in the list's order;
   *  `raised`: new in the turn (else reworded). */
  open: { item: OpenItem; raised: boolean }[];
  /** Still open from before the turn, untouched by it. */
  earlier: number;
  /** Closed in the turn with the agent's decision (`decided`), the newest
   *  record of each id. An item dropped without one is not listed: it just
   *  leaves the open list; the block that raised it is its trace. */
  settled: ClosedOpenItem[];
}

/** Slack between a turn's journal start and the daemon's item stamps. */
const TURN_SLACK_MS = 1_000;

/** What a turn did to the open items, from the list at its start, the list
 *  at its end and what it closed. Null when it did nothing worth saying (a
 *  turn that only dropped items says nothing). An item raised and settled
 *  inside the turn shows only as settled. */
export function openTurnSummary(
  start: readonly OpenItem[],
  end: readonly OpenItem[],
  closed: readonly ClosedOpenItem[],
  startedMs = 0,
  baselineKnown = true,
): OpenTurnSummary | null {
  const before = new Map(start.map((item) => [item.id, item]));
  // With a trustworthy start list, absent from it means raised in the turn.
  // After a cut (compaction) the start list may be missing standing items:
  // then an item counts as raised only when stamped during this turn (a
  // little slack for the two clocks' order).
  const trusted = baselineKnown || startedMs <= 0;
  const during = (ms: number) => ms >= startedMs - TURN_SLACK_MS;
  const open: { item: OpenItem; raised: boolean }[] = [];
  for (const item of end) {
    const was = before.get(item.id);
    if (was !== undefined && was.raisedMs === item.raisedMs) {
      if (wording(was) !== wording(item)) open.push({ item, raised: false });
    } else if (trusted || was !== undefined || during(item.raisedMs)) {
      open.push({ item, raised: true });
    } else if (item.updatedMs > item.raisedMs && during(item.updatedMs)) {
      // Raised before this journal reached it (a compacted journal starts at
      // a turn with no standing list): reworded here, not raised here.
      open.push({ item, raised: false });
    }
  }
  const still = new Set(end.map((item) => item.id));
  const byId = new Map<string, ClosedOpenItem>();
  for (const c of closed) if (!still.has(c.id) && c.decided) byId.set(c.id, c);
  const settled = [...byId.values()];
  if (open.length === 0 && settled.length === 0) return null;
  return { open, earlier: end.length - open.length, settled };
}

/** The turn-end blocks' shape, as much of it as the lookup needs. */
interface TurnBlockLike {
  kind: string;
  uid: number;
  open?: unknown;
}

/** Where each current item's transcript trace is (block uids): `first`,
 *  the turn-end block of the turn that raised it (its current
 *  `raisedMs`); `latest`, the newest block that lists it since. Either is
 *  absent while the turn is still running, or when its block was trimmed
 *  from a long chat or predates this journal. One pass over the blocks. */
export function openMarkerUids(
  blocks: readonly TurnBlockLike[],
  items: readonly OpenItem[],
): Map<string, { first?: number; latest?: number }> {
  const raised = new Map(items.map((item) => [item.id, item.raisedMs]));
  const out = new Map<string, { first?: number; latest?: number }>();
  for (const item of items) out.set(item.id, {});
  for (const block of blocks) {
    if (block.kind !== "open_turn" || !Array.isArray(block.open)) continue;
    for (const entry of block.open as { item: OpenItem; raised: boolean }[]) {
      const since = raised.get(entry.item.id);
      if (since === undefined || entry.item.raisedMs !== since) continue;
      const at = out.get(entry.item.id)!;
      if (entry.raised) at.first = block.uid;
      at.latest = block.uid;
    }
  }
  return out;
}

// --- prose ---------------------------------------------------------------------

/** A phrase that follows a label or a colon. Only a pronoun or article
 *  that starts it is lowered ("It keeps…" → "it keeps…", "A full cabin" →
 *  "a full cabin"); any other capital is the agent's own, often a name
 *  ("Harmony keeps…", "Seurat", "GPU", "I …"), and stays as written. */
const LOWERED_LEADS = /^(It|Its|This|That|These|Those|They|There|The|A|An)\b/;
export function afterColon(text: string): string {
  const t = text.trim();
  return LOWERED_LEADS.test(t) ? t[0].toLowerCase() + t.slice(1) : t;
}

/** A settled item's one quiet line: "<question> Went with <pick>." */
export function settledLine(item: { question: string; pick: string }): string {
  return item.pick.trim() !== "" ? `${item.question} Went with ${asSentence(item.pick)}` : `${item.question} Settled.`;
}

/** Ends like a sentence: the agent's own mark, else a full stop. */
export function asSentence(text: string): string {
  const t = text.trim();
  if (t === "") return "";
  return /[.!?…]["”’)\]]*$/.test(t) ? t : `${t}.`;
}

/** What goes between the pick and its reason so the two read as two
 *  sentences: "Harmony. It keeps…" — no second mark when the pick already
 *  ends in one ("Drop them!"). */
export function pickJoiner(pick: string): string {
  return /[.!?…:;]["”’)\]]*$/.test(pick.trim()) ? " " : ". ";
}

/** An item's reasons as one paragraph for a place that names the pick
 *  already (the Open card's row): the reason, then the context. */
export function explanation(item: { why?: string; because: string }): string {
  return [asSentence(item.because), asSentence(item.why ?? "")].filter((s) => s !== "").join(" ");
}

/** "Other options: a, b, c" — the options by name, for one line. */
export function optionNames(options: readonly OpenOption[]): string {
  return options.map((o) => o.name).join(", ");
}

export type OpenJump = "first" | "latest";

/** When a stamp was, as a link says it: "at 5:46 PM" today, else the
 *  chat's own timestamp ladder ("5:46 PM yesterday", "Mon 5:46 PM", a
 *  date). "" for a missing stamp. */
export function openWhen(ms: number, nowMs: number, locale?: string): string {
  if (ms <= 0) return "";
  const at = new Date(ms);
  if (at.toDateString() === new Date(nowMs).toDateString()) {
    return `at ${new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(at)}`;
  }
  return formatMessageTimestamp(ms, nowMs, locale);
}

/** The links into the transcript an item's row offers, in order: "asked at
 *  5:46 PM", and "changed at 6:02 PM" once its text changed. */
export function openJumpLinks(item: OpenItem, nowMs: number, locale?: string): { which: OpenJump; text: string }[] {
  // A journal without stamps says the verb alone, never "1970".
  const say = (verb: string, ms: number) => [verb, openWhen(ms, nowMs, locale)].filter((s) => s !== "").join(" ");
  const raised = { which: "first" as const, text: say("asked", item.raisedMs) };
  if (item.updatedMs > item.raisedMs) return [raised, { which: "latest", text: say("changed", item.updatedMs) }];
  return [raised];
}

/** The folded card's one line: the first item's question. */
export function openSummary(items: readonly OpenItem[]): string {
  return items[0]?.question ?? "";
}

/** Why a link into the transcript cannot go: its line was trimmed from a
 *  long chat (ChatFind's own words for it). */
export const TRIMMED_REASON = "Earlier history has been trimmed.";
