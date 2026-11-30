/**
 * Loading a .pptx for PptxView: parse the package with pptx-renderer (media
 * and slide nodes decoded lazily, zip limits for untrusted input), take every
 * external load target out of its relationships first (`stripExternalRels`;
 * the renderer would otherwise point <img>/<video> at remote URLs while it
 * lays a slide out attached to the page), and read the speaker notes the
 * renderer doesn't model, straight from the package — under the same entry
 * cap, and never inflating a notes part past its own small cap (a zip bomb in
 * `notesSlide*.xml` is skipped, not decompressed).
 */

import JSZip from "jszip";
import {
  buildPresentation,
  materializeSlideNodes,
  parseZipLazyMedia,
  RECOMMENDED_ZIP_LIMITS,
  type PptxFiles,
  type PresentationData,
  type SlideData,
} from "@aiden0z/pptx-renderer";
import { stripExternalRels } from "./officeSafety";
import { inheritLooks, placeholderLooks, type MapRel, type PlaceholderLook } from "./pptxInherit";
import { relTargets, slideIdList } from "./pptxXml";

export interface Deck {
  presentation: PresentationData;
  /** Speaker notes per slide (index-aligned; "" when a slide has none). */
  notes: string[];
  /** Slides whose notes part was too large to read (skipped, never inflated). */
  notesSkipped: Set<number>;
  /** External load targets removed from the package. */
  blocked: number;
  /** Each slide's own id (`p:sldId@id`) by its part path: what
   *  `#slide=id:257` names, and still the slide's after a reorder. */
  slideIds: Map<string, number>;
}

/** The package part the slide list lives in. */
const PRESENTATION_PART = "ppt/presentation.xml";

/** Every slide's id by its part path, from the slide list and its
 *  relationships as written. */
export function readSlideIds(presentationXml: string, relsXml: string): Map<string, number> {
  const targets = relTargets(relsXml);
  const out = new Map<string, number>();
  for (const { rel, id } of slideIdList(presentationXml)) {
    const target = targets.get(rel);
    if (target !== undefined) out.set(absoluteTarget(PRESENTATION_PART, target).slice(1), id);
  }
  return out;
}

/** Where the slide a reference names stands in the deck now (0-based):
 *  by its id when the reference gives one, else by its 1-based place.
 *  Null when the deck has no such slide. */
export function slideIndex(deck: Deck, at: { slide?: number; slideId?: number }): number | null {
  const slides = deck.presentation.slides;
  if (at.slideId !== undefined) {
    const i = slides.findIndex((sl) => deck.slideIds.get(sl.slidePath) === at.slideId);
    return i >= 0 ? i : null;
  }
  const n = at.slide ?? 1;
  return Number.isInteger(n) && n >= 1 && n <= slides.length ? n - 1 : null;
}

function stripMap(map: Map<string, string> | undefined): number {
  if (map === undefined) return 0;
  let n = 0;
  for (const [k, xml] of map) {
    const res = stripExternalRels(xml);
    if (res.removed > 0) map.set(k, res.xml);
    n += res.removed;
  }
  return n;
}

function stripFiles(files: PptxFiles): number {
  let n = 0;
  const pres = stripExternalRels(files.presentationRels);
  files.presentationRels = pres.xml;
  n += pres.removed;
  n += stripMap(files.slideRels);
  n += stripMap(files.slideLayoutRels);
  n += stripMap(files.slideMasterRels);
  n += stripMap(files.chartRels);
  return n;
}

/** Text of a notes slide's body placeholder, one line per paragraph. */
export function notesText(xml: string): string {
  const doc = new DOMParser().parseFromString(xml, "application/xml");
  if (doc.getElementsByTagName("parsererror").length > 0) return "";
  const out: string[] = [];
  for (const sp of Array.from(doc.getElementsByTagNameNS("*", "sp"))) {
    const ph = sp.getElementsByTagNameNS("*", "ph")[0];
    if (ph === undefined || ph.getAttribute("type") !== "body") continue;
    for (const p of Array.from(sp.getElementsByTagNameNS("*", "p"))) {
      if (p.namespaceURI !== null && !/drawingml/.test(p.namespaceURI)) continue;
      const runs = Array.from(p.getElementsByTagNameNS("*", "t")).map((t) => t.textContent ?? "");
      out.push(runs.join(""));
    }
  }
  return out.join("\n").replace(/\n{3,}/g, "\n\n").trim();
}

/** Where a slide's notes live, from its relationships (`notesSlide`). */
function notesPath(slidePath: string, rels: Map<string, { type: string; target: string }>): string | null {
  for (const rel of rels.values()) {
    if (!/\/notesSlide$/i.test(rel.type)) continue;
    const base = slidePath.split("/").slice(0, -1);
    for (const seg of rel.target.split("/")) {
      if (seg === "..") base.pop();
      else if (seg !== "." && seg !== "") base.push(seg);
    }
    return rel.target.startsWith("/") ? rel.target.slice(1) : base.join("/");
  }
  return null;
}

/** `signal`: a read superseded while it unzipped (a newer version, the view
 *  gone) stops before the model is built in one synchronous task. */
export async function loadDeck(bytes: ArrayBuffer, signal?: AbortSignal): Promise<Deck> {
  const files = await parseZipLazyMedia(bytes, RECOMMENDED_ZIP_LIMITS);
  signal?.throwIfAborted();
  const blocked = stripFiles(files);
  const presentation = buildPresentation(files, { lazySlides: true });
  INHERIT.set(presentation, { layouts: files.slideLayouts, masters: files.slideMasters, looks: new Map(), done: new WeakSet(), rels: 0 });
  return {
    presentation,
    notes: presentation.slides.map(() => ""),
    notesSkipped: new Set(),
    blocked,
    slideIds: readSlideIds(files.presentation, files.presentationRels),
  };
}

// --- what a placeholder takes from its layout ---------------------------------------

/** A loaded deck's layout and master parts as written, and what their
 *  placeholders pass down (`pptxInherit.ts`), read on first use. */
interface Inherit {
  layouts: Map<string, string>;
  masters: Map<string, string>;
  looks: Map<string, PlaceholderLook[]>;
  /** Slides whose XML already carries what they inherit. */
  done: WeakSet<SlideData>;
  /** Relationships added to slides so far (their ids' counter). */
  rels: number;
}
const INHERIT = new WeakMap<PresentationData, Inherit>();
const NO_LOOKS: PlaceholderLook[] = [];
/** The ids of relationships a slide is given for what it inherits. */
const INHERITED_REL = "rIdInherited";

function looksOf(inh: Inherit, parts: Map<string, string>, path: string | undefined): PlaceholderLook[] {
  if (path === undefined) return NO_LOOKS;
  let got = inh.looks.get(path);
  if (got === undefined) {
    const xml = parts.get(path);
    inh.looks.set(path, (got = xml === undefined ? NO_LOOKS : placeholderLooks(xml)));
  }
  return got;
}

/** A part's relationship target as a path from the package root (a
 *  backslash read as `/`, as the renderer reads a target). */
export function absoluteTarget(part: string, target: string): string {
  const t = target.replace(/\\/g, "/");
  const base = t.startsWith("/") ? [] : part.split("/").slice(0, -1);
  for (const seg of t.split("/")) {
    if (seg === "..") base.pop();
    else if (seg !== "." && seg !== "") base.push(seg);
  }
  return `/${base.join("/")}`;
}

/** The slide part reads as XML here: what the renderer is about to parse.
 *  The scanner that wrote into it is laxer than a browser's parser. */
function parses(xml: string): boolean {
  if (typeof DOMParser === "undefined") return true;
  return new DOMParser().parseFromString(xml, "application/xml").getElementsByTagName("parsererror").length === 0;
}

/**
 * After the slides were put in another order: the renderer finds a slide's
 * layout by the slide's place in the deck (`slideToLayout`), so each place
 * is given the layout of the slide now standing there. Without it a moved
 * slide was drawn on the background and shapes of the layout of whichever
 * slide stood in its place before.
 */
export function reindexLayouts(pres: PresentationData): void {
  pres.slideToLayout.clear();
  for (const [k, sl] of pres.slides.entries()) if (sl.layoutIndex !== "") pres.slideToLayout.set(k, sl.layoutIndex);
}

/**
 * Lay a slide's shapes out for drawing: the renderer's
 * `materializeSlideNodes`, after writing into the slide's XML the fill,
 * outline, geometry and effects its placeholders take from the layout and
 * the master, which the renderer doesn't pass down (`inheritLooks`). Every
 * slide the viewer draws or reads shapes from goes through here, never
 * through the renderer's function directly (`pptxDeck.test.ts` holds that),
 * so a slide is the same whoever lays it out first. Only the render model's
 * copy changes; the file and the edit history's parts are untouched.
 */
export function materializeSlide(pres: PresentationData, slide: SlideData): void {
  const inh = INHERIT.get(pres);
  if (inh !== undefined && slide.nodesMaterialized !== true && slide.sourceXml !== undefined && !inh.done.has(slide)) {
    inh.done.add(slide);
    try {
      const layoutPath = slide.layoutIndex === "" ? undefined : slide.layoutIndex;
      const masterPath = layoutPath === undefined ? undefined : pres.layoutToMaster.get(layoutPath);
      // A picture fill names a relationship of the layout's part: the slide
      // gets one of its own to the same target.
      const mapRel: MapRel = (from, id) => {
        const part = from === "layout" ? layoutPath : masterPath;
        const rel = part === undefined ? undefined : (from === "layout" ? pres.layouts.get(part) : pres.masters.get(part))?.rels.get(id);
        if (part === undefined || rel === undefined || rel.targetMode?.trim().toLowerCase() === "external") return null;
        const target = absoluteTarget(part, rel.target);
        // A slide redrawn from an edit keeps its relationships: the one it
        // was given last time is used again, so they never pile up.
        for (const [id, have] of slide.rels) if (id.startsWith(INHERITED_REL) && have.target === target && have.type === rel.type) return id;
        let fresh: string;
        do fresh = `${INHERITED_REL}${(inh.rels += 1)}`;
        while (slide.rels.has(fresh));
        slide.rels.set(fresh, { ...rel, target });
        return fresh;
      };
      const written = inheritLooks(slide.sourceXml, looksOf(inh, inh.layouts, layoutPath), looksOf(inh, inh.masters, masterPath), mapRel);
      // Drawn as written rather than not at all, should what was copied not parse.
      if (written !== slide.sourceXml && parses(written)) slide.sourceXml = written;
    } catch {
      // Drawn without what it would inherit, as before.
    }
  }
  materializeSlideNodes(pres, slide);
}

/** Most bytes one notes part may inflate to. A slide's notes are a few KB
 *  of XML, and at most NOTES_TEXT_MAX of their text is shown. */
export const NOTES_PART_MAX = 1024 * 1024;
/** Most bytes all notes parts together may declare. */
export const NOTES_TOTAL_MAX = 32 * 1024 * 1024;
/** Most characters of notes text kept per slide. */
const NOTES_TEXT_MAX = 64 * 1024;

/** JSZip's streaming reader: public in its source, missing from its types. */
interface ZipStream {
  on(event: "data", fn: (chunk: Uint8Array) => void): ZipStream;
  on(event: "error", fn: (e: Error) => void): ZipStream;
  on(event: "end", fn: () => void): ZipStream;
  pause(): ZipStream;
  resume(): ZipStream;
}

/** The size an entry's central directory declares, if it says. */
function declaredSize(file: JSZip.JSZipObject): number | null {
  const n = (file as unknown as { _data?: { uncompressedSize?: unknown } })._data?.uncompressedSize;
  return typeof n === "number" && Number.isFinite(n) && n >= 0 ? n : null;
}

/** An entry's bytes, inflated a chunk at a time and abandoned (null) once
 *  they pass `cap`: a declared size can lie, and a deflate stream of a few
 *  KB can expand a thousandfold. Nothing past the cap is kept; JSZip feeds
 *  the inflater 16 KB at a time, so pausing stops it within one block. */
function readCapped(file: JSZip.JSZipObject, cap: number): Promise<Uint8Array | null> {
  const stream = (file as unknown as { internalStream(type: "uint8array"): ZipStream }).internalStream("uint8array");
  return new Promise((resolve, reject) => {
    const parts: Uint8Array[] = [];
    let size = 0;
    let settled = false;
    stream
      .on("data", (chunk) => {
        if (settled) return;
        size += chunk.byteLength;
        if (size > cap) {
          settled = true;
          parts.length = 0;
          stream.pause();
          resolve(null);
          return;
        }
        parts.push(chunk);
      })
      .on("error", (e) => {
        if (settled) return;
        settled = true;
        reject(e);
      })
      .on("end", () => {
        if (settled) return;
        settled = true;
        const out = new Uint8Array(size);
        let at = 0;
        for (const p of parts) {
          out.set(p, at);
          at += p.byteLength;
        }
        resolve(out);
      })
      .resume();
  });
}

/** One slide's place in the package, as the notes reader needs it. */
export interface NotesSlideRef {
  slidePath: string;
  rels: Map<string, { type: string; target: string }>;
}

/**
 * Each slide's notes part as XML (index-aligned; null when it has none or
 * it was skipped), read under the deck's entry cap. A part is inflated only
 * when its declared size fits NOTES_PART_MAX and the NOTES_TOTAL_MAX budget,
 * and inflating stops at NOTES_PART_MAX whatever it declared; `skipped`
 * lists the slides whose notes were too large. One part at a time, so a
 * deck of thousands of slides never holds more than one part inflating.
 */
export async function readNotesParts(
  bytes: ArrayBuffer,
  slides: readonly NotesSlideRef[],
): Promise<{ xml: (string | null)[]; skipped: Set<number> }> {
  const xml: (string | null)[] = slides.map(() => null);
  const skipped = new Set<number>();
  const zip = await JSZip.loadAsync(bytes);
  if (Object.keys(zip.files).length > RECOMMENDED_ZIP_LIMITS.maxEntries) {
    slides.forEach((_, i) => skipped.add(i));
    return { xml, skipped };
  }
  const decoder = new TextDecoder();
  let budget = NOTES_TOTAL_MAX;
  for (const [i, slide] of slides.entries()) {
    const p = notesPath(slide.slidePath, slide.rels);
    const file = p === null ? null : zip.file(p);
    if (file === null || file === undefined) continue;
    const declared = declaredSize(file);
    if (declared === null || declared > NOTES_PART_MAX || declared > budget) {
      skipped.add(i);
      continue;
    }
    budget -= declared;
    const raw = await readCapped(file, NOTES_PART_MAX).catch(() => null);
    if (raw === null) {
      skipped.add(i);
      continue;
    }
    xml[i] = decoder.decode(raw);
  }
  return { xml, skipped };
}

/** Fill `deck.notes` from the package (after the first slide is up: notes
 *  never hold up the stage). Bounded: see `readNotesParts`, and at most
 *  64 KB of text per slide. True when any slide has notes, or had notes too
 *  large to show (the viewer says so on that slide). */
export async function loadNotes(bytes: ArrayBuffer, deck: Deck): Promise<boolean> {
  const { xml, skipped } = await readNotesParts(bytes, deck.presentation.slides);
  let any = skipped.size > 0;
  for (const [i, part] of xml.entries()) {
    if (part === null) continue;
    const text = notesText(part).slice(0, NOTES_TEXT_MAX);
    deck.notes[i] = text;
    if (text !== "") any = true;
  }
  deck.notesSkipped = skipped;
  return any;
}

/** What PowerPoint (and Word, Excel) puts before a file's name for the
 *  owner file it keeps beside it while the file is open. */
const OWNER_PREFIX = "~" + "$";

/**
 * Whether directory entry `entry` is the owner file PowerPoint keeps beside
 * `deck` while it has it open. Compared after Unicode normalisation: macOS
 * lists a name with accents decomposed (NFD) while the path a view holds is
 * usually composed (NFC), so byte for byte the owner file of `Résumé.pptx`
 * was never found.
 */
export function isOwnerFile(entry: string, deck: string): boolean {
  return entry.normalize("NFC") === (OWNER_PREFIX + deck).normalize("NFC");
}
