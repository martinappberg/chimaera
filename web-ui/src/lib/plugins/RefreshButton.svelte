<script lang="ts">
  /**
   * The Extensions views' quiet "ask the agents again" icon. While `busy`
   * the arrow turns and a press does nothing (aria-disabled, not disabled:
   * a disabled button would drop keyboard focus mid-check); the turn pauses under
   * `html.app-hidden` and stops for reduced motion.
   */
  let { busy, label, onclick }: { busy: boolean; label: string; onclick: () => void } = $props();
</script>

<button class="refresh" class:busy type="button" aria-label={label} title={busy ? "Checking…" : label} aria-busy={busy} aria-disabled={busy} onclick={() => { if (!busy) onclick(); }}>
  <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
    <path d="M13 8a5 5 0 1 1-1.6-3.7M13 2.5V5.5H10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
  </svg>
</button>

<style>
  .refresh {
    flex: none;
    appearance: none;
    width: 26px;
    height: 26px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: none;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    transition:
      background-color 0.1s ease,
      color 0.1s ease;
  }
  .refresh:hover:not(.busy) {
    background: var(--row-hover);
    color: var(--fg);
  }
  .refresh.busy {
    cursor: default;
  }
  .busy svg {
    animation: turn 0.9s linear infinite;
  }
  :global(html.app-hidden) .busy svg {
    animation-play-state: paused;
  }
  @media (prefers-reduced-motion: reduce) {
    .busy svg {
      animation: none;
      opacity: 0.5;
    }
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
</style>
