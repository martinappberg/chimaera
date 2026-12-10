import { FINISHED_FOLD_MIN } from "./activityFold";
import { failureLines } from "./failureText";
import { hookNotice } from "./hookNotice";
import type { ChatBlock } from "./store.svelte";
import { sentShownText } from "./replyTags";
import { parseThreadContext } from "./threadContext";
import { foldedLines } from "./userFold";
import { parseAssistantMessage } from "../assistant/context";

/**
 * A content-based height model for transcript blocks that are NOT mounted —
 * what the history spacer stands in for. A flat per-block average taken from
 * the rendered window is badly wrong whenever history is uneven (a prose-heavy
 * tail over a tool-heavy past measured 4× off), and every px of error shows up
 * as blank space at the top of history or an early stop. Weights are in
 * rough text lines; only their relative size matters, because the caller
 * calibrates them against the rendered window's measured height.
 */

/** Visual lines of `text` wrapped at `charsPerLine`: its length over the
 *  measure, plus a half line per hard break (code, lists, short paragraphs). */
function textLines(text: string, charsPerLine: number): number {
  let breaks = 0;
  for (let at = text.indexOf("\n"); at !== -1; at = text.indexOf("\n", at + 1)) breaks++;
  return Math.ceil(text.length / Math.max(8, charsPerLine)) + breaks * 0.5;
}

/** An inline embed, `![alt](target)`: the target is its first token. */
const EMBED = /!\[[^\]]*\]\(\s*<?([^)\s>]*)[^)]*\)/g;
const PICTURE_EXTS = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif"]);
const CHIP_EXTS = new Set(["md", "markdown", "docx", "pptx"]);

/** What a message's inline embeds add, in lines: a card, not a line of text
 *  — a figure up to ~420px tall (18), a PDF page up to ~560px (26), an
 *  excerpt card for a table, code, a report or a notebook (14); a document
 *  is an inline chip (none). On a figure-heavy reply these are most of its
 *  height, and weighing them as text left the estimate swinging by tens of
 *  thousands of px with whichever window calibrated it. */
function embedLines(text: string): number {
  if (!text.includes("![")) return 0;
  let lines = 0;
  for (const m of text.matchAll(EMBED)) {
    const target = (m[1] ?? "").split(/[#?]/)[0].toLowerCase();
    const ext = target.slice(target.lastIndexOf(".") + 1);
    if (PICTURE_EXTS.has(ext)) lines += 18;
    else if (ext === "pdf") lines += 26;
    else if (!CHIP_EXTS.has(ext)) lines += 14;
  }
  return lines;
}

/** Markdown's length as rendered, roughly: a link's target never shows (an
 *  agent citing files writes `[plan.md](/long/absolute/path/plan.md)`, the
 *  path often longer than the words), nor does emphasis or code markup. */
function renderedMarkdown(text: string): string {
  return text
    .replace(EMBED, "")
    .replace(/\]\([^)\s]*\)/g, "]")
    .replace(/[*`#~[\]]/g, "");
}

/** Thought and tool rows: a settled run of them folds into one line once
 *  any other row follows it (activityFold.ts), and a run of tool calls is
 *  one group line even unfolded. */
function isActivity(block: ChatBlock | null): boolean {
  return block?.kind === "tool" || block?.kind === "thought";
}

/** Where the unfolded trailing run of `blocks[start, end)` begins (`end`
 *  when there is none): the finished lines that end the stretch, else (in
 *  detailed mode) the thought and tool rows that do. In compact mode, live
 *  activity folds too, so only trailing finished lines remain unfolded. */
export function unfoldedFrom(
  blocks: readonly ChatBlock[],
  start: number,
  end: number,
  compact = false,
): number {
  let at = end;
  while (at > start && blocks[at - 1].kind === "finished") at--;
  if (at < end || compact) return at;
  while (at > start && isActivity(blocks[at - 1])) at--;
  return at;
}

/** Rough rendered height of one block, in lines. `previous` matters because
 *  a settled run of activity rows (thoughts and tool calls) shares one line.
 *  `settled` is false for the trailing run nothing has followed yet — it
 *  renders unfolded, a line per thought and per group of tool calls — which
 *  only the live tail has (its window calibrates the model). Weigh a block
 *  in a transcript through {@link weightAt}, which also knows a folded run
 *  of finished lines. */
export function blockWeight(
  block: ChatBlock,
  previous: ChatBlock | null,
  charsPerLine: number,
  settled = true,
): number {
  switch (block.kind) {
    case "message":
      return textLines(renderedMarkdown(block.text), charsPerLine) + embedLines(block.text) + 1;
    case "user": {
      // Bubbles wrap narrower than the column and carry padding; a row of
      // picture tiles (AttachmentStrip, 112px) sits above one with images.
      // A thread's context block draws as one closed line above the bubble
      // (none when the thread started without words of its own).
      // A quoted passage is one pill whatever it quotes (`UserText`), and a
      // long message shows only its first lines (`UserFold`).
      const context = block.origin === "thread" ? parseThreadContext(block.text) : null;
      const words = (text: string) => foldedLines(textLines(sentShownText(text), charsPerLine * 0.75)) + 1.5;
      const bubble =
        context === null
          ? // The assistant's chat shows the words after its context block.
            words(parseAssistantMessage(block.text)?.body ?? block.text)
          : 1 + (context.body !== "" ? words(context.body) : 0);
      return bubble + (block.attachmentPaths.length > 0 ? 5.5 : 0);
    }
    case "agent_message":
      // A card per message: its sender line, then the body at card width;
      // the raw text in one plain card when no header parsed.
      if (block.messages.length === 0) return textLines(block.text, charsPerLine * 0.8) + 1.5;
      return (
        (block.caption !== null ? 1 : 0) +
        block.messages.reduce(
          (sum, m) => sum + textLines(renderedMarkdown(m.body), charsPerLine * 0.8) + 2.5,
          0,
        )
      );
    case "tool":
      return (settled ? isActivity(previous) : previous?.kind === "tool") ? 0 : 1;
    case "thought":
      return settled && isActivity(previous) ? 0 : 1;
    case "question":
      return block.resolved ? 2 + 2 * block.questions.length : 0;
    case "turn_end":
      // The written-files line (a chip per file, wrapping to a second line
      // past a handful); a bare turn end renders nothing. Shell mentions
      // alone are only candidates — a `head data.csv` confirms nothing —
      // so they weigh half.
      if (block.artifacts.length > 0) return 2;
      return block.mentioned.length > 0 ? 1 : 0;
    case "usage":
      return 4;
    case "notice":
      // A hook's notice is one collapsed line (`HookRow`), whatever it says.
      if (block.tone === "info" && hookNotice(block.text)) return 1;
      // An error line draws its headline, not its raw text (`FailureRow`):
      // a JSON failure is one line however long the body behind it.
      if (block.tone === "error" && block.signIn !== true) {
        return failureLines(block.reason ?? block.text, block.reason !== undefined, charsPerLine) + 0.5;
      }
      return textLines(block.text, charsPerLine) + 0.5;
    case "open_turn":
      // The label; per item its question and why, the recommendation and
      // its reason, the options' label and each option with its note, all
      // weighed by length, and Reply; one quiet line per settled item.
      return (
        (block.open.length > 0 ? 1 : 0) +
        block.open.reduce(
          (n, { item }) =>
            n +
            textLines(`${item.question} ${item.why}`, charsPerLine) +
            textLines(`Recommended ${item.pick}: ${item.because}`, charsPerLine) +
            1 +
            (item.options.length > 0
              ? 1 + item.options.reduce((m, o) => m + textLines(`${o.name}: ${o.note ?? ""}`, charsPerLine), 0)
              : 0),
          0,
        ) +
        block.settled.length
      );
    case "thread_suggestion":
      // Dismissed: one quiet line. Otherwise the label, the title, an
      // optional why, the folded prompt line, and the action row (or the
      // quiet "Started" / "Doing it here" line), inside a card's padding.
      if (block.closed === "dismissed") return 1;
      if (block.started !== null || block.closed !== null) return textLines(block.title, charsPerLine * 0.9) + 3;
      return textLines(block.title, charsPerLine * 0.9) + (block.why !== null ? textLines(block.why, charsPerLine * 0.9) : 0) + 4;
    case "wake":
    case "goal":
    case "finished":
      return 1;
  }
}

/** A finished line its fold hides: any but the first of a run of at least
 *  FINISHED_FOLD_MIN (activityFold.ts) — the first stands for the fold's one
 *  line. Looks no further than that minimum either way, so a long run costs
 *  what a short one does. */
function foldedFinished(blocks: readonly ChatBlock[], i: number): boolean {
  if (i === 0 || blocks[i].kind !== "finished" || blocks[i - 1].kind !== "finished") return false;
  let run = 2;
  for (let j = i - 2; run < FINISHED_FOLD_MIN && j >= 0 && blocks[j].kind === "finished"; j--) run++;
  for (let j = i + 1; run < FINISHED_FOLD_MIN && j < blocks.length && blocks[j].kind === "finished"; j++) run++;
  return run >= FINISHED_FOLD_MIN;
}

/** {@link blockWeight} of `blocks[i]` where it stands. A settled run of
 *  finished lines long enough to fold shares one line as well, and whether
 *  it is that long takes more of the run than the one block before. */
export function weightAt(
  blocks: readonly ChatBlock[],
  i: number,
  charsPerLine: number,
  settled = true,
): number {
  if (settled && foldedFinished(blocks, i)) return 0;
  return blockWeight(blocks[i], i > 0 ? blocks[i - 1] : null, charsPerLine, settled);
}

/** Weights of the blocks from `from` to the end, NOT cached: that stretch
 *  includes the live tail (a reply still streaming, a run not yet folded),
 *  which the prefix sums below must never freeze. `at` maps a weight into
 *  the stretch back to its block (the index `from` counts from). */
export function tailWeights(
  blocks: readonly ChatBlock[],
  from: number,
  charsPerLine: number,
): { total: number; at(weight: number): number } {
  const start = Math.max(0, Math.min(from, blocks.length));
  // Finished lines that end the transcript are a line each until something
  // follows them; weighing them folded would undershoot the later spacer.
  let open = blocks.length;
  while (open > start && blocks[open - 1].kind === "finished") open--;
  const prefix = [0];
  for (let i = start; i < blocks.length; i++) {
    prefix.push(prefix[prefix.length - 1] + weightAt(blocks, i, charsPerLine, i < open));
  }
  return {
    total: prefix[prefix.length - 1],
    at(weight: number): number {
      let lo = 0;
      let hi = prefix.length - 1;
      while (lo < hi) {
        const mid = (lo + hi + 1) >> 1;
        if (prefix[mid] <= weight) lo = mid;
        else hi = mid - 1;
      }
      return start + Math.min(lo, Math.max(0, prefix.length - 2));
    },
  };
}

/** Prefix sums of {@link weightAt} over the reducer's blocks, extended
 *  incrementally. Rebuilt when the array's front moved (a cap trim or a
 *  journal reset) or the measure changed. Rows that already have a prefix
 *  are not re-weighed when they change in place — history above the window
 *  is settled, and the estimate is recalibrated at every use anyway. */
export class HistoryWeights {
  private prefix: number[] = [0];
  private key = "";

  /** Summed weight of blocks [0, n). */
  upTo(blocks: readonly ChatBlock[], n: number, charsPerLine: number, generation: string): number {
    const key = `${generation}|${Math.round(charsPerLine)}`;
    if (key !== this.key) {
      this.key = key;
      this.prefix = [0];
    }
    const target = Math.max(0, Math.min(n, blocks.length));
    for (let i = this.prefix.length - 1; i < target; i++) {
      this.prefix.push(this.prefix[i] + weightAt(blocks, i, charsPerLine));
    }
    return this.prefix[target];
  }

  /** The block at `weight` into the weighed prefix: the last i whose
   *  preceding blocks weigh no more than `weight`. */
  indexAt(weight: number): number {
    let lo = 0;
    let hi = this.prefix.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.prefix[mid] <= weight) lo = mid;
      else hi = mid - 1;
    }
    return Math.min(lo, Math.max(0, this.prefix.length - 2));
  }
}
