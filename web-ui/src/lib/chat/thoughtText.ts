/**
 * The collapsed line of a reasoning row. Codex streams its reasoning as
 * titled sections (`**Checking the screen**`, a blank line, the body), and
 * both agents use inline markdown, so the preview reads the text as prose,
 * not source: no `**`, heading hashes or backticks.
 */

const MAX = 160;

/** A whole-line bold title — codex's reasoning-summary section header. */
const SECTION = /^\s*\*\*(.+?)\*\*\s*$/;
/** A markdown ATX heading line (`## Checking the parser`). */
const ATX_HEADING = /^\s*#{1,6}\s+(.+?)\s*#*\s*$/;
/** A still-streaming bold section header on its own line (`**Checking…`). */
const OPEN_SECTION = /^\s*\*\*([^\n*]{2,})$/;

/** One line of markdown as plain text. Code spans are set aside first, so
 *  `__init__.py` and `**kwargs` survive; a still-streaming title has no
 *  closing `**` yet, so a leading one goes on its own. */
function plain(line: string): string {
  const code: string[] = [];
  return line
    .replace(/`([^`]+)`/g, (_, span: string) => `\u0000${code.push(span) - 1}\u0000`)
    .replace(/^\s*#{1,6}\s+/, "")
    .replace(/\*\*(.+?)\*\*/g, "$1")
    .replace(/^\s*\*\*/, "")
    .replace(/\u0000(\d+)\u0000/g, (_, i: string) => code[Number(i)] ?? "")
    .trim();
}

/** The newest whole-line section title, scanning back from the end (the
 *  live row re-asks on every streamed chunk). */
function newestSection(text: string): string | undefined {
  let end = text.length;
  while (end > 0) {
    const start = text.lastIndexOf("\n", end - 1) + 1;
    const raw = text.slice(start, end);
    const title = SECTION.exec(raw);
    if (title) return title[1];
    end = start - 1;
  }
  return undefined;
}

/** Drop fenced code blocks (closed or still-open at tail) so `#` comments or
 *  raw code/JSON dumps inside fences never pass as headings or whispers. */
function stripCodeFences(text: string): string {
  return text.replace(/```[\s\S]*?(?:```|$)/g, "\n\n");
}

/** The thought's newest explicit section heading (Codex `**Section title**`
 *  or markdown `# Heading`), else `null`. Never falls back to raw reasoning
 *  prose — compact mode uses this so chain-of-thought paragraphs stay hidden
 *  until expanded. */
export function thoughtHeading(text: string, live = false): string | null {
  const prose = stripCodeFences(text);
  let end = prose.length;
  let isLastLine = true;
  while (end > 0) {
    const start = prose.lastIndexOf("\n", end - 1) + 1;
    const raw = prose.slice(start, end);
    const bold = SECTION.exec(raw);
    if (bold && !bold[1].includes("**")) {
      const out = plain(bold[1]);
      if (out !== "") return out.length > MAX ? `${out.slice(0, MAX)}…` : out;
    }
    const atx = ATX_HEADING.exec(raw);
    if (atx) {
      const out = plain(atx[1]);
      if (out !== "") return out.length > MAX ? `${out.slice(0, MAX)}…` : out;
    }
    if (live && isLastLine) {
      const open = OPEN_SECTION.exec(raw);
      if (open) {
        const out = plain(open[1]);
        if (out !== "") return out.length > MAX ? `${out.slice(0, MAX)}…` : out;
      }
    }
    if (raw.trim() !== "") isLastLine = false;
    end = start - 1;
  }
  return null;
}

const WHISPER_MAX = 64;

/** Leading filler words stripped from raw chain-of-thought so a live whisper
 *  starts on the substance ("Checking the scroll anchor…", not "Hmm, wait,"). */
const FILLER_LEAD = /^(?:(?:hmm+|uh+|well|okay|ok|alright|wait|actually|so|now|let's see|let me see)[,.:;—–\-\s]+)+/i;

function clipWords(text: string, max: number): string {
  if (text.length <= max) return text;
  const cut = text.slice(0, max - 1);
  const space = cut.lastIndexOf(" ");
  const out = space >= Math.floor(max * 0.55) ? cut.slice(0, space) : cut;
  return `${out.replace(/[,:;—–\-\s]+$/, "")}…`;
}

/** A single calm, readable whisper for an actively streaming thought:
 *  prefers an explicit section heading (`**Heading**` / `## Heading`), else
 *  the newest non-empty prose paragraph's first complete sentence (or clause
 *  once long enough to read cleanly), stripped of code blocks and filler.
 *  Returns `null` until there is something legible to show. Never used on
 *  settled rows — settled compact rows drop unstructured thought text completely. */
export function thoughtLiveWhisper(text: string): string | null {
  const heading = thoughtHeading(text, true);
  if (heading !== null) return clipWords(heading, WHISPER_MAX);

  const withoutCode = stripCodeFences(text);
  const paragraphs = withoutCode
    .split(/\n\s*\n/)
    .map((p) => p.trim())
    .filter((p) => p.length > 0);
  if (paragraphs.length === 0) return null;

  // Walk newest → oldest so a freshly started fragment waits for a legible
  // clause while the prior complete paragraph stays steady.
  for (let i = paragraphs.length - 1; i >= 0; i--) {
    const raw = paragraphs[i]
      .replace(/^\s*(?:[-*+•]|\d+[.)])\s+/, "")
      .replace(/\s*\n\s*/g, " ");
    if (/^[{[\]|<>]/.test(raw)) continue;
    const cleaned = plain(raw).replace(FILLER_LEAD, "").trim();
    const sentenceEnd = cleaned.search(/[.!?](?:\s|$)/);
    if (sentenceEnd < 12 && cleaned.length < 24) {
      if (i > 0) continue;
      return null;
    }
    const clause = sentenceEnd >= 12 ? cleaned.slice(0, sentenceEnd + 1) : cleaned;
    const out = clause.charAt(0).toUpperCase() + clause.slice(1);
    return clipWords(out, WHISPER_MAX);
  }
  return null;
}

/** Calm approximate token progress from live streamed thought text (used as a
 *  liveness indicator for ACP providers like Antigravity / Grok / Cursor that
 *  stream thought chunks without wire `thinking_tokens`). Returns `null` on
 *  very short thoughts so brief pauses stay clean. */
export function thoughtTokenEstimate(text: string): string | null {
  const approx = Math.round(text.length / 4);
  if (approx < 40) return null;
  if (approx >= 975) return `~${(approx / 1000).toFixed(1)}k tokens`;
  const rounded = Math.max(50, Math.round(approx / 50) * 50);
  return `~${rounded} tokens`;
}

/** The thought's newest section title — what the agent is on now while it
 *  streams, the way codex's own status line reads, and the same line once
 *  it settles — else its first line. */
export function thoughtPreview(text: string): string {
  const line = newestSection(text) ?? text.trimStart().split("\n", 1)[0] ?? "";
  const out = plain(line);
  return out.length > MAX ? `${out.slice(0, MAX)}…` : out;
}
