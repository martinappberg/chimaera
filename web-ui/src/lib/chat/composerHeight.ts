export interface ManualComposerHeight {
  /** Height explicitly chosen with the grip. */
  height: number;
  /** Natural content height when that choice was made. */
  contentHeight: number;
}

/** Resolve the composer height without turning a manual resize into a lock.
 *
 * Expanding the box reserves room until the draft fills it, then content-fit
 * growth resumes. Contracting it preserves that deliberate compact offset,
 * while additional lines still grow the box by the space they require.
 */
export function composerHeightForContent(
  contentHeight: number,
  manual: ManualComposerHeight | null,
  minHeight: number,
  maxHeight: number,
): number {
  let height = contentHeight;
  if (manual !== null) {
    const growthThreshold = Math.max(manual.height, manual.contentHeight);
    height = manual.height + Math.max(0, contentHeight - growthThreshold);
  }
  return Math.max(minHeight, Math.min(maxHeight, height));
}

/** Whether `after` is `before` with characters inserted at one place and
 *  nothing removed: the only edit that can never shrink the text's height,
 *  so autosize may skip measuring it. */
export function isPureInsertion(before: string, after: string): boolean {
  if (after.length <= before.length) return false;
  let p = 0;
  while (p < before.length && before.charCodeAt(p) === after.charCodeAt(p)) p++;
  let s = 0;
  while (s < before.length - p && before.charCodeAt(before.length - 1 - s) === after.charCodeAt(after.length - 1 - s)) s++;
  return p + s === before.length;
}
