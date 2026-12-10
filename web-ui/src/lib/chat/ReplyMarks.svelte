<script lang="ts">
  import { untrack } from "svelte";
  import { findPassageBlock, keepAnchors, passageOf, sessionAnchors, type MarkAnchor } from "./replyMarks";
  import { anchorOf, markRange, passageRange } from "./replyMarksDom";
  import type { ChatBlock } from "./store.svelte";

  /**
   * The passages a draft's reply tags quote, kept marked in the transcript
   * for as long as each tag is in the draft, each with a small × at its end
   * that lets it go (the composer drops the tag, and the mark goes with
   * it). The draft is the one owner: `live` is what its tags stand for, and
   * a mark exists only for one of those, so a send, a deleted tag and a
   * cleared draft all end it.
   *
   * A mark is a `Range` painted by the CSS Custom Highlight API (the
   * message's DOM is never touched). A range dies when the transcript's
   * window unmounts its row, or a streaming reply re-renders it; a dead one
   * is found again by where it was made and its words (`replyMarks.ts`)
   * once its row is mounted. The × floats on the chat root, never in
   * `.column` (the reading anchor's stack).
   *
   * Also the brief mark a sent quote tag's way back leaves (`flash`).
   */
  interface Props {
    sessionId: string;
    /** The transcript's rows (`.column`). */
    column: HTMLElement | null;
    /** The transcript's scroller: a × shows only inside its visible box. */
    scroller: HTMLElement | null;
    /** The positioned element the × floats in (the chat root). */
    host: HTMLElement | null;
    /** What the draft's quote tags stand for (each tag's whole text); null
     *  until the composer has said, and where marks are not kept. */
    live: readonly string[] | null;
    /** The conversation, for a mark with no memory of where it was made. */
    blocks: () => readonly ChatBlock[];
    /** The × was pressed: take this tag out of the draft. */
    onDrop: (whole: string) => void;
  }
  let { sessionId, column, scroller, host, live, blocks, onDrop }: Props = $props();

  const SIZE = 16;
  /** How long a way back keeps its passage marked. */
  const FLASH_MS = 1800;

  /** The live marks, by the tag's whole text. Not reactive: the highlight
   *  registry is the picture, `spots` the ×s. */
  const marks = new Map<string, { range: Range; unmark: () => void }>();
  /** Where each × sits, in the host's box; none for a mark out of view. */
  let spots = $state.raw<{ whole: string; x: number; y: number }[]>([]);
  /** A mark with no anchor was looked for in this many blocks, in vain. */
  const sought = new Map<string, number>();
  let frame = 0;

  const alive = (range: Range) =>
    !range.collapsed && range.startContainer.isConnected && column !== null && column.contains(range.startContainer);

  /** The reply box made a tag for the passage in `range`: mark it now (the
   *  composer names the tag in `live` in the same task), and remember where. */
  export function add(whole: string, range: Range): void {
    const anchor = anchorOf(range);
    if (anchor !== null) sessionAnchors(sessionId).set(whole, anchor);
    marks.get(whole)?.unmark();
    const own = range.cloneRange();
    marks.set(whole, { range: own, unmark: markRange(own) });
  }

  /** Mark `passage` in `row` for a moment, and answer its range (null when
   *  the row does not hold it). */
  export function flash(row: HTMLElement, passage: string): Range | null {
    const range = passageRange(row, passage, 0);
    if (range === null) return null;
    const unmark = markRange(range);
    const timer = setTimeout(() => {
      flashes.delete(timer);
      unmark();
    }, FLASH_MS);
    flashes.set(timer, unmark);
    return range;
  }
  const flashes = new Map<ReturnType<typeof setTimeout>, () => void>();

  function anchorFor(whole: string): MarkAnchor | null {
    const known = sessionAnchors(sessionId).get(whole);
    if (known !== undefined) return known;
    // No memory of where (a reload, the reference chord): by its words,
    // looked for again only once the conversation has grown.
    const all = blocks();
    if (sought.get(whole) === all.length) return null;
    const uid = findPassageBlock(all, passageOf(whole), all.length);
    if (uid === null) {
      sought.set(whole, all.length);
      return null;
    }
    const anchor = { uid, at: 0 };
    sessionAnchors(sessionId).set(whole, anchor);
    return anchor;
  }

  /** Every tag's passage marked where its row is mounted; nothing else. */
  function refresh(): void {
    const wholes = live ?? [];
    for (const [whole, mark] of marks) {
      if (wholes.includes(whole)) continue;
      mark.unmark();
      marks.delete(whole);
      sought.delete(whole);
    }
    if (column !== null) {
      for (const whole of wholes) {
        const mark = marks.get(whole);
        if (mark !== undefined && alive(mark.range)) continue;
        mark?.unmark();
        marks.delete(whole);
        const anchor = anchorFor(whole);
        if (anchor === null) continue;
        const row = column.querySelector<HTMLElement>(`[data-block-uid="${anchor.uid}"]`);
        const range = row !== null ? passageRange(row, passageOf(whole), anchor.at) : null;
        if (range !== null) marks.set(whole, { range, unmark: markRange(range) });
      }
    }
    place();
  }

  /** Each ×: over the top-right corner of its passage's last line, where
   *  the mark ends, while that corner is inside the transcript's view. */
  function place(): void {
    if (host === null || scroller === null || marks.size === 0) {
      if (spots.length > 0) spots = [];
      return;
    }
    const frameBox = host.getBoundingClientRect();
    const view = scroller.getBoundingClientRect();
    const next: typeof spots = [];
    for (const [whole, { range }] of marks) {
      if (!alive(range)) continue;
      let last: DOMRect | null = null;
      for (const rect of range.getClientRects()) if (rect.width > 0) last = rect;
      if (last === null) continue;
      // Centred on the mark's end and mostly above the line: the words
      // that follow stay readable.
      const x = Math.min(last.right - SIZE / 2, view.right - SIZE - 2);
      const y = last.top - SIZE + 4;
      if (y < view.top || y + SIZE > view.bottom) continue;
      next.push({ whole, x: Math.round(x - frameBox.left), y: Math.round(y - frameBox.top) });
    }
    const same = next.length === spots.length && next.every((s, i) => s.whole === spots[i].whole && s.x === spots[i].x && s.y === spots[i].y);
    if (!same) spots = next;
  }

  function schedule(work: () => void): void {
    if (frame !== 0) return;
    frame = requestAnimationFrame(() => {
      frame = 0;
      work();
    });
  }

  // The draft's tags changed (or the rows' element arrived): the marks follow.
  $effect(() => {
    if (live !== null) keepAnchors(sessionId, live);
    void column;
    void scroller;
    void host;
    // `refresh` reads and writes `spots`: not this effect's business.
    untrack(refresh);
  });

  // While there is something to mark: rows mounting, unmounting and
  // re-rendering revive or drop ranges; scrolling and reflow move the ×s.
  const watching = $derived((live?.length ?? 0) > 0);
  $effect(() => {
    const rows = column;
    const view = scroller;
    if (!watching || rows === null || view === null) return;
    const changed = new MutationObserver(() => schedule(refresh));
    changed.observe(rows, { childList: true, subtree: true, characterData: true });
    const moved = () => schedule(refresh);
    const reflow = new ResizeObserver(moved);
    reflow.observe(view);
    reflow.observe(rows);
    const opts = { capture: true, passive: true } as const;
    view.addEventListener("scroll", moved, opts);
    return () => {
      changed.disconnect();
      reflow.disconnect();
      view.removeEventListener("scroll", moved, opts);
    };
  });

  $effect(() => () => {
    if (frame !== 0) cancelAnimationFrame(frame);
    for (const mark of marks.values()) mark.unmark();
    marks.clear();
    for (const [timer, unmark] of flashes) {
      clearTimeout(timer);
      unmark();
    }
    flashes.clear();
  });
</script>

{#each spots as spot (spot.whole)}
  <button
    type="button"
    class="drop"
    aria-label="Remove this passage from your reply"
    title="Remove from your reply"
    style:left={`${spot.x}px`}
    style:top={`${spot.y}px`}
    onpointerdown={(e) => {
      // The composer keeps the keyboard, and the page its selection.
      e.preventDefault();
    }}
    onclick={() => onDrop(spot.whole)}
  >
    <svg viewBox="0 0 16 16" width="8" height="8" aria-hidden="true"><path d="M3.5 3.5l9 9M12.5 3.5l-9 9" /></svg>
  </button>
{/each}

<style>
  /* Small and quiet: it sits on the text, so it must not shout. */
  .drop {
    position: absolute;
    z-index: 5;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: 1px solid var(--edge);
    border-radius: 50%;
    background: var(--overlay-bg);
    color: var(--muted);
    cursor: pointer;
    animation: drop-in 0.12s ease;
    transition: color 0.12s ease;
  }
  .drop:hover {
    color: var(--fg);
  }
  .drop:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .drop path {
    fill: none;
    stroke: currentColor;
    stroke-width: 2;
    stroke-linecap: round;
  }
  @keyframes drop-in {
    from {
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .drop {
      animation: none;
      transition: none;
    }
  }
</style>
