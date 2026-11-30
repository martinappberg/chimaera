/**
 * Drawing one slide of a loaded deck: the one pipeline every surface that
 * shows a .pptx slide goes through — the viewer's stage, thumbnails and
 * presenter frames (`PptxView`), and a slide embedded in a chat or a hover
 * card (`PptxSlideEmbed`). Laid out through `materializeSlide` (so a
 * placeholder takes its layout's fill), drawn by pptx-renderer with PDF.js
 * off, bullets given their weight, tagged when builds will act on it, then
 * sanitized. A slide that fails anywhere after it was drawn is let go whole:
 * an unsanitized slide must never reach the page.
 *
 * The caller attaches the element at once: the renderer finishes text
 * layout asynchronously (fonts, autofit), and a detached slide measures as
 * empty and loses its text.
 */

import { renderSlide, type PresentationData, type SlideHandle, type SlideRendererOptions } from "@aiden0z/pptx-renderer";
import { sanitizeRendered } from "./officeSafety";
import { styleBullets } from "./pptxBullets";
import { materializeSlide } from "./pptxDeck";
import { pruneTagged, tagSlide, type TaggedSlide } from "./pptxTag";

export interface DrawnSlide {
  handle: SlideHandle;
  /** The slide's shapes by id, when it was drawn `tag`ged. */
  tagged: TaggedSlide | null;
}

export interface DrawOptions {
  /** Blob URLs for the deck's media, shared by every draw of the deck and
   *  revoked by whoever owns the deck. */
  mediaUrlCache: Map<string, string>;
  /** Tag the top-level shapes and paragraphs, for a build state. */
  tag?: boolean;
  onNodeError?: SlideRendererOptions["onNodeError"];
  onNavigate?: SlideRendererOptions["onNavigate"];
}

/** Draw slide `i` (0-based) of `pres`; null when it cannot be drawn. */
export function drawSlide(pres: PresentationData, i: number, o: DrawOptions): DrawnSlide | null {
  const slide = pres.slides[i];
  if (slide === undefined) return null;
  let handle: SlideHandle;
  try {
    // Laid out here, not by the renderer: a placeholder first takes its
    // fill and outline from its layout (`materializeSlide`).
    materializeSlide(pres, slide);
    handle = renderSlide(pres, slide, {
      mediaUrlCache: o.mediaUrlCache,
      pdfjs: false,
      ...(o.onNodeError !== undefined ? { onNodeError: o.onNodeError } : {}),
      ...(o.onNavigate !== undefined ? { onNavigate: o.onNavigate } : {}),
    });
  } catch {
    return null;
  }
  try {
    // A bullet or a number is as bold as the text it introduces.
    styleBullets(handle.element);
    // Tagged before sanitizing, which keeps `data-*` but may drop elements.
    const tagged = o.tag === true ? tagSlide(handle.element, slide.nodes) : null;
    // Defense in depth: the package was stripped of remote targets, and
    // this makes sure nothing in the laid-out slide still points out.
    sanitizeRendered([handle.element]);
    if (tagged !== null) pruneTagged(handle.element, tagged);
    return { handle, tagged };
  } catch {
    handle.dispose();
    handle.element.remove();
    return null;
  }
}
