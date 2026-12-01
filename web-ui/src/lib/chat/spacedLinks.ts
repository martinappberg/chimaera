import type { MarkedExtension, Tokens } from "marked";
import { parseFileRef } from "../shared/fileRef";

/**
 * A chat link or embed whose file path has unencoded spaces:
 * `[summary](notes/Gayoso 2026 — model.md)`, `![plot](figs/run 2.png)`.
 *
 * CommonMark takes spaces in a destination only inside `<…>`, so marked
 * leaves the whole thing as literal text, and agents write chat replies
 * this way all the time. This reads one only where marked's own link rule
 * does not match, and only when the destination is plainly a file: one
 * line, a space in it, no segment that starts or ends with one, a file
 * extension on its last segment, not a web host (`www.`, `name.com/`),
 * and a path by the rule the chat's path links use (`parseFileRef`,
 * delimited: no scheme, no command line, no `*` or tab). Anything else
 * stays as marked reads it. The label is bounded like marked's (a bracket
 * nested at most twice, code spans closed, one line, no `<`), which also
 * keeps the work per `[` constant: each candidate reads its label once. A
 * line suffix (`a b.md:12`) is kept, as for an unspaced path.
 *
 * The token is marked's own `link` / `image`, built the way marked builds
 * one for `[text](<path>)`: the renderer encodes the spaces, and the
 * sanitizer, path stamping and embeds see what an encoded link gives them.
 * Inline and one line long, so a streamed segment boundary (a blank line)
 * never cuts one, and a partial `[text](path wi` stays text until its `)`
 * arrives, as it would settled. Chat only: documents keep CommonMark's
 * rule.
 */

/** Longest destination looked at: the daemon's per-candidate ceiling. */
const DEST_MAX = 1024;
/** Longest label looked at. */
const LABEL_MAX = 1024;
/** Deepest bracket a label holds, its own included: marked's label grammar
 *  nests two more inside it. Deeper, marked reads no link there either;
 *  unbounded, each level would re-read the labels inside it (2^depth). */
const LABEL_DEPTH_MAX = 3;

/** End of the bracketed label opening at `open` (index of its `]`), or -1.
 *  One line; balanced brackets at most `LABEL_DEPTH_MAX` deep, backslash
 *  escapes and code spans inside (a code span binds tighter than a bracket,
 *  as in CommonMark). A `<` gives up: raw HTML or an autolink may run past
 *  the label, and marked then reads no link there. */
function labelEnd(src: string, open: number): number {
  let depth = 0;
  const limit = Math.min(src.length, open + LABEL_MAX);
  for (let i = open; i < limit; i++) {
    const c = src[i];
    if (c === "\\") i += 1;
    else if (c === "\n" || c === "<") return -1;
    else if (c === "`") {
      let run = 1;
      while (src[i + run] === "`") run += 1;
      // The closing run is one of exactly as many.
      let close = -1;
      for (let j = i + run; j < limit && src[j] !== "\n"; ) {
        if (src[j] !== "`") {
          j += 1;
          continue;
        }
        let k = j;
        while (src[k] === "`") k += 1;
        if (k - j === run) {
          close = k;
          break;
        }
        j = k;
      }
      // An unmatched run: marked's label grammar reads no link there.
      if (close < 0) return -1;
      i = close - 1;
    } else if (c === "[") {
      if (++depth > LABEL_DEPTH_MAX) return -1;
    } else if (c === "]" && --depth === 0) return i;
  }
  return -1;
}

/** End of the destination opening at `open` (index of its closing `)`), or
 *  -1. One line; parentheses inside pair (`plot (1).png`). */
function destEnd(src: string, open: number): number {
  let depth = 0;
  const limit = Math.min(src.length, open + DEST_MAX);
  for (let i = open; i < limit; i++) {
    const c = src[i];
    if (c === "\\") i += 1;
    else if (c === "\n") return -1;
    else if (c === "(") depth += 1;
    else if (c === ")" && --depth === 0) return i;
  }
  return -1;
}

/** A web host leading the target: `www.…`, or a first segment like
 *  `example.com`. Marked's GFM autolink reads the first kind as a URL. */
const WEB_HOST = /^(?:www\.|[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*\.(?:com|org|net|edu|gov|io|dev|ai|co|app|info|me|uk|de|fr|jp|cn|ch|eu|us|ca|au|nl|se|no|ly|gl|so)(?:\/|$))/iu;
/** A file extension on the last segment: letter-led; a one-letter one only
 *  where real files carry it (`.c`, `.h`, `.R`), so `Python 3.x` is prose. */
const FILE_EXT = /\.(?:[\p{L}][\p{L}\p{N}_]{1,15}|[chrmsfd])$/iu;
/** A line suffix after the name (`:12`, `:12:3`, `:12-20`), as
 *  `parseFileRef` reads one. */
const LINE_SUFFIX = /:\d{1,7}(?::\d{1,7})?(?:-\d{1,7})?$/;

/** Whether `href` (escapes removed, a space in it) is plainly a file path
 *  and not prose or a web address that happens to sit in brackets. */
function plainFile(href: string): boolean {
  const path = href.replace(/[#?].*$/s, "");
  if (WEB_HOST.test(path)) return false;
  const segments = path.split("/");
  if (segments.some((seg) => seg !== seg.trim())) return false;
  if (!FILE_EXT.test(segments[segments.length - 1].replace(LINE_SUFFIX, ""))) return false;
  return parseFileRef(href, { delimited: true }) !== null;
}

/** The lexer's own inline link rule (marked keeps the tokenizer off its
 *  public type). Where it matches, marked decides, link or not. */
function markedLinkRule(lexer: unknown): RegExp | null {
  const rule = (lexer as { tokenizer?: { rules?: { inline?: { link?: unknown } } } }).tokenizer?.rules?.inline?.link;
  return rule instanceof RegExp ? rule : null;
}

/** marked's backslash-escape rule for a destination and a label's brackets. */
const ESCAPED = /\\([!"#$%&'()*+,\-./:;<=>?@[\\\]^_`{|}~])/g;
const ESCAPED_BRACKET = /\\([[\]])/g;

export const markdownSpacedLinks: MarkedExtension = {
  extensions: [
    {
      name: "spacedLink",
      level: "inline",
      start(src: string) {
        const open = src.indexOf("[");
        if (open < 0) return undefined;
        return open > 0 && src[open - 1] === "!" ? open - 1 : open;
      },
      tokenizer(src: string) {
        const image = src[0] === "!";
        const open = image ? 1 : 0;
        if (src[open] !== "[") return undefined;
        const close = labelEnd(src, open);
        if (close < 0 || src[close + 1] !== "(") return undefined;
        const end = destEnd(src, close + 1);
        if (end < 0) return undefined;
        const written = src.slice(close + 2, end).trim();
        // No space: marked reads it already. `<…>`: marked's own form.
        if (!/[ \t]/.test(written) || written.startsWith("<")) return undefined;
        // A destination marked's rule reads (`a.md (title)`, `a.md 'it\'s'`)
        // is marked's, whatever it then makes of it.
        const rule = markedLinkRule(this.lexer);
        if (rule === null || rule.test(src)) return undefined;
        const href = written.replace(ESCAPED, "$1");
        if (!plainFile(href)) return undefined;

        const raw = src.slice(0, end + 1);
        const text = src.slice(open + 1, close).replace(ESCAPED_BRACKET, "$1");
        // As marked's outputLink: the label is read as in a link, and a
        // link inside one keeps the outer from being a link.
        const state = this.lexer.state;
        const inLink = state.inLink;
        const emitted = state.linkEmitted;
        state.inLink = true;
        state.linkEmitted = false;
        const tokens = this.lexer.inlineTokens(text);
        const nested = state.linkEmitted;
        state.linkEmitted = emitted;
        state.inLink = inLink;
        if (image) {
          return { type: "image", raw, href, title: null, text, tokens } satisfies Tokens.Image;
        }
        if (nested) return undefined;
        state.linkEmitted = true;
        return { type: "link", raw, href, title: null, text, tokens } satisfies Tokens.Link;
      },
    },
  ],
};
