/** One history page and the maximum steady-state transcript DOM window. */
export const TRANSCRIPT_PAGE = 64;
export const TRANSCRIPT_WINDOW = TRANSCRIPT_PAGE * 3;

/**
 * All ranges here are the reducer's ARRAY coordinates. Virtual coordinates
 * (array index + the store's `trimmedCount` at save time — a position among
 * every block ever appended) exist only in SAVED cursors, where the cap's
 * front-splices can't move them; {@link restoreVirtualWindow} converts back
 * at the restore boundary, and {@link trimShift} keeps a mounted view's array
 * range naming the same rows across a trim.
 */
export interface TranscriptWindow {
  start: number;
  end: number;
}

function boundedTotal(total: number): number {
  return Math.max(0, Math.floor(total));
}

/** The newest page shown after initial hydration or a jump to live activity. */
export function tailWindow(total: number): TranscriptWindow {
  const end = boundedTotal(total);
  return { start: Math.max(0, end - TRANSCRIPT_PAGE), end };
}

/**
 * Keep an already-rendered live tail current without snapping back to a
 * one-page window for every event. New blocks append at the bottom; only the
 * oldest DOM is discarded once the steady-state ceiling is reached.
 */
export function advanceTailWindow(
  current: TranscriptWindow,
  total: number,
): TranscriptWindow {
  const end = boundedTotal(total);
  const start = Math.max(0, Math.min(Math.floor(current.start), end));
  return { start: Math.max(start, end - TRANSCRIPT_WINDOW), end };
}

/**
 * Repair a persisted absolute range against a reducer that may have compacted
 * while the view was unmounted. An entirely stale range falls back to a window
 * ending at the current tail instead of restoring an empty transcript.
 */
export function restoreWindow(saved: TranscriptWindow, total: number): TranscriptWindow {
  const bounded = boundedTotal(total);
  const width = Math.min(
    TRANSCRIPT_WINDOW,
    Math.max(0, Math.floor(saved.end) - Math.floor(saved.start)),
  );
  const end = Math.max(0, Math.min(Math.floor(saved.end), bounded));
  let start = Math.max(0, Math.min(Math.floor(saved.start), end));
  if (start === end && width > 0) start = Math.max(0, end - width);
  if (end - start > TRANSCRIPT_WINDOW) start = end - TRANSCRIPT_WINDOW;
  return { start, end };
}

/**
 * Convert a window saved in virtual coordinates back to array coordinates
 * against the reducer's current trim count and length. Null when nothing of
 * the saved range survives — every row it covered was trimmed away, or a
 * reset/rewind left it beyond the transcript — so the caller falls back to
 * the tail rather than restoring an empty window.
 */
export function toArrayCoords(
  saved: TranscriptWindow,
  trimmedCount: number,
  total: number,
): TranscriptWindow | null {
  const bounded = boundedTotal(total);
  const end = Math.min(Math.floor(saved.end) - Math.floor(trimmedCount), bounded);
  const start = Math.min(Math.max(0, Math.floor(saved.start) - Math.floor(trimmedCount)), bounded);
  if (end <= start) return null;
  return { start, end };
}

/**
 * The ONE stale-cursor policy for restoring a pool-saved virtual window:
 * convert, repair against the current total, and floor the result to a full
 * page — a window straddling the trim point can survive as a 1-2 row sliver,
 * which the no-IntersectionObserver fallback path could never page out of.
 * Null means nothing survives; the caller falls back to the tail (and should
 * discard the saved scroll position with it).
 */
export function restoreVirtualWindow(
  saved: TranscriptWindow,
  trimmedCount: number,
  total: number,
): TranscriptWindow | null {
  const converted = toArrayCoords(saved, trimmedCount, total);
  if (converted === null) return null;
  const repaired = restoreWindow(converted, total);
  if (repaired.end - repaired.start >= TRANSCRIPT_PAGE) return repaired;
  const bounded = boundedTotal(total);
  const end = Math.min(bounded, repaired.start + TRANSCRIPT_PAGE);
  return { start: Math.max(0, end - TRANSCRIPT_PAGE), end };
}

/**
 * Shift a mounted view's array range across a reducer trim of `trimDelta`
 * rows so it keeps naming the same surviving rows. `lost` is how many of the
 * range's own leading rows were trimmed away (the rendered slice must drop
 * exactly that many to stay aligned). Null when the whole range was trimmed —
 * the mounted mirror of {@link restoreVirtualWindow}'s null: fall back to the
 * tail.
 */
export function trimShift(
  current: TranscriptWindow,
  trimDelta: number,
): { window: TranscriptWindow; lost: number } | null {
  const delta = Math.max(0, Math.floor(trimDelta));
  const end = Math.floor(current.end) - delta;
  if (end <= 0) return null;
  const start = Math.max(0, Math.floor(current.start) - delta);
  const lost = Math.min(Math.floor(current.end), Math.max(0, delta - Math.floor(current.start)));
  return { window: { start, end }, lost };
}

export interface PagePlan {
  /** One-tick range used to measure the content being added at an edge. */
  expanded: TranscriptWindow;
  /** Steady-state range after far-away DOM is discarded. */
  settled: TranscriptWindow;
}

export interface AutoEarlierPagePlan extends PagePlan {
  /** Keep rendering and following the live tail while a short viewport fills. */
  preserveTail: boolean;
}

/** Prepend one page, then discard the farthest newer page past the cap. */
export function pageEarlier(current: TranscriptWindow, total: number): PagePlan {
  const end = Math.min(current.end, boundedTotal(total));
  const start = Math.max(0, current.start - TRANSCRIPT_PAGE);
  const expanded = { start, end };
  const settled =
    end - start > TRANSCRIPT_WINDOW ? { start, end: start + TRANSCRIPT_WINDOW } : expanded;
  return { expanded, settled };
}

/**
 * Plan an observer-driven earlier page. A visible sentinel can mean either
 * that the reader scrolled upward or that a short live tail has not filled
 * the viewport yet. The latter may grow backward without suspending follow,
 * but stops at the DOM cap instead of silently paging away from the live edge.
 */
export function autoPageEarlier(
  current: TranscriptWindow,
  total: number,
  atBottom: boolean,
): AutoEarlierPagePlan | null {
  const bounded = boundedTotal(total);
  const plan = pageEarlier(current, bounded);
  const atLiveTail = atBottom && current.end >= bounded;
  if (!atLiveTail) return { ...plan, preserveTail: false };
  if (plan.settled.end < bounded) return null;
  return { ...plan, preserveTail: true };
}

/** Append one page, then discard the farthest older page past the cap. */
export function pageLater(current: TranscriptWindow, total: number): PagePlan {
  const end = Math.min(boundedTotal(total), current.end + TRANSCRIPT_PAGE);
  const start = Math.max(0, Math.min(current.start, end));
  const expanded = { start, end };
  const settled =
    end - start > TRANSCRIPT_WINDOW ? { start: end - TRANSCRIPT_WINDOW, end } : expanded;
  return { expanded, settled };
}

/**
 * A page's settled range, widened so it keeps every row in `reach` (the
 * mounted rows near the reader — `readingAnchor.ts` `rowsInReach`). The cap
 * counts blocks, but a settled activity fold is one short line however many
 * tool calls it holds, so 192 blocks of an agent's tool-heavy history can be
 * only a few screens tall. Discarding by count alone then unmounts the row
 * being read, or pulls the discarded edge within reach — whose sentinel
 * pages it straight back in, re-rendering a page (and reloading its
 * previews) every frame of a fling. Never wider than the expanded range.
 */
export function keepInReach(plan: PagePlan, reach: TranscriptWindow | null): TranscriptWindow {
  if (reach === null) return plan.settled;
  return {
    start: Math.max(plan.expanded.start, Math.min(plan.settled.start, reach.start)),
    end: Math.min(plan.expanded.end, Math.max(plan.settled.end, reach.end)),
  };
}

/**
 * How far ahead of the viewport, in viewport heights, the next page mounts
 * while the reader scrolls through history — far enough that a fling never
 * reaches the rendered edge (and stops dead against it) before the page exists.
 */
export const PREFETCH_VIEWPORTS = 2;

/**
 * Which page, if any, a reader scrolling in `direction` (-1 up, +1 down)
 * needs next. `above` is how far the rendered rows extend above the viewport
 * top (negative once the viewport is inside the spacer), `below` how far they
 * extend past its bottom. Only the direction of travel prefetches: a window
 * short enough to sit within reach of both edges must not ping-pong.
 */
export function prefetchPage(
  edges: { above: number; below: number; viewport: number },
  current: TranscriptWindow,
  total: number,
  direction: -1 | 1,
): "earlier" | "later" | null {
  const reach = Math.max(0, edges.viewport) * PREFETCH_VIEWPORTS;
  if (direction < 0 && current.start > 0 && edges.above < reach) return "earlier";
  if (direction > 0 && current.end < boundedTotal(total) && edges.below < reach) return "later";
  return null;
}

/*
 * The history spacer. WebKit has no native scroll anchoring, and its
 * scrolling thread owns the position during a gesture: a `scrollTop` write
 * that corrects for rows mounted above the viewport lands behind the
 * fling's own updates and snaps back for a frame or two (measured with real
 * momentum wheel events — any main-thread render during the fling is enough).
 * So above-viewport height changes are absorbed by a blank spacer ahead of
 * the window instead: it shrinks by exactly what was mounted, the content
 * above the reader keeps its total height, and the scroll position never
 * needs rewriting mid-gesture. It stands in for all the unmounted earlier
 * history, so continuous flinging never runs it dry, and it may go NEGATIVE
 * when an estimate falls short (the column is pulled up past the scroll
 * origin; those rows are unreachable, like the old rendered edge, until the
 * next idle moment re-sizes it with one compensating write).
 */

/** Hard ceiling on the estimate, far below any engine's layout limit. */
const SPACER_MAX_PX = 4_000_000;

/** The spacer height standing in for the unmounted earlier history: its
 *  modelled weight (heightModel.ts) at the rendered window's measured px per
 *  unit. */
export function spacerTarget(earlierWeight: number, pxPerWeight: number): number {
  if (!(earlierWeight > 0) || !(pxPerWeight > 0)) return 0;
  return Math.min(SPACER_MAX_PX, Math.round(earlierWeight * pxPerWeight));
}

/** The one-page window a far jump (a scrollbar drag deep into the spacer)
 *  mounts around `index`, with a little context above it. */
export function pageAround(index: number, total: number): TranscriptWindow {
  const bounded = boundedTotal(total);
  const start = Math.max(0, Math.min(Math.floor(index) - 16, bounded - TRANSCRIPT_PAGE));
  return { start, end: Math.min(bounded, start + TRANSCRIPT_PAGE) };
}

/** Whether an idle moment should re-size the spacer: blank space left above
 *  a fully mounted history, rows pulled past the scroll origin, or an
 *  estimate that has drifted far enough to starve (or bloat) the next page.
 *  Every re-size moves the scrollbar thumb, and an estimate is only ever
 *  roughly right, so smaller drifts wait (the blank an overestimate leaves
 *  above the first message is taken as the reader reaches it — ChatView
 *  `holdTopEdge`). */
export function spacerNeedsRebalance(current: number, target: number): boolean {
  if (current < 0) return true;
  if (target <= 0) return current > 0;
  // An empty spacer under a real target starves the next page (it drives
  // the spacer negative, rows past the scroll origin) however small.
  if (current > 0 && Math.abs(current - target) < 200) return false;
  return current < target * 0.75 || current > target * 1.5;
}

/** Whether a short followed tail may zero its history spacer. Only true while
 *  the top sentinel can still grow backward without dropping the live tail:
 *  once a folded tool-heavy tail reaches `TRANSCRIPT_WINDOW` with earlier
 *  history above it (`autoPageEarlier === null`), zeroing the spacer removes
 *  all scroll room above the window and locks the reader out of scrolling up. */
export function spacerZeroForTailFill(
  current: TranscriptWindow,
  total: number,
  atBottom: boolean,
): boolean {
  return atBottom && autoPageEarlier(current, total, true) !== null;
}

export interface ScrollFollowState {
  atBottom: boolean;
  atLiveEdge: boolean;
  /** `el.scrollHeight - el.scrollTop - el.clientHeight` */
  distanceFromEnd: number;
  top: number;
  moved: boolean;
  up: boolean;
  byReader: boolean;
  running: boolean;
  hasEarlier: boolean;
}

/** Bottom-following verdict for a scroll event. A reader scrolling upward
 *  deliberately breaks follow immediately rather than fighting the 40px
 *  `nearEnd` re-attach band (which otherwise snaps gentle upward trackpad
 *  scrolls back down during streaming and deadlocks short-overflow windows). */
export function followAfterScroll(s: ScrollFollowState): { atBottom: boolean; held: boolean } {
  const nearEnd = s.distanceFromEnd < 40;
  const leaving = s.up && s.byReader && (s.distanceFromEnd > 2 || (s.top <= 0 && s.hasEarlier));
  if (leaving) return { atBottom: false, held: false };
  // A pinned follower holds during active streaming (and ChatView's brief
  // post-turn settle window) against non-reader layout shrinks and WebKit
  // echoes, without trapping idle scrollbar drags or Shift+Tab focus scrolls.
  const held = s.atBottom && !nearEnd && (!s.moved || (s.up && !s.byReader && s.running));
  return { atBottom: s.atLiveEdge && (nearEnd || held), held };
}
