import { placeOffset } from "./mdDoc";

/** The first block crossing the top of the viewport. The article can have
 * thousands of children and its paragraphs swap with equal-height slots.
 * Keep an index, never a reference to a potentially detached paragraph. */
export function readingPlace(
  count: number,
  rect: (i: number) => { top: number; bottom: number; height: number },
  top: number,
) {
  let lo = 0;
  let hi = count;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (rect(mid).bottom <= top + 1) lo = mid + 1;
    else hi = mid;
  }
  if (lo === count) return null;
  const box = rect(lo);
  const offset = box.top - top;
  return {
    index: lo,
    offsetAt: (height: number) => placeOffset(offset, box.height, height),
  };
}

/** Keep the same point on the page under the PDF viewer's reading line.
 * The gaps and padding between pages stay fixed when the paper scales. */
export function pdfReadingTop(
  scrollTop: number,
  pageTop: number,
  nextPageTop: number,
  ratio: number,
  height: number,
  nextHeight: number,
): number {
  if (scrollTop <= 0) return 0;
  const point = scrollTop + height / 3 - pageTop;
  return Math.max(0, nextPageTop + point * ratio - nextHeight / 3);
}
