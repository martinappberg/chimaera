<script lang="ts">
  /**
   * One line of a dashboard list: a leading mark, the text (it truncates —
   * a row is one line, hover or not), trailing meta. A button when it opens
   * something. Text arrives as a snippet so each section decides how agent
   * text is rendered (plain, or through inlineMarkdown).
   */
  import type { Snippet } from "svelte";

  interface Props {
    onclick?: () => void;
    title?: string;
    /** Bold text (an unread agent, as the rail does). */
    strong?: boolean;
    /** A quieter, shorter row ("N more"). */
    quiet?: boolean;
    lead?: Snippet;
    children: Snippet;
    tail?: Snippet;
  }

  let { onclick, title, strong = false, quiet = false, lead, children, tail }: Props = $props();
</script>

<svelte:element this={onclick !== undefined ? "button" : "div"} class="row" class:quiet {title} {onclick} role={onclick !== undefined ? "button" : undefined}>
  {#if lead}<span class="lead">{@render lead()}</span>{/if}
  <span class="text" class:strong>{@render children()}</span>
  {#if tail}<span class="tail">{@render tail()}</span>{/if}
</svelte:element>

<style>
  .row {
    display: flex;
    align-items: center;
    /* A list can retune the geometry so its rows line up with rows drawn
       by another component (Open, beside chat/OpenItemRow). */
    gap: var(--dash-row-gap, 9px);
    min-width: 0;
    width: 100%;
    min-height: var(--dash-row-height, 36px);
    padding: 0 var(--dash-row-pad, 11px);
    border: none;
    background: none;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-sm);
    text-align: left;
  }
  button.row {
    cursor: pointer;
    transition: background-color 0.12s ease;
  }
  button.row:hover {
    background: var(--row-hover);
  }
  button.row:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .row.quiet {
    min-height: var(--dash-row-quiet-height, 28px);
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .lead {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--dash-row-lead, 14px);
    color: var(--muted);
  }
  .text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .text.strong {
    font-weight: 600;
  }
  .text :global(code) {
    font-family: var(--mono);
    font-size: 0.92em;
  }
  .tail {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
  }
</style>
