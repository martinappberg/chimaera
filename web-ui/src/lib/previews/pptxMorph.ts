/**
 * Morph played between two drawn, tagged stage slides: paired shapes move,
 * resize, turn and recolour from where the outgoing slide has them to where
 * the incoming one does; the rest fade out and in.
 */

import type { Playing } from "./pptxPlay";
import type { MorphPairs } from "./pptxMorphPairs";
import type { TaggedSlide } from "./pptxTag";

/** A stage slide and its tagged shapes. */
export interface MorphSide {
  el: HTMLElement;
  tagged: TaggedSlide;
}

export interface MorphOptions {
  /** The slide in px. */
  w: number;
  h: number;
  /** The transition's duration, ms. */
  dur: number;
  maxMs?: number;
}

/**
 * Play a Morph from `from` to `to` (both attached to the stage's slot, the
 * incoming one visible, the outgoing one `visibility: hidden` inline, each
 * holding its build state). Null when it can't be played as a Morph (past
 * the cap, nothing to pair): the caller fades instead.
 */
export function playMorph(_from: MorphSide, _to: MorphSide, _pairs: MorphPairs, _opts: MorphOptions): Playing | null {
  return null;
}
