/**
 * The dashboard's To do rows from the knowledge provider's to-dos, as
 * written: Knowledge's own Open work order first (in progress, blocked,
 * then the urgent open ones — `openWork`), then the other open to-dos
 * newest first. A status is never rated or renamed: its tone comes only
 * from the provider's own status words. Unit-tested in todo.test.ts.
 */
import type { Entry, KnowledgeIndex } from "../knowledge/entries";
import { byDateDesc } from "../knowledge/entries";
import { openWork, statusWord, toneOf } from "../knowledge/overview";
import type { KnowledgeLabels } from "../workspace/knowledge";
import type { Tone } from "../shared/ui/tone";

/** Rows shown before "N more". */
export const TODO_MAX = 3;

export function todoRows(idx: KnowledgeIndex, limit = TODO_MAX): { rows: Entry[]; total: number } {
  const work = openWork(idx, limit);
  const rows = [...work.items];
  if (rows.length < limit) {
    const have = new Set(rows.map((e) => e.ekey));
    const rest = byDateDesc(idx.entries.filter((e) => e.kind === "todo" && e.todo !== undefined && !e.todo.closed && !have.has(e.ekey)));
    rows.push(...rest.slice(0, limit - rows.length));
  }
  return { rows, total: work.open };
}

/** The to-do's status exactly as written; "" when it has none. */
export function todoStatus(e: Entry): string {
  return (e.todo?.status ?? e.stated).replace(/\*/g, "").trim();
}

/** The status's tone in the provider's words; neutral when it has none. */
export function todoTone(labels: KnowledgeLabels, status: string): Tone {
  const w = statusWord(labels, status);
  return w !== null ? toneOf(w.tone) : "neutral";
}
