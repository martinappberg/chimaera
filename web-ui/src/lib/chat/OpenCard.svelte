<script lang="ts">
  import { untrack } from "svelte";
  import Chevron from "../shared/Chevron.svelte";
  import OpenGlyph from "./OpenGlyph.svelte";
  import { fold } from "./motion";
  import OpenItemRow, { openRowGroup } from "./OpenItemRow.svelte";
  import { openItemKey, openSummary, type OpenItem } from "./openItems";

  /**
   * The agent's open items, pinned above the composer: what it decided for
   * the user and left open while it keeps working. Notes, never a prompt —
   * so the card stays folded to one line until the user opens it (it never
   * opens itself or takes focus), and a user's toggle holds until the list
   * empties. Opened, one row per item; one row's explanation at a time.
   */
  interface Props {
    items: OpenItem[];
    /** False while the retained owner is hidden (no entrance motion). */
    visible?: boolean;
    /** The work strip owns the heading and disclosure. */
    embedded?: boolean;
    /** A read-only view (a subagent's): no Reply. */
    readOnly?: boolean;
    onReply: (item: OpenItem) => void;
    /** Reply to every item at once (the unfolded heading's "Reply to all"). */
    onReplyAll?: (items: OpenItem[]) => void;
    onJump: (item: OpenItem, which: "first" | "latest") => void;
    jumpDisabledReason?: (item: OpenItem, which: "first" | "latest") => string | null;
    /** Whether an item's end-of-answer block exists (the row's "more"). */
    hasBlock?: (item: OpenItem) => boolean;
    /** Bumped to unfold the card (a turn's "N more still open from
     *  earlier"); a value it mounts with does nothing. */
    showRequest?: number;
  }
  let { items, visible = true, embedded = false, readOnly = false, onReply, onReplyAll, onJump, jumpDisabledReason, hasBlock, showRequest = 0 }: Props =
    $props();

  openRowGroup();

  let userOpen = $state(false);
  // A list that empties ends the user's choice: the next list starts folded.
  $effect(() => {
    if (items.length === 0) userOpen = false;
  });
  let seenRequest = untrack(() => showRequest);
  $effect(() => {
    if (showRequest === seenRequest) return;
    seenRequest = showRequest;
    userOpen = true;
  });
  const folded = $derived(!embedded && !userOpen);
  const summary = $derived(openSummary(items));
  const toggleLabel = $derived(folded ? "show open items" : "collapse open items");
</script>

<section
  class="open-card quiet-scrollbar"
  class:pinned-card={!embedded}
  class:visible
  class:folded
  class:embedded
  aria-label="Open"
>
  {#if !embedded}
    <div class="head">
      <button
        type="button"
        class="heading"
        aria-expanded={!folded}
        aria-label="{toggleLabel} ({items.length})"
        title={folded ? `${toggleLabel} · ${summary}` : toggleLabel}
        onclick={() => (userOpen = folded)}
      >
        <span class="glyph"><OpenGlyph /></span>
        <span class="kind">Open</span>
        {#if folded}
          <span class="summary">{summary}</span>
          <span class="count">{items.length}</span>
        {:else}
          <span class="count">{items.length}</span>
          <span class="summary"></span>
        {/if}
        <Chevron open={!folded} />
      </button>
      {#if !folded && !readOnly && onReplyAll && items.length > 1}
        <!-- Beside the fold control, over the heading's empty middle: the
             heading stays one toggle and nothing in it moves. -->
        <button type="button" class="reply-all" onclick={() => onReplyAll?.(items)}>Reply to all</button>
      {/if}
    </div>
  {/if}
  {#if !folded}
    <div class="rows" transition:fold>
      {#each items as item (openItemKey(item))}
        <OpenItemRow
          {item}
          onReply={readOnly ? null : () => onReply(item)}
          onJump={(which) => onJump(item, which)}
          jumpDisabledReason={(which) => jumpDisabledReason?.(item, which) ?? null}
          moreTarget={hasBlock ? hasBlock(item) : null}
        />
      {/each}
      {#if embedded && !readOnly && onReplyAll && items.length > 1}
        <!-- The work strip owns the heading: Reply to all closes the rows. -->
        <div class="all">
          <button type="button" class="reply-all" onclick={() => onReplyAll?.(items)}>Reply to all</button>
        </div>
      {/if}
    </div>
  {/if}
</section>

<style>
  /* Chrome (edge, radius, tint, entrance) is the shared .pinned-card recipe
     in app.css. The rows are in the transcript's own type; the card grows
     with them, up to half the chat pane, past which the CARD scrolls as a
     whole — never a small box inside it. */
  .open-card {
    display: flex;
    flex-direction: column;
    font-size: var(--text-sm);
    line-height: 1.45;
    --open-row-font-size: var(--chat-font-size, var(--text-md));
    --open-row-line-height: var(--chat-line-height, 1.5);
  }
  .open-card.pinned-card:not(.folded) {
    max-height: 50%;
    overflow-y: auto;
  }
  .head {
    position: relative;
    flex: none;
  }
  .heading {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
    padding: 6px 11px;
    background: none;
    border: none;
    border-radius: var(--radius-card);
    color: var(--muted);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .open-card:not(.folded) .heading {
    padding: 8px 14px 4px;
    font-size: var(--text-xs);
  }
  .heading:hover,
  .heading:focus-visible {
    color: var(--fg);
  }
  .folded .heading:hover,
  .folded .heading:focus-visible {
    background: var(--hover-tint);
  }
  .heading:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .glyph {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    height: 14px;
  }
  .glyph,
  .kind,
  .count {
    flex: none;
  }
  .kind {
    font-size: var(--text-xs);
    font-weight: 500;
  }
  .summary {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .count {
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
  }
  .rows {
    display: flex;
    flex-direction: column;
    min-width: 0;
    padding: 0 14px 6px;
  }
  .embedded .rows {
    padding: 0 8px;
  }
  .head .reply-all {
    position: absolute;
    top: calc(50% + 2px);
    right: 36px;
    transform: translateY(-50%);
  }
  .all {
    display: flex;
    justify-content: flex-end;
    padding: 4px 0 2px;
  }
  .reply-all {
    padding: 0;
    border: none;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .reply-all:hover {
    color: var(--fg);
    text-decoration-style: solid;
  }
  .reply-all:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 2px;
  }
</style>
