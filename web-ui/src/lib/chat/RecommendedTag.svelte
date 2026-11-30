<script lang="ts">
  /**
   * The small "Recommended" tag that leads an open item's pick, in the chat's
   * "Left open for you" block and on every `OpenItemRow` (the Open card, the
   * dashboard). It is the reply tag's look (`UserText`'s pill for an open
   * item): the accent as a faint tint, the text's own ink, no rule or border,
   * so the pick after it reads as part of the sentence. The hidden colon
   * keeps a screen reader's pause between the tag and the pick.
   */
</script>

<span class="rec-tag">Recommended<span class="sr-only">:</span></span>

<style>
  .rec-tag {
    display: inline-block;
    padding: 0 6px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--fg);
    /* Relative to the host's body type (the chat's size, the dashboard's
       --text-md), not --text-xs: it sits inside a sentence. */
    font-size: 0.86em;
    font-weight: 400;
    line-height: 1.5;
    white-space: nowrap;
    vertical-align: baseline;
  }
</style>
