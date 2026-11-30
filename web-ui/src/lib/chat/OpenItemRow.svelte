<script lang="ts" module>
  import { getContext, setContext } from "svelte";

  const GROUP = Symbol("open-item-rows");
  interface RowGroup {
    open: string | null;
  }

  /** Rows mounted under the caller share one expansion: opening a row folds
   *  the one that was open. Call during the host's initialisation (the Open
   *  card does; the dashboard can). Without a group each row keeps its own. */
  export function openRowGroup(): void {
    const group = $state<RowGroup>({ open: null });
    setContext(GROUP, group);
  }
</script>

<script lang="ts">
  import Chevron from "../shared/Chevron.svelte";
  import { watchPaneVisible } from "../previews/paneVisible";
  import { pageVisible } from "../shared/visibility";
  import { messageTimestampRefreshIn } from "../shared/time";
  import OpenGlyph from "./OpenGlyph.svelte";
  import { openJumpLinks, type OpenItem, type OpenJump } from "./openItems";

  /**
   * One open item: a line that is always exactly one line tall (the
   * question, then "→ pick"), opening in place to the agent's explanation —
   * why it matters, what it went with and why, what the alternative would
   * mean — a Reply, and the links into the chat where it was raised and
   * last changed. The chat's Open card and the dashboard draw this same row.
   * Agent text is plain text here: never markup.
   */
  interface Props {
    item: OpenItem;
    /** The chat's name, muted on the line between the question and the
     *  pick (the dashboard's list mixes chats); it gives way first. */
    sourceLabel?: string | null;
    onReply?: (() => void) | null;
    onJump: (which: "first" | "latest") => void;
    /** Set: a link cannot go (its line was trimmed), with this why. A string
     *  holds for both links; a function answers per link. */
    jumpDisabledReason?: string | null | ((which: OpenJump) => string | null);
    /** The row's key inside its `openRowGroup` (default: the item's id).
     *  A host listing several chats' items passes one unique across them:
     *  two agents may pick the same id. */
    groupKey?: string | null;
  }
  let { item, sourceLabel = null, onReply = null, onJump, jumpDisabledReason = null, groupKey = null }: Props = $props();

  const group = getContext<RowGroup | undefined>(GROUP);
  let ownOpen = $state(false);
  const key = $derived(groupKey ?? item.id);
  const expanded = $derived(group !== undefined ? group.open === key : ownOpen);
  function toggle() {
    if (group !== undefined) group.open = expanded ? null : key;
    else ownOpen = !ownOpen;
  }

  let rowEl = $state<HTMLElement | null>(null);
  // The layer's `inert` (the row takes no `visible` prop: the card and the
  // dashboard mount it alike) and the document: a parked row never ticks.
  // `watchPaneVisible` alone, not `previews/viewLifecycle`, whose file-store
  // imports the dashboard should not carry.
  let layerShown = $state(true);
  $effect(() => {
    const node = rowEl;
    if (node === null) return;
    return watchPaneVisible(node, (v) => (layerShown = v));
  });
  let now = $state(Date.now());
  // The times show only while the row is open; they tick then, while
  // someone can see them, at the moment a label would change.
  $effect(() => {
    if (!expanded || !layerShown || !$pageVisible) return;
    now = Date.now();
    const raised = item.raisedMs;
    const updated = item.updatedMs;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const arm = () => {
      const at = Date.now();
      const waits = [raised, updated].filter((ms) => ms > 0).map((ms) => messageTimestampRefreshIn(ms, at) ?? Infinity);
      const wait = Math.min(...waits);
      if (!Number.isFinite(wait)) return;
      timer = setTimeout(() => {
        now = Date.now();
        arm();
      }, wait);
    };
    arm();
    return () => clearTimeout(timer);
  });
  const links = $derived(
    openJumpLinks(item, now).map((link) => ({
      ...link,
      disabled: typeof jumpDisabledReason === "function" ? jumpDisabledReason(link.which) : jumpDisabledReason,
    })),
  );
  const LINK_TITLE: Record<OpenJump, string> = {
    first: "Show where this was left open in the chat",
    latest: "Show its latest version in the chat",
  };
</script>

<div class="open-row" class:expanded bind:this={rowEl}>
  <button
    type="button"
    class="line"
    aria-expanded={expanded}
    title={item.question}
    onclick={toggle}
  >
    <span class="mark"><OpenGlyph /></span>
    <span class="words">
      <span class="question">{item.question}</span>
      {#if sourceLabel}<span class="source" style:min-width="{Math.min([...sourceLabel].length, 6)}ch"
          >{sourceLabel}</span
        >{/if}
      {#if item.pick !== ""}
        <span class="pick"><span class="arrow" aria-hidden="true">→</span><span class="sr-only">going with</span> {item.pick}</span>
      {/if}
    </span>
    <Chevron open={expanded} />
  </button>
  {#if expanded}
    <div class="body">
      {#if item.why !== ""}<p>{item.why}</p>{/if}
      <p><span class="picked">{item.pick}</span>{item.because !== "" ? ` ${item.because}` : ""}</p>
      {#if item.otherwise !== null}<p class="otherwise">Otherwise {item.otherwise}</p>{/if}
      <div class="actions">
        {#if onReply}
          <button type="button" class="opt reply" onclick={() => onReply?.()}>Reply</button>
        {/if}
        <span class="trace">
          {#each links as link (link.which)}
            <button
              type="button"
              class="jump"
              aria-disabled={link.disabled ? "true" : undefined}
              title={link.disabled ?? LINK_TITLE[link.which]}
              onclick={() => {
                if (!link.disabled) onJump(link.which);
              }}>{link.text}</button
            >
          {/each}
        </span>
      </div>
    </div>
  {/if}
</div>

<style>
  /* Its own size: the dashboard mounts it straight into a list whose other
     rows are --text-sm, where it would otherwise take the page's base size. */
  .open-row {
    min-width: 0;
    font-size: var(--text-sm);
  }
  /* One line, hover or not: everything that might grow clips instead, and
     hover changes only colors. */
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
    /* The host may set the row's height (the dashboard matches its other
       list rows); it stays one line at any value. */
    height: var(--open-row-height, 26px);
    padding: 0 8px;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--fg);
    font: inherit;
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
    transition: background-color 0.12s ease;
  }
  .line:hover,
  .line:focus-visible {
    background: var(--hover-tint);
  }
  .line:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .mark {
    display: inline-flex;
    flex: none;
    color: var(--muted);
  }
  .expanded .mark {
    color: var(--accent);
  }
  /* The words share one baseline (the name is smaller, so by baseline, not
     by box); the glyph and chevron stay centred on the line. Squeezed, the
     name gives way first (its far larger shrink weight) from about 14
     characters down to about 6 (its inline min-width, or its own length when
     shorter), then the question; the pick keeps its place at the end. */
  .words {
    display: flex;
    align-items: baseline;
    gap: 8px;
    flex: 1 1 auto;
    min-width: 0;
  }
  .question {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .source {
    flex: 0 1000 auto;
    max-width: 14ch;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--muted);
    font-family: var(--name-font, inherit);
    font-size: var(--text-xs);
  }
  .pick {
    flex: 0 1 auto;
    margin-left: auto;
    padding-left: 4px;
    max-width: 40%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--fg);
  }
  .arrow {
    color: var(--muted);
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 5px;
    padding: 3px 8px 8px 28px;
    color: var(--fg);
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
  }
  .picked {
    font-weight: 500;
  }
  .otherwise {
    color: var(--muted);
  }
  .actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin-top: 2px;
  }
  .reply {
    padding: 1px 10px;
    font-size: var(--text-xs);
  }
  .trace {
    display: inline-flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 2px 10px;
    min-width: 0;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  /* Both links alike, and plainly links: a dotted underline at rest, a
     solid one under the pointer (color and line only; nothing moves). */
  .jump {
    padding: 2px 0;
    border: 0;
    background: none;
    color: var(--muted);
    font: inherit;
    font-variant-numeric: tabular-nums;
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .jump:hover {
    color: var(--fg);
    text-decoration-style: solid;
    text-decoration-color: currentColor;
  }
  .jump:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
    border-radius: 2px;
  }
  .jump[aria-disabled="true"],
  .jump[aria-disabled="true"]:hover {
    opacity: 0.55;
    color: var(--muted);
    cursor: default;
    text-decoration-style: dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
  }
  @media (prefers-reduced-motion: reduce) {
    .line {
      transition: none;
    }
  }
</style>
