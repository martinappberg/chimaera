/**
 * Loading a .pptx for PptxView and the chat's slide embeds: the package is
 * read by byte range (`rangeZip.ts`): its directory, then the XML parts the
 * renderer models, while media are fetched when a slide first asks for one
 * (`RangeMedia`), so a deck's file size never decides whether it opens. The
 * renderer's `files` are built here exactly as its own `parseZipLazyMedia`
 * builds them (`readPptxFiles`, held to it by `rangeZip.test.ts`), under
 * its zip limits for untrusted input. Every external load target is taken
 * out of the relationships first (`stripExternalRels`; the renderer would
 * otherwise point <img>/<video> at remote URLs while it lays a slide out
 * attached to the page), and the speaker notes the renderer doesn't model
 * are read from the package — never inflating a notes part past its own
 * small cap (a zip bomb in `notesSlide*.xml` is skipped, not decompressed).
 */

import {
  buildPresentation,
  materializeSlideNodes,
  RECOMMENDED_ZIP_LIMITS,
  type MediaResolver,
  type PptxFiles,
  type PresentationData,
  type ResolvedMedia,
  type SlideData,
} from "@aiden0z/pptx-renderer";
import { humanSize } from "./files";
import { stripExternalRels } from "./officeSafety";
import { inheritLooks, placeholderLooks, type MapRel, type PlaceholderLook } from "./pptxInherit";
import { relTargets, slideIdList } from "./pptxXml";
import { linkRttNow } from "../net/rtt";
import { FileChangedError, RawRanges, type RawDeps } from "./rawBytes";
import { MemorySource, RangeZip, ZIP_TAIL, ZipLimitError, type Priority, type ZipEntry } from "./rangeZip";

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
  /** The package, pinned to the version this deck was read from: notes and
   *  an edit's whole-file read come from it. */
  zip: RangeZip;
  /** Bytes of the parts read at open (the XML the model was built from). */
  partBytes: number;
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

// --- reading the package ---------------------------------------------------------------

const LIMITS = RECOMMENDED_ZIP_LIMITS;
/** Media bytes a deck keeps in memory once read (the renderer's media
 *  limit). Past it the pictures used longest ago are let go: asked for
 *  again, they are read again. The blob URLs the renderer makes of them
 *  have their own budget (`pptxMediaUrls.ts`). */
export const MEDIA_HELD_MAX = LIMITS.maxMediaBytes;

type TextPart = "contentTypes" | "presentation" | "presentationRels" | "tableStyles";
type TextMap =
  | "slides"
  | "slideRels"
  | "slideLayouts"
  | "slideLayoutRels"
  | "slideMasters"
  | "slideMasterRels"
  | "themes"
  | "themeOverrides"
  | "charts"
  | "chartRels"
  | "chartStyles"
  | "chartColors"
  | "diagramDrawings";

const TEXT_PARTS = new Map<string, TextPart>([
  ["[Content_Types].xml", "contentTypes"],
  ["ppt/presentation.xml", "presentation"],
  ["ppt/_rels/presentation.xml.rels", "presentationRels"],
  ["ppt/tableStyles.xml", "tableStyles"],
]);
const FONT_PART = /^ppt\/fonts\/[^/]+\.fntdata$/i;
/** The renderer's own routing (`parseZipLazyMedia`), in its order: the
 *  first that matches takes the part. */
const TEXT_MAPS: [RegExp, TextMap][] = [
  [/^ppt\/slides\/_rels\/[^/]+\.xml\.rels$/, "slideRels"],
  [/^ppt\/slides\/[^/]+\.xml$/, "slides"],
  [/^ppt\/slideLayouts\/_rels\/[^/]+\.xml\.rels$/, "slideLayoutRels"],
  [/^ppt\/slideLayouts\/[^/]+\.xml$/, "slideLayouts"],
  [/^ppt\/slideMasters\/_rels\/[^/]+\.xml\.rels$/, "slideMasterRels"],
  [/^ppt\/slideMasters\/[^/]+\.xml$/, "slideMasters"],
  [/^ppt\/theme\/(?!themeOverride[^/]*\.xml$)[^/]+\.xml$/, "themes"],
  [/^ppt\/theme\/themeOverride[^/]*\.xml$/, "themeOverrides"],
  [/^ppt\/charts\/_rels\/[^/]+\.xml\.rels$/, "chartRels"],
  [/^ppt\/charts\/(?!style[^/]*\.xml$)(?!colors[^/]*\.xml$)[^/]+\.xml$/, "charts"],
  [/^ppt\/charts\/style[^/]*\.xml$/, "chartStyles"],
  [/^ppt\/charts\/colors[^/]*\.xml$/, "chartColors"],
  [/^ppt\/diagrams\/[^/]+\.xml$/, "diagramDrawings"],
];

/** A part's name decoded: a percent-encoded name also stands under it. */
function decodedName(key: string): string {
  return key
    .split("/")
    .map((s) => {
      try {
        return decodeURIComponent(s);
      } catch {
        return s;
      }
    })
    .join("/");
}

/** A percent-encoded name also stands under its decoded form (the
 *  renderer's `Fe`: relationship targets are URI references). */
function setPart<T>(map: Map<string, T>, key: string, value: T): void {
  map.set(key, value);
  const decoded = decodedName(key);
  if (decoded !== key && !map.has(decoded)) map.set(decoded, value);
}

/** Where the renderer looks a relationship target up among the media (its
 *  `resolveMediaPathCandidates`, which it doesn't export). */
export function mediaCandidates(target: string): string[] {
  const q = target.search(/[?#]/);
  const segs: string[] = [];
  for (const s of (q >= 0 ? target.slice(0, q) : target).replace(/\\/g, "/").split("/")) {
    if (s === "" || s === ".") continue;
    if (s === "..") segs.pop();
    else segs.push(s);
  }
  const at = segs.lastIndexOf("media");
  const rel = (at >= 0 && at < segs.length - 1 ? segs.slice(at + 1) : segs.slice(-1)).join("/");
  const decoded = `ppt/media/${rel
    .split("/")
    .map((s) => {
      try {
        return decodeURIComponent(s);
      } catch {
        return s;
      }
    })
    .join("/")}`;
  const raw = `ppt/media/${rel}`;
  return decoded === raw ? [decoded] : [decoded, raw];
}

interface MediaRef {
  path: string;
  entry: ZipEntry;
}

/** The renderer's `presentation.media`: the media bytes a deck holds, by
 *  name. Every look-up (the renderer's, while it draws) marks the picture
 *  used, so what `RangeMedia` lets go past `MEDIA_HELD_MAX` is what was
 *  shown longest ago, never the stage's. */
export class MediaStore extends Map<string, Uint8Array> {
  onGet: ((name: string) => void) | null = null;

  override get(name: string): Uint8Array | undefined {
    const v = super.get(name);
    if (v !== undefined) this.onGet?.(name);
    return v;
  }
}

/** The same bytes by their directory records: name, CRC-32, both sizes
 *  and method all equal. What lets a picture read from one version of a
 *  file stand for the same part of the next. */
export function sameContent(a: ZipEntry, b: ZipEntry): boolean {
  return a.name === b.name && a.crc === b.crc && a.size === b.size && a.compressedSize === b.compressedSize && a.method === b.method;
}

/** A media read waiting for its task's flush. */
interface Queued {
  ref: MediaRef;
  /** This picture's own: promoting it promotes nothing else. */
  prio: Priority;
  done: (b: Uint8Array) => void;
  fail: (e: unknown) => void;
}

/**
 * The deck's media, read by range when the renderer first asks for one
 * (the renderer's own lazy resolver, over `RangeZip`): reads asked for in
 * one task go out together, so a slide's pictures are one request when
 * they sit side by side. A read is urgent unless asked for inside
 * `background` (the thumbnail strip's draws): the package's `RequestGate`
 * starts a background read only while no urgent one waits, and an urgent
 * ask for a picture a background read is still waiting on promotes it,
 * and only the request it rides in: each picture has its own priority.
 * Each is bounded by the renderer's per-part limit, and at most
 * `MEDIA_HELD_MAX` bytes are kept, the pictures used longest ago let go
 * first. A new version of the file takes what this one holds of every
 * picture it left unchanged (`adopt`). A file rewritten since the deck was
 * read (this window's own save included) is opened again, and a part whose
 * name, size and CRC are unchanged is read from the new version; a changed
 * one isn't this deck's any more and isn't shown.
 */
export class RangeMedia implements MediaResolver {
  readonly totalBytes: number;
  readonly totalCount: number;
  readonly #entries: Map<string, MediaRef>;
  readonly #media: Map<string, Uint8Array>;
  readonly #life: AbortSignal | undefined;
  readonly #heldMax: number;
  #zip: RangeZip;
  #reopening: Promise<RangeZip> | null = null;
  #held = 0;
  /** Bytes kept by part path, the least recently used first. */
  readonly #kept = new Map<string, Uint8Array>();
  /** Each name in `#media` to the part path it stands for. */
  readonly #names = new Map<string, string>();
  readonly #loaded = new Set<string>();
  readonly #inflight = new Map<string, { data: Promise<Uint8Array>; prio: Priority }>();
  #queue: Queued[] = [];
  #inBackground = 0;

  constructor(zip: RangeZip, entries: Map<string, MediaRef>, media: Map<string, Uint8Array>, life?: AbortSignal, heldMax = MEDIA_HELD_MAX) {
    this.#zip = zip;
    this.#heldMax = heldMax;
    this.#entries = entries;
    this.#media = media;
    if (media instanceof MediaStore) media.onGet = (name) => this.#touch(name);
    this.#life = life;
    const paths = new Map<string, number>();
    for (const r of entries.values()) paths.set(r.path, r.entry.size);
    this.totalCount = paths.size;
    this.totalBytes = [...paths.values()].reduce((a, b) => a + b, 0);
  }

  get loadedBytes(): number {
    return this.#held;
  }

  get loadedCount(): number {
    return this.#loaded.size;
  }

  /** The bytes media part `name` inflates to, when the deck has it. */
  sizeOf(name: string): number | undefined {
    return this.#entries.get(name)?.entry.size;
  }

  /** Media part `name`'s directory record, when the deck has it. */
  entry(name: string): ZipEntry | undefined {
    return this.#entries.get(name)?.entry;
  }

  /**
   * Hold what `from` (this file's version before) holds of every picture
   * this version left unchanged (`sameContent`), so a rewrite that changed
   * only slides reads no picture again. Nothing else of `from` is used:
   * a changed or new picture is read from this version. Returns how many
   * were taken.
   */
  adopt(from: RangeMedia): number {
    let n = 0;
    for (const [path, bytes] of from.#kept) {
      const was = from.entry(path);
      const now = this.entry(path);
      if (was === undefined || now === undefined || !sameContent(was, now) || bytes.byteLength !== now.size) continue;
      this.#hold(path, bytes);
      this.#loaded.add(path);
      n += 1;
    }
    return n;
  }

  #hold(path: string, bytes: Uint8Array): void {
    if (this.#kept.has(path)) {
      this.#touchPath(path);
      return;
    }
    this.#kept.set(path, bytes);
    this.#held += bytes.byteLength;
    this.#media.set(path, bytes);
    this.#names.set(path, path);
    const decoded = decodedName(path);
    if (decoded !== path && !this.#media.has(decoded)) {
      this.#media.set(decoded, bytes);
      this.#names.set(decoded, path);
    }
    for (const [old, b] of this.#kept) {
      if (this.#held <= this.#heldMax || old === path) break;
      this.#kept.delete(old);
      this.#held -= b.byteLength;
      for (const [name, of] of this.#names) {
        if (of !== old) continue;
        this.#names.delete(name);
        this.#media.delete(name);
      }
    }
  }

  #touch(name: string): void {
    const path = this.#names.get(name);
    if (path !== undefined) this.#touchPath(path);
  }

  #touchPath(path: string): void {
    const b = this.#kept.get(path);
    if (b === undefined) return;
    this.#kept.delete(path);
    this.#kept.set(path, b);
  }

  /** Run `draw` with the media it asks for read as background: the
   *  renderer asks while it draws, synchronously. */
  background<T>(draw: () => T): T {
    this.#inBackground += 1;
    try {
      return draw();
    } finally {
      this.#inBackground -= 1;
    }
  }

  async resolve(target: string): Promise<ResolvedMedia | undefined> {
    const names = mediaCandidates(target);
    for (const n of names) {
      const data = this.#media.get(n);
      if (data !== undefined) return { mediaPath: n, data };
    }
    for (const n of names) {
      const ref = this.#entries.get(n);
      if (ref !== undefined) return { mediaPath: n, data: await this.#read(ref) };
    }
    return undefined;
  }

  #read(ref: MediaRef): Promise<Uint8Array> {
    const urgent = this.#inBackground === 0;
    const have = this.#inflight.get(ref.path);
    if (have !== undefined) {
      if (urgent && !have.prio.urgent) {
        have.prio.urgent = true;
        this.#zip.gate.pump();
      }
      return have.data;
    }
    const prio: Priority = { urgent };
    const data = new Promise<Uint8Array>((done, fail) => {
      if (this.#queue.length === 0) queueMicrotask(() => void this.#flush());
      this.#queue.push({ ref, prio, done, fail });
    }).then((bytes) => {
      this.#hold(ref.path, bytes);
      this.#loaded.add(ref.path);
      return bytes;
    });
    this.#inflight.set(ref.path, { data, prio });
    void data.then(
      () => this.#inflight.delete(ref.path),
      () => this.#inflight.delete(ref.path),
    );
    return data;
  }

  /** This task's reads, the urgent ones and the background ones each in
   *  one call, so neighbours share a request. */
  #flush(): void {
    const queue = this.#queue;
    this.#queue = [];
    const urgent = queue.filter((q) => q.prio.urgent);
    const background = queue.filter((q) => !q.prio.urgent);
    if (urgent.length > 0) void this.#readBatch(urgent);
    if (background.length > 0) void this.#readBatch(background);
  }

  async #readBatch(batch: Queued[]): Promise<void> {
    const read = (zip: RangeZip, now: (ZipEntry | Error)[]) => {
      const prios = new Map<ZipEntry, Priority[]>();
      for (const [k, e] of now.entries()) if (isEntry(e)) prios.set(e, [...(prios.get(e) ?? []), batch[k].prio]);
      return zip.readMany(now.filter(isEntry), {
        signal: this.#life,
        cap: LIMITS.maxEntryUncompressedBytes,
        urgentOf: (e) => prios.get(e)?.some((p) => p.urgent) ?? false,
      });
    };
    try {
      let zip = this.#zip;
      let got: Map<ZipEntry, Uint8Array | Error>;
      let now = batch.map((b) => current(zip, b.ref.entry));
      try {
        got = await read(zip, now);
      } catch (e) {
        if (!(e instanceof FileChangedError)) throw e;
        zip = await this.#reopen(zip);
        now = batch.map((b) => current(zip, b.ref.entry));
        got = await read(zip, now);
      }
      for (const [k, b] of batch.entries()) {
        const e = now[k];
        const r = e instanceof Error ? e : got.get(e);
        if (r instanceof Uint8Array) b.done(r);
        else b.fail(r ?? new FileChangedError());
      }
    } catch (e) {
      for (const b of batch) b.fail(e);
    }
  }

  /** The package as it is now, opened once however many reads found it changed. */
  #reopen(from: RangeZip): Promise<RangeZip> {
    if (this.#zip !== from) return Promise.resolve(this.#zip);
    this.#reopening ??= from
      .reopen(this.#life)
      .then((zip) => {
        if (zip === null) throw new FileChangedError();
        this.#zip = zip;
        return zip;
      })
      .finally(() => {
        this.#reopening = null;
      });
    return this.#reopening;
  }
}

/** `entry` as the package `zip` holds it now: the same part only when its
 *  size and CRC are unchanged (a rewrite may have compressed it again). */
function current(zip: RangeZip, entry: ZipEntry): ZipEntry | Error {
  const now = zip.get(entry.name);
  if (now === entry) return now;
  if (now === undefined || now.crc !== entry.crc || now.size !== entry.size) return new FileChangedError();
  return now;
}

function isEntry(e: ZipEntry | Error): e is ZipEntry {
  return !(e instanceof Error);
}

/**
 * The renderer's `files` from a package read by range: every part
 * `parseZipLazyMedia` reads is read here, routed to the same field under
 * the same names, and media are left to a `RangeMedia` (`life`: its reads
 * stop when it aborts). The renderer's limits apply to what is read: at
 * most `maxEntries` parts, no part past `maxEntryUncompressedBytes`, and
 * the parts read at open together under `maxTotalUncompressedBytes`;
 * media, embedded workbooks and the rest are never read here, so they
 * count against nothing until a slide shows one.
 */
export async function readPptxFiles(zip: RangeZip, signal?: AbortSignal, life: AbortSignal | undefined = signal): Promise<PptxFiles> {
  const files: PptxFiles = {
    contentTypes: "",
    presentation: "",
    presentationRels: "",
    slides: new Map(),
    slideRels: new Map(),
    slideLayouts: new Map(),
    slideLayoutRels: new Map(),
    slideMasters: new Map(),
    slideMasterRels: new Map(),
    themes: new Map(),
    themeOverrides: new Map(),
    media: new MediaStore(),
    fonts: new Map(),
    charts: new Map(),
    chartRels: new Map(),
    chartStyles: new Map(),
    chartColors: new Map(),
    diagramDrawings: new Map(),
  };
  if (zip.entries.size > LIMITS.maxEntries) {
    throw new ZipLimitError(`it has ${zip.entries.size} parts, more than the ${LIMITS.maxEntries} this viewer reads`);
  }
  const media = new Map<string, MediaRef>();
  const eager: { path: string; entry: ZipEntry; put: (bytes: Uint8Array) => void }[] = [];
  const text = new TextDecoder("utf-8", { ignoreBOM: true });
  let total = 0;
  for (const [name, entry] of zip.entries) {
    const path = name.replace(/\\/g, "/");
    let put: ((bytes: Uint8Array) => void) | null = null;
    const single = TEXT_PARTS.get(path);
    if (single !== undefined) {
      put = (b) => (files[single] = text.decode(b));
    } else if (path.startsWith("ppt/media/")) {
      setPart(media, path, { path, entry });
      continue;
    } else if (FONT_PART.test(path)) {
      put = (b) => setPart(files.fonts!, path, b);
    } else {
      const field = TEXT_MAPS.find(([re]) => re.test(path))?.[1];
      if (field !== undefined) put = (b) => setPart(files[field]!, path, text.decode(b));
    }
    if (put === null) continue;
    if (entry.size > LIMITS.maxEntryUncompressedBytes) {
      throw new ZipLimitError(`${path} is ${humanSize(entry.size)}, over the ${humanSize(LIMITS.maxEntryUncompressedBytes)} a part may be`);
    }
    total += entry.size;
    if (total > LIMITS.maxTotalUncompressedBytes) {
      throw new ZipLimitError(`its slides, layouts and other parts come to more than ${humanSize(LIMITS.maxTotalUncompressedBytes)}`);
    }
    eager.push({ path, entry, put });
  }
  const got = await zip.readMany(
    eager.map((e) => e.entry),
    { signal, cap: LIMITS.maxEntryUncompressedBytes },
  );
  signal?.throwIfAborted();
  for (const e of eager) {
    const bytes = got.get(e.entry);
    if (bytes instanceof Error) throw bytes;
    if (bytes === undefined) throw new Error(`${e.path} wasn't read`);
    e.put(bytes);
  }
  files.mediaResolver = new RangeMedia(zip, media, files.media, life);
  PART_BYTES.set(files, total);
  return files;
}

/** What `readPptxFiles` read for each `files`, in bytes. */
const PART_BYTES = new WeakMap<PptxFiles, number>();

/** About what a deck holds in memory: the parts read at open and the media
 *  kept since (`RangeMedia`). Its file's size says nothing about it. */
export function deckHeldBytes(deck: Deck): number {
  const r = deck.presentation.mediaResolver;
  return deck.partBytes + (r instanceof RangeMedia ? r.loadedBytes : 0);
}

/** What a URL the renderer drew from a picture (an EMF's bitmap as a
 *  PNG, a bevel's lighting) is counted as at least: the renderer makes its
 *  Blob, so its size isn't seen. */
export const RASTER_URL_MIN = 4 * 1024 * 1024;

/**
 * Bytes the renderer's media URL `key` stands for (`pptxMediaUrls.ts`). A
 * media part's URL: the part's own size (its Blob is those bytes). A URL
 * the renderer rasterized, whose Blob it makes unseen, is estimated
 * high: `<part>:emf-bitmap` (a PNG of the EMF's bitmap, RGBA where the EMF
 * may hold 3 bytes a pixel or a compressed picture) at twice its part's
 * size, a lighting texture at 4 bytes a pixel of the largest whole-pixel
 * size its key names (its canvas is one of them); each at least
 * `RASTER_URL_MIN`, which is also what a key naming nothing is counted as.
 */
export function mediaBytes(deck: Deck, key: string): number {
  const r = deck.presentation.mediaResolver;
  const sizeOf = (name: string) => (r instanceof RangeMedia ? r.sizeOf(name) : undefined);
  const own = sizeOf(key);
  if (own !== undefined) return own;
  if (key.startsWith("shape3d-lighting:")) {
    let px = 0;
    for (const field of key.split("|")) {
      const m = /^(\d+)x(\d+)$/.exec(field);
      if (m !== null) px = Math.max(px, Number(m[1]) * Number(m[2]));
    }
    return Math.max(px * 4, RASTER_URL_MIN);
  }
  const colon = key.lastIndexOf(":");
  const part = colon > 0 ? sizeOf(key.slice(0, colon)) : undefined;
  return Math.max((part ?? 0) * 2, RASTER_URL_MIN);
}

/** `to` (the next version of `from`'s file) takes the pictures `from`
 *  holds that it left unchanged (`RangeMedia.adopt`). */
export function carryMedia(from: Deck, to: Deck): number {
  const a = from.presentation.mediaResolver;
  const b = to.presentation.mediaResolver;
  return a instanceof RangeMedia && b instanceof RangeMedia && a !== b ? b.adopt(a) : 0;
}

/** Whether the renderer's media URL `key` (a media part's name, or a key
 *  derived from one: `<part>:emf-pdf`) stands for the same bytes in `to`
 *  as in `from`, its next version: the part is in both, `sameContent`. */
export function mediaUnchanged(from: Deck, to: Deck, key: string): boolean {
  const a = from.presentation.mediaResolver;
  const b = to.presentation.mediaResolver;
  if (!(a instanceof RangeMedia && b instanceof RangeMedia)) return false;
  const colon = key.lastIndexOf(":");
  for (const name of colon > 0 ? [key, key.slice(0, colon)] : [key]) {
    const was = a.entry(name);
    if (was === undefined) continue;
    const now = b.entry(name);
    return now !== undefined && sameContent(was, now);
  }
  return false;
}

/** Draw with the media it asks for read behind the stage's (a thumbnail). */
export function inBackground<T>(deck: Deck, draw: () => T): T {
  const r = deck.presentation.mediaResolver;
  return r instanceof RangeMedia ? r.background(draw) : draw();
}

/**
 * The deck in an open package. `signal`: a read superseded while it read
 * (a newer version, the view gone) stops before the model is built in one
 * synchronous task. `life`: the deck's media reads stop when it aborts
 * (the deck was replaced or its view went); the load's signal by default.
 */
export async function openDeck(zip: RangeZip, opts: { signal?: AbortSignal; life?: AbortSignal } = {}): Promise<Deck> {
  const files = await readPptxFiles(zip, opts.signal, opts.life ?? opts.signal);
  opts.signal?.throwIfAborted();
  const blocked = stripFiles(files);
  const presentation = buildPresentation(files, { lazySlides: true });
  INHERIT.set(presentation, { layouts: files.slideLayouts, masters: files.slideMasters, looks: new Map(), done: new WeakSet(), rels: 0 });
  return {
    presentation,
    notes: presentation.slides.map(() => ""),
    notesSkipped: new Set(),
    blocked,
    slideIds: readSlideIds(files.presentation, files.presentationRels),
    zip,
    partBytes: PART_BYTES.get(files) ?? 0,
  };
}

/** A deck already in memory (tests): the same reader over its bytes. */
export async function loadDeck(bytes: ArrayBuffer, signal?: AbortSignal): Promise<Deck> {
  const zip = await RangeZip.open(new MemorySource(bytes), { signal, maxEntries: LIMITS.maxEntries });
  return openDeck(zip, { signal });
}

/** A deck at most this large on a fast link is read whole at open, in one
 *  request (or two, without a size to go by), then served from memory: on
 *  a loopback or LAN link a request's own cost is what a small deck's open
 *  pays for, and a deck whose pictures sit between its slides (as
 *  PowerPoint and python-pptx write them) needs a request per slide read
 *  by range. 24 MiB moves in tens of ms on loopback and ~0.2 s on gigabit,
 *  and is held for the deck's life as the whole file always was before
 *  decks were read by range (then up to 100 MB). */
export const WHOLE_READ_MAX = 24 * 1024 * 1024;
/** A link this fast reads small decks whole (`net/chunkedUpload.ts`
 *  `FAST_LINK_RTT_MS`, the same "fast link" threshold). */
export const WHOLE_READ_RTT_MS = 10;

export interface ReadDeckOptions {
  deps?: RawDeps;
  /** The file's size when the caller knows it: a small deck on a fast link
   *  is then one request. */
  sizeHint?: number | null;
  /** The link's round trip (`net/rtt.ts` by default). */
  rttMs?: number | null;
}

/** Whether the link reads small decks whole (`WHOLE_READ_RTT_MS`), so a
 *  size hint saves the second read: unknown (`null`) is not fast. */
export function fastLink(rtt: number | null = linkRttNow()): boolean {
  return rtt !== null && rtt <= WHOLE_READ_RTT_MS;
}

/** The package at `path` on the daemon, opened by range (`RawRanges`); a
 *  small one on a fast link read whole (`WHOLE_READ_MAX`). */
export async function openPackageAt(path: string, signal: AbortSignal, opts: ReadDeckOptions = {}): Promise<RangeZip> {
  const rtt = opts.rttMs === undefined ? linkRttNow() : opts.rttMs;
  const fast = fastLink(rtt);
  const hint = opts.sizeHint ?? null;
  const tailBytes = fast && hint !== null && hint <= WHOLE_READ_MAX ? Math.max(ZIP_TAIL, hint) : ZIP_TAIL;
  // No measure of the link yet (the first seconds after launch, when restored
  // tabs open): the tail's own answer time stands in for the round trip.
  const wholeUnder =
    rtt === null ? (answeredMs: number) => (answeredMs <= WHOLE_READ_RTT_MS ? WHOLE_READ_MAX : 0) : fast ? WHOLE_READ_MAX : 0;
  const { source, tail } = await RawRanges.open(path, { signal, deps: opts.deps, tailBytes, wholeUnder });
  return RangeZip.open(source, { tail, signal, maxEntries: LIMITS.maxEntries });
}

/** The deck at `path` on the daemon (`openPackageAt`): its directory and
 *  XML at open, media as slides show them. */
export async function readDeckAt(path: string, signal: AbortSignal, life: AbortSignal = signal, opts: ReadDeckOptions = {}): Promise<Deck> {
  return openDeck(await openPackageAt(path, signal, opts), { signal, life });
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

/** What a deck's inherited elements parsed to, by their text: a layout's
 *  few elements are written into every slide on it. */
const PARSED = new WeakMap<PresentationData, { seen: Map<string, boolean>; units: number }>();
/** UTF-16 units of element text remembered per deck (past it, still asked). */
const PARSED_UNITS = 1024 * 1024;

/** An element `inheritLooks` writes reads as XML on its own with a
 *  browser's parser, as the renderer will parse the slide: the scanner it
 *  was copied with is laxer. A slide that parsed still parses with only
 *  such elements put in (`inheritLooks`' `accept`), so the slide itself is
 *  never parsed twice. */
function parses(pres: PresentationData, xml: string): boolean {
  if (typeof DOMParser === "undefined") return true;
  let memo = PARSED.get(pres);
  if (memo === undefined) PARSED.set(pres, (memo = { seen: new Map(), units: 0 }));
  let ok = memo.seen.get(xml);
  if (ok === undefined) {
    ok = new DOMParser().parseFromString(xml, "application/xml").getElementsByTagName("parsererror").length === 0;
    if (memo.units + xml.length <= PARSED_UNITS) {
      memo.seen.set(xml, ok);
      memo.units += xml.length;
    }
  }
  return ok;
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
      // Drawn as written rather than not at all, should anything copied not parse.
      const accept = (xml: string): boolean => parses(pres, xml);
      slide.sourceXml = inheritLooks(slide.sourceXml, looksOf(inh, inh.layouts, layoutPath), looksOf(inh, inh.masters, masterPath), mapRel, accept);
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

/** Notes parts read in one go at most: neighbours share a request, and
 *  little is held at once however many slides the deck has. */
const NOTES_BATCH_BYTES = 2 * 1024 * 1024;

/** One slide's place in the package, as the notes reader needs it. */
export interface NotesSlideRef {
  slidePath: string;
  rels: Map<string, { type: string; target: string }>;
}

/**
 * Each slide's notes part as XML (index-aligned; null when it has none or
 * it was skipped), read under the deck's entry cap. A part is inflated only
 * when its declared size fits NOTES_PART_MAX and the NOTES_TOTAL_MAX budget,
 * and inflating stops at its declared size (and so at NOTES_PART_MAX)
 * whatever it holds (`rangeZip.ts`); `skipped` lists the slides whose notes
 * were too large or unreadable. Read `NOTES_BATCH_BYTES` at a time.
 */
export async function readNotesParts(
  source: ArrayBuffer | RangeZip,
  slides: readonly NotesSlideRef[],
  signal?: AbortSignal,
): Promise<{ xml: (string | null)[]; skipped: Set<number> }> {
  const xml: (string | null)[] = slides.map(() => null);
  const skipped = new Set<number>();
  let zip: RangeZip;
  if (source instanceof RangeZip) {
    zip = source;
  } else {
    try {
      zip = await RangeZip.open(new MemorySource(source), { signal, maxEntries: LIMITS.maxEntries });
    } catch (e) {
      if (!(e instanceof ZipLimitError)) throw e;
      slides.forEach((_, i) => skipped.add(i));
      return { xml, skipped };
    }
  }
  const want: { i: number; entry: ZipEntry }[] = [];
  let budget = NOTES_TOTAL_MAX;
  for (const [i, slide] of slides.entries()) {
    const p = notesPath(slide.slidePath, slide.rels);
    const entry = p === null ? undefined : zip.get(p);
    if (entry === undefined) continue;
    if (entry.size > NOTES_PART_MAX || entry.size > budget) {
      skipped.add(i);
      continue;
    }
    budget -= entry.size;
    want.push({ i, entry });
  }
  const decoder = new TextDecoder();
  for (let k = 0; k < want.length; ) {
    const batch: typeof want = [];
    let bytes = 0;
    while (k < want.length && (batch.length === 0 || bytes + want[k].entry.size <= NOTES_BATCH_BYTES)) {
      bytes += want[k].entry.size;
      batch.push(want[k++]);
    }
    const got = await zip.readMany(
      batch.map((b) => b.entry),
      { signal, cap: NOTES_PART_MAX },
    );
    for (const b of batch) {
      const raw = got.get(b.entry);
      if (raw instanceof Uint8Array) xml[b.i] = decoder.decode(raw);
      else skipped.add(b.i);
    }
  }
  return { xml, skipped };
}

/** Fill `deck.notes` from the package (after the first slide is up: notes
 *  never hold up the stage). Bounded: see `readNotesParts`, and at most
 *  64 KB of text per slide. True when any slide has notes, or had notes too
 *  large to show (the viewer says so on that slide). */
export async function loadNotes(deck: Deck, signal?: AbortSignal): Promise<boolean> {
  const { xml, skipped } = await readNotesParts(deck.zip, deck.presentation.slides, signal);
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
