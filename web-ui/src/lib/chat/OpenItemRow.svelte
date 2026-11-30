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
  import { watchPaneVisible } from "../previews/paneVisible";
  import { pageVisible } from "../shared/visibility";
  import { messageTimestampRefreshIn } from "../shared/time";
  import OpenGlyph from "./OpenGlyph.svelte";
  import RecommendedTag from "./RecommendedTag.svelte";
  import { fold } from "./motion";
  import { explanation, openJumpLinks, optionNames, type OpenItem, type OpenJump } from "./openItems";

  /**
   * One open item: one line in the host's body type — the question, then
   * the pick led by a small "Recommended" tag (the chat's "Left open for
   * you" block leads it the same way) — and the whole line is the button. Opened, the agent's reasons follow as one paragraph (why,
   * the reason, the alternative), then quiet links: Reply, and "asked at
   * 5:46 PM" into the chat where it was raised ("changed at …" when it
   * changed). The chat's Open card and the dashboard draw this same row;
   * the host sets the type (`--open-row-font-size`, `--open-row-line-height`)
   * and may set a minimum height (`--open-row-height`). Agent text is plain
   * text here: never markup.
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
    /** Whether the item's end-of-answer block exists, where "more" jumps
     *  (its latest one): true, false (no "more"), or null when the host
     *  cannot tell (the dashboard: the chat itself answers the jump). */
    moreTarget?: boolean | null;
  }
  let {
    item,
    sourceLabel = null,
    onReply = null,
    onJump,
    jumpDisabledReason = null,
    groupKey = null,
    moreTarget = null,
  }: Props = $props();

  const group = getContext<RowGroup | undefined>(GROUP);
  /** In a group (the chat's Open card, a dashboard chat's items) the
   *  heading carries the diamond: the rows are plain. */
  const grouped = $derived(group !== undefined || groupKey !== null);
  const said = $derived(explanation(item));
  /** The reasons paragraph is cut at two lines: whether it hides any. */
  let saidEl = $state<HTMLElement | null>(null);
  let clamped = $state(false);
  $effect(() => {
    const el = saidEl;
    // Re-measured when the text changes too: a reworded reason can grow
    // past two lines without the clamped box changing size.
    void said;
    if (el === null) {
      clamped = false;
      return;
    }
    const measure = () => (clamped = el.scrollHeight > el.clientHeight + 1);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  });
  /** "more" (the item's end-of-answer block, where it is laid out in full)
   *  when this row hides something of it and there is a block to go to. */
  const more = $derived(moreTarget !== false && (clamped || item.options.some((o) => o.note !== null)));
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

<div class="open-row" class:expanded class:grouped bind:this={rowEl}>
  <button type="button" class="line" aria-expanded={expanded} title={item.question} onclick={toggle}>
    {#if !grouped}<span class="mark"><OpenGlyph /></span>{/if}
    <span class="words">
      <span class="question">{item.question}</span>
      {#if sourceLabel}<span class="source" style:min-width="{Math.min([...sourceLabel].length, 6)}ch"
          >{sourceLabel}</span
        >{/if}
      {#if item.pick !== ""}
        <span class="pick"><RecommendedTag /> <span class="picked">{item.pick}</span></span>
      {/if}
    </span>
  </button>
  {#if expanded}
    <div class="body" transition:fold>
      {#if said !== ""}<p class="said" bind:this={saidEl}>{said}</p>{/if}
      {#if item.options.length > 0}
        <p class="others" title={optionNames(item.options)}>
          {item.options.length === 1 ? "Other option" : "Other options"}: {optionNames(item.options)}
        </p>
      {/if}
      <div class="links">
        {#if onReply}
          <button type="button" class="link" aria-label="Reply: {item.question}" onclick={() => onReply?.()}>Reply</button>
        {/if}
        {#if more}
          {#if onReply}<span class="dot" aria-hidden="true">·</span>{/if}
          <button
            type="button"
            class="link"
            title="The whole item, where the agent laid it out"
            aria-label="More: {item.question}"
            onclick={() => onJump("latest")}>more</button
          >
        {/if}
        {#each links as link, i (link.which)}
          {#if onReply || more || i > 0}<span class="dot" aria-hidden="true">·</span>{/if}
          <button
            type="button"
            class="link jump"
            aria-disabled={link.disabled ? "true" : undefined}
            title={link.disabled ?? LINK_TITLE[link.which]}
            onclick={() => {
              if (!link.disabled) onJump(link.which);
            }}>{link.text}</button
          >
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  /* The host's body type (the chat card passes the transcript's); the
     dashboard's list size otherwise. */
  .open-row {
    min-width: 0;
    font-size: var(--open-row-font-size, var(--text-md));
    line-height: var(--open-row-line-height, 1.5);
    color: var(--fg);
  }
  /* A hairline between rows of one group. */
  :global(.open-row.grouped) + .open-row.grouped {
    border-top: 1px solid color-mix(in srgb, var(--edge) 70%, transparent);
  }
  /* One line, hover or not; the tint runs into the host's side padding so
     the words stay on its edge. Hover and focus change only colours. */
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    box-sizing: border-box;
    width: calc(100% + 16px);
    min-width: 0;
    min-height: var(--open-row-height, auto);
    margin: 0 -8px;
    padding: 6px 8px;
    border: none;
    border-radius: 6px;
    background: none;
    color: inherit;
    font: inherit;
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
    transition: background-color 0.12s ease;
  }
  .line:hover {
    background: var(--hover-tint);
  }
  /* Opened, its reasons follow the question closely (a click's change). */
  .expanded .line {
    padding-bottom: 2px;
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
  /* The words on one baseline: the question takes the room it needs, the
     chat's name gives way first (its far larger shrink weight) down to
     about six characters, then the question, then the pick. */
  .words {
    display: flex;
    align-items: baseline;
    gap: 6px;
    flex: 1 1 auto;
    min-width: 0;
  }
  .question {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .expanded .question {
    font-weight: 600;
  }
  /* Opened, nothing is cut: the question and the pick wrap as one sentence
     in a narrow pane instead of ending in "…". */
  .expanded .line {
    white-space: normal;
  }
  .expanded .words {
    display: block;
  }
  .expanded .question,
  .expanded .pick {
    overflow: visible;
  }
  .expanded .question {
    margin-right: 6px;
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
    flex: 0 2 auto;
    /* Room for the whole tag: an ellipsis can't cut inside it, so a narrower
       pick would show half a pill; the question gives way instead. */
    min-width: 7.5em;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* The tag marks the pick; the pick itself is the text's ink, a touch
     heavier. */
  .picked {
    font-weight: 500;
  }
  .body {
    padding: 0 0 8px;
  }
  /* Under the question: past the diamond when the row has one. */
  .open-row:not(.grouped) .body {
    padding-left: 22px;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  /* Two lines at most, never a scroll box; "more" goes to the rest. */
  .said {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
  }
  .others {
    margin-top: 2px;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--muted);
  }
  .links {
    display: flex;
    align-items: baseline;
    flex-wrap: wrap;
    gap: 2px 7px;
    margin-top: 4px;
    color: var(--muted);
    font-size: var(--text-xs);
    line-height: 1.5;
  }
  .link {
    padding: 0;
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
  .link:hover {
    color: var(--fg);
    text-decoration-style: solid;
    text-decoration-color: currentColor;
  }
  .link:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
    border-radius: 2px;
  }
  .link[aria-disabled="true"],
  .link[aria-disabled="true"]:hover {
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
