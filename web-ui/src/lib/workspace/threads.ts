/**
 * Threads: an agent session started from another one (the rail's "New
 * thread", or a fork) and shown under it. A thread is an ordinary session
 * whose `parent` names another conversation's `origin`; one level deep, so a
 * thread's own threads are its siblings (the daemon flattens them at spawn,
 * and `groupAgents` flattens anything deeper it is ever handed).
 *
 * Pure: the rail's grouping of live agents and ended conversations. The
 * daemon stays the authority on both ids; this only resolves them against
 * what is on screen. A thread whose parent is not running is a row of its
 * own, and nests again when the parent is reopened.
 */
import type { RecentConvo } from "./launcher";
import { needsApproval, type Session } from "./sessions";

/** The id a session's conversation first ran under (its own id on a daemon
 *  that sends none). */
export function originOf(s: Pick<Session, "id" | "origin">): string {
  return typeof s.origin === "string" && s.origin !== "" ? s.origin : s.id;
}

/** A top-level agent with what the rail shows under it. */
export interface AgentGroup {
  head: Session;
  /** Its running threads, in the roster's order. */
  threads: Session[];
  /** Its ended threads, newest first. */
  earlier: RecentConvo[];
}

/**
 * The rail's order: rows the user has placed (`rank`), lowest first, then
 * the rest in the order given (the roster's: when each was started). One
 * flat order for the workspace; heads and each head's threads are read out
 * of it, so a row keeps its place among its siblings wherever it is nested.
 */
export function railOrder<T extends Pick<Session, "rank">>(rows: readonly T[]): T[] {
  const placed = (r: T): r is T & { rank: number } => typeof r.rank === "number";
  return [
    ...rows.filter(placed).sort((a, b) => a.rank - b.rank),
    ...rows.filter((r) => !placed(r)),
  ];
}

/** Where a dragged row is dropped. `parent` is the session it goes under
 *  (null: a row of its own; absent: whatever parent the row has now, so a
 *  plain reorder never erases a thread link the rail is not drawing);
 *  `before` the session it is placed just above among its new siblings
 *  (null: after the last of them). Sent as is in `PATCH /sessions/{id}`. */
export interface RailMove {
  parent?: string | null;
  before: string | null;
}

/**
 * The roster after `id` is moved (the daemon's `agents::move_session` does
 * the same, so the rail can show the move before the daemon answers): `id`
 * gets its new parent and is placed just above `before` in the one flat
 * order, and every row is numbered again. Without a `parent` it only moves
 * and keeps the parent it has. Null when the move is refused: an unknown
 * row, or one dropped under itself or its own thread.
 */
export function moveInRail(roster: readonly Session[], id: string, move: RailMove): Session[] | null {
  const moved = roster.find((s) => s.id === id);
  if (moved === undefined) return null;
  let parent: string | null = move.parent === undefined ? (moved.parent ?? null) : null;
  if (typeof move.parent === "string") {
    const target = roster.find((s) => s.id === move.parent);
    if (target === undefined || target.id === id) return null;
    // One level: dropped on a thread, it goes under that thread's parent,
    // while that parent is a running row.
    const above = typeof target.parent === "string" ? roster.find((s) => originOf(s) === target.parent) : undefined;
    parent = above !== undefined ? originOf(above) : originOf(target);
    if (parent === originOf(moved)) return null;
    // An agent with running threads stays a row of its own.
    if (roster.some((s) => s.id !== id && s.parent === originOf(moved))) return null;
  }
  const order = railOrder(roster).filter((s) => s.id !== id);
  const at = move.before === null ? -1 : order.findIndex((s) => s.id === move.before);
  const placed = { ...moved, parent };
  if (at < 0) order.push(placed);
  else order.splice(at, 0, placed);
  const rank = new Map(order.map((s, n) => [s.id, n]));
  return roster.map((s) => ({ ...(s.id === id ? placed : s), rank: rank.get(s.id) ?? null }));
}

/** A drawn rail row's box, in viewport pixels. */
export interface RailRowBox {
  id: string;
  top: number;
  bottom: number;
  left: number;
}

/** A place in the rail under the pointer, and what to light for it: a row
 *  (`into`) or a line at a row's edge (`out`: at its bottom, one step out). */
export interface RailSpot extends RailMove {
  mark: { kind: "into" | "top" | "bottom" | "out"; id: string };
}

/** How far past the list's ends a drop still counts, in pixels. */
const RAIL_SLACK = 20;
/** Left of a last thread's row by more than this, the drop leaves the group. */
const OUTDENT_PX = 10;

/**
 * Where the agent `dragId` would go if dropped at (`x`, `y`) over the rail's
 * agent rows (`boxes`, in drawn order). A head's middle nests under it; its
 * edges, and a thread's halves, place a line. Under an open head the line
 * is its first thread; under a group's last thread it stays in the group
 * unless the pointer is out by the rail's edge. Null where a drop means
 * nothing: off the list, on the row itself, or under the row's own threads.
 * With `nest` false (threads switched off) rows only reorder, and so does an
 * agent that has running threads of its own (it cannot become a thread):
 * over another group it lands above or below the whole group.
 *
 * A row drawn as a head (every row, with `nest` false) that lands at head
 * level sends no `parent`: it may still be a thread whose parent is not
 * running or not shown, and a reorder must not erase that. Only a row drawn
 * as a thread and dragged out sends null.
 */
export function railSpotAt(
  groups: readonly AgentGroup[],
  isFolded: (group: AgentGroup) => boolean,
  boxes: readonly RailRowBox[],
  dragId: string,
  x: number,
  y: number,
  nest = true,
): RailSpot | null {
  const spot = spotAt(groups, isFolded, boxes, dragId, x, y, nest);
  if (spot === null || spot.parent !== null || !groups.some((g) => g.head.id === dragId)) return spot;
  return { before: spot.before, mark: spot.mark };
}

function spotAt(
  groups: readonly AgentGroup[],
  isFolded: (group: AgentGroup) => boolean,
  boxes: readonly RailRowBox[],
  dragId: string,
  x: number,
  y: number,
  nest = true,
): RailSpot | null {
  const first = boxes[0];
  const last = boxes[boxes.length - 1];
  if (first === undefined || last === undefined) return null;
  if (y < first.top - RAIL_SLACK || y > last.bottom + RAIL_SLACK) return null;
  // A gap between rows belongs to the row below it.
  const box = boxes.find((b) => y < b.bottom) ?? last;
  const part = Math.min(1, Math.max(0, (y - box.top) / Math.max(1, box.bottom - box.top)));
  const heads = groups.map((g) => g.head);
  // The sibling a drop at `from` lands above: never the dragged row itself.
  const above = (list: readonly Session[], from: number): string | null =>
    list.slice(from).find((s) => s.id !== dragId)?.id ?? null;

  const at = groups.findIndex((g) => g.head.id === box.id);
  const group = at >= 0 ? groups[at] : groups.find((g) => g.threads.some((t) => t.id === box.id));
  if (group === undefined) return null;
  const own = group.head.id === dragId;
  // The dragged agent carries threads: it only reorders among agents.
  const carries = (groups.find((g) => g.head.id === dragId)?.threads.length ?? 0) > 0;
  /** Below the whole of `group`: a line under its last drawn row, one step out. */
  const belowGroup = (): RailSpot | null => {
    if (own) return null;
    const lastThread = isFolded(group) ? undefined : group.threads[group.threads.length - 1];
    const before = above(heads, groups.indexOf(group) + 1);
    return lastThread === undefined
      ? { parent: null, before, mark: { kind: "bottom", id: group.head.id } }
      : { parent: null, before, mark: { kind: "out", id: lastThread.id } };
  };
  if (nest && carries) {
    if (at >= 0 && part < 0.5) return { parent: null, before: above(heads, at), mark: { kind: "top", id: box.id } };
    return belowGroup();
  }
  if (at >= 0) {
    const open = !isFolded(group) && group.threads.length > 0;
    // Threads switched off: a row only ever lands above or below another.
    const upper = nest ? 0.3 : 0.5;
    if (part < upper) return { parent: null, before: above(heads, at), mark: { kind: "top", id: box.id } };
    if (part > 0.7 || !nest) {
      const top = group.threads[0];
      if (open && top !== undefined) {
        if (own) return null;
        return { parent: group.head.id, before: above(group.threads, 0), mark: { kind: "top", id: top.id } };
      }
      return { parent: null, before: above(heads, at + 1), mark: { kind: "bottom", id: box.id } };
    }
    if (own) return null;
    return { parent: group.head.id, before: null, mark: { kind: "into", id: box.id } };
  }
  if (own) return null;
  const index = group.threads.findIndex((t) => t.id === box.id);
  if (part < 0.5) {
    return { parent: group.head.id, before: above(group.threads, index), mark: { kind: "top", id: box.id } };
  }
  if (index === group.threads.length - 1 && x < box.left - OUTDENT_PX) {
    const after = groups.indexOf(group) + 1;
    return { parent: null, before: above(heads, after), mark: { kind: "out", id: box.id } };
  }
  return {
    parent: group.head.id,
    before: above(group.threads, index + 1),
    mark: { kind: "bottom", id: box.id },
  };
}

/** How far a parent chain is followed before giving up (a cycle guard: the
 *  daemon keeps chains one deep). */
const MAX_DEPTH = 4;

/**
 * Group the workspace's live agents (in roster order) under their heads, and
 * hang each head's ended threads on it. Every live agent appears exactly
 * once: as a head, or as a thread of the head its parent chain ends at.
 * Heads, and the threads of each, are in `railOrder`. With `nest` false
 * (threads switched off) every agent is a head and nothing hangs under it.
 */
export function groupAgents(
  roster: readonly Session[],
  recents: readonly RecentConvo[],
  nest = true,
): AgentGroup[] {
  const agents = railOrder(roster);
  if (!nest) return agents.map((head) => ({ head, threads: [], earlier: [] }));
  const byOrigin = new Map<string, Session>();
  for (const s of agents) {
    const origin = originOf(s);
    if (!byOrigin.has(origin)) byOrigin.set(origin, s);
  }
  const headOf = (s: Session): Session => {
    let at = s;
    for (let depth = 0; depth < MAX_DEPTH; depth++) {
      const parent = typeof at.parent === "string" ? byOrigin.get(at.parent) : undefined;
      if (parent === undefined || parent.id === at.id) return at;
      // Back where it started: a cycle has no head, so each stands alone.
      if (parent.id === s.id) return s;
      at = parent;
    }
    return s;
  };
  const groups = new Map<string, AgentGroup>();
  const order: AgentGroup[] = [];
  const heads = new Map<string, Session>();
  for (const s of agents) {
    const head = headOf(s);
    heads.set(s.id, head);
    if (head.id === s.id) {
      const group: AgentGroup = { head: s, threads: [], earlier: [] };
      groups.set(s.id, group);
      order.push(group);
    }
  }
  for (const s of agents) {
    const head = heads.get(s.id);
    if (head !== undefined && head.id !== s.id) groups.get(head.id)?.threads.push(s);
  }
  for (const r of recents) {
    if (r.parent === null) continue;
    const parent = byOrigin.get(r.parent);
    if (parent === undefined) continue;
    const head = heads.get(parent.id) ?? parent;
    groups.get(head.id)?.earlier.push(r);
  }
  return order;
}

/** The rail's agent rows in the order they are drawn: each head, then its
 *  threads. */
export function flatOrder(groups: readonly AgentGroup[]): Session[] {
  return groups.flatMap((g) => [g.head, ...g.threads]);
}

/** Ended conversations as the Recents list shows them. */
export interface RecentRows {
  /** Rows of the list itself, in the order given. */
  top: RecentConvo[];
  /** An ended conversation's ended threads, by that row's `key`: kept with
   *  it, back under it when it is reopened. */
  under: Map<string, RecentConvo[]>;
}

/**
 * Split ended conversations into the list's own rows and the threads kept
 * with them. A thread of a RUNNING conversation is in neither: `groupAgents`
 * shows it under that agent.
 */
export function splitRecents(
  recents: readonly RecentConvo[],
  agents: readonly Session[],
): RecentRows {
  const running = new Set(agents.map(originOf));
  const keyByOrigin = new Map<string, string>();
  for (const r of recents) {
    if (r.origin !== null && r.parent === null && !keyByOrigin.has(r.origin)) {
      keyByOrigin.set(r.origin, r.key);
    }
  }
  const top: RecentConvo[] = [];
  const under = new Map<string, RecentConvo[]>();
  for (const r of recents) {
    if (r.parent === null) {
      top.push(r);
      continue;
    }
    if (running.has(r.parent)) continue;
    const parentKey = keyByOrigin.get(r.parent);
    if (parentKey === undefined || parentKey === r.key) {
      top.push(r);
      continue;
    }
    const list = under.get(parentKey);
    if (list === undefined) under.set(parentKey, [r]);
    else list.push(r);
  }
  return { top, under };
}

/** What a folded group still has to say: the loudest state among the threads
 *  the fold hides. */
export type FoldMark = "approval" | "unread" | null;

export function foldMark(
  threads: readonly Session[],
  isUnread: (id: string) => boolean,
): FoldMark {
  if (threads.some((t) => t.alive && needsApproval(t))) return "approval";
  if (threads.some((t) => isUnread(t.id))) return "unread";
  return null;
}
