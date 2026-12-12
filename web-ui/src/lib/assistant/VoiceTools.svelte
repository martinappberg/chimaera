<script lang="ts">
  import VoiceWave from "./VoiceWave.svelte";
  import type { VoiceCall } from "./voiceCall.svelte";
  let { active, compact = false }: { active: VoiceCall; compact?: boolean } = $props();
</script>

{#if !compact}<VoiceWave {active} />{/if}
<button type="button" class="act" class:compact class:on={active.muted} disabled={!active.ready}
  title={active.muted ? "Unmute" : "Mute"} aria-label={active.muted ? "Unmute" : "Mute"} onclick={() => active.toggleMute()}>
  <svg viewBox="0 0 24 24" aria-hidden="true">
    {#if active.muted}
      <path d="m3 3 18 18M9 5a3 3 0 0 1 6 0v6M5 11a7 7 0 0 0 11 5M19 11v1M12 18v3" />
    {:else}
      <path d="M9 5a3 3 0 0 1 6 0v6a3 3 0 0 1-6 0zM5 11a7 7 0 0 0 14 0M12 18v3" />
    {/if}
  </svg>
</button>
<button type="button" class="act stop" class:compact title="Stop voice" aria-label="Stop voice" onclick={() => active.end()}>
  <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="3" fill="currentColor" stroke="none" /></svg>
</button>

<style>
  .act {
    appearance: none;
    flex: none;
    width: 24px;
    height: 24px;
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }
  .act:hover:not(:disabled) {
    color: var(--fg);
    background: var(--row-hover);
  }
  .act:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .act:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .act svg {
    width: 15px;
    height: 15px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .act.compact { width: 30px; height: 30px; border-radius: 50%; }
  .act.on { color: var(--accent-text); }
  .act.stop { color: var(--err); }
  .act.stop:hover:not(:disabled) { color: var(--err); background: color-mix(in srgb, var(--err) 12%, transparent); }
</style>
