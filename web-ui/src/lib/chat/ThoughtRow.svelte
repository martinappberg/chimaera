<script lang="ts">
  import { untrack } from "svelte";
  import Chevron from "../shared/Chevron.svelte";
  import { liveClock } from "../shared/liveClock.svelte";
  import type { EmbedResolver } from "./embeds";
  import type { HoverTargets } from "./hoverTargets";
  import Markdown from "./Markdown.svelte";
  import type { OpenPathFn, PathResolver } from "./paths";
  import { thoughtHeading, thoughtPreview } from "./thoughtText";
  import ToolGlyph from "./ToolGlyph.svelte";
  import { activitySpanMs, spanLabel } from "./toolLabels";

  /**
   * Reasoning is secondary to prose: one quiet line, the full text a click
   * away — the same voice as the tool-group and finished rows. In detailed
   * mode it shows a faded inline preview; in compact mode it hides raw
   * chain-of-thought prose until expanded, surfacing only an explicit
   * structured section heading (if any) and the thought's duration.
   */
  interface Props {
    text: string;
    /** The turn's streaming tail: "Thinking", and a streaming body. */
    live: boolean;
    /** Compact presentation: hide unstructured reasoning preview until open. */
    compact?: boolean;
    /** Seed expanded state on mount (e.g. when a lone open thought transitions
     *  into a multi-step compact timeline). */
    initialOpen?: boolean;
    /** Journal-backed timestamps for duration display. */
    startedAtMs?: number;
    endedAtMs?: number;
    clockSkewMs?: number;
    /** False while a retained chat tab is hidden. */
    visible?: boolean;
    /** The chat's prose wiring, so paths, previews and embeds in reasoning
     *  behave as they do in a reply. */
    onOpenPath?: OpenPathFn;
    resolvePaths?: PathResolver;
    embeds?: EmbedResolver;
    hoverTargets?: HoverTargets;
    /** Absolute transcript index + stable uid, for ChatView's scroll anchor. */
    sourceIndex?: number;
    sourceUid?: number;
  }

  let {
    text,
    live,
    compact = false,
    initialOpen = false,
    startedAtMs,
    endedAtMs,
    clockSkewMs = 0,
    visible = true,
    onOpenPath,
    resolvePaths,
    embeds,
    hoverTargets,
    sourceIndex,
    sourceUid,
  }: Props = $props();

  // svelte-ignore state_referenced_locally
  let open = $state(initialOpen);
  const preview = $derived(compact ? thoughtHeading(text, live) : thoughtPreview(text));
  const clock = liveClock(() => live && visible && startedAtMs !== undefined);
  const elapsed = $derived(
    spanLabel(
      activitySpanMs(
        [{ startedAtMs, endedAtMs, live }],
        (live ? (visible ? clock.ms : untrack(() => clock.ms)) : 0) - clockSkewMs,
        live,
      ),
    ),
  );
</script>

<details
  class="thought activity"
  class:compact
  bind:open
  data-block-index={sourceIndex}
  data-block-uid={sourceUid}
>
  <summary title={open ? "hide reasoning" : "show the agent's reasoning"}>
    {#if compact}
      <span class="thought-glyph" aria-hidden="true">
        <ToolGlyph kind="think" size={14} />
      </span>
    {/if}
    <span class="thought-title" class:live>{live ? "Thinking" : "Thought"}</span>
    {#if preview !== null && preview !== ""}
      <span class="thought-preview" class:heading={compact}>{preview}</span>
    {/if}
    {#if elapsed !== null}
      <span class="thought-elapsed">{elapsed}</span>
    {/if}
    <Chevron {open} />
  </summary>
  {#if open}
    <div class="thought-body">
      <Markdown {text} streaming={live} {visible} {onOpenPath} {resolvePaths} {embeds} {hoverTargets} />
    </div>
  {/if}
</details>

<style>
  .thought {
    margin: 1px 0;
  }
  .thought > summary {
    display: flex;
    align-items: center;
    gap: 6px;
    width: fit-content;
    max-width: 100%;
    margin-left: -6px;
    padding: 2px 6px;
    border-radius: 6px;
    color: var(--activity-fg, var(--muted));
    font-size: var(--text-xs);
    line-height: 1.4;
    cursor: pointer;
    user-select: none;
    list-style: none;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }
  .thought > summary::-webkit-details-marker {
    display: none;
  }
  .thought > summary:hover,
  .thought > summary:focus-visible {
    color: var(--fg);
    background: var(--hover-tint);
  }
  .thought > summary:focus-visible {
    outline: 1.5px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .thought > summary :global(.chev) {
    opacity: 0.55;
  }
  .thought.compact {
    margin: 0;
  }
  .thought.compact > summary {
    width: 100%;
    margin-left: 0;
    padding: 5px 10px;
    gap: 8px;
    border-radius: 4px;
    font-size: var(--text-xs);
  }
  .thought.compact > .thought-body {
    margin: 0 0 6px 15px;
    padding: 2px 0 2px 12px;
  }
  .thought-glyph {
    flex: none;
    display: inline-flex;
    align-items: center;
    opacity: 0.7;
  }
  .thought-title {
    flex: none;
  }
  .thought-title.live {
    animation: label-pulse 1.6s ease-in-out infinite;
  }
  :global(html.app-hidden) .thought-title.live {
    animation-play-state: paused;
  }
  @media (prefers-reduced-motion: reduce) {
    .thought-title.live {
      animation: none;
    }
  }
  .thought-preview {
    min-width: 0;
    max-width: 48ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
    font-style: italic;
  }
  .thought-preview.heading {
    font-style: normal;
    color: color-mix(in srgb, var(--fg) 70%, var(--muted));
  }
  .thought-elapsed {
    flex: none;
    color: color-mix(in srgb, var(--muted) 78%, transparent);
    font-variant-numeric: tabular-nums;
  }
  .thought[open] .thought-preview {
    display: none;
  }
  .thought-body {
    color: var(--muted);
    font-size: var(--text-sm);
    line-height: 1.55;
    border-left: 2px solid color-mix(in srgb, var(--edge) 70%, transparent);
    padding: 2px 0 2px 12px;
    margin: 2px 0 8px 2px;
  }
  /* The body keeps the row's quieter type: the markdown shell's prose size
     is the message voice. Section titles stay the body's color, bold. */
  .thought-body :global(.md) {
    font-size: inherit;
    line-height: inherit;
  }
  .thought-body :global(.md > :first-child) {
    margin-top: 0;
  }
  .thought-body :global(.md > :last-child) {
    margin-bottom: 0;
  }
</style>
