<script lang="ts">
  /**
   * kai with nothing asked yet, the same in the card and in the docked pane:
   * the mark, large and barely there, and two questions that send at a
   * click. The questions show only while nothing is selected (a selection
   * is already the subject).
   */
  interface Props {
    starters: boolean;
    /** The docked pane's: centred in the room the transcript will take. */
    fill?: boolean;
    onAsk: (words: string) => void;
  }
  let { starters, fill = false, onAsk }: Props = $props();

  const STARTERS = [
    { label: "What needs me?", words: "What needs my attention right now?" },
    { label: "What is this?", words: "What is this?" },
  ];
</script>

<div class="empty" class:fill>
  <span class="etch" aria-hidden="true">χ</span>
  {#if starters}
    <div class="starters">
      {#each STARTERS as s (s.label)}
        <button type="button" onclick={() => onAsk(s.words)}>{s.label}</button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .empty {
    position: relative;
    overflow: hidden;
    display: flex;
    align-items: center;
    min-height: 64px;
  }
  .empty.fill {
    position: absolute;
    inset: 0;
    flex-direction: column;
    justify-content: center;
    pointer-events: none;
  }
  .etch {
    position: absolute;
    right: 2px;
    top: 50%;
    translate: 0 -56%;
    font-family: "STIX Two Math", "Cambria Math", "Times New Roman", Georgia, serif;
    font-style: italic;
    font-size: 104px;
    line-height: 1;
    color: var(--fg);
    opacity: 0.045;
    pointer-events: none;
    user-select: none;
  }
  .fill .etch {
    right: auto;
    left: 50%;
    translate: -50% -56%;
    font-size: 220px;
  }
  .starters {
    position: relative;
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .fill .starters {
    justify-content: center;
    pointer-events: auto;
  }
  button {
    appearance: none;
    padding: 3px 10px;
    border: 1px solid var(--edge);
    border-radius: 999px;
    background: transparent;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-sm);
    cursor: pointer;
    transition: background-color 0.12s;
  }
  button:hover {
    background: color-mix(in srgb, var(--fg) 6%, transparent);
  }
</style>
