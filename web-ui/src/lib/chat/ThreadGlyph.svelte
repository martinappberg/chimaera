<script lang="ts">
  /**
   * The thread mark: a line that turns the corner into an arrow (a side
   * conversation under this one). One home for it: the suggestion card and
   * the composer's New thread button.
   */
  let { size = 12 }: { size?: number } = $props();
</script>

<svg class="thread-glyph" viewBox="0 0 16 16" width={size} height={size} aria-hidden="true"
  ><path d="M4.5 2.5v5.5a3 3 0 0 0 3 3h5M10 8.5l2.5 2.5L10 13.5" /></svg
>

<style>
  .thread-glyph {
    flex: none;
  }
  path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
