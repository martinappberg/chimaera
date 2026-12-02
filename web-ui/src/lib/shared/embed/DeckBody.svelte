<script lang="ts">
  /**
   * One slide of a PowerPoint deck in a card: the slide a reference names
   * (`#slide=3`, `#slide=id:257`, at a click with `&click=2`), or the first
   * when it names none, drawn live by the viewer's own renderer.
   *
   * This half is the box. It is 16:9 from the moment the card mounts and
   * never changes: a deck of another shape is fitted inside it, so nothing
   * around the card moves when the deck arrives, and a row of slides is a
   * row of equal tiles. The half that reads the deck and draws belongs to
   * `previews/` and comes through `deckSlide.ts` (loaded when a slide is
   * first near a viewport). The slide is a picture here: it takes no focus
   * and no pointer; one button over it opens the deck at that slide.
   */
  import { untrack, type Component } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import FileIcon from "../FileIcon.svelte";
  import { deckSlideLoader, type DeckPlace, type DeckSlideProps, type DeckSpot } from "./deckSlide";

  interface Props {
    path: string;
    version: string;
    size: number | null;
    at: DeckSpot;
    /** What the button says it opens (the caption, else the file's name). */
    name: string;
    /** Which slide and click that is, in the card's words ("slide 6 · click
     *  1"); empty when nothing is named. */
    where?: string;
    /** The card has no other control that opens the deck (no header): the
     *  slide's button is then the keyboard's way in. With a header, the
     *  name there is, and the tile is one Tab stop, not two. */
    tabStop?: boolean;
    compact: boolean;
    active: boolean;
    /** Past the host's budget of drawn slides: the box stays, nothing is
     *  read or drawn, the button still opens the deck. */
    idle?: boolean;
    /** The deck is not there to draw (not resolved yet, missing, out of
     *  reach): the box says `text` and its button does `action` (none when
     *  empty) instead of opening. */
    hold?: { text: string; action: string } | null;
    onOpen: () => void;
    onPlace?: (place: DeckPlace | null) => void;
    /** Makes the slide a handle on the file (drag, right-click). */
    grip?: Attachment<HTMLElement>;
  }

  let {
    path,
    version,
    size,
    at,
    name,
    where = "",
    tabStop = true,
    compact,
    active,
    idle = false,
    hold = null,
    onOpen,
    onPlace,
    grip,
  }: Props = $props();

  /** A chunk that failed to load is asked for again a few times, a while
   *  apart: a blip on the way to the host must not leave a tile blank for
   *  as long as it stays mounted. */
  const RETRY_MS = 4000;
  const RETRIES = 3;

  let View = $state.raw<Component<DeckSlideProps> | null>(null);
  let unavailable = $state(false);
  /** Bumped to ask again. */
  let attempt = $state(0);

  // The renderer's chunk: asked for once a slide is first near.
  $effect(() => {
    const n = attempt;
    if (!active || idle || hold !== null) return;
    if (untrack(() => View) !== null) return;
    const load = deckSlideLoader();
    let gone = false;
    let retry: ReturnType<typeof setTimeout> | null = null;
    const failed = (): void => {
      if (gone) return;
      unavailable = true;
      if (n < RETRIES) retry = setTimeout(() => (attempt = n + 1), RETRY_MS);
    };
    if (load === null) failed();
    else {
      load().then((c) => {
        if (gone) return;
        View = c;
        unavailable = false;
      }, failed);
    }
    return () => {
      gone = true;
      if (retry !== null) clearTimeout(retry);
    };
  });
</script>

<div class="deck-body" class:tile={compact}>
  <div class="frame">
    {#if hold !== null}
      {#if hold.text !== ""}<span class="note"><span class="said">{hold.text}</span></span>{/if}
      {#if hold.action !== ""}
        <button class="open again" title={hold.action} aria-label="{hold.action}: {name}" onclick={onOpen}></button>
      {/if}
    {:else}
      {#if idle || (unavailable && View === null)}
        <span class="note">
          <FileIcon {path} size={22} />
          <span>{idle ? "open to see this slide" : "this slide can't be drawn here"}</span>
        </span>
      {:else if View !== null}
        <View {path} {version} {size} {at} {active} {onPlace} />
      {/if}
      <button
        class="open"
        title="open in a pane"
        aria-label="open {name}{where !== '' ? `, ${where}` : ''}"
        tabindex={tabStop ? 0 : -1}
        onclick={onOpen}
        {@attach grip}
      ></button>
    {/if}
  </div>
</div>

<style>
  .deck-body {
    padding: 8px;
    background: color-mix(in srgb, var(--fg) 4%, transparent);
  }
  .deck-body.tile {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    min-height: 0;
  }
  /* The reserved box: its width from the card, its height from the ratio,
     both fixed before anything loads. */
  .frame {
    position: relative;
    width: 100%;
    /* An image embed's cap: 420px tall (`ImageBody`), so this wide at 16:9. */
    max-width: 746.67px;
    margin: 0 auto;
    aspect-ratio: 16 / 9;
    overflow: hidden;
    /* A layout island, as each `.thumb` in `PptxView` is: pptx-renderer fits
       every text box by writing a style and reading its size, once at the
       draw and again two frames later, and each read is a forced layout.
       Without this, in WebKit each read laid out the transcript around the
       slide (a streaming reply keeps it dirty). The box's size comes from
       its width and the ratio, never its content, so the size containment a
       skipped frame gets cannot change it. WebKit before 18 ignores this
       declaration and keeps only `PptxSlideEmbed`'s `contain`. */
    content-visibility: auto;
    border-radius: 4px;
    background: color-mix(in srgb, var(--fg) 5%, transparent);
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--edge) 80%, transparent);
  }
  /* A glance (the hover preview) is as tall as its card allows. */
  .tile .frame {
    width: auto;
    height: 100%;
    max-width: 100%;
  }
  .open {
    position: absolute;
    inset: 0;
    display: block;
    width: 100%;
    height: 100%;
    padding: 0;
    border: none;
    border-radius: inherit;
    background: none;
    cursor: zoom-in;
  }
  .open:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .open.again {
    cursor: pointer;
  }
  .said {
    overflow-wrap: anywhere;
  }
  .note {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 8px;
    color: var(--muted);
    font-size: var(--text-xs);
    text-align: center;
  }
</style>
