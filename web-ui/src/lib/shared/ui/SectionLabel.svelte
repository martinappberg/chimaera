<script lang="ts">
  /**
   * A section's small label row: an optional glyph, the word, a count or a
   * "from …" in regular weight, and a quiet link at the end. The dashboard's
   * sections and `ui/1`'s labelled lists and notes use it.
   */
  import type { Snippet } from "svelte";

  interface Props {
    /** For a container's `aria-labelledby`. */
    id?: string;
    text: string;
    /** A count or a source, in regular weight. */
    sub?: string | null;
    link?: { text: string; title?: string; onclick: () => void } | null;
    glyph?: Snippet;
  }

  let { id = undefined, text, sub = null, link = null, glyph }: Props = $props();
</script>

<div class="sec">
  {#if glyph}<span class="glyph" aria-hidden="true">{@render glyph()}</span>{/if}
  <span {id} class="word">{text}</span>
  {#if sub !== null && sub !== ""}<span class="sub">{sub}</span>{/if}
  {#if link !== null}
    <button class="link" title={link.title} onclick={link.onclick}>{link.text}</button>
  {/if}
</div>

<style>
  .sec {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    padding: 0 2px 7px;
    font-size: var(--text-xs);
    font-weight: 500;
    color: var(--muted);
  }
  .glyph {
    display: inline-flex;
  }
  .sub {
    font-weight: 400;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .link {
    margin-left: auto;
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-weight: 400;
    color: var(--muted);
    text-decoration: underline;
    text-decoration-color: color-mix(in srgb, var(--muted) 50%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
    white-space: nowrap;
  }
  .link:hover {
    color: var(--fg);
  }
  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 2px;
  }
</style>
