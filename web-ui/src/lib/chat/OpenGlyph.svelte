<script lang="ts">
  /**
   * The open-item mark: a small hollow diamond. One home for it, so the
   * Open card, its rows, the work strip, the transcript line and the
   * dashboard draw the same shape.
   */
  let { size = 12 }: { size?: number } = $props();
</script>

<svg class="open-glyph" viewBox="0 0 16 16" width={size} height={size} aria-hidden="true"
  ><rect x="4.4" y="4.4" width="7.2" height="7.2" rx="1" transform="rotate(45 8 8)" /></svg
>

<style>
  .open-glyph {
    flex: none;
  }
  rect {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.4;
  }
</style>
