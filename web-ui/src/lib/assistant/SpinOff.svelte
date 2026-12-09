<script lang="ts">
  /**
   * The session card a spin-off ends in: chi's brief, and the one button
   * that starts a new agent session from it. Shown by the card and by the
   * attached pane while the brief is the latest thing chi wrote.
   */
  import Markdown from "../chat/Markdown.svelte";
  import type { OpenPathFn } from "../chat/paths";

  interface Props {
    brief: string;
    /** Still being written: no button yet. */
    writing: boolean;
    onStart: () => void;
    onDismiss: () => void;
    onOpenPath?: OpenPathFn;
  }
  let { brief, writing, onStart, onDismiss, onOpenPath }: Props = $props();
</script>

<div class="spin" role="group" aria-label="New session from this conversation">
  <div class="top">
    <span class="label">New session</span>
    <span class="grow"></span>
    <button type="button" class="x" title="Not now" aria-label="Not now" onclick={onDismiss}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
    </button>
  </div>
  {#if brief !== ""}
    <div class="brief"><Markdown text={brief} streaming={writing} visible {onOpenPath} /></div>
  {:else}
    <div class="quiet">Writing the brief…</div>
  {/if}
  {#if !writing && brief !== ""}
    <button type="button" class="start" onclick={onStart}>Start session</button>
  {/if}
</div>

<style>
  .spin {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
    padding: 8px 10px 10px;
    border: 1px solid var(--edge);
    border-radius: 9px;
    background: color-mix(in srgb, var(--fg) 3%, transparent);
  }
  .top {
    display: flex;
    align-items: center;
  }
  .label {
    font-size: 11.5px;
    color: var(--muted);
  }
  .grow {
    flex: 1;
  }
  .brief {
    max-height: 220px;
    overflow-y: auto;
    font-size: 13px;
    line-height: 1.5;
  }
  .quiet {
    font-size: 13px;
    color: var(--muted);
  }
  .x {
    appearance: none;
    display: inline-flex;
    width: 20px;
    height: 20px;
    padding: 0;
    border: 0;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    align-items: center;
    justify-content: center;
  }
  .x:hover {
    background: var(--row-hover);
    color: var(--fg);
  }
  .x svg {
    width: 13px;
    height: 13px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
    stroke-linecap: round;
  }
  .start {
    appearance: none;
    align-self: flex-start;
    padding: 4px 11px;
    border: 1px solid var(--accent);
    border-radius: 7px;
    background: var(--accent);
    color: var(--bg);
    font: inherit;
    font-size: 12.5px;
    cursor: pointer;
  }
  .start:focus-visible,
  .x:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
</style>
