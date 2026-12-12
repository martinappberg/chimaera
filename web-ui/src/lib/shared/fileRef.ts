/**
 * File references in agent and terminal text: the one parser behind every
 * surface that turns a mention into a link (chat prose, code spans, markdown
 * link targets, user messages, terminal output).
 *
 * It only proposes CANDIDATES. Whether one links is the daemon's call
 * (POST /fs/validate resolves it against the right directories and confirms
 * it exists), so these rules bound daemon traffic and decide what the
 * underline covers, never what is true. A candidate is always a clean path:
 * the daemon never sees a line suffix, an anchor, a wrapper or a scheme.
 *
 * The shapes agents are told to write, and the ones they write anyway:
 *   src/x.rs:12   src/x.rs:12:3   src/x.rs:12-20   src/x.ts(12,3)
 *   src/x.rs#L12  src/x.rs#L12-L20  src/x.rs#L12C3  file:///abs/x.rs
 *   C:/proj/x.rs:12  file:///C:/proj/x.rs (a Windows host's wire form: a
 *   single letter and `:/` at the start is a drive, not a line suffix)
 *   C:\proj\x.rs:12  src\x.rs (a native Windows path an agent wrote: read
 *   as its wire form, `nativeWindowsPath`)
 *   paper.pdf#page=3&xywh=72,90,200,120  data.csv#row=5-9  demo.mp4#t=12,20
 *   (a locator: `locator.ts` parses it into the spot the viewer reveals)
 *   @src/x.ts (a Claude mention)  @"raw data/qc report.tsv" (Claude's quoted
 *   mention, what its completion writes for a spaced path; also when smart
 *   quotes curled it: `quotedMentions`)  a/src/x.rs (a
 *   diff side: sent as written, the daemon strips the prefix when the path
 *   misses)  …/figs/plot.png (a TUI abbreviation: the tail is sent, the
 *   daemon suffix-matches it).
 *
 * Wrappers come off either side ((), [], {}, <>, quotes, backticks, bold
 * asterisks, full-width brackets and quotes), and trailing sentence
 * punctuation (ASCII and full-width) too. A closing bracket stays when it is
 * balanced inside the name, so `Screenshot (1).png` survives. Spaces belong
 * to a path only when the text is delimited: a whole link target, a whole
 * code span, or the quotes of a quoted mention.
 */

import { isLocatorKey, parseLocator } from "./locator";
import { isAbsolute } from "./paths";
import type { Locator, Reveal } from "./reveal";

/** A parsed reference. Lines and columns are 1-based. */
export interface FileRef {
  /** The path candidate as the daemon should see it. */
  path: string;
  line?: number;
  col?: number;
  /** Last line of a range (`:12-20`, `#L12-L20`); always greater than `line`. */
  endLine?: number;
  /** A non-line spot from a locator fragment (`#page=3`, `#xywh=…`,
   *  `#t=…`, `#row=…`, `#sheet=…&range=…`, `#cell=…`, `#slide=…`). */
  at?: Locator;
}

/** A reference found inside a longer string. */
export interface FoundRef {
  ref: FileRef;
  /** [start, end) of the text a link covers: the reference and its line
   *  suffix, without wrappers or trailing punctuation. */
  start: number;
  end: number;
}

export interface FileRefOptions {
  /** The whole text is one reference (a link target, a whole code span):
   *  spaces are part of the path and `?query` is dropped. */
  delimited?: boolean;
  /** Also admit a single-segment name with no extension (`crates`,
   *  `justfile`). The terminal's per-line hover path only: prose is never
   *  mass-validated on the daemon (it runs on shared login nodes). */
  bare?: boolean;
  /** Read a native Windows path (`C:\x.rs`, `src\x.rs`) as its wire form
   *  (`nativeWindowsPath`). On unless false: the terminal turns it off, as it
   *  knows its host and converts a Windows shell's text itself. */
  native?: boolean;
  /** Admit a UNC path in wire form (`//server/share/x.rs`). Off unless true:
   *  only a Windows host's terminal turns it on, where a shell prints
   *  `\\server\share\…`; elsewhere `//` opens a comment or a
   *  protocol-relative URL. The daemon still decides which servers it may
   *  touch (`chimaera_core::paths::may_touch`). */
  unc?: boolean;
}

/** The daemon's per-candidate ceiling, in UTF-8 bytes. */
export const FILE_REF_MAX_BYTES = 1024;

/** Stripped from the left of a reference. */
const OPENERS = new Set([..."\"'`*([{<“‘「『【〈《（［｛"]);
/** Stripped from the right (brackets only while unbalanced). */
const CLOSERS = new Set([..."\"'`*)]}>”’」』】〉》）］｝"]);
/** A closer's opener: a balanced pair inside the name is part of it. */
const PAIRS: Record<string, string> = {
  ")": "(",
  "]": "[",
  "}": "{",
  "）": "（",
  "］": "［",
  "｝": "｛",
};
/** Sentence punctuation that trails a mention and never ends a path. */
const TRAIL = new Set([...".,;:!?…。，、；：！？"]);

/** `name.ext`: a letter-led extension. Long ones are real (`.safetensors`). */
const NAME_EXT_RE = /^(.+)\.([\p{L}][\p{L}\p{N}_]{0,15})$/u;
/** Characters no path candidate carries: controls, globs, shell syntax,
 *  backslashes (a Windows host speaks `C:/…`: a native path an agent wrote
 *  is converted first, `nativeWindowsPath`; the terminal converts its own,
 *  `terminal/links.ts`). */
const FORBIDDEN_RE = /[\u0000-\u001f\u007f\\*?"<>|`{}$]/;
/** A drive-rooted path's prefix (`C:/`): its colon is not a line suffix. */
const DRIVE_PREFIX_RE = /^[A-Za-z]:\//;

/** `//server/share`: a UNC root in wire form. The server starts with a
 *  letter or digit, so a device namespace (`//./pipe`, `//?/C:`) never
 *  qualifies; a trailing `$` is part of a name (`//wsl$/…`, `//srv/C$`). */
const UNC_ROOT_RE = /^\/\/([\p{L}\p{N}][\p{L}\p{N}._-]*\$?)\/([^/]+?\$?)(?=\/|$)/u;

/** Where the colons that may carry a line suffix begin: past a drive. */
function colonFrom(path: string): number {
  return DRIVE_PREFIX_RE.test(path) ? 2 : 0;
}
/** `src\x.rs`: backslash-separated names, none empty (a doubled one is an
 *  escape or a UNC root) and no `/` among them. */
const NATIVE_RELATIVE_RE = /^[^\\/]+(?:\\[^\\/]+)+$/;

/**
 * A native Windows path in wire form, index for index: `C:\repo\x.rs:12`
 * → `C:/repo/x.rs:12`, `src\x.rs` → `src/x.rs`. Agents on a Windows host
 * write these in prose, but the daemon speaks `C:/…` (`shared/paths.ts`).
 * Only a drive-rooted path, or names whose last one has an extension, so
 * `\n`, `a\tb` and a regex stay as written (and fail `FORBIDDEN_RE`).
 */
function nativeWindowsPath(p: string): string {
  if (!p.includes("\\")) return p;
  if (/^[A-Za-z]:\\/.test(p)) return `${p[0].toUpperCase()}:${p.slice(2).replace(/\\/g, "/")}`;
  if (!NATIVE_RELATIVE_RE.test(p)) return p;
  // The last name, without a line suffix or an anchor, carries an extension.
  const last = p.slice(p.lastIndexOf("\\") + 1).replace(/[:#(].*$/s, "");
  return NAME_EXT_RE.test(last) ? p.replace(/\\/g, "/") : p;
}

/** `me@example.com`: an address, not `icon@2x.png`. */
const EMAIL_RE =
  /^[^@/\s]+@[^@/\s]+\.(?:com|org|net|edu|gov|io|dev|ai|co|uk|de|fr|jp|cn|ch|info|me|app)$/i;

/** Extensionless names worth a link anywhere (not only on an `ls` line). */
const KNOWN_BARE = new Set([
  "Makefile",
  "makefile",
  "GNUmakefile",
  "Dockerfile",
  "Containerfile",
  "Justfile",
  "justfile",
  "Gemfile",
  "Rakefile",
  "Procfile",
  "Vagrantfile",
  "Jenkinsfile",
  "Snakefile",
  "Pipfile",
  "Brewfile",
  "LICENSE",
  "COPYING",
  "README",
  "NOTICE",
  "CHANGELOG",
  "AUTHORS",
  "CODEOWNERS",
]);

/** A spaced code span that starts with one of these is a command, not a
 *  path; its path-like words are still offered one by one. */
const COMMANDS = new Set([
  "cat",
  "cd",
  "cp",
  "mv",
  "rm",
  "ls",
  "less",
  "head",
  "tail",
  "vim",
  "vi",
  "nvim",
  "nano",
  "code",
  "open",
  "python",
  "python3",
  "node",
  "bash",
  "sh",
  "zsh",
  "source",
  "git",
  "cargo",
  "npm",
  "npx",
  "just",
  "make",
  "touch",
  "mkdir",
  "chmod",
  "grep",
  "rg",
  "find",
  "sed",
  "awk",
  "diff",
  "sbatch",
  "srun",
  "Rscript",
  "uv",
  "pip",
]);

function utf8Bytes(s: string): number {
  // Every UTF-16 unit is at most 3 UTF-8 bytes; skip the encode when that
  // bound already fits.
  if (s.length * 3 <= FILE_REF_MAX_BYTES) return s.length;
  return new TextEncoder().encode(s).length;
}

function count(s: string, ch: string): number {
  let n = 0;
  for (const c of s) if (c === ch) n += 1;
  return n;
}

/** Whether a clean path is worth asking the daemon about. */
function qualifies(path: string, bare: boolean, unc = false): boolean {
  if (path.length === 0 || utf8Bytes(path) > FILE_REF_MAX_BYTES) return false;
  if (!/[\p{L}\p{N}]/u.test(path)) return false;
  if (path.startsWith("//")) {
    const root = unc ? UNC_ROOT_RE.exec(path) : null;
    if (root === null) return false;
    // The `$` closing a server or share name is part of it, not a shell
    // variable; the rest of the path obeys the usual rules.
    const rest = path.slice(root[0].length);
    const names = `${root[1].replace(/\$$/, "")}/${root[2].replace(/\$$/, "")}`;
    return !FORBIDDEN_RE.test(names + rest) && !(names + rest).includes(":");
  }
  if (FORBIDDEN_RE.test(path) || path.includes(":", colonFrom(path))) return false;
  if (path.startsWith("-")) return false;
  if (path.includes("/")) {
    // Dates and fractions (2024/01/02, 1/2) are not paths.
    return !path.split("/").every((seg) => seg === "" || /^\d+$/.test(seg));
  }
  if (/^\.[\p{L}_]/u.test(path)) return true; // .env, .claude, .github
  const m = NAME_EXT_RE.exec(path);
  if (m !== null) {
    // e.g, i.e, a.m: two single letters are an abbreviation.
    if (/^\p{L}$/u.test(m[1]) && m[2].length === 1) return false;
    return !EMAIL_RE.test(path);
  }
  if (KNOWN_BARE.has(path)) return true;
  return bare && /\p{L}/u.test(path);
}

/** `#L12`, `#L12-L20`, `#L12C3`, `#L12C3-L20C1`. */
const LINE_ANCHOR_RE = /^L(\d{1,7})(?:C(\d{1,7}))?(?:-L?(\d{1,7})(?:C\d{1,7})?)?$/;
/** `:12`, `:12:3`, `:12-20`, then grep's `:content` (kept out of the link). */
const LINE_SUFFIX_RE = /^:(\d{1,7})(?::(\d{1,7}))?(?:-(\d{1,7}))?(:.*)?$/s;
/** tsc / MSVC: `x.ts(12,3)`. */
const PAREN_SUFFIX_RE = /^(.*[^\s(])\((\d{1,7})(?:,(\d{1,7}))?\)$/s;
/** A tool-call wrapper: `Read(src/x.ts)`, `Update(…)`. */
const CALL_RE = /^([\p{L}\p{N}_.]+)\((.+)\)$/su;

type Lines = Pick<FileRef, "line" | "col" | "endLine">;

function linesOf(line?: string, col?: string, endLine?: string): Lines {
  const out: Lines = {};
  const l = line !== undefined ? Number.parseInt(line, 10) : 0;
  if (l >= 1) {
    out.line = l;
    const c = col !== undefined ? Number.parseInt(col, 10) : 0;
    if (c >= 1) out.col = c;
    const e = endLine !== undefined ? Number.parseInt(endLine, 10) : 0;
    if (e > l) out.endLine = e;
  }
  return out;
}

function withLines(path: string, line?: string, col?: string, endLine?: string): FileRef {
  return { path, ...linesOf(line, col, endLine) };
}

/** The lines a GitHub anchor names (`L12`, `L12-L20`, `L12C3-L20C1`, without
 *  the `#`), or null when `anchor` is not one. `L0` is one that names no
 *  line: `{}`, never a heading slug or a locator. Embed cards read line
 *  ranges through this too (`embed/fragment.ts`). */
export function lineAnchor(anchor: string): Lines | null {
  const m = LINE_ANCHOR_RE.exec(anchor);
  return m !== null ? linesOf(m[1], m[2], m[3]) : null;
}

/**
 * Find the reference in `text`, one token (or, `delimited`, one whole link
 * target / code span). Offsets are into `text`. Null when it is not a
 * plausible path.
 */
export function findFileRef(text: string, opts: FileRefOptions = {}): FoundRef | null {
  const delimited = opts.delimited === true;
  const bare = opts.bare === true;
  let s = 0;
  let e = text.length;
  if (delimited) {
    while (s < e && /\s/.test(text[s])) s += 1;
    while (e > s && /\s/.test(text[e - 1])) e -= 1;
  } else if (/\s/.test(text)) {
    return null;
  }

  // Peel wrappers and punctuation, then a tool-call wrapper, until stable.
  for (let round = 0; round < 4; round++) {
    for (let guard = 0; guard < 24 && s < e; guard++) {
      const first = text[s];
      const last = text[e - 1];
      if (OPENERS.has(first)) {
        s += 1;
        continue;
      }
      if (TRAIL.has(last)) {
        e -= 1;
        continue;
      }
      if (CLOSERS.has(last)) {
        const open = PAIRS[last];
        if (open !== undefined) {
          const body = text.slice(s, e);
          if (count(body, last) <= count(body, open)) break; // balanced: part of the name
        }
        e -= 1;
        continue;
      }
      break;
    }
    const call = CALL_RE.exec(text.slice(s, e));
    // `x.ts(12,3)` is a line suffix, not a call.
    if (call === null || /^\d+(?:,\d+)?$/.test(call[2])) break;
    s += call[1].length + 1;
    e -= 1;
  }
  if (s >= e) return null;

  let from = s; // where the path text starts in `text`
  let end = e; // where the link ends in `text`
  if (text[from] === "@" && text[from + 1] !== "@") from += 1;
  let p = opts.native === false ? text.slice(from, e) : nativeWindowsPath(text.slice(from, e));

  let url = false;
  if (/^file:/i.test(p)) {
    const m = /^file:(?:\/\/([^/]*))?(\/.*)?$/is.exec(p);
    if (m === null || m[2] === undefined) return null;
    const host = (m[1] ?? "").toLowerCase();
    if (host !== "" && host !== "localhost") return null;
    // `file:///C:/x`: the drive path is `C:/x`.
    const body = /^\/[A-Za-z]:\//.test(m[2]) ? m[2].slice(1) : m[2];
    from += p.length - body.length;
    p = body;
    url = true;
  } else if (/^[a-z][a-z0-9+.-]*:\/\//i.test(p)) {
    return null; // another scheme: a web link, never a path
  }

  let anchor: string | null = null;
  const hash = p.indexOf("#");
  if (hash >= 0) {
    anchor = p.slice(hash + 1);
    p = p.slice(0, hash);
  }
  if (delimited || url) {
    const q = p.indexOf("?");
    if (q >= 0) p = p.slice(0, q);
  }

  let ref: FileRef;
  const lines = anchor !== null ? lineAnchor(anchor) : null;
  const colon = p.indexOf(":", colonFrom(p));
  if (colon >= 0) {
    const m = LINE_SUFFIX_RE.exec(p.slice(colon));
    // A colon that is not a line suffix: a scheme, `std::fs`, `host:path`.
    if (m === null) return null;
    // grep's `path:12:content`: the link stops after the numbers. (Only
    // token text is still `text.slice(from, e)` here.)
    if (m[4] !== undefined && !delimited && !url && hash < 0) end = from + p.length - m[4].length;
    ref = withLines(p.slice(0, colon), m[1], m[2], m[3]);
  } else if (lines !== null) {
    ref = { path: p, ...lines };
  } else {
    const m = PAREN_SUFFIX_RE.exec(p);
    ref = m !== null ? withLines(m[1], m[2], m[3]) : { path: p };
  }

  let path = ref.path;
  if (/%[0-9A-Fa-f]{2}/.test(path)) {
    try {
      path = decodeURIComponent(path);
    } catch {
      // A malformed escape: keep the text as written.
    }
  }
  // A TUI abbreviation (`…/figs/plot.png`, `src/.../x.rs`): send the tail,
  // dropping a segment the ellipsis cut into.
  const ell = Math.max(path.lastIndexOf("…"), path.lastIndexOf("..."));
  if (ell >= 0) {
    let tail = path.slice(ell + (path[ell] === "…" ? 1 : 3));
    if (tail.startsWith("/")) {
      tail = tail.slice(1);
    } else {
      const slash = tail.indexOf("/");
      if (slash < 0) return null;
      tail = tail.slice(slash + 1);
    }
    path = tail;
  }
  if (/\s/.test(path)) {
    // Only a delimited candidate gets here. Flags and a leading command
    // word mark a command line; its words are offered separately. A lone
    // `-` is a separator in a name (`draft - final.docx`), not a flag.
    const words = path.split(/\s+/);
    if (words.some((w) => w.length > 1 && w.startsWith("-")) || COMMANDS.has(words[0])) return null;
  }
  if (!qualifies(path, bare, opts.unc === true)) return null;
  ref.path = path;
  if (anchor !== null && lines === null && ref.line === undefined) {
    const at = parseLocator(anchor, path);
    if (at !== null) ref.at = at;
  }
  return { ref, start: s, end };
}

/** Parse one reference (a token, or `delimited` a whole target). */
export function parseFileRef(text: string, opts: FileRefOptions = {}): FileRef | null {
  return findFileRef(text, opts)?.ref ?? null;
}

/** Token boundaries: whitespace, `--flag=value`, table pipes, and the
 *  full-width separators and corner quotes CJK prose uses without spaces
 *  (full-width parentheses stay: file names carry them, `資料（1）.pdf`). */
const TOKEN_RE = /[^\s=|、，；。：「」『』【】〈〉《》]+/gu;
/** A token that ends in `#page` (or another locator key) before an `=`
 *  carries a locator: the token runs on through its `=`, `&` and `,`. */
const LOCATOR_TAIL_RE = /#([A-Za-z]{1,8})$/;
const LOCATOR_REST_RE = /[^\s|、，；。「」『』【】〈〉《》]*/y;
/** Python tracebacks: `File "x.py", line 12` carries its line outside. */
const TRACEBACK_LINE_RE = /^["']?,\s*line\s+(\d{1,7})\b/;
/** What may stand before a quoted mention's `@`, as claude's
 *  prompt-attachment extractor requires (or the start of the text). */
const MENTION_LEAD_RE = /[\s。、？！]/u;

/** Claude's quoted mention, `@"raw data/qc report.tsv"`, found in `text`. */
export interface QuotedMention {
  /** [start, end) of the whole mention, `@` through its closing quote. */
  start: number;
  end: number;
  /** Between the quotes, verbatim. */
  body: string;
  /** Written in claude's exact form: straight quotes at both ends. */
  straight: boolean;
}

/** A quoted mention's body is a path, and no path is longer than the
 *  daemon's ceiling: a scan for the closing quote stops there, so a long
 *  line of unclosed `@“` costs one bounded scan each, never one to its end. */
const QUOTED_BODY_MAX = FILE_REF_MAX_BYTES;
/** A body that already reads as a whole path: `…/shot.png`, `…/dir/`. */
const WHOLE_PATH_RE = /(?:\/|\.[\p{L}][\p{L}\p{N}_]{0,15})$/u;
const SPACE_RE = /\s/;

/** Whether the `”` at `i` stands where smart quotes curl a closing quote:
 *  before whitespace or the end of the line, sentence punctuation and
 *  closing wrappers aside. One inside a name (`Offert ”Lund”.pdf`) is not. */
function endsMention(text: string, i: number): boolean {
  let j = i + 1;
  while (j < text.length && (TRAIL.has(text[j]) || CLOSERS.has(text[j]))) j++;
  return j >= text.length || SPACE_RE.test(text[j]);
}

/**
 * Every quoted mention in `text`, in order. Claude's grammar is
 * `@"…"`, straight quotes only; macOS smart-quote substitution (on in the
 * native app's web view, which checks the words around the caret as the
 * user types on past a mention) rewrites the closing `"` into `”` — and, if
 * its range reaches back, the opening one into `“` or `”`. So a mention
 * opened by any of them closes at the first `"`, or at the first `”` that
 * does not pair with a `“` inside the name (`@"my “best” plot.png"` stays
 * one path). `straightenQuotedMentions` puts claude's form back before the
 * text reaches the agent.
 *
 * A mention whose opening quote is still straight was written whole
 * (`@"path"`), so a `”` in it is the closing quote only where smart quotes
 * would have put one (`endsMention`); any other is part of the name, which
 * `"` then closes as written. A name may even hold such a `”` before a
 * space (`Offert ”Lund” final.pdf`): unless the text up to it already reads
 * as a whole path, a `"` that ends a word further on, before any other
 * mention, is the closing quote instead.
 *
 * Claude's extractor lets the quotes span lines; no path holds a line
 * break, so here they don't, and a stray `@"` never swallows the next line.
 */
export function quotedMentions(text: string): QuotedMention[] {
  const out: QuotedMention[] = [];
  // The line being scanned, and its last quote that could close a mention:
  // an opener past it has no closing quote and is not scanned at all.
  let lineEnd = -1;
  let lastCloser = -1;
  for (let at = text.indexOf("@"); at >= 0; at = text.indexOf("@", at + 1)) {
    const open = text[at + 1];
    if (open !== '"' && open !== "“" && open !== "”") continue;
    if (at > 0 && !MENTION_LEAD_RE.test(text[at - 1])) continue;
    if (at >= lineEnd) {
      const nl = text.indexOf("\n", at);
      const cr = text.indexOf("\r", at);
      lineEnd = Math.min(nl < 0 ? text.length : nl, cr < 0 ? text.length : cr);
      lastCloser = Math.max(text.lastIndexOf('"', lineEnd - 1), text.lastIndexOf("”", lineEnd - 1));
    }
    if (lastCloser < at + 3) continue;
    const straightOpen = open === '"';
    const stop = Math.min(lastCloser, at + 2 + QUOTED_BODY_MAX);
    let depth = 0;
    let close = -1;
    let curled = -1;
    for (let i = at + 2; i <= stop; i++) {
      const c = text[i];
      if (c === '"') {
        if (curled < 0) close = i;
        else if (text[i - 1] !== "@" && !SPACE_RE.test(text[i - 1])) close = i;
        break;
      }
      if (c === "“") depth += 1;
      else if (c === "”") {
        if (depth > 0) depth -= 1;
        else if (!straightOpen) {
          close = i;
          break;
        } else if (curled < 0 && endsMention(text, i)) {
          curled = i;
          if (WHOLE_PATH_RE.test(text.slice(at + 2, i))) break;
        }
      }
    }
    if (close < 0) close = curled;
    if (close <= at + 2) continue;
    out.push({
      start: at,
      end: close + 1,
      body: text.slice(at + 2, close),
      straight: straightOpen && text[close] === '"',
    });
    at = close;
  }
  return out;
}

/** The body of `mention` when the whole of it is one quoted mention
 *  (`@"a b.png"`, or one smart quotes rewrote), else null. */
export function quotedMentionBody(mention: string): string | null {
  const [q] = quotedMentions(mention);
  return q !== undefined && q.start === 0 && q.end === mention.length ? q.body : null;
}

/**
 * `text` with every quoted mention smart quotes rewrote put back in
 * claude's form, `@"…"` — the one normalization, applied to the text that
 * leaves the composer. One whose opening quote is still straight was
 * written as a mention (a drop, a pick, claude's completion) and is always
 * fixed; one opened by a typographic quote only when it names a path, so
 * curly-quoted prose after an `@` is never turned into a mention.
 */
export function straightenQuotedMentions(text: string): string {
  if (!text.includes("@")) return text;
  let out = "";
  let last = 0;
  for (const q of quotedMentions(text)) {
    if (q.straight) continue;
    if (text[q.start + 1] !== '"' && quotedRef(q.body, false) === null) continue;
    out += `${text.slice(last, q.start)}@"${q.body}"`;
    last = q.end;
  }
  return last === 0 ? text : out + text.slice(last);
}

/**
 * A quoted mention's body as the reference it names. Claude reads the body
 * verbatim up to its first `#` (dropping the anchor), so nothing is peeled,
 * decoded or suffix-parsed, and a leading word like `open` is a name, not a
 * command. Null when the body is not a plausible path, or names one of
 * claude's agents (`@"reviewer (agent)"`).
 */
function quotedRef(body: string, bare: boolean): FileRef | null {
  if (body.endsWith(" (agent)")) return null;
  const hash = body.indexOf("#");
  const path = hash >= 0 ? body.slice(0, hash) : body;
  if (!qualifies(path, bare)) return null;
  if (hash < 0) return { path };
  const anchor = body.slice(hash + 1);
  const lines = lineAnchor(anchor);
  if (lines !== null) return { path, ...lines };
  const at = parseLocator(anchor, path);
  return at !== null ? { path, at } : { path };
}

/**
 * Every reference in a run of prose or a terminal line, in order. A quoted
 * mention is one reference or none: its words are pieces of one path, never
 * candidates of their own.
 */
export function extractFileRefs(
  text: string,
  opts: Pick<FileRefOptions, "bare" | "native" | "unc"> = {},
): FoundRef[] {
  const out: FoundRef[] = [];
  const bare = opts.bare === true;
  let from = 0;
  for (const { start, end, body } of text.includes("@") ? quotedMentions(text) : []) {
    tokenRefs(text.slice(from, start), from, opts, out);
    const ref = quotedRef(body, bare);
    if (ref !== null) out.push({ ref, start, end });
    from = end;
  }
  tokenRefs(text.slice(from), from, opts, out);
  return out;
}

/** The whitespace-token pass over `text` (a stretch of a longer string that
 *  starts at `offset`), pushed onto `out` with offsets into that string. */
function tokenRefs(
  text: string,
  offset: number,
  opts: Pick<FileRefOptions, "bare" | "native" | "unc">,
  out: FoundRef[],
): void {
  const re = new RegExp(TOKEN_RE.source, TOKEN_RE.flags);
  for (let m = re.exec(text); m !== null; m = re.exec(text)) {
    let token = m[0];
    const key = LOCATOR_TAIL_RE.exec(token);
    if (key !== null && text[re.lastIndex] === "=" && isLocatorKey(key[1])) {
      LOCATOR_REST_RE.lastIndex = re.lastIndex;
      const rest = LOCATOR_REST_RE.exec(text)?.[0] ?? "";
      token += rest;
      re.lastIndex += rest.length;
    }
    const found = findFileRef(token, { bare: opts.bare, native: opts.native, unc: opts.unc });
    if (found === null) continue;
    const start = m.index + found.start;
    const end = m.index + found.end;
    if (found.ref.line === undefined) {
      const tb = TRACEBACK_LINE_RE.exec(text.slice(end, end + 40));
      if (tb !== null) Object.assign(found.ref, withLines(found.ref.path, tb[1]));
    }
    out.push({ ref: found.ref, start: offset + start, end: offset + end });
  }
}

/** The spot to reveal once the file opens, when the reference names one. */
export function revealOf(ref: FileRef | null | undefined): Reveal | undefined {
  // The non-text viewers ignore `line` (1) when they have their own anchor.
  if (ref?.line === undefined) return ref?.at !== undefined ? { line: 1, ...ref.at } : undefined;
  const r: Reveal = { line: ref.line };
  if (ref.endLine !== undefined) r.endLine = ref.endLine;
  if (ref.col !== undefined) r.col = ref.col;
  return r;
}

/** Where a session's relative references resolve (App's one answer, shared
 *  by the terminal link provider and chat). */
export interface LinkContext {
  /** The live working directory (cwd_current), else the spawn directory. */
  cwd: string | null;
  /** The directory the session started in, when it differs from `cwd`:
   *  scrollback and older messages were written from there. */
  spawnCwd?: string | null;
  /** The workspace root. */
  root: string | null;
  /** Enables the daemon's workspace-index fallbacks (unique basename,
   *  unique path suffix). Null degrades to base-only resolution. */
  workspaceId: string | null;
}

/**
 * The absolute directories to resolve `path` against, in order (the first
 * is the request's `base`, the rest its `bases`). An absolute or `~` path
 * needs none, but the API requires a base. `./` and `../` are relative to
 * where the session is, then where it started (an agent that moved into a
 * worktree still wrote earlier paths from there) — never the workspace
 * root. Empty when nothing is known.
 */
export function resolveBases(ctx: LinkContext, path: string): string[] {
  if (path.startsWith("//")) {
    // A UNC path: the daemon stats one only on a server these directories
    // stand on (or this machine), so the whole ladder rides along.
    const out: string[] = [];
    for (const b of [ctx.cwd, ctx.spawnCwd, ctx.root]) {
      if (b != null && isAbsolute(b) && !out.includes(b)) out.push(b);
    }
    return out.length > 0 ? out : ["/"];
  }
  if (isAbsolute(path) || path.startsWith("~")) {
    const any = ctx.cwd ?? ctx.spawnCwd ?? ctx.root ?? "/";
    return [any];
  }
  const dotted = path.startsWith("./") || path.startsWith("../");
  const out: string[] = [];
  for (const b of dotted ? [ctx.cwd, ctx.spawnCwd] : [ctx.cwd, ctx.spawnCwd, ctx.root]) {
    if (b != null && isAbsolute(b) && !out.includes(b)) out.push(b);
  }
  return out;
}
