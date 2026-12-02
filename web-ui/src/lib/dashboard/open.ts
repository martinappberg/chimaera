/**
 * Pure derivations for the dashboard's Open section: the agents' open items
 * gathered from the roster (every live, non-Mastermind chat of the
 * workspace) as ONE group per chat — newest activity first, each in the
 * agent's own order — and the fold rule. The items' text is the agent's
 * (untrusted): `parseOpenItems` bounds and types it. Unit-tested in
 * open.test.ts.
 */
import { parseOpenItems, type OpenItem } from "../chat/openItems";
import { displayName, isMastermind, type Session } from "../workspace/sessions";

/** Groups shown before "N more". */
export const OPEN_GROUPS_MAX = 6;

export interface OpenNote {
  /** Unique render key: the agent's id repeats across chats, so the
   *  session qualifies it (ids are unique within a chat after parsing). */
  key: string;
  sessionId: string;
  item: OpenItem;
}

/** One chat's open items. */
export interface OpenChat {
  /** Unique render key (`chat:<session id>`). */
  key: string;
  sessionId: string;
  /** The chat's display name. */
  name: string;
  /** In the agent's own order. */
  notes: OpenNote[];
  /** The newest `updatedMs` among them (the group's order). */
  latestMs: number;
}

/** The chats with open items, newest activity first. */
export function openChats(
  sessions: Iterable<Session>,
  wsId: string | null,
  names: ReadonlyMap<string, string>,
): OpenChat[] {
  const out: OpenChat[] = [];
  for (const s of sessions) {
    if (s.workspace_id !== wsId || s.kind !== "agent" || !s.alive || s.ui !== "chat" || isMastermind(s)) continue;
    if (s.open_items == null) continue;
    const items = parseOpenItems(s.open_items);
    if (items.length === 0) continue;
    out.push({
      key: `chat:${s.id}`,
      sessionId: s.id,
      name: names.get(s.id) ?? displayName(s),
      notes: items.map((item) => ({ key: `${s.id}:${item.id}`, sessionId: s.id, item })),
      latestMs: Math.max(...items.map((i) => i.updatedMs)),
    });
  }
  return out.sort((a, b) => b.latestMs - a.latestMs || a.key.localeCompare(b.key));
}

/** How many of `rest` rows to show: all when expanded, else up to `max` —
 *  never hiding a single row behind a "1 more" line. */
export function foldCount(rest: number, expanded: boolean, max = OPEN_GROUPS_MAX): number {
  if (expanded || rest <= max + 1) return rest;
  return max;
}

/** The reply box's tags after Reply on `item`: the box for the same chat
 *  gains it (once, in order); another chat's box is replaced. */
export function addReplyTag(
  current: { sessionId: string; items: OpenItem[] } | null,
  sessionId: string,
  items: readonly OpenItem[],
): { sessionId: string; items: OpenItem[] } {
  if (current === null || current.sessionId !== sessionId) return { sessionId, items: [...items] };
  const have = new Set(current.items.map((i) => i.id));
  const added = items.filter((i) => !have.has(i.id));
  return added.length === 0 ? current : { sessionId, items: [...current.items, ...added] };
}
