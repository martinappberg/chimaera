/**
 * Short forms for uploaded files in the chat composer.
 *
 * A desktop drop lands in the session's landing pad and types its mention
 * where the user is writing — `@/Users/…/.chimaera/uploads/s-1a2b3c4d/plot.png`,
 * a hundred machine-made characters in front of the sentence. The composer
 * shows the file's name in its place (`@plot.png`), right where the
 * reference sits, and puts the whole mention back whenever text leaves the
 * composer (a send, a copy, the saved draft). The agent therefore receives
 * exactly the text a drop always typed; typed and picked `@` mentions are
 * never touched.
 *
 * A short form is one unit, like a chip: the caret never rests inside it
 * (`snapRange`), a deletion that reaches into it takes all of it, and text
 * typed against its end is kept apart from it (`settleEdit`). It is
 * recognized by its text (`tokenSpans`), so undo, redo and paste bring one
 * back whole. `tokens` maps each short form to the whole mention it stands
 * for, and only grows while a composer lives — an undo can restore a short
 * form that was deleted, and it must still expand.
 */

import { extractFileRefs, quotedMentionBody, straightenQuotedMentions } from "../shared/fileRef";
import { agentMention } from "../shared/reference";
import { regexEscape } from "./composer";
import { uploadName } from "./paths";
import { OPEN_TAG_MARK, QUOTE_TAG_MARK, replyTagKind } from "./replyTags";

/** Whether `text` can hold a short form at all: every one starts with `@`
 *  or a reply tag's mark (`replyTags.ts`). */
export function mayHoldTokens(text: string): boolean {
  return text.includes("@") || text.includes(OPEN_TAG_MARK) || text.includes(QUOTE_TAG_MARK);
}

/** Short form → the whole mention it stands for. */
export type UploadTokens = Map<string, string>;

export interface TokenSpan {
  start: number;
  end: number;
  token: string;
}

/** A short form, unless a name continues it before the next whitespace —
 *  a letter, a digit, `_`, or the `@` / `/` that start or extend a path
 *  (`@plot.png.bak` and `@plot.png/x` are other files, not `@plot.png` +
 *  text). Whatever precedes it is fine: the send separates it
 *  (`expandUploadMentions`). */
function tokenRe(tokens: Iterable<string>): RegExp {
  const alternatives = [...tokens]
    .sort((a, b) => b.length - a.length)
    .map(regexEscape)
    .join("|");
  return new RegExp(`(?:${alternatives})(?=[^\\s\\p{L}\\p{N}_@/]*(?:\\s|$))`, "gu");
}

/** Each map's compiled pattern. A map only ever gains short forms, so its
 *  size says whether the pattern is current. (`matchAll` copies the
 *  pattern, so the shared `g` state is never touched.) */
const compiled = new WeakMap<UploadTokens, { size: number; re: RegExp }>();

/** The last few scans, newest first. One keystroke asks about the same two
 *  texts (the draft before and after it) six to eight times — the field's
 *  edit shaping, the pills, the saved draft, the `@` completion — so the
 *  draft is scanned about once per keystroke. A map only gains short forms,
 *  so its size says whether a scan is current. */
const recent: { text: string; tokens: UploadTokens; size: number; spans: readonly TokenSpan[] }[] = [];
const RECENT_MAX = 4;

/** Every short form in `text`, in order. Shared between callers: never
 *  mutate the answer. */
export function tokenSpans(text: string, tokens: UploadTokens): readonly TokenSpan[] {
  if (tokens.size === 0 || !mayHoldTokens(text)) return [];
  const known = recent.findIndex((r) => r.tokens === tokens && r.size === tokens.size && r.text === text);
  if (known >= 0) {
    const [entry] = recent.splice(known, 1);
    recent.unshift(entry);
    return entry.spans;
  }
  const spans = Object.freeze(scanSpans(text, tokens));
  recent.unshift({ text, tokens, size: tokens.size, spans });
  if (recent.length > RECENT_MAX) recent.length = RECENT_MAX;
  return spans;
}

/** `tokenSpans` for a one-off map (a single short form checked once): left
 *  out of the cache, where it could only push the draft's own scans out. */
export function tokenSpansOnce(text: string, tokens: UploadTokens): readonly TokenSpan[] {
  if (tokens.size === 0 || !mayHoldTokens(text)) return [];
  return scanSpans(text, tokens);
}

function scanSpans(text: string, tokens: UploadTokens): TokenSpan[] {
  let hit = compiled.get(tokens);
  if (hit === undefined || hit.size !== tokens.size) {
    hit = { size: tokens.size, re: tokenRe(tokens.keys()) };
    compiled.set(tokens, hit);
  }
  return [...text.matchAll(hit.re)]
    // A reply tag is a sentence, not a name: one ends at whitespace or the
    // end, so a mark glued on ("?!") is the user's edit, not trimmed off.
    .filter((m) => replyTagKind(m[0]) === null || !/\S/.test(text.charAt(m.index + m[0].length)))
    .map((m) => ({
      start: m.index,
      end: m.index + m[0].length,
      token: m[0],
    }));
}

/**
 * Show each mention of a landing-pad file in `text` by its name, recording
 * what the name stands for in `tokens`. A mention with a suffix (`:12`,
 * `#L3`) stays whole — the short form must say exactly what the long one
 * did — and so does one whose short form would be ambiguous: already
 * standing for another file, or already written in `context` (the draft it
 * joins) or elsewhere in `text`, where it means something else.
 */
export function collapseUploadMentions(text: string, tokens: UploadTokens, context = ""): string {
  let out = "";
  let last = 0;
  for (const found of extractFileRefs(text)) {
    const span = text.slice(found.start, found.end);
    const name = uploadName(found.ref.path);
    if (!span.startsWith("@") || name === null) continue;
    if (!(quotedMentionBody(span) ?? span).endsWith(`/${name}`)) continue;
    const short = agentMention(name);
    const known = tokens.get(short);
    if (known !== undefined ? known !== span : tokenRe([short]).test(`${context}\n${text}`)) continue;
    tokens.set(short, span);
    out += text.slice(last, found.start) + short;
    last = found.end;
  }
  return out + text.slice(last);
}

/**
 * The text with every short form put back to its whole mention — what the
 * agent, the clipboard and the saved draft get. Claude reads a mention only
 * after whitespace, so one written against the text before it gets a space
 * there; after it only punctuation can follow (`tokenSpans`), which claude
 * trims off the mention.
 *
 * A reply tag (`replyTags.ts`) is a block, not a word: its whole text goes
 * on lines of its own, so the words before it end their line and the words
 * after it start the next one (the spaces between dropped). `keepTags`: the
 * saved draft's form, every tag left as the short form the user sees (its
 * pair is saved beside it, `drafts.ts`).
 *
 * Every text leaving the composer passes here, so this is also where a
 * quoted mention macOS smart quotes curled gets claude's straight quotes
 * back (`straightenQuotedMentions`). A short form needs no such help (a
 * substitution inside one is undone as it happens, `settleEdit`); a whole
 * `@"…"` mention in the draft — a local drop's real path, a typed or
 * pasted one — is plain text the user may edit, so it is fixed here, once.
 */
export function expandUploadMentions(text: string, tokens: UploadTokens, keepTags = false): string {
  let out = "";
  let last = 0;
  /** A tag's whole text was just written and nothing since: what follows
   *  starts a line of its own. */
  let afterTag = false;
  // A tag's whole text ends its block with a blank line before what follows:
  // a Markdown blockquote takes a following line into the quote (lazy
  // continuation), so the words must never sit right under it.
  const emit = (between: string) => {
    if (!afterTag) {
      out += between;
      return;
    }
    const rest = between.replace(/^[ \t]+/, "");
    if (rest === "") return;
    out += rest.startsWith("\n\n") ? rest : rest.startsWith("\n") ? `\n${rest}` : `\n\n${rest}`;
    afterTag = false;
  };
  for (const span of tokenSpans(text, tokens)) {
    const tag = replyTagKind(span.token) !== null;
    if (tag && keepTags) continue;
    emit(text.slice(last, span.start));
    const whole = tokens.get(span.token) ?? span.token;
    if (tag) {
      if (afterTag) out += "\n\n";
      else if (out.length > 0 && !out.endsWith("\n")) out = `${out.replace(/[ \t]+$/, "")}\n`;
      out += whole;
      afterTag = true;
    } else {
      if (afterTag) {
        out += "\n\n";
        afterTag = false;
      }
      if (out.length > 0 && !/\s$/.test(out)) out += " ";
      out += whole;
    }
    last = span.end;
  }
  emit(text.slice(last));
  return straightenQuotedMentions(out);
}

/**
 * Where a caret or selection may sit: a caret inside a short form moves to
 * its nearer edge (the end on a tie) — inside a reply tag, always to its
 * end, since what is typed next answers it; a selection grows to take every
 * short form it touches whole.
 */
export function snapRange(spans: readonly TokenSpan[], start: number, end: number): [number, number] {
  let a = start;
  let b = end;
  for (const span of spans) {
    if (a === b) {
      if (span.start < a && a < span.end) {
        const edge =
          replyTagKind(span.token) !== null || a - span.start >= span.end - a ? span.end : span.start;
        return [edge, edge];
      }
      continue;
    }
    if (span.start < a && a < span.end) a = span.start;
    if (span.start < b && b < span.end) b = span.end;
  }
  return [a, b];
}

/**
 * Where typing at a collapsed caret really goes when the caret is inside a
 * reply tag or right at its first character: after the tag (past the space
 * that follows it), so words never stick to a tag's front. `space`: the
 * typed text needs a space before it there. Null when the caret is
 * anywhere else. Decided at the keystroke itself, so it holds however fast
 * the caret got there (the snap that follows a caret move is async).
 */
export function tagTypingTarget(
  text: string,
  caret: number,
  tokens: UploadTokens,
): { at: number; space: boolean } | null {
  const tag = tokenSpans(text, tokens).find(
    (s) => replyTagKind(s.token) !== null && s.start <= caret && caret < s.end,
  );
  if (tag === undefined) return null;
  if (text[tag.end] === " ") return { at: tag.end + 1, space: false };
  return { at: tag.end, space: true };
}

/**
 * Whether replacing `text[from, to)` with `insert` leaves every short form
 * outside that stretch reading as one — the check the field makes before an
 * edit happens (typing against one's end, deleting the space that keeps it
 * apart from the next word), so it can shape the edit instead of fixing it.
 */
export function keepsTokens(text: string, from: number, to: number, insert: string, tokens: UploadTokens): boolean {
  const next = text.slice(0, from) + insert + text.slice(to);
  return lostTokens(tokenSpans(text, tokens), next, from, to, insert.length, tokens).length === 0;
}

/**
 * The short forms of `old` (spans in a text before an edit replaced its
 * `[from, to)` with `inserted` characters) that the edit left alone but that
 * no longer read as one in `text`, the text after it — at their positions
 * there.
 */
function lostTokens(
  old: readonly TokenSpan[],
  text: string,
  from: number,
  to: number,
  inserted: number,
  tokens: UploadTokens,
): TokenSpan[] {
  const kept = old.filter((s) => s.end <= from || s.start >= to);
  if (kept.length === 0) return [];
  const shift = inserted - (to - from);
  const now = new Set(tokenSpans(text, tokens).map((s) => `${s.start}:${s.token}`));
  return kept
    .map((s) => (s.start >= to ? { ...s, start: s.start + shift, end: s.end + shift } : s))
    .filter((s) => !now.has(`${s.start}:${s.token}`));
}

/**
 * Keep short forms whole across an edit the keyboard handling did not
 * shape (a word deletion, a drag, autocorrect, an IME commit): given the
 * text `before` and `after` an edit that left the caret at `caret`, answer
 * the text it should have become, or null when it is fine as it is. A short
 * form the edit cut into is removed whole (what it had left of it goes too);
 * one the edit glued text onto gets a space after it.
 *
 * One edit is not the user's at all: the system replacing text INSIDE a
 * short form (smart quotes, a spelling correction, a text replacement). The
 * caret never rests inside one and a selection takes it whole, so nobody
 * can replace a part of one by hand. Such an edit is undone (`restored`):
 * the short form goes back as it was, instead of being deleted with the
 * substituted character left behind in its place. `replacement`: the
 * browser said so itself (`insertReplacementText`), whatever shape the
 * change has; otherwise it is recognized by its shape, some of the short
 * form's own characters swapped for others.
 *
 * `selected`: the selection as it was before the edit, when the caller
 * knows it. A selection that was replaced is the change itself, so nothing
 * has to be guessed from the two texts: a short form it held whole was
 * replaced on purpose (never restored, even by text much like its own),
 * and what was typed over it is kept whole.
 */
export function settleEdit(
  before: string,
  after: string,
  caret: number,
  tokens: UploadTokens,
  replacement = false,
  selected: readonly [number, number] | null = null,
): { text: string; caret: number; restored?: true } | null {
  const old = tokenSpans(before, tokens);
  if (old.length === 0) return null;
  // The changed stretch: `before[from, oldEnd)` became `after[from, newEnd)`,
  // the unchanged tail not reaching back past the caret.
  let tail = 0;
  const tailMax = Math.min(after.length - caret, before.length, after.length);
  while (tail < tailMax && before[before.length - 1 - tail] === after[after.length - 1 - tail]) tail++;
  let from = 0;
  const headMax = Math.min(before.length - tail, after.length - tail);
  while (from < headMax && before[from] === after[from]) from++;
  let oldEnd = before.length - tail;
  let inserted = after.slice(from, after.length - tail);
  // A replaced selection says exactly what changed, where the texts alone
  // can be read two ways (`@` typed over a selected `@plot.png` leaves its
  // first character standing, which reads as a deletion that cut into it).
  const took = selected !== null && selected[0] < selected[1] ? selected : null;
  if (took !== null) {
    const kept = before.length - took[1];
    if (
      after.length >= took[0] + kept &&
      before.startsWith(after.slice(0, took[0])) &&
      before.endsWith(after.slice(after.length - kept))
    ) {
      from = took[0];
      oldEnd = took[1];
      inserted = after.slice(from, after.length - kept);
    }
  }

  // The system rewrote part of a short form: put it back. Read off the
  // smallest change, wherever the caret is: a substitution happens beside
  // what was typed, not at it, so the caret-bounded stretch above would
  // run from the rewritten character to the caret.
  let low = 0;
  const lowMax = Math.min(before.length, after.length);
  while (low < lowMax && before[low] === after[low]) low++;
  let end = 0;
  const endMax = lowMax - low;
  while (end < endMax && before[before.length - 1 - end] === after[after.length - 1 - end]) end++;
  const wasEnd = before.length - end;
  const nowEnd = after.length - end;
  const inside = old.find((s) =>
    wasEnd > low
      ? s.start <= low && wasEnd <= s.end && wasEnd - low < s.end - s.start
      : replacement && s.start < low && low < s.end,
  );
  // Not one the user had selected whole: that replacement was theirs.
  const theirs = inside !== undefined && took !== null && took[0] <= inside.start && inside.end <= took[1];
  if (inside !== undefined && !theirs && nowEnd > low) {
    // The caret keeps its place in the text; one the rewrite left inside
    // the short form goes to its end.
    const at = caret >= nowEnd ? caret - nowEnd + wasEnd : caret;
    return { text: before, caret: inside.start < at && at < inside.end ? inside.end : at, restored: true };
  }

  // A short form the change reached into without taking whole goes whole.
  let cutFrom = from;
  let cutTo = oldEnd;
  for (const span of old) {
    const touched =
      cutFrom === cutTo ? span.start < cutFrom && cutFrom < span.end : span.start < cutTo && span.end > cutFrom;
    if (!touched) continue;
    cutFrom = Math.min(cutFrom, span.start);
    cutTo = Math.max(cutTo, span.end);
  }
  let text = before.slice(0, cutFrom) + inserted + before.slice(cutTo);
  let at = cutFrom + inserted.length;
  let changed = cutFrom !== from || cutTo !== oldEnd;

  // A surviving short form that no longer reads as one had text glued to its
  // end: part them with a space (the caret stays after what was typed). Last
  // first, so each space leaves the earlier positions standing.
  for (const { end } of lostTokens(old, text, cutFrom, cutTo, inserted.length, tokens).reverse()) {
    text = `${text.slice(0, end)} ${text.slice(end)}`;
    // A caret right at the seam (a deleted space) stays where it was.
    if (at > end) at += 1;
    changed = true;
  }
  return changed ? { text, caret: at } : null;
}

/** The reply tags `text` holds, each with the whole text it stands for, in
 *  order and once each: what a saved draft keeps beside its short forms. */
export function draftTags(text: string, tokens: UploadTokens): { short: string; whole: string }[] {
  const out: { short: string; whole: string }[] = [];
  for (const span of tokenSpans(text, tokens)) {
    const whole = tokens.get(span.token);
    if (whole === undefined || replyTagKind(span.token) === null || out.some((t) => t.short === span.token)) continue;
    out.push({ short: span.token, whole });
  }
  return out;
}

/**
 * `text` with exactly the spans of `tags` short forms renamed to `finals`
 * (what a composer gave them, `replyTags.ts` `adoptTags`), each found by
 * its own token rule; the words around them are never touched.
 */
export function renameTags(text: string, tags: readonly { short: string; whole: string }[], finals: readonly string[]): string {
  const rename = new Map<string, string>();
  tags.forEach((tag, i) => {
    if (finals[i] !== undefined && finals[i] !== tag.short) rename.set(tag.short, finals[i]);
  });
  if (rename.size === 0) return text;
  const own: UploadTokens = new Map(tags.map((t) => [t.short, t.whole]));
  let out = "";
  let last = 0;
  for (const span of tokenSpans(text, own)) {
    const to = rename.get(span.token);
    if (to === undefined) continue;
    out += text.slice(last, span.start) + to;
    last = span.end;
  }
  return out + text.slice(last);
}

/**
 * `text` without the reply tag that stands for `whole`: each of its spans
 * goes with the space after it, and the line with it when nothing else was
 * on it. The words that answered it stay: letting a passage go takes the
 * quote back, not what the user wrote.
 */
export function withoutTag(text: string, tokens: UploadTokens, whole: string): string {
  const spans = tokenSpans(text, tokens).filter((s) => replyTagKind(s.token) !== null && tokens.get(s.token) === whole);
  let out = text;
  for (const span of [...spans].reverse()) {
    const end = out.charAt(span.end) === " " ? span.end + 1 : span.end;
    const lineStart = out.lastIndexOf("\n", span.start - 1) + 1;
    const nextBreak = out.indexOf("\n", end);
    const lineEnd = nextBreak === -1 ? out.length : nextBreak;
    if (out.slice(lineStart, span.start).trim() !== "" || out.slice(end, lineEnd).trim() !== "") {
      out = out.slice(0, span.start) + out.slice(end);
    } else if (nextBreak !== -1) {
      out = out.slice(0, lineStart) + out.slice(nextBreak + 1);
    } else {
      out = out.slice(0, Math.max(0, lineStart - 1));
    }
  }
  return out;
}
