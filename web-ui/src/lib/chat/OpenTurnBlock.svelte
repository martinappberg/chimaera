<script lang="ts">
  import OpenGlyph from "./OpenGlyph.svelte";
  import { settledLine, turnParagraph, type OpenItem, type OpenTurnSummary } from "./openItems";

  /**
   * What a turn left open for the user, at the end of its answer and in
   * exactly the answer's type: a quiet label ("Left open for you", and
   * "N more from earlier" when older items still wait), then one paragraph
   * per item — the question in bold, "Recommended: <pick>.", the reason,
   * why it matters, the alternative — ending in a quiet Reply. An item the
   * agent settled with its decision is one muted line with a tick; one it
   * only dropped is not mentioned (the block that raised it is its trace).
   * Agent text is plain text here.
   */
  interface Props {
    block: OpenTurnSummary & { uid: number };
    sourceIndex: number;
    /** Reply to an item (its tag into the composer); none in a read-only
     *  view. */
    onReply?: ((item: OpenItem) => void) | null;
    /** Whether an item can still be answered (gone once the agent dropped
     *  it); the host looks it up when asked, so a Reply never sends an old
     *  pick. */
    canReply?: (item: OpenItem) => boolean;
    /** Open the pinned Open card (the earlier items wait there). */
    onShowOpen?: (() => void) | null;
  }
  let { block, sourceIndex, onReply = null, canReply = () => true, onShowOpen = null }: Props = $props();
  /** The paragraph cut before its last word, which travels with Reply so
   *  the link never wraps onto a line of its own. */
  function split(item: OpenItem): [string, string] {
    const text = turnParagraph(item);
    const at = text.lastIndexOf(" ");
    return at < 0 ? ["", text] : [text.slice(0, at + 1), text.slice(at + 1)];
  }
</script>

<div class="open-turn" data-block-index={sourceIndex} data-block-uid={block.uid}>
  {#if block.open.length > 0}
    <div class="lbl">
      <OpenGlyph size={12} />
      <span>Left open for you</span>
      {#if block.earlier > 0}
        <span aria-hidden="true">·</span>
        {#if onShowOpen}
          <button type="button" class="link" onclick={() => onShowOpen?.()}>{block.earlier} more from earlier</button>
        {:else}
          <span>{block.earlier} more from earlier</span>
        {/if}
      {/if}
    </div>
    {#each block.open as { item } (item.id)}
      {@const [head, tail] = split(item)}
      <p data-open-item={item.id}>
        <span class="q">{item.question}</span>
        {head}<span class="tail">{tail}{#if onReply && canReply(item)}<button
            type="button"
            class="link reply"
            aria-label="Reply: {item.question}"
            onclick={() => onReply?.(item)}>Reply</button
          >{/if}</span>
      </p>
    {/each}
  {/if}
  {#each block.settled as item (item.id)}
    <p class="settled" data-open-item={item.id}>
      <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="M3.5 8.5l3 3 6-7" /></svg>
      <span>{settledLine(item)}</span>
    </p>
  {/each}
</div>

<style>
  /* Exactly the answer's type: its size, line height and ink; only the
     question is bold. The label and the links a size down and muted. */
  .open-turn {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
    font-size: var(--chat-font-size, var(--text-md));
    line-height: var(--chat-line-height, 1.6);
    color: var(--fg);
  }
  .lbl {
    display: flex;
    align-items: center;
    gap: 7px;
    margin-top: 6px;
    margin-bottom: -2px;
    color: var(--muted);
    font-size: 0.86em;
    line-height: 1.5;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .q {
    font-weight: 600;
  }
  .tail {
    white-space: nowrap;
  }
  .settled {
    display: flex;
    align-items: baseline;
    gap: 7px;
    color: var(--muted);
  }
  .settled svg {
    flex: none;
    transform: translateY(1px);
  }
  .settled path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--muted);
    font: inherit;
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .reply {
    margin-left: 6px;
    font-size: 0.86em;
    white-space: nowrap;
  }
  .link:hover {
    color: var(--fg);
    text-decoration-style: solid;
    text-decoration-color: currentColor;
  }
  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 2px;
  }
</style>
