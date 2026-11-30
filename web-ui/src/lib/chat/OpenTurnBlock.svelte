<script lang="ts">
  import OpenGlyph from "./OpenGlyph.svelte";
  import { afterColon, asSentence, settledLine, type OpenItem, type OpenTurnSummary } from "./openItems";

  /**
   * What a turn left open for the user, at the end of its answer and in
   * exactly the answer's type: a quiet label ("Left open for you", and
   * "N more from earlier" when older items still wait), then per item the
   * question in bold with its context, the recommendation standing out (an
   * accent rule, "Recommended", the pick in bold, the reason after it), the
   * other options when the agent named any (each a name and its note), and a
   * quiet Reply. A short item — a question and a pick — is just those two
   * lines; nothing empty is drawn. An item the agent settled with its
   * decision is one muted line with a tick; one it only dropped is not
   * mentioned (the block that raised it is its trace). Agent text is plain
   * text here.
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
      <div class="item" data-open-item={item.id}>
        <p><span class="q">{item.question}</span>{#if item.why !== ""}{" "}{asSentence(item.why)}{/if}</p>
        {#if item.pick !== ""}
          <div class="rec">
            <span class="tag">Recommended</span>
            <span class="said"
              ><b>{item.pick}</b>{#if item.because !== ""}: {asSentence(afterColon(item.because))}{/if}</span
            >
          </div>
        {/if}
        {#if item.options.length > 0}
          <div class="optlbl">{item.options.length === 1 ? "Other option" : "Other options"}</div>
          <ul class="opts">
            {#each item.options as option, i (i)}
              <li><b>{option.name}</b>{#if option.note !== null}: {asSentence(afterColon(option.note))}{/if}</li>
            {/each}
          </ul>
        {/if}
        {#if onReply && canReply(item)}
          <div>
            <button type="button" class="link" aria-label="Reply: {item.question}" onclick={() => onReply?.(item)}>Reply</button>
          </div>
        {/if}
      </div>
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
  /* Exactly the answer's type: its size, line height and ink; the question
     and the pick bold. The labels and the links a size down and muted; the
     recommendation alone in the accent. */
  .open-turn {
    display: flex;
    flex-direction: column;
    gap: 10px;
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
    color: var(--muted);
    font-size: 0.86em;
    line-height: 1.5;
  }
  .item {
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .item + .item {
    margin-top: 6px;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .q {
    font-weight: 600;
  }
  /* The recommendation stands out: a rule and a label in the accent (its
     text tone, which holds contrast in both themes), the pick bold. */
  .rec {
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 2px 0 2px 12px;
    border-left: 2px solid var(--accent);
    min-width: 0;
  }
  .tag {
    flex: none;
    color: var(--accent-text);
    font-size: 0.86em;
    font-weight: 500;
  }
  .said {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  b {
    font-weight: 600;
  }
  .optlbl {
    padding-left: 14px;
    margin-bottom: -2px;
    color: var(--muted);
    font-size: 0.86em;
  }
  .opts {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0;
    padding: 0 0 0 14px;
    list-style: none;
  }
  .opts li {
    position: relative;
    padding-left: 12px;
    overflow-wrap: anywhere;
  }
  /* A small muted dot, not the list's own bullet. */
  .opts li::before {
    content: "";
    position: absolute;
    left: 0;
    top: 0.72em;
    width: 4px;
    height: 4px;
    border-radius: 50%;
    background: var(--muted);
  }
  .opts b {
    font-weight: 500;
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
    font-size: 0.86em;
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .lbl .link {
    font-size: inherit;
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
