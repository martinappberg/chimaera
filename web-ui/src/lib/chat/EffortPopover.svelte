<script lang="ts">
  import { toolbarPopover } from "../shared/toolbarPopover";

  interface Props {
    choices: string[];
    shown: string | null;
    onPick: (level: string) => void;
    onClose: () => void;
  }

  let { choices, shown, onPick, onClose }: Props = $props();
</script>

<div class="overlay-surface effort-pop" use:toolbarPopover={{ onClose }} role="menu" aria-label="Reasoning effort">
  <div class="effort-head">Reasoning effort <strong>{shown ?? "default"}</strong></div>
  <div class="effort-scale" aria-hidden="true"><span>Faster</span><span>Smarter</span></div>
  <div class="effort-track">
    {#each choices as level (level)}
      <button class="effort-option" class:current={level === shown}
        role="menuitemradio" aria-checked={level === shown} onclick={() => onPick(level)}>
        <span class="effort-dot" aria-hidden="true"></span>
        <span>{level}</span>
      </button>
    {/each}
  </div>
</div>

<style>
  .effort-pop { min-width: min(264px, 100vw - 16px); padding: 14px; }
  .effort-head { display: flex; justify-content: space-between; gap: 16px; color: var(--muted); font-size: var(--text-sm); margin-bottom: 12px; }
  .effort-head strong { color: var(--fg); font-family: var(--mono); font-weight: 600; }
  .effort-scale { display: flex; justify-content: space-between; color: var(--muted); font-size: var(--text-xs); padding-bottom: 6px; }
  .effort-track { display: flex; overflow-x: auto; }
  /* Native labels vary from "low" to "persistent". Each button owns its
     segment of the scale so the line still ends at the outer dots. */
  .effort-option { position: relative; flex: 1 0 auto; display: flex; flex-direction: column; align-items: center; gap: 10px; border: 0; border-radius: 6px; padding: 9px 6px 6px; background: none; color: var(--muted); font: inherit; font-family: var(--mono); font-size: var(--text-xs); cursor: pointer; }
  .effort-option::before { content: ""; position: absolute; top: 12px; left: 0; right: 0; height: 3px; background: color-mix(in srgb, var(--muted) 24%, var(--overlay-bg)); pointer-events: none; }
  .effort-option:first-child::before { left: 50%; }
  .effort-option:last-child::before { right: 50%; }
  .effort-option:hover { color: var(--fg); }
  .effort-option:hover .effort-dot { background: var(--fg); }
  .effort-option:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: -2px; }
  .effort-option.current { color: var(--accent); }
  .effort-dot { position: relative; width: 9px; height: 9px; border-radius: 50%; background: color-mix(in srgb, var(--muted) 50%, var(--overlay-bg)); box-shadow: 0 0 0 3px var(--overlay-bg); }
  .effort-option.current .effort-dot { background: var(--accent); box-shadow: 0 0 0 3px var(--overlay-bg), 0 0 0 5px color-mix(in srgb, var(--accent) 22%, var(--overlay-bg)); }
  @media (max-width: 420px) {
    .effort-scale { display: none; }
    .effort-track { flex-direction: column; }
    .effort-option { flex-direction: row; padding: 9px; }
    .effort-option::before { display: none; }
  }
</style>
