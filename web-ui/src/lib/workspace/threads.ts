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

/** How far a parent chain is followed before giving up (a cycle guard: the
 *  daemon keeps chains one deep). */
const MAX_DEPTH = 4;

/**
 * Group the workspace's live agents (in roster order) under their heads, and
 * hang each head's ended threads on it. Every live agent appears exactly
 * once: as a head, or as a thread of the head its parent chain ends at.
 */
export function groupAgents(
  agents: readonly Session[],
  recents: readonly RecentConvo[],
): AgentGroup[] {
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
