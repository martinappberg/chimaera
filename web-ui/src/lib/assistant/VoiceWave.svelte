<script lang="ts">
  import type { VoiceCall } from "./voiceCall.svelte";
  let { active }: { active: VoiceCall } = $props();
</script>

<span class="wave" class:talking={active.speaking} class:muted={active.muted} class:connecting={!active.ready}
  style:--volume={active.level} role="img" aria-label={active.status} title={active.status}>
  <i></i><i></i><i></i><i></i><i></i>
</span>

<style>
  .wave {
    display: flex;
    align-items: center;
    gap: 2px;
    width: 22px;
    height: 7px;
    color: var(--accent-text);
  }
  .muted { color: var(--muted); }
  i { width: 2px; height: 3px; border-radius: 2px; background: currentColor; }
  i:nth-child(3) { height: 5px; }
  .talking i { height: 5px; }
  .talking i:nth-child(even) { height: 7px; }
  .talking i:nth-child(3) { height: 10px; }
  .connecting i { height: 2px; }
  @media (prefers-reduced-motion: no-preference) {
    .talking i { transform: scaleY(calc(.45 + var(--volume) * .85)); transition: transform .1s ease-out; }
    .talking i:nth-child(even) { transition-delay: 50ms; }
    .connecting i { animation: beat .55s ease-in-out infinite alternate; }
    .connecting i:nth-child(even) { animation-delay: -.32s; }
    .connecting i:last-child { animation-delay: -.16s; }
  }
  :global(html.app-hidden) .connecting i { animation-play-state: paused; }
  @keyframes beat { to { transform: scaleY(.4); opacity: .45; } }
</style>
