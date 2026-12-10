/**
 * Finding a quoted passage again: the pure half of the marks a reply keeps
 * on the transcript (`ReplyMarks.svelte`) and of a sent quote tag's way back
 * (`UserText.svelte`).
 *
 * A passage is known only by its words: what a quote tag sends
 * (`replyTags.ts` `quoteTag`, `> `-led lines) is all a sent message keeps,
 * and a `Range` dies with its row when the transcript's window moves on
 * (`transcriptWindow.ts`). So a passage is found twice, each time by text:
 * which block holds it (against the block's source, loosely: letters and
 * digits only, since a selection reads rendered Markdown), then where in
 * that block's mounted row (against the row's text with whitespace taken
 * out, which a selection and the DOM agree on). A draft's mark also keeps
 * where it was made (block uid and offset), so the same words twice in a
 * transcript mark the occurrence the user selected.
 */

import type { ChatBlock } from "./store.svelte";

/** Where a draft's mark was made: the row its passage starts in and the
 *  passage's offset in that row's squeezed text. */
export interface MarkAnchor {
  uid: number;
  at: number;
}

/** `text` without any whitespace: the form a selection's text and a row's
 *  text nodes agree on (block breaks, table tabs and wrapping all differ). */
export function squeeze(text: string): string {
  return text.replace(/\s+/g, "");
}

/** The passage a quote tag's whole text stands for: its lines without their
 *  `>` lead. A passage cut at the quote's cap ends in an ellipsis the
 *  transcript never had; that goes too. */
export function passageOf(whole: string): string {
  return whole
    .split("\n")
    .map((line) => line.replace(/^> ?/, ""))
    .join("\n")
    .replace(/…\s*$/, "");
}

/** The occurrence of `needle` in `hay` nearest to `near`, or -1. */
export function nearest(hay: string, needle: string, near: number): number {
  if (needle === "") return -1;
  let best = -1;
  for (let at = hay.indexOf(needle); at !== -1; at = hay.indexOf(needle, at + 1)) {
    if (best === -1 || Math.abs(at - near) < Math.abs(best - near)) best = at;
    else break; // occurrences come in order: past the nearest, they only get farther
  }
  return best;
}

/** Letters and digits only. Markdown's marks (emphasis, code ticks, list
 *  and heading leads, table rules, a link's target) never reach a selection,
 *  so neither side keeps them. */
export function looseKey(text: string): string {
  return text
    .replace(/\]\([^)\s]*\)/g, "]")
    .replace(/^\s*\d+[.)]\s/gm, "")
    .replace(/[^\p{L}\p{N}]+/gu, "");
}

/** Shortest passage (in letters and digits) worth looking for by its first
 *  line alone: fewer match anywhere. */
const LINE_MIN = 12;

/** What to look for, best first: the whole passage, then its first line
 *  that says enough (a passage across two rows, or one whose math renders
 *  unlike its source, is still found by where it starts). */
export function passageNeedles(passage: string, key: (text: string) => string): string[] {
  const whole = key(passage);
  const out = whole === "" ? [] : [whole];
  for (const line of passage.split("\n")) {
    const one = key(line);
    if (one.length < LINE_MIN) continue;
    if (one !== whole) out.push(one);
    break;
  }
  return out;
}

/**
 * The block a passage was quoted from: the nearest message before
 * `before` (an index into `blocks`; its length for "anywhere") whose text
 * holds it. Null when none does (rewound, compacted, or quoted from a row
 * that is not a message).
 */
export function findPassageBlock(blocks: readonly ChatBlock[], passage: string, before: number): number | null {
  const needles = passageNeedles(passage, looseKey);
  for (const needle of needles) {
    for (let i = Math.min(before, blocks.length) - 1; i >= 0; i--) {
      const block = blocks[i];
      if (block.kind !== "message" && block.kind !== "user" && block.kind !== "agent_message") continue;
      // A reply of the user's own that quoted the same passage is not where
      // it came from: only their own words count.
      const text = block.kind === "user" ? block.text.replace(/^>.*$/gm, "") : block.text;
      if (looseKey(text).includes(needle)) return block.uid;
    }
  }
  return null;
}

/** Where `passage` sits in a row's squeezed text, nearest to `near`:
 *  `[start, end)`, or null. The whole passage, else its first line. */
export function findInSqueezed(text: string, passage: string, near: number): [number, number] | null {
  for (const needle of passageNeedles(passage, squeeze)) {
    const at = nearest(text, needle, near);
    if (at !== -1) return [at, at + needle.length];
  }
  return null;
}

// --- a draft's anchors, kept past a remount --------------------------------
// The bounded pane live-set can evict and remount a chat's view while its
// draft (and the tags in it) lives on in `drafts.ts`; the anchors live the
// same way. In memory only: after a reload a mark is found by its words.

const anchors = new Map<string, Map<string, MarkAnchor>>();

/** The anchors of a session's draft marks, by the tag's whole text. */
export function sessionAnchors(sessionId: string): Map<string, MarkAnchor> {
  let own = anchors.get(sessionId);
  if (own === undefined) {
    own = new Map();
    anchors.set(sessionId, own);
  }
  return own;
}

/** Keep only the anchors whose tag the draft still holds. */
export function keepAnchors(sessionId: string, wholes: readonly string[]): void {
  const own = anchors.get(sessionId);
  if (own === undefined) return;
  for (const whole of [...own.keys()]) if (!wholes.includes(whole)) own.delete(whole);
  if (own.size === 0) anchors.delete(sessionId);
}

// --- the window's drafted quotes ---------------------------------------------
// A passage is marked where it was selected, which need not be the chat
// whose draft quotes it (a passage of an agent's reply handed to kai's
// docked composer). So every mounted composer tells what its draft quotes,
// and every mounted transcript marks the ones selected in its session.

/** A passage a draft's quote tag stands for: the tag's whole text, and the
 *  session it was selected in (absent: the draft's own). */
export interface DraftQuote {
  whole: string;
  from?: string;
}

/** What one mounted composer's draft quotes. `drop`: let one go (the × at
 *  its mark); null where marks carry no × (kai's composer). */
export interface QuotePublisher {
  session: string;
  quotes: readonly DraftQuote[];
  drop: ((whole: string) => void) | null;
}

const publishers = new Map<object, QuotePublisher>();
const watchers = new Set<() => void>();

/** A composer's draft quotes these passages now; null when it is gone. */
export function publishQuotes(owner: object, publisher: QuotePublisher | null): void {
  if (publisher === null) {
    if (!publishers.delete(owner)) return;
  } else {
    publishers.set(owner, publisher);
  }
  for (const watch of [...watchers]) watch();
}

/** Called at every change to what the window's drafts quote. Returns the
 *  unsubscribe. */
export function watchQuotes(watch: () => void): () => void {
  watchers.add(watch);
  return () => watchers.delete(watch);
}

/** A passage to keep marked in one session's transcript. */
export interface SessionQuote {
  whole: string;
  /** Take its tag out of the draft that holds it; null for no ×. */
  drop: (() => void) | null;
}

/** The passages the window's drafts quote from `session`'s transcript, once
 *  each (two drafts quoting the same words share a mark; a × if either
 *  offers one). */
export function quotesFrom(session: string): SessionQuote[] {
  const out = new Map<string, SessionQuote>();
  for (const publisher of publishers.values()) {
    for (const quote of publisher.quotes) {
      if ((quote.from ?? publisher.session) !== session) continue;
      const drop = publisher.drop;
      const known = out.get(quote.whole);
      if (known === undefined) out.set(quote.whole, { whole: quote.whole, drop: drop !== null ? () => drop(quote.whole) : null });
      else if (known.drop === null && drop !== null) known.drop = () => drop(quote.whole);
    }
  }
  return [...out.values()];
}
