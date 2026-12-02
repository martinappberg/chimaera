<script lang="ts">
  /**
   * One slide of a .pptx drawn into a card's box (`shared/embed/DeckBody`,
   * which reserves it): in a chat's prose, a hover preview, the Finder's
   * side preview. The viewer's own pipeline — `leaseDeck` (the viewer's
   * loader, one read per deck however many slides show), `drawSlide`
   * (laid out, drawn, sanitized) and, for a reference that names a click,
   * `applyState` on the tagged slide — fitted into the box with a transform.
   *
   * It is a still: the state lands at once and nothing plays. It draws only
   * while its box is near a viewport and its pane is on screen, and lets
   * the slide and its lease go when the box scrolls well away or the pane
   * has been parked a while, so a long transcript holds only the slides
   * around the reader (a parked pane keeps its slides for minutes: a chat
   * switched back to redraws nothing). The deck is hostile input: nothing
   * of it reaches the page except through `drawSlide`, and the drawn slide
   * is `inert`.
   */
  import { untrack } from "svelte";
  import type { DeckSlideProps } from "../shared/embed/deckSlide";
  import { deckHeldBytes, slideIndex, type Deck } from "./pptxDeck";
  import { drawSlide, holdFonts, type DrawnSlide } from "./pptxDraw";
  import { DeckEmbedError, leaseDeck, queueDraw, type HeldDeck } from "./pptxEmbedDecks";
  import type { MediaUrlUser } from "./pptxMediaUrls";
  import { applyState } from "./pptxPlay";
  import { slidePalette } from "./pptxStage.svelte";
  import { paneVisibility } from "./viewLifecycle.svelte";

  let { path, version, size, at, active, onPlace }: DeckSlideProps = $props();

  /** A parked pane keeps its slides this long, then lets them go; the
   *  reveal draws them again. Parking costs only memory (the slides near
   *  the reader, the deck's lease), while a reveal after the release
   *  re-reads, re-parses and redraws every slide in reach: long enough to
   *  cover moving between a chat and its deck or terminal while an agent
   *  works, short enough that a chat left parked doesn't hold a deck. */
  const PARKED_RELEASE_MS = 5 * 60_000;
  /** A leased deck is not counted against the pool's idle cap, so each
   *  parked chat showing another deck holds one parsed: one holding more
   *  than this (its XML and the pictures read so far, `deckHeldBytes`; a
   *  deck is read by range, so its file's size says nothing), or still
   *  being read, is let go after `PARKED_BIG_RELEASE_MS`, so the decks held
   *  for minutes are small ones. */
  const PARKED_BIG_BYTES = 16 * 1024 * 1024;
  const PARKED_BIG_RELEASE_MS = 30_000;
  /** Drawn from this far outside the scroller's viewport… */
  const NEAR = "480px 0px";
  /** …and let go this far out: wide apart, so reading back and forth
   *  around an edge never redraws. */
  const FAR = "2400px 0px";

  let host = $state<HTMLElement | null>(null);
  let stage = $state<HTMLElement | null>(null);
  let box = $state({ w: 0, h: 0 });
  /** The slide's own size, in the renderer's px. */
  let slide = $state({ w: 960, h: 540 });
  let note = $state<string | null>(null);
  /** Within reach of the viewport (two-way, with the hysteresis above). */
  let close = $state(false);

  function scrollParent(el: HTMLElement): Element | null {
    for (let p = el.parentElement; p !== null; p = p.parentElement) {
      const oy = getComputedStyle(p).overflowY;
      if (oy === "auto" || oy === "scroll") return p;
    }
    return null;
  }

  $effect(() => {
    const el = host;
    if (el === null) return;
    const ro = new ResizeObserver(() => (box = { w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    box = { w: el.clientWidth, h: el.clientHeight };
    if (typeof IntersectionObserver === "undefined") {
      close = true;
      return () => ro.disconnect();
    }
    const root = scrollParent(el);
    const nearing = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) close = true;
      },
      { root, rootMargin: NEAR },
    );
    const leaving = new IntersectionObserver(
      (entries) => {
        const last = entries[entries.length - 1];
        if (last !== undefined && !last.isIntersecting) close = false;
      },
      { root, rootMargin: FAR },
    );
    nearing.observe(el);
    leaving.observe(el);
    return () => {
      ro.disconnect();
      nearing.disconnect();
      leaving.disconnect();
    };
  });

  // The pane's layer (a chat tab parked behind another): no `visible` prop
  // reaches a card, so the layer's own flag is watched.
  const onScreen = paneVisibility(
    () => undefined,
    () => host,
  );
  let parked = $state(false);
  /** The deck this card's lease holds once read (plain: the parked timer
   *  reads it when it fires). */
  let heldDeck: Deck | null = null;
  $effect(() => {
    if (onScreen.pane) {
      parked = false;
      return;
    }
    // Weighed when the short wait ends, by what the lease holds by then.
    let t = setTimeout(() => {
      const d = heldDeck;
      if (d === null || deckHeldBytes(d) > PARKED_BIG_BYTES) parked = true;
      else t = setTimeout(() => (parked = true), PARKED_RELEASE_MS - PARKED_BIG_RELEASE_MS);
    }, PARKED_BIG_RELEASE_MS);
    return () => clearTimeout(t);
  });

  const wanted = $derived(active && close && !parked);

  /** Draw the slide into `into`, its pictures' URLs taken through `urls`
   *  (released by the caller when the drawing goes, or at once on null). */
  function show(held: HeldDeck, into: HTMLElement, urls: MediaUrlUser): DrawnSlide | null {
    const d = held.deck;
    const pres = d.presentation;
    const n = pres.slides.length;
    const i = slideIndex(d, at);
    if (i === null) {
      note = at.slideId !== undefined ? `no slide with id ${at.slideId} in this deck` : n === 1 ? "this deck has 1 slide" : `this deck has ${n} slides`;
      onPlace?.(null);
      return null;
    }
    const tag = at.click !== undefined;
    const got = drawSlide(pres, i, { mediaUrlCache: urls.cache, tag });
    if (got === null) {
      note = "this slide couldn't be drawn";
      onPlace?.({ slide: i + 1, of: n, click: null });
      return null;
    }
    slide = { w: pres.width, h: pres.height };
    // Attached at once: the renderer finishes text layout asynchronously,
    // and a detached slide measures as empty.
    into.replaceChildren(got.handle.element);
    let click: number | null = null;
    try {
      if (at.click !== undefined && got.tagged !== null) {
        // The landed state of that click, held to the slide's own clicks; a
        // slide with no builds is shown as drawn.
        const states = held.timings.of(pres.slides[i], () => null)?.states ?? [];
        const k = Math.min(at.click, states.length - 1);
        const state = states[k];
        if (state !== undefined) {
          applyState(got.tagged, state, pres.width, pres.height, slidePalette(pres, i, held.palettes));
          click = k;
        }
      }
    } catch {
      // A slide whose click state can't be put on is not shown at another
      // state as if it were that one: it goes, whole, and the tile says so.
      got.handle.dispose();
      got.handle.element.remove();
      note = "this slide couldn't be drawn";
      onPlace?.({ slide: i + 1, of: n, click: null });
      return null;
    }
    // The slide is on the page: a host's callback failing must not take
    // it down (its URLs would count as unheld under a shown picture).
    try {
      onPlace?.({ slide: i + 1, of: n, click });
    } catch {
      // The host's own failure; the slide stays drawn.
    }
    return got;
  }

  $effect(() => {
    const into = stage;
    const p = path;
    const v = version;
    // The slide and the click it stands at: another one is another drawing.
    void at.slide;
    void at.slideId;
    void at.click;
    if (!wanted || into === null) return;
    let gone = false;
    let got: DrawnSlide | null = null;
    /** This drawing's hold on the deck's media URLs (`MediaUrls.user`). */
    let urls: MediaUrlUser | null = null;
    const lease = leaseDeck(p, v, untrack(() => size));
    let cancelDraw: (() => void) | null = null;
    /** The deck's embedded fonts, held with the lease (`holdFonts`): a slide
     *  of it scrolled away while another stays leaves the font set alone. */
    let releaseFonts: (() => void) | null = null;
    lease.ready.then(
      (held) => {
        if (gone) return;
        heldDeck = held.deck;
        releaseFonts = holdFonts(held.deck.presentation);
        // In its turn: a row of slides arriving together is drawn across
        // frames, not in one long task.
        cancelDraw = queueDraw(() => {
          cancelDraw = null;
          if (gone) return;
          note = null;
          urls = held.mediaUrls.user();
          try {
            got = show(held, into, urls);
          } catch {
            got = null;
            note = "this slide couldn't be drawn";
          }
          if (got === null) {
            urls.release();
            urls = null;
          }
        });
      },
      (e: unknown) => {
        if (gone) return;
        note = e instanceof DeckEmbedError ? e.message : "the deck could not be read";
      },
    );
    return () => {
      gone = true;
      cancelDraw?.();
      if (got !== null) {
        got.handle.dispose();
        got.handle.element.remove();
      }
      // After the drawing, before the lease: a deck let go with no drawing
      // holding a URL hands its pictures to a newer version of the file.
      urls?.release();
      releaseFonts?.();
      heldDeck = null;
      lease.release();
    };
  });

  const fit = $derived(box.w > 0 && box.h > 0 ? Math.min(box.w / slide.w, box.h / slide.h) : 0);
  const left = $derived((box.w - slide.w * fit) / 2);
  const top = $derived((box.h - slide.h * fit) / 2);
</script>

<div class="deck-slide" bind:this={host}>
  <div
    class="fit"
    bind:this={stage}
    inert
    aria-hidden="true"
    style:width="{slide.w}px"
    style:height="{slide.h}px"
    style:transform="translate({left}px, {top}px) scale({fit})"
  ></div>
  {#if note !== null}<span class="note">{note}</span>{/if}
</div>

<style>
  .deck-slide {
    position: absolute;
    inset: 0;
    overflow: hidden;
    /* A layout boundary around the drawn slide, as `.strip` is around the
       viewer's thumbnails: the renderer's text-fit reads (`DeckBody`'s
       `.frame` note) need not lay out the transcript. Absolutely placed and
       clipped already, so neither value can move or cut anything. */
    contain: layout paint;
  }
  /* Slides are authored on white in their own light scheme, and text the
     deck leaves unstyled is black: never the theme's or the prose's
     inherited colour, font or spacing (as the viewer's stage, `PptxView`). */
  .fit {
    position: absolute;
    left: 0;
    top: 0;
    transform-origin: 0 0;
    pointer-events: none;
    user-select: none;
    -webkit-user-select: none;
    color-scheme: light;
    color: #000;
    font: initial;
    line-height: normal;
    letter-spacing: normal;
    word-spacing: normal;
    text-align: left;
    text-indent: 0;
    text-transform: none;
    white-space: normal;
    overflow-wrap: normal;
    word-break: normal;
    hyphens: manual;
    font-variant: normal;
  }
  /* The viewer turns optical sizing off for WebKit so a slide's lines are
     the same at every fit (`PptxView`'s note); a still must wrap as the
     viewer's slide does. */
  @supports (font: -apple-system-body) {
    .fit {
      font-optical-sizing: none;
    }
  }
  /* A link on a slide looks as the deck made it, not as a link in the
     prose around the card. */
  .deck-slide .fit :global(a) {
    color: revert;
    text-decoration: revert;
    transition: none;
  }
  .note {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 8px;
    color: var(--muted);
    font-size: var(--text-xs);
    text-align: center;
  }
</style>
