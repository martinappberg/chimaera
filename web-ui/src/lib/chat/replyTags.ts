/**
 * Reply tags: what a reply answers, as one unit in the draft.
 *
 * Answering an open item or a passage of the transcript puts a TAG in the
 * composer: a short form the user reads (`◇ Which batch correction?`,
 * `“Batches 1 and 2 still separate by donor…`) that the send expands to the
 * lines the agent reads — the item as a quoted line naming what it went
 * with, or the passage as a Markdown blockquote — each on its own lines,
 * with the user's words after it on the next line.
 *
 * Tags ride the composer's one short-form machinery (`uploadTokens.ts`): a
 * short form maps to its whole text in the composer's `tokens`, is painted
 * as a pill (`ComposerMentions`), edits as one unit (`uploadChips.ts`), and
 * goes back to its whole text in every text that leaves the composer except
 * the saved draft, which keeps the short form beside its pair
 * (`drafts.ts`), so a reloaded draft reads exactly as it was left. A short
 * form the user typed by hand, or one whose pair was lost, is sent as the
 * text it shows.
 *
 * Pure except `insertReplyTags`, which hands tags to a composer through the
 * `composerBus.ts` leaf.
 */

import { composeChatQuote } from "../shared/reference";
import { insertIntoComposer } from "./composerBus";

/** The mark an open-item tag starts with (the Open card's diamond). */
export const OPEN_TAG_MARK = "◇";
/** The mark a quote tag starts with. */
export const QUOTE_TAG_MARK = "“";
/** Characters of the passage a quote tag shows before its ellipsis. */
const QUOTE_SHORT_MAX = 40;

export type ReplyTagKind = "open" | "quote";

/** One tag: what the draft shows and what the send puts in its place. */
export interface ReplyTag {
  short: string;
  whole: string;
  /** A quote tag's source: the session whose transcript the passage was
   *  selected in, when that is known. The passage is kept marked there
   *  while the tag is in a draft, whichever chat's draft it is
   *  (`replyMarks.ts`). Never sent. */
  from?: string;
}

/** Which kind of tag a short form is, by its mark; null for any other
 *  short form (an upload, a terminal, an agent). */
export function replyTagKind(short: string): ReplyTagKind | null {
  if (short.startsWith(`${OPEN_TAG_MARK} `)) return "open";
  if (short.startsWith(QUOTE_TAG_MARK)) return "quote";
  return null;
}

function oneLine(text: string): string {
  return text.replace(/\s+/g, " ").trim();
}

/** An open item's tag: its question, sent as a quoted line that says what
 *  the agent recommended — or, for an item it settled, what it went with,
 *  or that it closed it — so the reply cannot be read against the wrong
 *  item, and never claims an outcome nobody stated. */
export function openItemTag(item: { question: string; pick: string; settled?: "decided" | "dropped" }): ReplyTag {
  const question = oneLine(item.question);
  const pick = oneLine(item.pick);
  const said =
    pick === ""
      ? item.settled === "dropped"
        ? " (you closed it)"
        : ""
      : item.settled === "decided"
        ? ` (you went with: ${pick})`
        : item.settled === "dropped"
          ? ` (you closed it; you had recommended: ${pick})`
          : ` (you recommended: ${pick})`;
  return { short: `${OPEN_TAG_MARK} ${question}`, whole: `> ${question}${said}` };
}

/** A transcript passage's tag: its first words (a closing quote when it is
 *  all there), sent as the whole passage quoted (`composeChatQuote`). Null
 *  when nothing but whitespace was selected. */
export function quoteTag(text: string): ReplyTag | null {
  const whole = composeChatQuote(text).replace(/\s+$/, "");
  if (whole === "") return null;
  const flat = oneLine(text);
  if (flat.length <= QUOTE_SHORT_MAX) return { short: `${QUOTE_TAG_MARK}${flat}”`, whole };
  const cut = flat.slice(0, QUOTE_SHORT_MAX);
  const space = cut.lastIndexOf(" ");
  const words = (space > QUOTE_SHORT_MAX / 2 ? cut.slice(0, space) : cut).replace(/[\s,.;:!?—–-]+$/, "");
  return { short: `${QUOTE_TAG_MARK}${words}…`, whole };
}

/**
 * Take `tags` into a composer's `tokens` and answer each one's short form as
 * the composer knows it, in order. A short form already standing for other
 * words gets a number (`◇ Which batch correction? (2)`), so two tags that
 * read alike still send what each stands for. Text is never rewritten here:
 * callers build lines from the answer (`tagLines`), or rename exactly the
 * tag spans of a text they hold (`uploadTokens.ts` `renameTags`).
 */
export function adoptTags(tags: readonly ReplyTag[], tokens: Map<string, string>): string[] {
  return tags.map((tag) => {
    let short = tag.short;
    for (let n = 2; tokens.has(short) && tokens.get(short) !== tag.whole; n++) short = `${tag.short} (${n})`;
    tokens.set(short, tag.whole);
    return short;
  });
}

/** The draft text that holds the tags `shorts` one per line, each followed
 *  by a space for the words that answer it; `trailing` after the first. */
export function tagLines(shorts: readonly string[], trailing = ""): string {
  return shorts.map((short, i) => `${short} ${i === 0 ? trailing : ""}`).join("\n");
}

/**
 * Put `tags` on a new line of a chat's draft, one per line, and focus its
 * composer with the caret after the first (after `trailing`, the words that
 * answer it, when given). `view`: the mounted view whose composer takes it
 * (`composerBus.ts`).
 */
export function insertReplyTags(
  sessionId: string,
  tags: readonly ReplyTag[],
  opts: { trailing?: string; view?: object } = {},
): void {
  if (tags.length === 0) return;
  const trailing = opts.trailing ?? "";
  // The composer builds the lines from the short forms it gives the tags
  // (`build`), so a renamed one never touches the words.
  insertIntoComposer(sessionId, tagLines(tags.map((t) => t.short), trailing), "line", opts.view, undefined, {
    tags: tags.map((t) => (t.from !== undefined ? { short: t.short, whole: t.whole, from: t.from } : { short: t.short, whole: t.whole })),
    build: { trailing },
    caret: "firstLine",
  });
}

/** A whole line in exactly a form `openItemTag` writes (with a pick, or
 *  "you closed it"): never a blockquote the user wrote. */
const SENT_TAG = /^> (.+?) \((?:you recommended: .+|you went with: .+|you closed it(?:; you had recommended: .+)?)\)$/;

export type SentSegment =
  | { text: string }
  | { tag: string; line: string }
  | { quote: string; short: string; line: string };

/** A line of a quoted passage, as `composeChatQuote` writes them. */
const QUOTED = /^>(?: |$)/;

/**
 * A sent message cut at the lines its reply tags produced, so the bubble
 * can draw each as the pill the composer showed, with the user's words
 * after it on the same line: an open item's line (`tag`: the question), or
 * a quoted passage (`quote`: its words; `short`: the tag's short form).
 * `line` is what the agent got. A tag expands to its lines, a blank line
 * (so Markdown never reads the words as part of the quote), then the words;
 * that blank line, or the single break of a message sent before it existed,
 * is dropped. Everything else is text, as sent.
 *
 * `known`: the questions of the open items this chat has had. A line is an
 * open item's only when its question is one of them (without it, no chat to
 * ask, the shape alone decides); any other run of `>` lines is a quoted
 * passage, the user's own blockquote included: a sent message cannot tell
 * them apart, and both read as what they quote.
 */
export function sentTagSegments(text: string, known?: ReadonlySet<string>): SentSegment[] {
  const out: SentSegment[] = [];
  const lines = text.split("\n");
  const tagOf = (line: string | undefined): string | null => {
    if (line === undefined) return null;
    const m = SENT_TAG.exec(line);
    return m !== null && (known === undefined || known.has(m[1])) ? m[1] : null;
  };
  const quoted = (line: string | undefined): boolean => line !== undefined && QUOTED.test(line);
  let buf = "";
  const flush = () => {
    if (buf !== "") out.push({ text: buf });
    buf = "";
  };
  for (let i = 0; i < lines.length; i++) {
    const tag = tagOf(lines[i]);
    // Where the unit that starts at this line ends (exclusive).
    let end = i + 1;
    let unit: SentSegment | null = null;
    if (tag !== null) {
      unit = { tag, line: lines[i] };
    } else if (quoted(lines[i])) {
      while (quoted(lines[end]) && tagOf(lines[end]) === null) end++;
      const raw = lines.slice(i, end);
      const passage = raw.map((l) => l.replace(/^> ?/, "")).join("\n");
      const short = quoteTag(passage)?.short;
      if (short !== undefined) unit = { quote: passage, short, line: raw.join("\n") };
    }
    if (unit === null) {
      for (let k = i; k < end; k++) buf += lines[k] + (k === lines.length - 1 ? "" : "\n");
      i = end - 1;
      continue;
    }
    flush();
    out.push(unit);
    // What follows: the words (after the expansion's blank line, or right
    // under it in an older message) join the pill's line; a next tag, a
    // real paragraph break or the end keep a break.
    let j = end;
    if (lines[j] === "" && lines[j + 1] !== undefined && lines[j + 1] !== "") j += 1;
    if (j >= lines.length) {
      i = j - 1;
      continue;
    }
    if (tagOf(lines[j]) !== null || quoted(lines[j])) {
      buf = "\n";
      i = j - 1;
    } else if (lines[j] === "") {
      buf = "\n";
      i = j;
    } else {
      buf = " ";
      i = j - 1;
    }
  }
  flush();
  return out;
}

/** A sent message as the bubble shows it, for weighing its height: each
 *  quoted passage is one pill, whatever it quotes. */
export function sentShownText(text: string): string {
  if (!text.includes(">")) return text;
  return sentTagSegments(text)
    .map((s) => ("text" in s ? s.text : "tag" in s ? s.tag : s.short))
    .join("");
}
