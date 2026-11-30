/**
 * The shared open/close motion (the `--motion-fold` / `--motion-fade` /
 * `--ease-fold` tokens in app.css): a height ease with a short fade, for
 * anything that appears or goes in place — an item's reasons, the Open
 * card's rows, the dashboard's folds and reply box. Svelte turns it into CSS
 * keyframes (no per-frame script); reduced motion makes it instant.
 *
 * A leaf: the dashboard imports it too.
 */

import { cubicOut } from "svelte/easing";
import { slide, type TransitionConfig } from "svelte/transition";

function tokenMs(name: string, fallback: number): number {
  if (typeof document === "undefined") return fallback;
  const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  if (raw === "") return fallback;
  const n = parseFloat(raw);
  if (!Number.isFinite(n)) return fallback;
  return raw.endsWith("ms") ? n : raw.endsWith("s") ? n * 1000 : n;
}

/** The fold's duration now (0 under reduced motion). */
export function foldMs(): number {
  if (typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches) return 0;
  return tokenMs("--motion-fold", 180);
}

/** In and out in place: the height eases, the content fades. */
export function fold(node: Element): TransitionConfig {
  const duration = foldMs();
  if (duration === 0) return { duration: 0 };
  const s = slide(node, { duration, easing: cubicOut });
  return {
    ...s,
    // The fade finishes a little ahead of the height, so text never shows
    // squeezed under a closing edge.
    css: (t: number, u: number) => `${s.css?.(t, u) ?? ""};opacity:${Math.min(1, t * 1.25)}`,
  };
}
