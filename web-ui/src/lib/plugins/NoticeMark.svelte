<script lang="ts">
  /**
   * An agent's note on what it can't list (its report's `notice`), as one
   * quiet mark beside its name: the full sentence is the tooltip and the
   * accessible name, never a line of prose. A real button, so the keyboard
   * reaches it; nothing about it changes size on hover or focus.
   */
  let { notice }: { notice: string } = $props();
</script>

<button type="button" class="mark" title={notice} aria-label={notice}>
  <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
    <circle cx="8" cy="8" r="6.25" fill="none" stroke="currentColor" stroke-width="1.2" />
    <path d="M8 7.2v4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
    <circle cx="8" cy="4.9" r="0.85" fill="currentColor" />
  </svg>
</button>

<style>
  .mark {
    appearance: none;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: none;
    color: var(--muted);
    opacity: 0.75;
    cursor: help;
    align-self: center;
  }
  .mark:hover,
  .mark:focus-visible {
    color: var(--fg);
    opacity: 1;
  }
</style>
