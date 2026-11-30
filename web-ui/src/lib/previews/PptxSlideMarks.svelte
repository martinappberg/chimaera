<!--
  A thumbnail's marks: one for a transition (Morph has its own) and one for
  builds, with the number of clicks. Pictures only: what they mean is the
  thumbnail's tooltip and its accessible name (`marksTitle`). Laid over the
  thumbnail's corner, so a mark never changes its size or the strip's layout.
-->
<script lang="ts">
  import type { SlideMarks } from "./pptxTimelineRows";

  let { marks }: { marks: SlideMarks } = $props();

  const builds = $derived(marks.effects > 0 || marks.interactive > 0);
</script>

{#if marks.transition !== null || builds}
  <span class="marks" aria-hidden="true">
    {#if marks.transition !== null}
      {#if marks.morph}
        <!-- One shape becoming another. -->
        <svg class="mark" viewBox="0 0 20 12" width="15" height="9" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"><rect x="1" y="2" width="8" height="8" rx="0.8" fill="currentColor" stroke="none" /><circle cx="15" cy="6" r="3.9" /></svg>
      {:else}
        <svg class="mark" viewBox="0 0 16 16" width="9" height="9" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round"><rect x="2.4" y="2.4" width="8" height="8" rx="1.2" /><path d="M13.6 6v6.4a1.2 1.2 0 0 1-1.2 1.2H6" stroke-linecap="round" /></svg>
      {/if}
    {/if}
    {#if builds}
      <span class="builds"
        ><svg class="mark" viewBox="0 0 16 16" width="9" height="9" fill="currentColor"><circle cx="4" cy="8" r="2.4" /><circle cx="11.6" cy="8" r="2.4" opacity="0.45" /></svg
        >{#if marks.clicks > 0}<span class="n">{marks.clicks}</span>{/if}</span
      >
    {/if}
  </span>
{/if}

<style>
  /* On the slide's own white in every theme, as the slide's number is. */
  .marks {
    position: absolute;
    left: 3px;
    bottom: 2px;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 13px;
    padding: 0 3px;
    border-radius: 3px;
    /* Opaque, with an edge: it may lie over a shape of the slide. */
    background: #fff;
    box-shadow:
      0 0 0 1px color-mix(in srgb, #000 16%, transparent),
      0 1px 2px color-mix(in srgb, #000 22%, transparent);
    color: color-mix(in srgb, #000 66%, transparent);
    pointer-events: none;
  }

  .mark {
    flex: none;
    display: block;
  }

  .builds {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }

  .n {
    font-family: var(--mono);
    font-size: 9px;
    line-height: 1;
    font-variant-numeric: tabular-nums;
  }
</style>
