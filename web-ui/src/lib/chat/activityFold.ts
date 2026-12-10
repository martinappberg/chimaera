/**
 * Settled activity folds away. A run of thought and tool lines that any other
 * row has since followed (a reply, a finished-work line, a permission
 * decision, a message sent mid-turn) is history: it collapses into
 * one quiet line — "Thought, ran 6 commands, read 2 files" — one click from
 * its rows. The trailing run (nothing after it yet) stays open, so live work
 * is always visible. Finished-work lines never join that fold: they are
 * results the reader came for (and a woken turn's only stated cause). A long
 * run of them is a list, though — several background tasks ending together —
 * so three or more that something has since followed fold on their own, into
 * a line that still says what ended and how (`finishedTitle`).
 */
import { capitalize, countPhrase, isLive, stepLabel, toolGroupTitle, type LabelledTool } from "./toolLabels";
import { thoughtHeading } from "./thoughtText";

/** Runs of at least `min` (two) activity items that any other item directly
 *  follows, as half-open `[start, end)` spans. A lone line gains nothing
 *  from folding; a trailing run (nothing after it) is still being written. */
export function foldSpans<T>(
  items: readonly T[],
  isActivity: (item: T) => boolean,
  min = 2,
): [number, number][] {
  const spans: [number, number][] = [];
  let start = -1;
  items.forEach((item, i) => {
    if (isActivity(item)) {
      if (start === -1) start = i;
      return;
    }
    if (start !== -1 && i - start >= min) spans.push([start, i]);
    start = -1;
  });
  return spans;
}

/** Every contiguous run of activity items (`min = 1`), including the trailing
 *  run — used by compact activity mode so both active work and settled runs
 *  render through one structured timeline disclosure. */
export function compactActivitySpans<T>(
  items: readonly T[],
  isActivity: (item: T) => boolean,
): { start: number; end: number; trailing: boolean }[] {
  const spans: { start: number; end: number; trailing: boolean }[] = [];
  let start = -1;
  items.forEach((item, i) => {
    if (isActivity(item)) {
      if (start === -1) start = i;
      return;
    }
    if (start !== -1) {
      spans.push({ start, end: i, trailing: false });
      start = -1;
    }
  });
  if (start !== -1) {
    spans.push({ start, end: items.length, trailing: true });
  }
  return spans;
}

/** A flat step inside a compact activity run (either a thought block or a
 *  single tool call). */
export type CompactStep =
  | { kind: "thought"; uid: number; text: string; startedAtMs?: number; endedAtMs?: number }
  | { kind: "tool"; uid: number; tool: LabelledTool & { id: string; startedAtMs?: number; endedAtMs?: number } };

/** The header headline of a compact activity block.
 *  - While live: names what the agent is doing right now across every provider
 *    (explicit `activityLine` → newest running tool's `stepLabel` → live
 *    thought's structured heading or "Thinking" → work done so far).
 *  - Once settled: a concise summary (lone thought → "Thought" + optional
 *    heading; tools only → `toolGroupTitle` / `stepLabel`; mixed → `foldTitle`). */
export function compactActivityTitle(
  steps: readonly CompactStep[],
  opts: {
    live: boolean;
    activityLine?: string | null;
    activityKind?: "thinking" | "writing" | "tool" | "waiting" | null;
  },
): string {
  const tools = steps.flatMap((s) => (s.kind === "tool" ? [s.tool] : []));
  const thoughts = steps.filter((s) => s.kind === "thought");

  if (opts.live) {
    const line = opts.activityLine?.trim();
    if (line !== undefined && line !== "") return line;
    for (let i = steps.length - 1; i >= 0; i--) {
      const step = steps[i];
      if (step.kind === "tool" && isLive(step.tool)) return stepLabel(step.tool, true);
    }
    const last = steps[steps.length - 1];
    if (last?.kind === "thought") {
      const heading = thoughtHeading(last.text, true);
      return heading !== null ? `Thinking · ${heading}` : "Thinking";
    }
    if (opts.activityKind === "thinking") return "Thinking";
    if (tools.length > 0) {
      if (thoughts.length === 0) return tools.length === 1 ? stepLabel(tools[0], false) : toolGroupTitle(tools);
      return foldTitle(thoughts.length, tools);
    }
    return "Working";
  }

  // Settled
  if (tools.length === 0 && thoughts.length === 1) {
    const heading = thoughtHeading(thoughts[0].text, false);
    return heading !== null ? `Thought · ${heading}` : "Thought";
  }
  if (thoughts.length === 0) {
    if (tools.length === 1) return stepLabel(tools[0], false);
    return toolGroupTitle(tools);
  }
  return foldTitle(thoughts.length, tools);
}

/** "Thought, ran 6 commands, read 2 files". Thoughts are counted only when
 *  they are all there is. */
export function foldTitle(thoughts: number, tools: LabelledTool[]): string {
  const parts: string[] = [];
  const counted = countPhrase(tools);
  if (thoughts > 0) {
    parts.push(counted === "" && thoughts > 1 ? `thought ${thoughts} times` : "thought");
  }
  if (counted !== "") parts.push(counted);
  return capitalize(parts.join(", "));
}

/** Finished-work lines fold from this many on: two are still read at a
 *  glance, and each carries its own output link or report. */
export const FINISHED_FOLD_MIN = 3;

const FINISHED_NOUNS = [
  { source: "agent", one: "agent", many: "agents" },
  { source: "task", one: "background task", many: "background tasks" },
  { source: "monitor", one: "monitor", many: "monitors" },
] as const;
/** Good news first; any other status the wire sends follows, verbatim. */
const FINISHED_STATUSES = ["completed", "failed", "stopped"];

/** "1 agent finished, 2 background tasks finished, 5 stopped": what ended,
 *  by kind and by how. The kind is named once per kind. */
export function finishedTitle(rows: readonly { source: string; status: string }[]): string {
  const parts: string[] = [];
  for (const noun of FINISHED_NOUNS) {
    const of = rows.filter((row) => row.source === noun.source);
    const statuses = [
      ...FINISHED_STATUSES,
      ...of.map((row) => row.status).filter((status) => !FINISHED_STATUSES.includes(status)),
    ];
    let named = false;
    for (const status of new Set(statuses)) {
      const n = of.filter((row) => row.status === status).length;
      if (n === 0) continue;
      const how = status === "completed" ? "finished" : status;
      parts.push(named ? `${n} ${how}` : `${n} ${n === 1 ? noun.one : noun.many} ${how}`);
      named = true;
    }
  }
  return parts.join(", ");
}
