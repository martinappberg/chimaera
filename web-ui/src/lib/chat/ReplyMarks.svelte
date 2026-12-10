<script lang="ts">
  import { untrack } from "svelte";
  import { findPassageBlock, keepAnchors, passageOf, quotesFrom, sessionAnchors, watchQuotes, type MarkAnchor } from "./replyMarks";
  import { anchorOf, markRange, passageRange } from "./replyMarksDom";
  import type { ChatBlock } from "./store.svelte";

  /**
   * The passages that drafts' reply tags quote from this transcript, kept
   * marked for as long as each tag is in its draft. Nothing sits on the
   * marked text: a passage is let go by taking its tag out of the draft.
   * The drafts are the one owner: every mounted composer tells
   * what its tags quote and from which session (`replyMarks.ts`
   * `publishQuotes`), and a mark exists only for one of those, so a send, a
   * deleted tag and a cleared draft all end it. The draft need not be this
   * chat's: a passage handed to kai's docked composer is marked here, where
   * it was selected.
   *
   * A mark is a `Range` painted by the CSS Custom Highlight API (the
   * message's DOM is never touched). A range dies when the transcript's
   * window unmounts its row, or a streaming reply re-renders it; a dead one
   * is found again by where it was made and its words (`replyMarks.ts`)
   * once its row is mounted.
   *
   * Also the brief mark a sent quote tag's way back leaves (`flash`).
   */
  interface Props {
    sessionId: string;
    /** The transcript's rows (`.column`). */
    column: HTMLElement | null;
    /** This view's own composer has told what its draft quotes: only then
     *  is a remembered anchor with no tag known to be stale. */
    ready: boolean;
    /** The conversation, for a mark with no memory of where it was made. */
    blocks: () => readonly ChatBlock[];
  }
  let { sessionId, column, ready, blocks }: Props = $props();

  /** What the window's drafts quote from this session's transcript. */
  let live = $state.raw<string[]>([]);
  $effect(() => {
    const id = sessionId;
    const read = () => {
      live = quotesFrom(id);
    };
    read();
    return watchQuotes(read);
  });

  /** How long a way back keeps its passage marked. */
  const FLASH_MS = 1800;

  /** The live marks, by the tag's whole text. Not reactive: the highlight
   *  registry is the picture. */
  const marks = new Map<string, { range: Range; unmark: () => void }>();
  /** A mark with no anchor was looked for in this many blocks, in vain. */
  const sought = new Map<string, number>();
  let frame = 0;

  const alive = (range: Range) =>
    !range.collapsed && range.startContainer.isConnected && column !== null && column.contains(range.startContainer);

  /** The reply box made a tag for the passage in `range`: mark it now (the
   *  composer publishes the tag in the same task), and remember where. */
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
    const wholes = live;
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
    if (ready) keepAnchors(sessionId, live);
    void column;
    untrack(refresh);
  });

  // While there is something to mark: rows mounting, unmounting and
  // re-rendering revive or drop ranges.
  const watching = $derived(live.length > 0);
  $effect(() => {
    const rows = column;
    if (!watching || rows === null) return;
    const changed = new MutationObserver(() => schedule(refresh));
    changed.observe(rows, { childList: true, subtree: true, characterData: true });
    return () => changed.disconnect();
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
