/**
 * Pure derivations for the dashboard's Open section: the agents' open items
 * gathered from the roster (every live, non-Mastermind chat of the
 * workspace), newest first, and the fold rule — every blocking row shows,
 * at most `OPEN_NOTES_MAX` of the rest, then "N more" in place. The items'
 * text is the agent's (untrusted): `parseOpenItems` bounds and types it.
 * Unit-tested in open.test.ts.
 */
import { parseOpenItems, type OpenItem } from "../chat/openItems";
import { displayName, isMastermind, type Session } from "../workspace/sessions";

/** Non-blocking rows shown before "N more". */
export const OPEN_NOTES_MAX = 4;

export interface OpenNote {
  /** Unique render key: the agent's id repeats across chats, so the
   *  session qualifies it (ids are unique within a chat after parsing). */
  key: string;
  sessionId: string;
  /** The chat's display name. */
  source: string;
  item: OpenItem;
}

/** The agents' open items, newest `updatedMs` first. */
export function openNotes(
  sessions: Iterable<Session>,
  wsId: string | null,
  names: ReadonlyMap<string, string>,
): OpenNote[] {
  const out: OpenNote[] = [];
  for (const s of sessions) {
    if (s.workspace_id !== wsId || s.kind !== "agent" || !s.alive || s.ui !== "chat" || isMastermind(s)) continue;
    if (s.open_items == null) continue;
    const items = parseOpenItems(s.open_items);
    const source = names.get(s.id) ?? displayName(s);
    items.forEach((item) => out.push({ key: `${s.id}:${item.id}`, sessionId: s.id, source, item }));
  }
  return out.sort((a, b) => b.item.updatedMs - a.item.updatedMs || a.key.localeCompare(b.key));
}

/** How many of `rest` non-blocking rows to show: all when expanded, else
 *  up to `max` — never hiding a single row behind a "1 more" line. */
export function foldCount(rest: number, expanded: boolean, max = OPEN_NOTES_MAX): number {
  if (expanded || rest <= max + 1) return rest;
  return max;
}
