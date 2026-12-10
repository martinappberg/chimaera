<script lang="ts">
  import { handRange, requestChi } from "../shared/reference";
  import { tick } from "svelte";
  import { quotableRange } from "./quoteSelection";

  /**
   * Replying to a transcript selection, in two steps. After the selection, a
   * small round comment button sits just past its end (no text, "Reply to
   * this"); it changes nothing about the selection, so copying, Shift+arrows
   * and the app's reference chord work as before, and typing does nothing
   * new. Clicked (or Enter / Space on it), it opens in place into the reply
   * box: the passage (two lines at most, behind a rule), a one-line "Reply
   * here", the return-key hint. Enter puts the passage's quote tag and the
   * words typed on a new line of this chat's draft (`replyTags.ts`); Enter
   * with nothing typed puts the tag alone.
   *
   * Escape, a press elsewhere or a new selection removes the button; Escape
   * from the box gives the selection back. Both follow the selection as the
   * transcript scrolls, and float on the chat root, never in `.column` (the
   * reading anchor's stack).
   */
  interface Props {
    /** The transcript's rows (`.column`): where a selection can be quoted. */
    column: HTMLElement | null;
    /** The transcript's scroller: the box stays inside its visible box. */
    scroller: HTMLElement | null;
    /** The positioned element the box floats in (the chat root). */
    host: HTMLElement | null;
    /** The selection changed: its text, or null once there is none. */
    onSelection: (text: string | null) => void;
    /** Reply to the passage with what was typed ("" for the tag alone). */
    onReply: (passage: string, typed: string) => void;
    /** Ask the workspace assistant about the passage instead (⌘/Ctrl+Enter);
     *  absent where there is no assistant to ask. */
    onSide?: (passage: string, typed: string, from?: Element) => void;
  }
  let { column, scroller, host, onSelection, onReply, onSide }: Props = $props();

  const WIDTH = 400;
  const sideChord = /Mac|iPhone|iPad/.test(navigator.platform) ? "⌘Enter" : "Ctrl+Enter";
  const GAP = 8;
  const ICON = 26;

  let open = $state<{ text: string; range: Range } | null>(null);
  /** The button became the box. */
  let expanded = $state(false);
  /** Where the button sits; the box opens from the same corner. */
  let pos = $state<{ x: number; y: number } | null>(null);
  let typed = $state("");
  let root = $state<HTMLElement | null>(null);
  let input = $state<HTMLTextAreaElement | null>(null);
  /** A press inside is under way: its focus change is no new selection. */
  let pressing = false;
  /** A drag selection is under way: the button waits for its end. */
  let dragging = false;
  /** The passage the user just dismissed or answered: the same selection,
   *  given back or still standing, shows no button until it changes. */
  let settled: string | null = null;

  const focused = () => root !== null && root.contains(document.activeElement);

  /** Typing into the box takes focus, and with it the page's selection: the
   *  passage stays marked by a highlight of its own while the box has it
   *  (the CSS Custom Highlight API; without it, nothing is marked). */
  // One registry name for every chat view (the CSS names it statically);
  // each view adds and removes only its own range, so two split panes never
  // clear each other's mark.
  const HIGHLIGHT = "chat-reply-passage";
  type RangeSet = { add(r: Range): void; delete(r: Range): boolean; size: number };
  $effect(() => {
    const range = open?.range;
    const registry = typeof CSS !== "undefined" ? (CSS as { highlights?: Map<string, RangeSet> }).highlights : undefined;
    const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => RangeSet }).Highlight;
    if (!expanded || range === undefined || registry === undefined || Highlight === undefined) return;
    const shared = registry.get(HIGHLIGHT) ?? new Highlight();
    shared.add(range);
    registry.set(HIGHLIGHT, shared);
    return () => {
      shared.delete(range);
      if (shared.size === 0 && registry.get(HIGHLIGHT) === shared) registry.delete(HIGHLIGHT);
    };
  });

  function close(): void {
    open = null;
    expanded = false;
    pos = null;
    typed = "";
  }

  /** The button: just past the selection's end, below-right of its last
   *  line (never out in the rows' gutter: that is far from where the user
   *  is looking). The box: under the last line, as wide as fits, from where the
   *  selection ends unless that would run past the rows' right edge. Null
   *  while the selection is scrolled out of view. */
  function place(): void {
    const sel = open;
    if (sel === null || host === null || scroller === null || column === null) return;
    const rects = [...sel.range.getClientRects()].filter((r) => r.width > 0);
    if (rects.length === 0) {
      close();
      return;
    }
    const last = rects[rects.length - 1];
    const first = rects[0];
    const frame = host.getBoundingClientRect();
    const view = scroller.getBoundingClientRect();
    const rows = column.getBoundingClientRect();
    if (last.bottom < view.top || first.top > view.bottom) {
      pos = null;
      return;
    }
    const clamp = (n: number, lo: number, hi: number) => Math.min(Math.max(n, lo), Math.max(lo, hi));
    const width = Math.min(WIDTH, rows.width);
    const height = expanded ? (root?.offsetHeight ?? 84) : ICON;
    const right = Math.min(rows.right, view.right - GAP);
    // The χ (when chi takes side questions) sits beside the icon: one row.
    const pair = onSide !== undefined ? ICON * 2 + 4 : ICON;
    // Where the selection ends, as the file views' chip does: the eye is
    // there, not at the far edge of the rows.
    const x = expanded ? clamp(last.right - ICON, rows.left, right - width) : clamp(last.right + 2, rows.left, right - pair);
    const top = last.bottom + 4;
    const y = clamp(top, view.top + GAP, view.bottom - GAP - height);
    const next = { x: x - frame.left, y: y - frame.top };
    if (pos === null || pos.x !== next.x || pos.y !== next.y) pos = next;
  }

  function sync(): void {
    if (pressing || focused()) return;
    const range = column !== null && !dragging ? quotableRange(column) : null;
    const text = range !== null ? (document.getSelection()?.toString() ?? "") : "";
    if (range === null || text.trim() === "") {
      if (!dragging) {
        settled = null;
        onSelection(null);
        close();
      }
      return;
    }
    onSelection(text);
    if (text === settled) return;
    settled = null;
    if (open?.text !== text) {
      typed = "";
      expanded = false;
    }
    open = { text, range: range.cloneRange() };
    place();
  }

  /** The button opens into the box, focused. */
  async function expand(): Promise<void> {
    if (open === null) return;
    expanded = true;
    await tick();
    place();
    input?.focus({ preventScroll: true });
  }

  function submit(): void {
    if (open === null) return;
    const passage = open.text;
    settled = passage;
    const words = typed.trim();
    close();
    onReply(passage, words);
  }

  /** Gone, and the selection as it was. */
  function dismiss(): void {
    const sel = open;
    if (sel === null) return;
    settled = sel.text;
    const hadFocus = focused();
    close();
    if (hadFocus) {
      const s = document.getSelection();
      s?.removeAllRanges();
      s?.addRange(sel.range);
      scroller?.focus({ preventScroll: true });
    }
  }

  /** The side question: the passage and the words go to the assistant, and
   *  nothing lands in the composer. Needs words: a bare chord does nothing. */
  function side(): void {
    if (open === null || onSide === undefined) return;
    const words = typed.trim();
    if (words === "") return;
    const passage = open.text;
    settled = passage;
    close();
    onSide(passage, words);
  }

  // The field grows with what is typed, up to a few lines, then scrolls.
  $effect(() => {
    void typed;
    const el = input;
    if (el === null) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
    el.style.overflowY = el.scrollHeight > 160 ? "auto" : "hidden";
  });

  function onInputKey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && onSide !== undefined) {
      e.preventDefault();
      side();
    } else if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      submit();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      dismiss();
    }
  }

  $effect(() => {
    const rows = column;
    const view = scroller;
    if (rows === null || view === null) return;
    let frame = 0;
    const reanchor = () => {
      if (frame !== 0 || open === null) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        place();
      });
    };
    const down = (e: PointerEvent) => {
      const inside = root !== null && root.contains(e.target as Node);
      pressing = inside;
      if (inside) return;
      if (open !== null && (expanded || focused())) close();
      if (rows.contains(e.target as Node)) dragging = true;
    };
    const up = () => {
      pressing = false;
      if (!dragging) return;
      dragging = false;
      sync();
    };
    // Escape while only the button shows removes it; the selection stays.
    const key = (e: KeyboardEvent) => {
      if (open === null || expanded || focused() || e.key !== "Escape") return;
      settled = open.text;
      close();
    };
    // A drag that never ends in a pointerup (cancelled by the system, or
    // turned into a drag of the selected text) ends here.
    const cancel = () => {
      pressing = false;
      dragging = false;
    };
    const opts = { capture: true, passive: true } as const;
    const reflow = new ResizeObserver(reanchor);
    reflow.observe(view);
    reflow.observe(rows);
    document.addEventListener("selectionchange", sync);
    document.addEventListener("pointerdown", down, true);
    window.addEventListener("pointerup", up, true);
    window.addEventListener("pointercancel", cancel, true);
    window.addEventListener("dragend", cancel, true);
    document.addEventListener("keydown", key);
    view.addEventListener("scroll", reanchor, opts);
    return () => {
      document.removeEventListener("selectionchange", sync);
      document.removeEventListener("pointerdown", down, true);
      window.removeEventListener("pointerup", up, true);
      window.removeEventListener("pointercancel", cancel, true);
      window.removeEventListener("dragend", cancel, true);
      document.removeEventListener("keydown", key);
      view.removeEventListener("scroll", reanchor, opts);
      reflow.disconnect();
      if (frame !== 0) cancelAnimationFrame(frame);
      onSelection(null);
      close();
    };
  });
</script>

{#if open !== null && !expanded}
  <button
    type="button"
    class="reply-icon"
    class:hidden={pos === null}
    bind:this={root}
    aria-label="Reply to this"
    title="Reply to this"
    style:left={pos !== null ? `${pos.x}px` : undefined}
    style:top={pos !== null ? `${pos.y}px` : undefined}
    onpointerdown={(e) => {
      // Keep the selection: the press must not collapse it.
      e.preventDefault();
    }}
    onclick={() => void expand()}
  >
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"
      ><path
        d="M3 4.5A1.5 1.5 0 0 1 4.5 3h7A1.5 1.5 0 0 1 13 4.5v5A1.5 1.5 0 0 1 11.5 11H7.2L4.6 13.2V11h-.1A1.5 1.5 0 0 1 3 9.5z"
      /></svg
    >
  </button>
  {#if onSide !== undefined}
    <!-- The same passage, taken to chi (the workspace assistant) instead:
         a second small button beside the first. -->
    <button
      type="button"
      class="reply-icon chi"
      class:hidden={pos === null}
      aria-label="Ask kai about this"
      title="Ask kai about this"
      style:left={pos !== null ? `${pos.x + ICON + 4}px` : undefined}
      style:top={pos !== null ? `${pos.y}px` : undefined}
      onpointerdown={(e) => e.preventDefault()}
      onclick={(e) => requestChi(e.currentTarget)}><span aria-hidden="true">χ</span></button
    >
  {/if}
{:else if open !== null}
  <div
    class="reply-pop"
    class:hidden={pos === null}
    role="dialog"
    aria-label="Reply to the selected passage"
    bind:this={root}
    style:left={pos !== null ? `${pos.x}px` : undefined}
    style:top={pos !== null ? `${pos.y}px` : undefined}
    style:width="min({WIDTH}px, calc(100% - {2 * GAP}px))"
  >
    <div class="passage">{open.text.trim()}</div>
    <label class="line">
      <textarea
        bind:this={input}
        bind:value={typed}
        rows="1"
        placeholder="Reply here"
        aria-label="Reply to the selected passage"
        autocomplete="off"
        spellcheck="true"
        onkeydown={onInputKey}
        onblur={() => {
          // Focus left for somewhere outside: the box goes with it.
          queueMicrotask(() => {
            if (open !== null && !focused() && !pressing) close();
          });
        }}
      ></textarea>
      <span
        class="enter"
        title={onSide !== undefined
          ? `Enter adds it to your reply · ${sideChord} asks the assistant instead`
          : "Enter adds it to your reply"}
        aria-hidden="true"
      >
        <svg viewBox="0 0 16 16" width="13" height="13"><path d="M12.5 4v4.5h-8M7 6L4.5 8.5 7 11" /></svg>
      </span>
      {#if onSide !== undefined}
        <!-- Reply is the default (Enter); chi is the other way out. -->
        <button
          type="button"
          class="to-chi"
          title={`Ask kai instead (${sideChord})`}
          aria-label="Ask kai instead"
          onpointerdown={(e) => e.preventDefault()}
          onclick={(e) => {
            const from = e.currentTarget;
            // With or without words: chi takes the passage itself (the
            // page's selection is already gone while this box has focus).
            if (open === null || onSide === undefined) return;
            const passage = open.text;
            const words = typed.trim();
            settled = passage;
            // The box has the keyboard, so the page has no selection left
            // for kai to mark: hand it the passage's own range.
            handRange(open.range.cloneRange());
            close();
            onSide(passage, words, from);
          }}><span aria-hidden="true">χ</span></button
        >
      {/if}
    </label>
  </div>
{/if}

<style>
  :global(::highlight(chat-reply-passage)) {
    background-color: color-mix(in srgb, var(--accent) 22%, transparent);
  }
  .hidden {
    visibility: hidden;
  }
  /* The quiet first step: a small round button with a comment glyph. */
  .reply-icon.chi {
    padding-bottom: 2px;
    font-family: "STIX Two Math", "Cambria Math", "Times New Roman", Georgia, serif;
    font-style: italic;
    font-size: 15px;
    line-height: 1;
  }
  .reply-icon {
    position: absolute;
    z-index: 6;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 26px;
    padding: 0;
    border: 1px solid var(--edge);
    border-radius: 50%;
    background: var(--overlay-bg);
    box-shadow: var(--overlay-shadow);
    color: var(--muted);
    cursor: pointer;
    animation: reply-in 0.12s ease;
    transition: color 0.12s ease;
  }
  .reply-icon:hover {
    color: var(--fg);
  }
  .reply-icon:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .reply-icon path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.3;
    stroke-linejoin: round;
  }
  /* The box it opens into: the overlay surface (the composer's radius),
     growing from the button's corner. */
  .reply-pop {
    position: absolute;
    z-index: 6;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--edge);
    border-radius: var(--composer-radius, 12px);
    background: var(--overlay-bg);
    box-shadow: var(--overlay-shadow);
    font-family: var(--chat-font-family, inherit);
    transform-origin: top left;
    animation: reply-open 0.12s ease;
  }
  .passage {
    padding-left: 9px;
    border-left: 2px solid var(--edge);
    color: var(--muted);
    font-size: var(--text-sm);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .line {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }
  textarea {
    display: block;
    resize: none;
    flex: 1;
    min-width: 0;
    padding: 0;
    border: none;
    outline: none;
    background: none;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-md);
    line-height: 1.5;
  }
  textarea::placeholder {
    color: var(--muted);
  }
  .reply-pop:focus-within {
    border-color: var(--focus-edge, var(--edge));
  }
  .to-chi {
    appearance: none;
    flex: none;
    width: 20px;
    height: 20px;
    margin: 0 -3px 1px -2px;
    padding: 0 0 2px;
    border: 0;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    font-family: "STIX Two Math", "Cambria Math", "Times New Roman", Georgia, serif;
    font-style: italic;
    font-size: 15px;
    line-height: 1;
    cursor: pointer;
  }
  .to-chi:hover {
    color: var(--accent-text);
    background: var(--row-hover);
  }
  .to-chi:focus-visible {
    outline: 2px solid var(--focus-ring);
  }
  .enter {
    display: inline-flex;
    flex: none;
    padding-bottom: 4px;
    color: var(--muted);
  }
  .enter path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.4;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  @keyframes reply-in {
    from {
      opacity: 0;
    }
  }
  @keyframes reply-open {
    from {
      opacity: 0;
      transform: scale(0.96);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .reply-icon,
    .reply-pop {
      animation: none;
      transition: none;
    }
  }
</style>
