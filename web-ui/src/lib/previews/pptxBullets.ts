/**
 * A bullet or a list number takes the weight and slant of the text it
 * introduces: PowerPoint draws it with the character formatting of its
 * paragraph's first run (a bold agenda item has a bold "1."). pptx-renderer
 * gives the marker the paragraph's font, size and bullet colour, but no
 * weight or slant, so a bold list's numbers came out regular.
 *
 * The renderer draws a marker as the paragraph block's first child, a
 * `<span>` positioned absolutely with `white-space: pre`, followed by the
 * runs. `styleBullets` reads only inline styles (a thumbnail is styled
 * before it is attached) and sets only the marker's own `font-weight` and
 * `font-style`, where the renderer left them unset.
 */

/** The weight and slant a marker lacks and its first run has; null: nothing to set. */
export function bulletLook(marker: { fontWeight: string; fontStyle: string }, run: { fontWeight: string; fontStyle: string }): { fontWeight?: string; fontStyle?: string } | null {
  const out: { fontWeight?: string; fontStyle?: string } = {};
  if (marker.fontWeight === "" && isBold(run.fontWeight)) out.fontWeight = run.fontWeight;
  if (marker.fontStyle === "" && run.fontStyle === "italic") out.fontStyle = "italic";
  return out.fontWeight === undefined && out.fontStyle === undefined ? null : out;
}

function isBold(w: string): boolean {
  if (w === "bold" || w === "bolder") return true;
  return /^[0-9]{3,4}$/.test(w) && Number(w) >= 600 && Number(w) <= 1000;
}

/** The renderer's marker span of a paragraph block, if it has one. */
function markerOf(block: Element): HTMLElement | null {
  const first = block.firstElementChild;
  if (!(first instanceof HTMLElement) || first.tagName !== "SPAN") return null;
  return first.style.position === "absolute" && first.style.whiteSpace === "pre" ? first : null;
}

/** The first run after a marker: the first following element that carries text. */
function firstRun(marker: HTMLElement): HTMLElement | null {
  for (let el = marker.nextElementSibling; el !== null; el = el.nextElementSibling) {
    if (!(el instanceof HTMLElement) || (el.textContent ?? "") === "") continue;
    // A link or a wrapper holds the run's span.
    if (el.style.fontWeight !== "" || el.style.fontStyle !== "" || el.tagName === "SPAN") return el;
    const inner = el.querySelector<HTMLElement>("span");
    return inner ?? el;
  }
  return null;
}

/** Give every marker on a drawn slide its first run's weight and slant;
 *  returns how many it changed. */
export function styleBullets(slideEl: HTMLElement): number {
  let n = 0;
  for (const span of Array.from(slideEl.querySelectorAll<HTMLElement>("span"))) {
    const block = span.parentElement;
    if (block === null || markerOf(block) !== span) continue;
    const run = firstRun(span);
    if (run === null) continue;
    const look = bulletLook(span.style, run.style);
    if (look === null) continue;
    if (look.fontWeight !== undefined) span.style.fontWeight = look.fontWeight;
    if (look.fontStyle !== undefined) span.style.fontStyle = look.fontStyle;
    n += 1;
  }
  return n;
}
