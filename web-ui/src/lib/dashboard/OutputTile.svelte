<script lang="ts">
  /**
   * One Outputs tile: the file's own compact viewer (`shared/embed/
   * EmbedCard`, no chrome) in a fixed-height body, the file name, and one
   * meta line — the producing chat, the age, an accent dot when newer than
   * the viewer's last look, a pin when kept. Keep and Remove sit over the
   * body's corner and appear on hover or keyboard focus by `visibility`
   * (never a layout shift); on touch they always show.
   */
  import EmbedCard from "../shared/embed/EmbedCard.svelte";
  import type { TargetResult } from "../shared/embed/embed";
  import { outputName, type OutputTile } from "./outputs";
  import { shortAge } from "./recent";

  interface Props {
    tile: OutputTile;
    /** Absolute path of the file. */
    abs: string;
    info: TargetResult | null;
    /** The producing chat's name, when known. */
    source: string | null;
    fresh: boolean;
    now: number;
    /** Two columns by two rows (the lead picture). */
    big: boolean;
    onOpen: () => void;
    onKeep: () => void;
    onRemove: () => void;
  }

  let { tile, abs, info, source, fresh, now, big, onOpen, onKeep, onRemove }: Props = $props();

  const name = $derived(outputName(tile.path));
  const meta = $derived([source, tile.ts !== null ? shortAge(tile.ts, now) : null].filter((x): x is string => x !== null && x !== ""));
</script>

{#snippet pin(size: number)}
  <svg viewBox="0 0 16 16" width={size} height={size} aria-hidden="true">
    <path d="M6 2.5h4l-.5 4 2 2.3h-7l2-2.3zM8 8.8v4.7" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round" />
  </svg>
{/snippet}

<div class="tile" class:big>
  <!-- A glance, not a viewer: the whole body opens the file (the name button
       is the keyboard path), and the viewer inside takes no pointer input, so
       a table, a page or a note never scrolls or swallows the click. -->
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="body" onclick={onOpen}>
    <EmbedCard path={abs} {info} compact thumbnail chrome={false} onOpen={() => onOpen()} />
  </div>
  <button class="name" title="open {tile.path} in a pane" onclick={onOpen}>{name}</button>
  <div class="meta">
    {#if meta.length > 0}<span class="what">{meta.join(" · ")}</span>{/if}
    {#if fresh}<span class="new" title="new since you last looked"></span>{/if}
    {#if tile.kept}<span class="kept" title="kept on the dashboard">{@render pin(11)}</span>{/if}
  </div>
  <div class="acts">
    <button
      class="act"
      class:on={tile.kept}
      aria-pressed={tile.kept}
      title={tile.kept ? "stop keeping this on the dashboard" : "keep this on the dashboard"}
      aria-label={tile.kept ? `stop keeping ${name}` : `keep ${name}`}
      onclick={onKeep}>{@render pin(12)}</button
    >
    <button class="act" title="remove from the dashboard" aria-label="remove {name} from the dashboard" onclick={onRemove}>
      <svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
        <path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
      </svg>
    </button>
  </div>
</div>

<style>
  .tile {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
    padding: 8px 8px 9px;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: var(--overlay-bg);
  }
  .tile.big {
    grid-column: span 2;
    grid-row: span 2;
  }
  /* One height for every small tile: the tallest compact viewer whole —
     a table's tile (shared/embed/TableBody: a header and six rows of
     22px + a 1px rule, 4px insets top and bottom = 169px, then its
     caption line, ~28px) = 197px, rounded up. The lead tile spans two rows
     and lets its body fill the rest (flex), so the grid lines up. */
  .body {
    height: 200px;
    min-height: 0;
    border-radius: 5px;
    overflow: hidden;
    background: color-mix(in srgb, var(--fg) 3%, transparent);
    cursor: pointer;
  }
  .body > :global(*) {
    pointer-events: none;
  }
  /* The table and code viewers scroll in their own tile mode; here they clip. */
  .body :global(.scroll) {
    overflow: hidden;
  }
  .big .body {
    flex: 1;
    height: auto;
    min-height: 300px;
  }
  .name {
    appearance: none;
    border: none;
    background: none;
    padding: 0 2px;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-xs);
    font-weight: 500;
    color: var(--fg);
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .name:hover {
    text-decoration: underline;
  }
  .name:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
    border-radius: 2px;
  }
  .meta {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 14px;
    padding: 0 2px;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .what {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .new {
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
  }
  .kept {
    flex: none;
    display: inline-flex;
    margin-left: auto;
  }
  .acts {
    position: absolute;
    top: 13px;
    right: 13px;
    display: flex;
    gap: 4px;
    visibility: hidden;
  }
  .tile:hover .acts,
  .tile:focus-within .acts {
    visibility: visible;
  }
  @media (hover: none) {
    .acts {
      visibility: visible;
    }
  }
  .act {
    width: 22px;
    height: 22px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: 1px solid var(--edge);
    border-radius: 6px;
    background: var(--overlay-bg);
    color: var(--muted);
    cursor: pointer;
  }
  .act:hover {
    color: var(--fg);
  }
  .act.on {
    color: var(--accent);
  }
  .act:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
</style>
