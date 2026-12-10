<script lang="ts">
  /**
   * The "…" button that hangs the app's one menu (`contextMenu`) under
   * itself: an Extensions card's menu, a `ui/1` card's `menu`. The menu
   * walks with the arrows, and focus comes back here (an
   * `aria-haspopup="menu"` opener) on a pick, Escape or Tab.
   */
  import { contextMenu, type ContextMenuEntry } from "./contextMenu.svelte";

  interface Props {
    /** The rows, read when it opens. */
    entries: () => ContextMenuEntry[];
    /** Its accessible name and tooltip ("More for <name>"). */
    label: string;
    /** Px square; 28 beside a switch, 24 in a row of small buttons. */
    size?: number;
    disabled?: boolean;
  }
  let { entries, label, size = 28, disabled = false }: Props = $props();

  let btn = $state<HTMLButtonElement | null>(null);

  export function focus(): void {
    btn?.focus();
  }

  function open(): void {
    if (btn === null) return;
    const r = btn.getBoundingClientRect();
    contextMenu.openAtPoint(r.right, r.bottom + 4, entries(), { alignRight: true });
  }
</script>

<button
  type="button"
  class="more"
  class:small={size < 28}
  bind:this={btn}
  style:width="{size}px"
  style:height="{size}px"
  aria-haspopup="menu"
  aria-label={label}
  title="More"
  {disabled}
  onclick={open}
>
  <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
    <circle cx="3.5" cy="8" r="1.3" fill="currentColor" />
    <circle cx="8" cy="8" r="1.3" fill="currentColor" />
    <circle cx="12.5" cy="8" r="1.3" fill="currentColor" />
  </svg>
</button>

<style>
  .more {
    appearance: none;
    flex: none;
    padding: 0;
    border: 1px solid transparent;
    background: none;
    color: var(--muted);
    border-radius: 7px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .more.small {
    border-radius: 5px;
  }
  .more:not(:disabled):hover {
    color: var(--fg);
    background: var(--row-hover);
  }
  .more:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .more:disabled {
    opacity: 0.45;
    cursor: default;
  }
</style>
