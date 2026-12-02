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
 * empty and loses its text. A surface that shows a deck holds its embedded
 * fonts (`holdFonts`) so draws coming and going leave the page's font set
 * alone.
 */

import { renderSlide, type PresentationData, type SlideData, type SlideHandle, type SlideRendererOptions } from "@aiden0z/pptx-renderer";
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
    return { handle: keptFonts(pres, handle), tagged };
  } catch {
    handle.dispose();
    handle.element.remove();
    return null;
  }
}

// --- embedded fonts ----------------------------------------------------------------

/**
 * The renderer counts a deck's embedded font faces per draw, and takes a
 * face out of `document.fonts` once its last draw is let go; the next draw
 * that needs it puts it back. Every change to the font set invalidates
 * fonts document-wide in WebKit (all the window's text restyles, a chat's
 * included), so a thumbnail leaving the strip's range or a chat slide
 * scrolled away restyled everything. While a surface holds the deck
 * (`holdFonts`: a viewer for the version it shows, an embed for its lease),
 * a draw let go first hands the faces still registered to a keeper: a
 * slide drawn off the page whose only text names those typefaces, so the
 * renderer counts them used until the last hold ends. A deck without
 * embedded fonts holds nothing.
 */
export interface FontEnv {
  /** The families in the page's font set now. */
  registered(): Iterable<string>;
  /** Draw a keeper naming `typefaces`; its dispose, or null when it could
   *  not be drawn. */
  keep(pres: PresentationData, typefaces: readonly string[]): (() => void) | null;
}

interface FontHold {
  holders: number;
  /** Render families a keeper holds. */
  kept: Set<string>;
  keepers: (() => void)[];
  /** A look at the font set is queued. */
  queued: boolean;
}

/** The holds per deck (one per window: `holdFonts`; a test makes its own). */
export class FontHolds {
  readonly #env: FontEnv;
  readonly #holds = new WeakMap<PresentationData, FontHold>();

  constructor(env: FontEnv) {
    this.#env = env;
  }

  /** Hold `pres`'s embedded fonts; returns the release (idempotent). */
  hold(pres: PresentationData): () => void {
    if ((pres.embeddedFonts?.length ?? 0) === 0) return () => {};
    let h = this.#holds.get(pres);
    if (h === undefined) this.#holds.set(pres, (h = { holders: 0, kept: new Set(), keepers: [], queued: false }));
    const hold = h;
    hold.holders += 1;
    let released = false;
    return () => {
      if (released) return;
      released = true;
      hold.holders -= 1;
      if (hold.holders > 0) return;
      if (this.#holds.get(pres) === hold) this.#holds.delete(pres);
      for (const dispose of hold.keepers.splice(0)) dispose();
      hold.kept.clear();
    };
  }

  /**
   * A draw of `pres` is about to be let go. The renderer takes its faces
   * out in a microtask after the dispose, once their load settles; the look
   * queued here runs first. Queued rather than done now so that a view
   * going, or a new version replacing the deck, which let their draws go
   * and then their hold in one task, draw no keeper only to drop it.
   */
  letGo(pres: PresentationData): void {
    const h = this.#holds.get(pres);
    if (h === undefined || h.queued) return;
    h.queued = true;
    queueMicrotask(() => {
      h.queued = false;
      if (this.#holds.get(pres) === h) this.#keep(pres, h);
    });
  }

  /** The render families held for `pres` (the tests'). */
  held(pres: PresentationData): ReadonlySet<string> {
    return this.#holds.get(pres)?.kept ?? new Set();
  }

  #keep(pres: PresentationData, h: FontHold): void {
    const loose = new Map<string, string>();
    for (const f of pres.embeddedFonts ?? []) if (!h.kept.has(f.renderFamily)) loose.set(f.renderFamily, f.family);
    if (loose.size === 0) return;
    const families: string[] = [];
    for (const family of this.#env.registered()) {
      if (loose.has(family) && !families.includes(family)) families.push(family);
    }
    if (families.length === 0) return;
    const dispose = this.#env.keep(
      pres,
      families.map((f) => loose.get(f)!),
    );
    // Not drawn: the next let-go looks again.
    if (dispose === null) return;
    h.keepers.push(dispose);
    for (const f of families) h.kept.add(f);
  }
}

const NS_A = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_P = "http://schemas.openxmlformats.org/presentationml/2006/main";

/** A typeface as an attribute value (deck text: never markup). */
function attrText(s: string): string {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/"/g, "&quot;").replace(/\t/g, "&#9;").replace(/\n/g, "&#10;").replace(/\r/g, "&#13;");
}

/** A slide whose one text box has a run in each of `typefaces`. */
export function keeperXml(typefaces: readonly string[]): string {
  const runs = typefaces.map((t) => `<a:r><a:rPr lang="en-US"><a:latin typeface="${attrText(t)}"/></a:rPr><a:t>a</a:t></a:r>`).join("");
  return (
    `<p:sld xmlns:a="${NS_A}" xmlns:p="${NS_P}" showMasterSp="0"><p:cSld><p:spTree>` +
    `<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/>` +
    `<p:sp><p:nvSpPr><p:cNvPr id="2" name="fonts"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>` +
    `<p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="12700" cy="12700"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>` +
    `<p:txBody><a:bodyPr/><a:lstStyle/><a:p>${runs}</a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>`
  );
}

/** The keeper drawn by the renderer itself (its font count is private),
 *  never attached: a face counts used whether or not its text is laid out. */
function drawKeeper(pres: PresentationData, typefaces: readonly string[]): (() => void) | null {
  const slide: SlideData = {
    index: -1,
    nodes: [],
    layoutIndex: "",
    rels: new Map(),
    slidePath: "ppt/slides/chimaera-font-keeper.xml",
    showMasterSp: false,
    sourceXml: keeperXml(typefaces),
    nodesMaterialized: false,
  };
  let handle: SlideHandle;
  try {
    materializeSlide(pres, slide);
    handle = renderSlide(pres, slide, { mediaUrlCache: new Map(), pdfjs: false });
  } catch {
    return null;
  }
  try {
    // Never on the page, and sanitized all the same, as every drawn slide.
    sanitizeRendered([handle.element]);
  } catch {
    handle.dispose();
    return null;
  }
  return () => handle.dispose();
}

/** A family as the font set gives it, without the quotes a browser may add. */
function unquoted(family: string): string {
  return /^(["']).*\1$/.test(family) ? family.slice(1, -1) : family;
}

const fontHolds = new FontHolds({
  registered: () => {
    const out: string[] = [];
    if (typeof document !== "undefined" && document.fonts !== undefined) document.fonts.forEach((f) => out.push(unquoted(f.family)));
    return out;
  },
  keep: drawKeeper,
});

/** Hold `pres`'s embedded fonts registered until the release is called:
 *  a viewer for each deck version it shows, an embed for its lease. */
export function holdFonts(pres: PresentationData): () => void {
  return fontHolds.hold(pres);
}

/** `handle`, its dispose first handing the faces it used to a keeper. */
function keptFonts(pres: PresentationData, handle: SlideHandle): SlideHandle {
  if ((pres.embeddedFonts?.length ?? 0) === 0) return handle;
  const own = handle.dispose;
  const dispose = (): void => {
    fontHolds.letGo(pres);
    own();
  };
  return { element: handle.element, ready: handle.ready, dispose, [Symbol.dispose]: dispose };
}
