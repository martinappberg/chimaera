<script lang="ts">
  /**
   * One Outputs tile, a media card: the file's own compact viewer
   * (`shared/embed/EmbedCard`, no chrome, `thumbnail`) flush with the
   * card's top and sides at one 4:3 shape (the lead tile fills its 2×2
   * area), then a caption — the file name, and one muted line: the
   * producing chat, the age, an accent dot when newer than the viewer's last
   * look, a pin when kept. Pictures sit contained on the card's own tone;
   * a PDF page is as wide as the tile, top-aligned; tables clip; markdown,
   * code and notebooks are laid out at twice the width and drawn at half
   * size, a page thumbnail; clipped documents fade out at the bottom. Keep
   * and Remove sit over the preview's corner on hover or keyboard focus by
   * `visibility` (never a layout shift); on touch they always show.
   */
  import EmbedCard from "../shared/embed/EmbedCard.svelte";
  import { embedKind, type TargetResult } from "../shared/embed/embed";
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
    /** Two columns by two rows (the headline, with three columns). */
    big: boolean;
    /** The grid's headline picture (its caption reads as the sketch's). */
    headline?: boolean;
    onOpen: () => void;
    onKeep: () => void;
    onRemove: () => void;
  }

  let { tile, abs, info, source, fresh, now, big, headline = false, onOpen, onKeep, onRemove }: Props = $props();

  const name = $derived(outputName(tile.path));
  const kind = $derived(embedKind({ path: abs, kind: "file" }));
  /** Drawn at twice the width and half the size: a page, not a crop. (An
   *  HTML page scales itself — `HtmlBody`'s thumbnail.) */
  const scaled = $derived(kind === "markdown" || kind === "code" || kind === "notebook");
  /** Clipped at the bottom: ends in a short fade to the card's tone. */
  const fades = $derived(
    scaled || kind === "html" || kind === "pdf" || kind === "table" || kind === "xlsx",
  );
  const ageOnly = $derived(tile.ts !== null ? [shortAge(tile.ts, now)] : []);
  const meta = $derived([source, tile.ts !== null ? shortAge(tile.ts, now) : null].filter((x): x is string => x !== null && x !== ""));
</script>

{#snippet pin(size: number)}
  <svg viewBox="0 0 16 16" width={size} height={size} aria-hidden="true">
    <path d="M6 2.5h4l-.5 4 2 2.3h-7l2-2.3zM8 8.8v4.7" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round" />
  </svg>
{/snippet}

<div class="tile" class:big>
  <!-- A glance, not a viewer: the whole preview opens the file (the name
       button is the keyboard path), and the viewer inside takes no pointer
       input, so a table, a page or a note never scrolls or swallows the
       click. -->
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="preview k-{kind}" class:fades onclick={onOpen}>
    <div class="view" class:scaled>
      <EmbedCard path={abs} {info} compact thumbnail chrome={false} onOpen={() => onOpen()} />
    </div>
  </div>
  <div class="caption" class:headline>
    {#if tile.caption !== null}
      <!-- The agent's own caption (plain text) as the title; the file then
           sits in the meta line by its path. -->
      <button class="title" title="open {tile.path} in a pane" onclick={onOpen}>{tile.caption}</button>
    {:else}
      <button class="name" title="open {tile.path} in a pane" onclick={onOpen}>{name}</button>
    {/if}
    <div class="meta">
      {#if tile.caption !== null}
        <!-- Under a caption the file is named in the file face: the headline
             has room for its path and the chat; a small tile says the file
             and the age. -->
        <span class="path">{headline ? tile.path : name}</span>
        {#if (headline ? meta : ageOnly).length > 0}<span class="sep">·</span>{/if}
        <span class="what">{(headline ? meta : ageOnly).join(" · ")}</span>
      {:else if meta.length > 0}<span class="what">{meta.join(" · ")}</span>{/if}
      {#if fresh}<span class="new" title="new since you last looked"></span>{/if}
      {#if tile.kept}<span class="kept" title="kept on the dashboard">{@render pin(11)}</span>{/if}
    </div>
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
    min-width: 0;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: var(--overlay-bg);
    overflow: hidden;
    transition: border-color 0.12s ease;
  }
  .tile:hover,
  .tile:focus-within {
    border-color: color-mix(in srgb, var(--fg) 22%, var(--edge));
  }
  .tile.big {
    grid-column: span 2;
    grid-row: span 2;
  }

  /* The preview: flush with the card's top and sides (the card's radius
     clips it), one 4:3 shape for every small tile; the lead tile's fills
     its two rows. */
  .preview {
    position: relative;
    flex: none;
    aspect-ratio: 4 / 3;
    overflow: hidden;
    cursor: pointer;
  }
  /* The lead tile: at least 4:3 of its two columns, growing to fill the
     two rows beside it. */
  .big .preview {
    flex: 1 0 auto;
  }
  /* Until the file resolves: a quiet skeleton in the card's own tone. */
  .preview:has(:global(.embed-card[data-embed-kind="pending"])) {
    background: color-mix(in srgb, var(--fg) 4%, var(--overlay-bg));
  }
  .view {
    position: absolute;
    inset: 0;
  }
  .view > :global(*) {
    pointer-events: none;
  }
  /* A page thumbnail: laid out at twice the tile's width, drawn at half. */
  .view.scaled {
    inset: auto;
    top: 0;
    left: 0;
    width: 200%;
    height: 200%;
    transform: scale(0.5);
    transform-origin: 0 0;
  }
  .fades::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    bottom: 0;
    height: 28px;
    background: linear-gradient(to bottom, transparent, var(--overlay-bg));
    pointer-events: none;
  }
  /* A PDF page and an HTML report are paper (white in either theme): they
     fade into the paper, so the dark theme never gets a grey smear across
     a white page; the caption's hairline is the edge. */
  .k-pdf.fades::after,
  .k-html.fades::after {
    background: linear-gradient(to bottom, rgb(255 255 255 / 0), #ffffff);
  }

  /* The shared viewer, made to sit flush in the card. */
  .preview :global(.embed-card) {
    height: 100%;
    border: none;
    border-radius: 0;
    background: transparent;
  }
  .preview :global(.state .quiet) {
    visibility: hidden;
  }
  .preview :global(.state.tile) {
    min-height: 0;
    height: 100%;
  }
  /* A figure is drawn for paper: where its shape leaves bands, and under a
     transparent picture, the ground is white in either theme (the dark
     card's tone put dark bars around a white plot). */
  .preview.k-image {
    background: var(--figure-ground);
  }
  /* Pictures: flush, contained and centred in the preview. */
  .preview :global(.image-body) {
    height: 100%;
    box-sizing: border-box;
    padding: 0;
    background: transparent;
  }
  /* The frame takes the whole preview (the viewer sizes it from the
     picture's own pixels, which left a small picture floating in a 2×2
     tile); the picture is contained in it. */
  .preview :global(.image-body .frame) {
    width: 100% !important;
    height: 100%;
    aspect-ratio: auto !important;
    max-height: none;
    border-radius: 0;
  }
  .preview :global(.image-body .frame.loaded) {
    background: transparent;
  }
  /* A PDF: the first page as wide as the tile, from its top. */
  .preview :global(.pdf-body) {
    height: 100%;
    background: #ffffff;
  }
  .preview :global(.pdf-body .pages) {
    display: none;
  }
  /* A table fills the tile and clips; its "first 6 · ~37 rows" line is
     the open table's business. */
  .preview :global(.table-body) {
    height: 100%;
  }
  .preview :global(.table-body .scroll) {
    overflow: hidden;
    padding: 0;
  }
  .preview :global(.table-body table) {
    width: 100%;
  }
  .preview :global(.table-body .foot) {
    display: none;
  }
  /* Markdown and code at their reading size (the half scale makes them a
     page), never their own fade or scroller. */
  .preview :global(.md-body) {
    height: 100%;
    padding: 12px 16px;
  }
  .preview :global(.md-body .prose) {
    font-size: var(--text-sm);
  }
  .preview :global(.md-body.clipped::after),
  .preview :global(.nb-body.clipped::after),
  .preview :global(.code-body .more) {
    display: none;
  }
  .preview :global(.code-body),
  .preview :global(.nb-body) {
    height: 100%;
  }
  .preview :global(.code-body .scroll) {
    overflow: hidden;
  }
  .preview :global(.html-body.tile) {
    min-height: 0;
    height: 100% !important;
  }

  .caption {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 9px 12px 10px;
    border-top: 1px solid color-mix(in srgb, var(--edge) 70%, transparent);
  }
  .name {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-family: var(--file-font);
    font-size: var(--text-sm);
    font-weight: 500;
    color: var(--fg);
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .title {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-size: var(--text-sm);
    font-weight: 600;
    color: var(--fg);
    text-align: left;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    cursor: pointer;
  }
  .headline .title {
    font-size: var(--text-md);
  }
  .title:hover,
  .name:hover {
    text-decoration: underline;
  }
  .title:focus-visible,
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
    min-height: 16px;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .path {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--file-font);
  }
  .sep {
    flex: none;
  }
  .what {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Beside a path, the path gives way first. */
  .path ~ .what {
    flex: none;
    max-width: 60%;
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

  /* Over the preview's top-right corner, on a small backing that stays
     legible over any content; shown by visibility, so nothing moves. */
  .acts {
    position: absolute;
    top: 8px;
    right: 8px;
    display: flex;
    gap: 2px;
    padding: 2px;
    border: 1px solid var(--edge);
    border-radius: 7px;
    background: var(--overlay-bg);
    box-shadow: 0 1px 3px color-mix(in srgb, #000 12%, transparent);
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
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }
  .act:hover {
    color: var(--fg);
    background: var(--row-hover);
  }
  .act.on {
    color: var(--accent);
  }
  .act:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -1px;
  }
</style>
