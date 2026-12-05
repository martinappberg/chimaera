/**
 * The focus-mode strip's chips. The strip is quiet: an agent gets a chip
 * only while it has news, and an agent's chip speaks for its threads too.
 * Terminals never get one — a shell's "running" is as often an ssh session
 * left open as a build, and a chip that never goes away says nothing.
 *
 * Pure: App hands in the rail's groups and the per-window signals.
 */
import { backgrounded, dotState, needsApproval, type Session } from "./sessions";
import { foldMark, type AgentGroup } from "./threads";

/** What a chip says, loudest first. */
export type ChipNews = "waiting" | "unread" | "working";

export interface StripChip {
  /** The top-level agent the chip stands for: its name and its mark. */
  row: Session;
  news: ChipNews;
  /** The session that carries the news, which a click opens: the agent
   *  itself, else the first of its threads in that state. */
  carrier: Session;
  /** The focused pane shows the agent or one of its threads. */
  focused: boolean;
}

export interface ChipSignals {
  /** Finished output this window has not looked at (`unread.svelte.ts`). */
  isUnread(id: string): boolean;
  /** Something other than an approval waits on the user's word for it: a
   *  wake request from another agent. Never a thread's waiting report, which
   *  asks nothing (`comms.svelte.ts` `wakeAskFor`). */
  asks(s: Session): boolean;
}

/** The agent's mark is breathing: a turn is running, or background work
 *  outlives an idle turn. A stalled "running" is not (`dotState`). */
export function isWorking(s: Session): boolean {
  return s.alive && (dotState(s) === "alive" || backgrounded(s));
}

function newsOf(s: Session, sig: ChipSignals): ChipNews | null {
  if (s.alive && (needsApproval(s) || sig.asks(s))) return "waiting";
  if (sig.isUnread(s.id)) return "unread";
  return isWorking(s) ? "working" : null;
}

/** What an agent's threads say together. `foldMark` stays the one rule for
 *  what a folded group reports; a thread at work is the strip's addition. */
function threadsNews(threads: readonly Session[], sig: ChipSignals): ChipNews | null {
  const mark = foldMark(threads, sig.isUnread);
  if (mark === "approval" || threads.some((t) => t.alive && sig.asks(t))) return "waiting";
  if (mark === "unread") return "unread";
  return threads.some(isWorking) ? "working" : null;
}

const LOUDNESS: Record<ChipNews, number> = { waiting: 0, unread: 1, working: 2 };

/**
 * One chip per agent with news, in the rail's order. An agent as loud as
 * its threads carries the chip itself, so a click lands on the agent.
 */
export function stripChips(
  groups: readonly AgentGroup[],
  focusedId: string | null,
  sig: ChipSignals,
): StripChip[] {
  const out: StripChip[] = [];
  for (const g of groups) {
    const own = newsOf(g.head, sig);
    const under = threadsNews(g.threads, sig);
    const fromThreads = under !== null && (own === null || LOUDNESS[under] < LOUDNESS[own]);
    const news = fromThreads ? under : own;
    if (news === null) continue;
    const carrier = fromThreads ? (g.threads.find((t) => newsOf(t, sig) === news) ?? g.head) : g.head;
    out.push({
      row: g.head,
      news,
      carrier,
      focused: focusedId !== null && (g.head.id === focusedId || g.threads.some((t) => t.id === focusedId)),
    });
  }
  return out;
}
