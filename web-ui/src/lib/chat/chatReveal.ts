/**
 * Reveal-in-chat registry: scroll a chat's transcript to a line and mark it
 * briefly. The dashboard's Open rows and the chat's own Open card both ask
 * through here ("raised 40m ago" scrolls to where an item was first left
 * open, "updated 12m ago" to its newest version).
 *
 * A leaf like `composerBus.ts`: the dashboard opens the chat and asks in the
 * same gesture, before the chat's view has mounted or while it is still
 * hidden, so a request waits here (one per chat, the newest wins) until a
 * view takes it, and is dropped after {@link REVEAL_WAIT_MS} if none does.
 * The view waits for its own replay to finish before it scrolls.
 */

export interface ChatRevealTarget {
  openItem: string;
  which: "first" | "latest";
}

/** A mounted view's taker: true once it accepted the request (it is shown),
 *  false to leave it waiting (it is parked behind another tab). */
type Taker = (target: ChatRevealTarget) => boolean;

/** How long a request waits for a view: long enough for a pane to open and
 *  its socket to connect, short enough that a reveal never fires out of the
 *  blue later. */
export const REVEAL_WAIT_MS = 10_000;
/** Chats with a request waiting, at most; the oldest is dropped past it. */
const MAX_WAITING = 8;

const takers = new Map<string, Taker[]>();
const waiting = new Map<string, { target: ChatRevealTarget; at: number }>();

function offer(sessionId: string, target: ChatRevealTarget): boolean {
  // The newest view first: a remount overlapping its predecessor.
  const list = takers.get(sessionId) ?? [];
  for (let i = list.length - 1; i >= 0; i--) if (list[i](target)) return true;
  return false;
}

/** Ask the chat's view to scroll to an open item's first or latest line. */
export function requestChatReveal(sessionId: string, target: { openItem: string; which: "first" | "latest" }): void {
  const ask = { openItem: target.openItem, which: target.which };
  if (offer(sessionId, ask)) {
    waiting.delete(sessionId);
    return;
  }
  waiting.delete(sessionId);
  waiting.set(sessionId, { target: ask, at: Date.now() });
  while (waiting.size > MAX_WAITING) {
    const oldest = waiting.keys().next().value;
    if (oldest === undefined) break;
    waiting.delete(oldest);
  }
}

/** Offer a chat's waiting request again (its view was just shown). */
export function retryChatReveal(sessionId: string): void {
  const held = waiting.get(sessionId);
  if (held === undefined) return;
  if (Date.now() - held.at > REVEAL_WAIT_MS) {
    waiting.delete(sessionId);
    return;
  }
  if (offer(sessionId, held.target)) waiting.delete(sessionId);
}

/** Register a mounted chat view's taker; offers it a request already waiting.
 *  Returns the unregister. */
export function registerChatReveal(sessionId: string, take: Taker): () => void {
  const list = takers.get(sessionId) ?? [];
  list.push(take);
  takers.set(sessionId, list);
  retryChatReveal(sessionId);
  return () => {
    const current = takers.get(sessionId);
    if (current === undefined) return;
    const i = current.indexOf(take);
    if (i >= 0) current.splice(i, 1);
    if (current.length === 0) takers.delete(sessionId);
  };
}
