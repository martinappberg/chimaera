/**
 * How large a deck's slides are drawn in a reply, by how many stand
 * together. Slides in paragraphs of nothing else that follow one another
 * are one **run** (`Markdown.svelte` marks such a paragraph and lets its
 * tiles flow with its neighbours'), and a run is sized as a whole:
 *
 * - one slide alone is presented as a picture is: as wide as an image embed
 *   may be (`lone`);
 * - two share the row, half each (`pair`);
 * - three or more are the strip of thirds, wrapping (`strip`).
 *
 * While a reply streams, the last run can still grow: the next line may be
 * another slide. A run that could grow is `held` at the strip's size, the
 * smallest, and takes its own size once, when what follows shows it has
 * ended. So a box never shrinks, and a lone slide or a pair changes size
 * exactly once, at the moment the text after it begins: nothing that had
 * been read moves.
 *
 * "Shows it has ended" has to be something the next characters cannot take
 * back, and markdown is not like that: the last block being written is
 * re-read whole with every chunk, and a line break and a list marker after
 * a slide turn its paragraph back into a row of slides, as a table's second
 * line does, and a caption with a bracket in it reads as text until it
 * closes. So only two things end a run: a block that has closed (the
 * renderer never touches it again), and a last block that cannot become a
 * slide whatever is appended (`describeBlock`). Everything else is unsure,
 * and an unsure block holds the run before it.
 *
 * A held run of one or two has its box reserved but unseen for a moment
 * (`HELD_REVEAL_MS`): what follows nearly always arrives within it, and the
 * slide then appears at its own size instead of being seen small first.
 * Only when the reply stalls is a held slide shown small and seen to grow.
 *
 * Pure: `Markdown.svelte` reads the DOM into `BlockView`s and sets the
 * classes.
 */

/** `held`: the strip's size for now; slides whose run may still grow, so
 *  their own size is not known yet. */
export type SlideSize = "lone" | "pair" | "strip" | "held";

/** How long a held slide's box stays unseen before it is shown small. */
export const HELD_REVEAL_MS = 500;

/** A tile narrower than this previews larger on a rest: the chat's hover
 *  preview draws a slide about 366 px wide, which shows more than a strip's
 *  tile and no more than a pair's or a lone slide's. */
export const SLIDE_HOVER_BELOW_PX = 260;

/** One block of a reply's flow, as the sizing reads it. */
export interface FlowBlock {
  /** Slides in the block when it is, or may yet be, a paragraph of nothing
   *  but slides; 0 for any other block. */
  slides: number;
  /** With slides: the block is the one still being written, so whether it
   *  is a row of slides is not settled (text may follow a slide on its
   *  line; a marker under it may split off and leave it a row). */
  unsure?: boolean;
  /** Without slides: its text so far is only the opening of an image, so it
   *  may yet become a slide. */
  pending?: boolean;
}

/**
 * The size of each block that holds slides (null for a block that holds
 * none). `open`: the reply is still being written, so a run that reaches
 * the end, or the block being written, is not over.
 */
export function slideSizes(blocks: readonly FlowBlock[], open: boolean): (SlideSize | null)[] {
  const out: (SlideSize | null)[] = blocks.map(() => null);
  let i = 0;
  while (i < blocks.length) {
    if (blocks[i].slides <= 0) {
      i += 1;
      continue;
    }
    let j = i;
    let n = 0;
    let sure = 0;
    let unsure = false;
    while (j < blocks.length && blocks[j].slides > 0) {
      n += blocks[j].slides;
      if (open && blocks[j].unsure === true) unsure = true;
      else sure += blocks[j].slides;
      j += 1;
    }
    // Still growing: it holds the block being written, or nothing follows
    // it but images being written.
    const growing = open && (unsure || blocks.slice(j).every((b) => b.slides <= 0 && b.pending === true));
    // A strip is a strip whatever joins it, but only the slides that are
    // certain count toward one: the block being written may yet turn out
    // not to be a row, and the slides before it would then be fewer.
    const size: SlideSize = growing ? (sure >= 3 ? "strip" : "held") : n >= 3 ? "strip" : n === 2 ? "pair" : "lone";
    for (let k = i; k < j; k++) out[k] = size;
    i = j;
  }
  return out;
}

// --- reading one block ------------------------------------------------------------------

/** A block's direct content, in order, as far as the sizing cares
 *  (`other`: another picture, a link, a chip). */
export type InlineView = { kind: "slide" } | { kind: "break" } | { kind: "text"; text: string } | { kind: "other" };

export interface BlockView {
  /** The sanitizer marked it a paragraph of nothing but slides. */
  row: boolean;
  nodes: readonly InlineView[];
}

/** Longest text looked at to tell whether an image is being written. */
const OPENING_MAX = 2048;

/**
 * Whether `text` (trimmed) is the start of an image that more characters
 * could still complete: `!`, `![cap`, `![a [b] c`, `![cap](deck(1).pp`,
 * `![cap](<my deck.pptx`, `![cap](my deck.pp`, `![cap](deck.pptx "ti`,
 * `![cap][re`. One pass, counting brackets; text that has already closed as
 * something else is not.
 */
export function mayBeImageOpening(text: string): boolean {
  if (text.length === 0 || text.length > OPENING_MAX || text[0] !== "!") return false;
  if (text.length === 1) return true;
  if (text[1] !== "[") return false;
  // The caption: to the bracket that closes the first one.
  let i = 2;
  let depth = 1;
  for (; i < text.length && depth > 0; i++) {
    const c = text[i];
    if (c === "\\") i += 1;
    else if (c === "[") depth += 1;
    else if (c === "]") depth -= 1;
  }
  if (depth > 0) return true;
  if (i >= text.length) return true;
  if (text[i] === "[") return !text.slice(i + 1).includes("]");
  if (text[i] !== "(") return false;
  i += 1;
  // The destination: `<…>`, or a run whose parentheses pair. The chat
  // also reads a path with spaces (`spacedLinks.ts`), so a space only ends
  // it where a title follows; a line break always does.
  if (text[i] === "<") {
    const close = text.indexOf(">", i);
    if (close < 0) return !text.slice(i).includes("\n");
    i = close + 1;
  } else {
    let open = 0;
    let spaced = false;
    for (; i < text.length; i++) {
      const c = text[i];
      const afterSpace = text[i - 1] === " " || text[i - 1] === "\t";
      if (c === "\\") i += 1;
      else if (c === "\n") break;
      else if ((c === '"' || c === "'") && afterSpace) break; // a title (`my file's.png` is a name)
      else if (c === "(") open += 1;
      else if (c === ")") {
        if (open === 0) return false; // closed: it would be an image, not text
        open -= 1;
      } else if (c === " " || c === "\t") spaced = true;
    }
    if (i >= text.length) return true;
    // A path with spaces never crosses a line.
    if (spaced && text[i] === "\n") return false;
  }
  // After the destination: nothing yet, or a title being written.
  const rest = text.slice(i).trimStart();
  if (rest === "") return true;
  const quote = rest[0];
  if (quote !== '"' && quote !== "'" && quote !== "(") return false;
  const end = rest.indexOf(quote === "(" ? ")" : quote, 1);
  if (end < 0 || end === rest.length - 1) return true;
  // A `'` can sit inside a name the chat reads with spaces
  // (`my deck 'final'.pptx`, spacedLinks.ts): more of it may follow.
  return quote === "'" && !/[)\n]/.test(rest.slice(end + 1));
}

/** Text on a line of its own that may yet turn out to be the start of
 *  another block rather than part of the paragraph above it: a list
 *  marker, a heading's or a quote's, a fence, a rule, a table's row. */
function mayStartBlock(text: string): boolean {
  const t = text.trim();
  if (t === "") return true;
  if (t.length > 256) return false;
  return /^(?:[-*+>#=_~`:\s]{1,24}|\d{1,9}[.)]?)$/.test(t) || t.includes("|");
}

/**
 * One block as the sizing reads it. `writing`: it is the block still being
 * written (the last of a streaming reply's open tail), so what it is may
 * change with the next characters:
 *
 * - a row of slides there is unsure (words may follow the last slide on
 *   its line);
 * - a block of nothing but slides that is not a row is unsure too: slides,
 *   then a line that may split off as a list, a table or a fence, and a
 *   heading made of a slide by a `-` under it;
 * - a block whose text is only the opening of an image is pending;
 * - anything else cannot become a slide, and ends the run before it.
 */
export function describeBlock(v: BlockView, writing: boolean): FlowBlock {
  let slides = 0;
  for (const n of v.nodes) if (n.kind === "slide") slides += 1;
  if (v.row) return slides > 0 ? (writing ? { slides, unsure: true } : { slides }) : { slides: 0 };
  if (!writing) return { slides: 0 };
  if (v.nodes.some((n) => n.kind === "other")) return { slides: 0 };
  if (slides === 0) {
    const text = v.nodes.map((n) => (n.kind === "text" ? n.text : n.kind === "break" ? "\n" : "")).join("");
    return { slides: 0, pending: mayBeImageOpening(text.trim()) };
  }
  // Slides, then perhaps text: only on a line of its own, and only text
  // that may still become a block of its own.
  let after = "";
  let broke = false;
  let seen = 0;
  for (const n of v.nodes) {
    if (n.kind === "slide") {
      if (after.trim() !== "") return { slides: 0 };
      seen += 1;
      broke = false;
    } else if (n.kind === "break") {
      if (seen === slides) broke = true;
    } else if (n.kind === "text") {
      if (n.text.trim() === "") continue;
      // Words on a slide's own line, or before the last slide, make it a sentence.
      if (seen < slides || !broke) return { slides: 0 };
      after += n.text;
    }
  }
  return mayStartBlock(after) ? { slides, unsure: true } : { slides: 0 };
}
