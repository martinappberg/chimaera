<script lang="ts">
  import Chevron from "../shared/Chevron.svelte";
  import OpenGlyph from "./OpenGlyph.svelte";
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
    onJump: (item: OpenItem, which: "first" | "latest") => void;
    jumpDisabledReason?: (item: OpenItem, which: "first" | "latest") => string | null;
  }
  let { items, visible = true, embedded = false, readOnly = false, onReply, onJump, jumpDisabledReason }: Props =
    $props();

  openRowGroup();

  let userOpen = $state(false);
  // A list that empties ends the user's choice: the next list starts folded.
  $effect(() => {
    if (items.length === 0) userOpen = false;
  });
  const folded = $derived(!embedded && !userOpen);
  const summary = $derived(openSummary(items));
  const toggleLabel = $derived(folded ? "show open items" : "collapse open items");
</script>

<section class="open-card" class:pinned-card={!embedded} class:visible class:folded aria-label="Open">
  {#if !embedded}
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
      <span class="summary">{folded ? summary : ""}</span>
      <span class="count">{items.length}</span>
      <Chevron open={!folded} />
    </button>
  {/if}
  {#if !folded}
    <div class="rows quiet-scrollbar" class:embedded>
      {#each items as item (openItemKey(item))}
        <OpenItemRow
          {item}
          onReply={readOnly ? null : () => onReply(item)}
          onJump={(which) => onJump(item, which)}
          jumpDisabledReason={(which) => jumpDisabledReason?.(item, which) ?? null}
        />
      {/each}
    </div>
  {/if}
</section>

<style>
  /* Chrome (edge, radius, tint, entrance) is the shared .pinned-card recipe
     in app.css; this is the card's own layout, PlanCard's heading. */
  .open-card {
    display: flex;
    flex-direction: column;
    font-size: var(--text-sm);
    line-height: 1.45;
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
  .heading:hover,
  .heading:focus-visible {
    color: var(--fg);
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
    padding: 2px 3px 4px;
    /* Five items at most, but an opened explanation can run long: the
       card scrolls inside itself rather than push the chat away. */
    max-height: min(260px, 40vh);
    overflow-y: auto;
  }
  .rows.embedded {
    padding: 0;
    max-height: none;
    overflow: visible;
  }
</style>
