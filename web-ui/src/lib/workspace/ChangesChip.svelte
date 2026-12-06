<script lang="ts">
  /**
   * How many files this agent has changed, as the way into their review: it
   * opens the session's diff in a pane (⌘-click on macOS, Ctrl-click elsewhere: in a new split). In a
   * chat's own bar it is a plain control; in a pane's tab bar (a
   * terminal view, which has no second bar) it keeps a faint fill so it does
   * not read as one more tab.
   */
  import { PRIMARY } from "../shared/keys";
  import { changedFilesLabel } from "./linkChips";

  interface Props {
    count: number;
    variant?: "toolbar" | "tab-bar";
    onOpen: (newSplit: boolean) => void;
  }

  let { count, variant = "toolbar", onOpen }: Props = $props();

  const words = $derived(changedFilesLabel(count));
</script>

<button
  class="changes"
  class:filled={variant === "tab-bar"}
  title="review the {words} this agent changed — opens a diff ({PRIMARY.click} for a new split)"
  aria-label="{words} changed: review"
  onclick={(e) => {
    e.stopPropagation();
    onOpen(e.metaKey || e.ctrlKey);
  }}
>
  <svg viewBox="0 0 24 24" width="11" height="11" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="M4 20h4l10.5 -10.5a2.828 2.828 0 1 0 -4 -4l-10.5 10.5v4" />
    <path d="M13.5 6.5l4 4" />
  </svg>
  <span class="count">{count}</span><span class="word">{count === 1 ? "file" : "files"}</span>
</button>

<style>
  .changes {
    appearance: none;
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: var(--pane-control-size, 24px);
    padding: 0 6px;
    border: none;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    cursor: pointer;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .changes svg {
    flex: none;
    opacity: 0.8;
  }

  .changes:hover {
    background: var(--pane-control-hover);
    color: var(--fg);
  }

  .changes.filled {
    height: 18px;
    padding: 0 7px;
    border-radius: 4px;
    background: color-mix(in srgb, var(--fg) 7%, transparent);
  }

  .changes.filled:hover {
    background: color-mix(in srgb, var(--fg) 12%, transparent);
  }

  .changes:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }

  /* Too narrow for words: the count stays, and the word is in the tooltip.
     A tab bar that narrow gives the room to its tabs (the pane menu still
     lists "Review N changed files"). */
  @container pane-chrome (max-width: 480px) {
    .word {
      display: none;
    }
  }
  @container pane-chrome (max-width: 560px) {
    .changes.filled {
      display: none;
    }
  }
</style>
