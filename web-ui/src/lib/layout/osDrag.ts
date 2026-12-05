/**
 * Lifetime of an OS-desktop file drag over the window (HTML5 dnd), so the
 * upload overlay can never outlive the drag.
 *
 * The browser only says a drag is over through a balanced final `dragleave`
 * or a `drop`, and neither is guaranteed: WebKit can end a drag (Escape, a
 * release outside the window, the macOS screenshot thumbnail) without either,
 * and an entered node that leaves the DOM mid-drag (a streaming chat
 * re-rendering under the pointer) never sends its leave, so the depth count
 * stays above zero. `dragover`, though, fires continuously during a live drag
 * — on every pointer move and on a timer while the pointer is still (the HTML
 * spec's 350 ms ± 200 ms) — so silence longer than `OS_DRAG_STALE_MS` means
 * the drag is gone, whatever the browser failed to report.
 */

/** Silence after the last dragenter/dragover that ends a drag. Above the
 *  spec's longest still-pointer dragover gap (550 ms), so a live drag held
 *  still is never cut. */
export const OS_DRAG_STALE_MS = 1000;

export interface OsDragTimers {
  now(): number;
  set(fn: () => void, ms: number): unknown;
  clear(handle: unknown): void;
}

const realTimers: OsDragTimers = {
  now: () => performance.now(),
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
};

export interface OsDragTracker {
  enter(): void;
  over(): void;
  /** A dragleave reached the window. Ends the drag when the depth balances. */
  leave(): void;
  /** The drag ended (drop, or teardown): reset without waiting. */
  end(): void;
  /** Whether a drag is believed live — for tests and guards. */
  readonly active: boolean;
}

/**
 * `onEnd` runs once per drag, whichever signal ends it (balanced leave,
 * `end()`, or the stale watchdog). One timer at most, alive only during a
 * drag; `over()` stamps a time instead of re-arming, so the per-event cost
 * of a fast-firing dragover stays a single assignment.
 */
export function createOsDragTracker(
  onEnd: () => void,
  timers: OsDragTimers = realTimers,
): OsDragTracker {
  let depth = 0;
  let lastSeen = 0;
  let timer: unknown = null;

  function finish(): void {
    const wasActive = depth > 0 || timer !== null;
    depth = 0;
    if (timer !== null) timers.clear(timer);
    timer = null;
    if (wasActive) onEnd();
  }

  function check(): void {
    timer = null;
    const idle = timers.now() - lastSeen;
    if (idle >= OS_DRAG_STALE_MS) finish();
    else timer = timers.set(check, OS_DRAG_STALE_MS - idle);
  }

  function touch(): void {
    lastSeen = timers.now();
    if (timer === null) timer = timers.set(check, OS_DRAG_STALE_MS);
  }

  return {
    enter() {
      depth += 1;
      touch();
    },
    over() {
      // A dragover proves the drag is over the window, even when its
      // enter predates a watchdog reset — re-seat the depth so a later
      // child enter/leave pair can't count down to zero mid-drag.
      if (depth === 0) depth = 1;
      touch();
    },
    leave() {
      if (depth === 0) return;
      depth -= 1;
      if (depth === 0) finish();
    },
    end: finish,
    get active() {
      return depth > 0;
    },
  };
}
