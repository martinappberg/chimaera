<script lang="ts">
  import type { VoiceCall } from "./voiceCall.svelte";
  let { active }: { active: VoiceCall } = $props();
</script>

<span class="wave" class:talking={active.speaking} class:hearing={active.hearing}
  class:thinking={active.thinking} class:muted={active.muted || active.paused} class:connecting={!active.ready && !active.paused}
  style:--volume={active.activity.level} role="img" aria-label={active.status} title={active.status}>
  <i></i><i></i><i></i><i></i><i></i>
</span>

<style>
  .wave {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 20px;
    justify-content: center;
    height: 7px;
    color: var(--accent-text);
  }
  .muted { color: var(--muted); }
  i { width: 2px; height: 3px; border-radius: 2px; background: currentColor; }
  i:nth-child(3) { height: 5px; }
  .hearing i { height: 4px; }
  .hearing i:nth-child(even) { height: 6px; }
  .hearing i:nth-child(3) { height: 8px; }
  .talking i { height: 5px; }
  .talking i:nth-child(even) { height: 7px; }
  .talking i:nth-child(3) { height: 10px; }
  .thinking i, .connecting i { height: 2px; }
  .thinking i:nth-child(even) { opacity: .35; }
  @media (prefers-reduced-motion: no-preference) {
    .hearing i, .talking i {
      transform: scaleY(calc(.45 + var(--volume) * .85));
      transition: transform .09s ease-out;
    }
    .hearing i:nth-child(even), .talking i:nth-child(even) { transition-delay: 30ms; }
    .hearing i:first-child, .hearing i:last-child { transition-delay: 50ms; }
    .thinking i:nth-child(odd) { animation: breathe 1.2s ease-in-out infinite alternate; }
    .thinking i:nth-child(3) { animation-delay: -.4s; }
    .thinking i:last-child { animation-delay: -.8s; }
    .connecting i { animation: beat .55s ease-in-out infinite alternate; }
    .connecting i:nth-child(even) { animation-delay: -.32s; }
    .connecting i:last-child { animation-delay: -.16s; }
  }
  :global(html.app-hidden) .wave i { animation-play-state: paused; }
  @keyframes breathe { to { opacity: .6; } }
  @keyframes beat { to { transform: scaleY(.4); opacity: .45; } }
</style>
