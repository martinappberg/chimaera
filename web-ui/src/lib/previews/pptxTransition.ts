/**
 * A slide's transition played between two drawn stage slides: the outgoing
 * one and the incoming one, stacked in the stage's slot.
 *
 * Everything a transition shows rides on Web Animations with `fill: "both"`
 * (the outgoing slide's `visibility`, both slides' stacking, opacity,
 * `translate` and masks): at the end, or on `finish()`, they are cancelled
 * and anything added to the slot is removed, in one task, so the picture
 * is the incoming slide alone and nothing is left inline.
 */

import type { Playing } from "./pptxPlay";
import type { Transition } from "./pptxTiming";

/** The two slides of a change, as the stage holds them: both attached to
 *  the slot at (0, 0), `w`×`h` slide px, the incoming one visible and the
 *  outgoing one `visibility: hidden` inline. */
export interface SlideSwap {
  from: HTMLElement;
  to: HTMLElement;
  w: number;
  h: number;
}

export interface TransitionOptions {
  /** No motion: the change cuts. */
  reduced?: boolean;
  /** Longest a transition plays before it lands. */
  maxMs?: number;
}

/** Longest a transition plays. */
export const TRANSITION_MAX_MS = 20_000;

/** How the viewer plays a transition: as PowerPoint draws it (`motion`),
 *  at once (`cut`), or as a fade, with why. */
export function transitionPlayed(tr: Transition): { as: "motion" | "cut" | "fade"; note: string | null } {
  if (tr.kind === "none" || tr.kind === "cut") return { as: "cut", note: null };
  if (tr.kind === "fade") return { as: "motion", note: null };
  return { as: "fade", note: `this slide's transition (${tr.kind}) plays as a fade` };
}

/** Play `tr` from `swap.from` to `swap.to`. `finish()` lands at once. */
export function playTransition(swap: SlideSwap, tr: Transition, opts: TransitionOptions = {}): Playing {
  let resolve!: () => void;
  const finished = new Promise<void>((r) => (resolve = r));
  const anims: Animation[] = [];
  let done = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const land = (): void => {
    if (done) return;
    done = true;
    if (timer !== undefined) clearTimeout(timer);
    for (const a of anims) a.cancel();
    resolve();
  };
  const playing: Playing = { finished, finish: land, approximate: false };
  const duration = Math.min(Math.max(0, tr.dur), opts.maxMs ?? TRANSITION_MAX_MS);
  if (opts.reduced === true || transitionPlayed(tr).as === "cut" || !(duration > 0) || typeof swap.to.animate !== "function") {
    land();
    return playing;
  }
  try {
    const timing = { duration, fill: "both", easing: "linear" } as const;
    anims.push(swap.from.animate([{ visibility: "visible", zIndex: 0 }, { visibility: "visible", zIndex: 0 }], timing));
    anims.push(swap.to.animate([{ opacity: 0, zIndex: 1 }, { opacity: 1, zIndex: 1 }], timing));
    timer = setTimeout(land, duration);
  } catch {
    land();
  }
  return playing;
}
