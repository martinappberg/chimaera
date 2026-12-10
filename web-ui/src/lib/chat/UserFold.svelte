<script lang="ts">
  import type { Snippet } from "svelte";
  import { USER_FOLD_LINES, USER_FOLD_SLACK } from "./userFold";

  /**
   * A long message of the user's own, folded to its first lines with one
   * quiet control under them. Whether it is long is measured (lines as they
   * wrap here), before the first paint, so a short message never shows the
   * fold and a long one never flashes whole. The text stays in the DOM
   * while folded: a copy of the whole transcript, and find, still reach it
   * (find opens the message it lands in, through `open`).
   */
  interface Props {
    /** Unfolded. The host keeps it, so a row the transcript's window
     *  unmounts comes back as it was left. */
    open?: boolean;
    children: Snippet;
  }
  let { open = $bindable(false), children }: Props = $props();

  let body = $state<HTMLElement | null>(null);
  let long = $state(false);

  $effect(() => {
    const el = body;
    if (el === null) return;
    const measure = () => {
      const line = parseFloat(getComputedStyle(el).lineHeight);
      if (!(line > 0)) return;
      // scrollHeight is the whole text's height, folded or not.
      long = el.scrollHeight > (USER_FOLD_LINES + USER_FOLD_SLACK) * line + 1;
    };
    measure();
    // A pane resize re-wraps the text.
    const resized = new ResizeObserver(measure);
    resized.observe(el);
    return () => resized.disconnect();
  });
</script>

<div class="fold-body" class:folded={long && !open} bind:this={body} style:--fold-lines={USER_FOLD_LINES}>
  {@render children()}
</div>
{#if long}
  <button type="button" class="fold-toggle" aria-expanded={open} onclick={() => (open = !open)}>
    {open ? "Show less" : "Show more"}
  </button>
{/if}

<style>
  .fold-body.folded {
    max-height: calc(var(--fold-lines) * 1lh);
    overflow: hidden;
    /* The last lines fade out: more follows. A mask, so it holds on any
       bubble background in either theme. */
    -webkit-mask-image: linear-gradient(to bottom, #000 calc(100% - 2lh), transparent);
    mask-image: linear-gradient(to bottom, #000 calc(100% - 2lh), transparent);
  }
  .fold-toggle {
    display: block;
    margin: 4px 0 0;
    padding: 0;
    border: none;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
    transition: color 0.12s ease;
  }
  .fold-toggle:hover {
    color: var(--fg);
  }
  .fold-toggle:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 3px;
  }
  @media (prefers-reduced-motion: reduce) {
    .fold-toggle {
      transition: none;
    }
  }
</style>
