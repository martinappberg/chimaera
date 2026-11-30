/**
 * A chat view's half of "show this open item in the chat": takes requests
 * from `chatReveal.ts` (the dashboard) and from its own Open card through one
 * path, waits until the view is shown and its replay has finished, then
 * scrolls the transcript to the item's first or latest line and marks it
 * briefly with Find's own highlight. A line trimmed from a long chat says so
 * in a quiet notice, in Find's words, rather than doing nothing.
 *
 * Call during the view's initialisation (it installs effects).
 */

import { untrack } from "svelte";
import { registerChatReveal, retryChatReveal, type ChatRevealTarget } from "./chatReveal";
import { TRIMMED_REASON } from "./openItems";

/** How long the reached line keeps Find's mark: long enough to be found
 *  when it lands near the transcript's foot, under the jump-to-bottom arrow. */
const MARK_MS = 2400;

export interface OpenRevealHost {
  /** The chat's session id; null for a view that takes no requests (a
   *  subagent's read-only view). */
  sessionId: () => string | null;
  /** The view is on screen with its transcript mounted. */
  shown: () => boolean;
  /** The store is still replaying history. */
  hydrating: () => boolean;
  /** Each item's first and latest transcript line (uids). */
  markers: () => Map<string, { first?: number; latest?: number }>;
  /** History was trimmed from the front of this chat. */
  trimmed: () => boolean;
  /** The item was raised by the turn still running: its block is not
   *  written yet. */
  pending: (openItem: string, which: "first" | "latest") => boolean;
  /** Bring the transcript to its live end. */
  toEnd: () => void;
  /** Bring the row with this uid into view; the row, or null. */
  reveal: (uid: number) => Promise<HTMLElement | null>;
  /** Scroll so this element sits in the middle of the visible transcript. */
  center: (el: HTMLElement) => void;
  notice: (text: string) => void;
}

export function openItemReveal(host: OpenRevealHost): { jump: (target: ChatRevealTarget) => void } {
  let pending = $state<ChatRevealTarget | null>(null);
  let marked: HTMLElement | null = null;
  let markTimer: ReturnType<typeof setTimeout> | undefined;
  let generation = 0;

  function unmark() {
    clearTimeout(markTimer);
    markTimer = undefined;
    marked?.classList.remove("find-current-message");
    marked = null;
  }

  async function go(target: ChatRevealTarget) {
    const gen = ++generation;
    const uid = host.markers().get(target.openItem)?.[target.which];
    if (uid === undefined) {
      if (host.pending(target.openItem, target.which)) host.toEnd();
      else if (host.trimmed()) host.notice(TRIMMED_REASON);
      return;
    }
    const row = await host.reveal(uid);
    if (gen !== generation || row === null) return;
    // The item's own paragraph in its turn's block, in the middle of the
    // view and marked, not the whole block at the edge.
    const targetEl =
      row.querySelector<HTMLElement>(`[data-open-item="${CSS.escape(target.openItem)}"]`) ?? row;
    host.center(targetEl);
    unmark();
    marked = targetEl;
    targetEl.classList.add("find-current-message");
    markTimer = setTimeout(unmark, MARK_MS);
  }

  $effect(() => {
    const id = host.sessionId();
    if (id === null) return;
    return registerChatReveal(id, (target) => {
      if (!untrack(host.shown)) return false;
      pending = target;
      return true;
    });
  });
  // Shown again: a request that waited for this view goes now.
  $effect(() => {
    const id = host.sessionId();
    if (id !== null && host.shown()) untrack(() => retryChatReveal(id));
  });
  $effect(() => {
    const target = pending;
    if (target === null || !host.shown() || host.hydrating()) return;
    untrack(() => {
      pending = null;
      void go(target);
    });
  });
  $effect(() => () => {
    generation++;
    unmark();
  });

  return {
    jump(target) {
      pending = { openItem: target.openItem, which: target.which };
    },
  };
}
