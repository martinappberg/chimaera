/**
 * A PowerPoint slide in an embed card, without `shared/` knowing the viewer:
 * the card (`DeckBody.svelte`) reserves the slide's box and asks this leaf
 * for the component that draws into it, which the app registers at start
 * (`App.svelte`: a lazy import of `previews/PptxSlideEmbed.svelte`, so the
 * renderer loads only when a slide is first shown). A leaf on purpose:
 * App sits in the always-loaded entry and imports nothing else from here.
 */

import type { Component } from "svelte";

/** The slide a reference names: by place (1-based) or by the deck's own
 *  id, at a click (0: as it opens; absent: as drawn). Neither: the first. */
export interface DeckSpot {
  slide?: number;
  slideId?: number;
  click?: number;
}

/** Where the named slide turned out to stand, once the deck was read. */
export interface DeckPlace {
  /** 1-based. */
  slide: number;
  /** Slides in the deck. */
  of: number;
  /** The click shown (held to the slide's own clicks); null: as drawn. */
  click: number | null;
}

export interface DeckSlideProps {
  /** The deck, absolute. */
  path: string;
  /** Its version token: a new one is another deck. */
  version: string;
  /** Its size in bytes, when known. */
  size: number | null;
  at: DeckSpot;
  /** The card is near its scroller's viewport. */
  active: boolean;
  /** The slide's place once known; null when the deck has no such slide. */
  onPlace?: (place: DeckPlace | null) => void;
}

export type DeckSlideLoader = () => Promise<Component<DeckSlideProps>>;

let loader: DeckSlideLoader | null = null;

/** Register (or, at teardown, clear) the component that draws a slide. */
export function setDeckSlideLoader(next: DeckSlideLoader | null): void {
  loader = next;
}

export function deckSlideLoader(): DeckSlideLoader | null {
  return loader;
}
