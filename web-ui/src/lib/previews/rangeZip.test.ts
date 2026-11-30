import JSZip from "jszip";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parseZipLazyMedia, RECOMMENDED_ZIP_LIMITS, type PptxFiles } from "@aiden0z/pptx-renderer";
import { COALESCE_GAP, crc32, deflateBound, GATE_MAX, MemorySource, RangeZip, RequestGate, ZipFormatError, ZipLimitError, type ByteSource } from "./rangeZip";
import { FileChangedError, RawRanges, RawReadError } from "./rawBytes";
import {
  carryMedia,
  deckHeldBytes,
  mediaBytes,
  mediaCandidates,
  RASTER_URL_MIN,
  MediaStore,
  mediaUnchanged,
  openPackageAt,
  RangeMedia,
  readNotesParts,
  readPptxFiles,
  WHOLE_READ_MAX,
  type Deck,
} from "./pptxDeck";

// The UI's tsconfig carries no node types (see `pptxTiming.test.ts`).
type NodeFs = { readFileSync(path: URL): Uint8Array; readdirSync(path: URL): string[] };
type NodeZlib = { deflateRawSync(data: Uint8Array, opts?: { strategy?: number; level?: number }): Uint8Array; constants: { Z_FIXED: number; Z_HUFFMAN_ONLY: number } };
const proc = (globalThis as unknown as { process: { getBuiltinModule(id: string): unknown } }).process;
const fs = proc.getBuiltinModule("node:fs") as NodeFs;
const zlib = proc.getBuiltinModule("node:zlib") as NodeZlib;

const DECKS = new URL("./fixtures/pptx-timing/decks/", import.meta.url);
const deckNames = fs
  .readdirSync(DECKS)
  .filter((n) => n.endsWith(".pptx"))
  .sort();
const deckBytes = (name: string) => new Uint8Array(fs.readFileSync(new URL(name, DECKS)));

/** The daemon's `/raw/{ticket}`: single ranges (suffix too), 206/416, an
 *  `ETag` per version, tickets that expire; every request counted. */
class FakeRaw {
  bytes: Uint8Array;
  etag: string | null;
  version = 1;
  sendEtag = true;
  readonly requests: { start: number; end: number }[] = [];
  bytesSent = 0;
  mints = 0;
  readonly live = new Set<string>();
  /** Runs as request `n` is answered (1-based), before its headers. */
  onRequest: ((n: number) => void) | null = null;
  /** A link's round trip, paid per request once it has a connection. */
  latencyMs = 0;
  /** The browser's connections to the host (HTTP/1.1: 6). */
  connections = Infinity;
  #busy = 0;
  readonly #queued: (() => void)[] = [];
  /** Ranges in the order their requests got a connection. */
  readonly started: { start: number; end: number }[] = [];

  constructor(bytes: Uint8Array) {
    this.bytes = bytes;
    this.etag = `"v1-${bytes.length}"`;
  }

  readonly mint = async (_path: string): Promise<string> => {
    this.mints += 1;
    const url = `/raw/t${this.mints}`;
    this.live.add(url);
    return url;
  };

  readonly fetch = (async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const signal = init?.signal ?? undefined;
    signal?.throwIfAborted();
    await Promise.resolve();
    signal?.throwIfAborted();
    if (!this.live.has(String(input))) return new Response("{}", { status: 404 });
    const range = new Headers(init?.headers).get("range") ?? "";
    if (this.#busy >= this.connections) await new Promise<void>((go) => this.#queued.push(go));
    this.#busy += 1;
    try {
      const r = /^bytes=(\d*)-(\d*)$/.exec(range);
      const total = this.bytes.length;
      if (r !== null) this.started.push(r[1] === "" ? { start: Math.max(0, total - Number(r[2])), end: total } : { start: Number(r[1]), end: Number(r[2]) + 1 });
      if (this.latencyMs > 0) await new Promise((t) => setTimeout(t, this.latencyMs));
      signal?.throwIfAborted();
      return this.#answer(range);
    } finally {
      this.#busy -= 1;
      this.#queued.shift()?.();
    }
  }) as typeof fetch;

  #answer(range: string): Response {
    const total = this.bytes.length;
    const m = /^bytes=(\d*)-(\d*)$/.exec(range);
    if (m === null) throw new Error(`no range: ${range}`);
    let s: number;
    let e: number;
    if (m[1] === "") {
      s = Math.max(0, total - Number(m[2]));
      e = total - 1;
    } else {
      s = Number(m[1]);
      e = m[2] === "" ? total - 1 : Math.min(Number(m[2]), total - 1);
      if (s >= total || s > e) return new Response("{}", { status: 416, headers: { "content-range": `bytes */${total}` } });
    }
    const body = this.bytes.slice(s, e + 1);
    const etag = this.etag;
    this.requests.push({ start: s, end: e + 1 });
    this.bytesSent += body.length;
    this.onRequest?.(this.requests.length);
    const headers: Record<string, string> = { "content-range": `bytes ${s}-${e}/${total}`, "content-length": String(body.length) };
    if (this.sendEtag && etag !== null) headers.etag = etag;
    return new Response(body, { status: 206, headers });
  }

  rewrite(bytes: Uint8Array): void {
    this.bytes = bytes;
    this.version += 1;
    this.etag = `"v${this.version}-${bytes.length}"`;
  }

  async open(signal?: AbortSignal): Promise<RangeZip> {
    const { source, tail } = await RawRanges.open("/w/deck.pptx", { signal, deps: { fetch: this.fetch, mint: this.mint } });
    return RangeZip.open(source, { tail, signal, maxEntries: RECOMMENDED_ZIP_LIMITS.maxEntries });
  }
}

/** A hand-built package: the shapes JSZip doesn't write (Zip64, bytes
 *  before the package, local headers longer than their central record). */
function makeZip(
  files: { name: string; data: Uint8Array; deflate?: boolean; localExtra?: number }[],
  opts: { zip64?: boolean; prefix?: number; comment?: string } = {},
): Uint8Array {
  const enc = new TextEncoder();
  const chunks: Uint8Array[] = [];
  let at = 0;
  const push = (b: Uint8Array) => {
    chunks.push(b);
    at += b.length;
  };
  const central: Uint8Array[] = [];
  for (const f of files) {
    const name = enc.encode(f.name);
    const body = f.deflate === true ? zlib.deflateRawSync(f.data) : f.data;
    const crc = crc32(f.data);
    const extra = f.localExtra ?? 0;
    const local = new Uint8Array(30 + name.length + extra);
    const lv = new DataView(local.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(8, f.deflate === true ? 8 : 0, true);
    lv.setUint32(14, crc, true);
    lv.setUint32(18, body.length, true);
    lv.setUint32(22, f.data.length, true);
    lv.setUint16(26, name.length, true);
    lv.setUint16(28, extra, true);
    local.set(name, 30);
    const offset = at;
    push(local);
    push(body);
    const z64 = opts.zip64 === true;
    const cext = z64 ? 28 : 0;
    const c = new Uint8Array(46 + name.length + cext);
    const cv = new DataView(c.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(10, f.deflate === true ? 8 : 0, true);
    cv.setUint32(16, crc, true);
    cv.setUint32(20, z64 ? 0xffffffff : body.length, true);
    cv.setUint32(24, z64 ? 0xffffffff : f.data.length, true);
    cv.setUint16(28, name.length, true);
    cv.setUint16(30, cext, true);
    cv.setUint32(42, z64 ? 0xffffffff : offset, true);
    c.set(name, 46);
    if (z64) {
      const x = 46 + name.length;
      cv.setUint16(x, 1, true);
      cv.setUint16(x + 2, 24, true);
      cv.setBigUint64(x + 4, BigInt(f.data.length), true);
      cv.setBigUint64(x + 12, BigInt(body.length), true);
      cv.setBigUint64(x + 20, BigInt(offset), true);
    }
    central.push(c);
  }
  const cdOffset = at;
  for (const c of central) push(c);
  const cdSize = at - cdOffset;
  if (opts.zip64 === true) {
    const rec = new Uint8Array(56);
    const rv = new DataView(rec.buffer);
    rv.setUint32(0, 0x06064b50, true);
    rv.setBigUint64(4, 44n, true);
    rv.setBigUint64(24, BigInt(files.length), true);
    rv.setBigUint64(32, BigInt(files.length), true);
    rv.setBigUint64(40, BigInt(cdSize), true);
    rv.setBigUint64(48, BigInt(cdOffset), true);
    const recAt = at;
    push(rec);
    const loc = new Uint8Array(20);
    const lv = new DataView(loc.buffer);
    lv.setUint32(0, 0x07064b50, true);
    lv.setBigUint64(8, BigInt(recAt), true);
    lv.setUint32(16, 1, true);
    push(loc);
  }
  const comment = enc.encode(opts.comment ?? "");
  const end = new Uint8Array(22 + comment.length);
  const ev = new DataView(end.buffer);
  ev.setUint32(0, 0x06054b50, true);
  const z = opts.zip64 === true;
  ev.setUint16(8, z ? 0xffff : files.length, true);
  ev.setUint16(10, z ? 0xffff : files.length, true);
  ev.setUint32(12, z ? 0xffffffff : cdSize, true);
  ev.setUint32(16, z ? 0xffffffff : cdOffset, true);
  ev.setUint16(20, comment.length, true);
  end.set(comment, 22);
  push(end);
  const out = new Uint8Array((opts.prefix ?? 0) + at);
  let p = opts.prefix ?? 0;
  for (const c of chunks) {
    out.set(c, p);
    p += c.length;
  }
  return out;
}

const text = (s: string) => new TextEncoder().encode(s);
const sorted = <T>(m: Map<string, T> | undefined) => [...(m ?? new Map<string, T>()).entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));

const STRING_FIELDS = ["contentTypes", "presentation", "presentationRels", "tableStyles"] as const;
const MAP_FIELDS = [
  "slides",
  "slideRels",
  "slideLayouts",
  "slideLayoutRels",
  "slideMasters",
  "slideMasterRels",
  "themes",
  "themeOverrides",
  "media",
  "fonts",
  "charts",
  "chartRels",
  "chartStyles",
  "chartColors",
  "diagramDrawings",
] as const;

function expectSameFiles(ours: PptxFiles, theirs: PptxFiles): void {
  for (const k of STRING_FIELDS) expect(ours[k], k).toEqual(theirs[k]);
  for (const k of MAP_FIELDS) expect(sorted<unknown>(ours[k]), k).toEqual(sorted<unknown>(theirs[k]));
  expect(Object.keys(ours).sort()).toEqual(Object.keys(theirs).sort());
  expect(ours.mediaResolver?.totalCount).toBe(theirs.mediaResolver?.totalCount);
  expect(ours.mediaResolver?.totalBytes).toBe(theirs.mediaResolver?.totalBytes);
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("readPptxFiles matches the renderer's own reader", () => {
  it.each(deckNames)("%s", async (name) => {
    const bytes = deckBytes(name);
    const theirs = await parseZipLazyMedia(bytes.slice().buffer, RECOMMENDED_ZIP_LIMITS);
    const raw = new FakeRaw(bytes);
    const zip = await raw.open();
    const ours = await readPptxFiles(zip);
    expectSameFiles(ours, theirs);
    // Media wait for a slide to ask; then they read the same.
    expect(ours.media.size).toBe(0);
    const paths = [...(theirs.mediaResolver as unknown as { entries: Map<string, unknown> }).entries.keys()];
    for (const p of paths) {
      const a = await ours.mediaResolver!.resolve(`../media/${p.slice("ppt/media/".length)}`);
      const b = await theirs.mediaResolver!.resolve(`../media/${p.slice("ppt/media/".length)}`);
      expect(a?.mediaPath).toBe(b?.mediaPath);
      expect(a?.data).toEqual(b?.data);
    }
    expect(ours.mediaResolver!.loadedCount).toBe(theirs.mediaResolver!.loadedCount);
  });

  it("names media as the renderer does", () => {
    expect(mediaCandidates("../media/image1.png")).toEqual(["ppt/media/image1.png"]);
    expect(mediaCandidates("../media/a%20b.png?x#y")).toEqual(["ppt/media/a b.png", "ppt/media/a%20b.png"]);
    expect(mediaCandidates("..\\media\\sub\\c.jpg")).toEqual(["ppt/media/sub/c.jpg"]);
    expect(mediaCandidates("pic.gif")).toEqual(["ppt/media/pic.gif"]);
  });
});

const largestDeck = deckNames.map((n) => ({ n, size: deckBytes(n).length })).sort((a, b) => b.size - a.size)[0].n;

/** The largest corpus deck with `mb` MB of pictures added, stored the way
 *  PowerPoint stores a JPEG (already compressed), the deck's own slides
 *  pointing at none of them. `split`: the pictures sit between the slides
 *  and the layouts, as PowerPoint writes them, not after everything. */
async function bigDeck(mb: number, split = false): Promise<{ bytes: Uint8Array; media: string[] }> {
  const src = await JSZip.loadAsync(deckBytes(largestDeck));
  const zip = new JSZip();
  const names = Object.keys(src.files).filter((n) => !src.files[n].dir);
  const cut = split ? names.findIndex((n) => n.startsWith("ppt/slideLayouts/")) : names.length;
  for (const n of names.slice(0, cut)) zip.file(n, await src.files[n].async("uint8array"));
  const media: string[] = [];
  const piece = new Uint8Array(1024 * 1024);
  for (let i = 0; i < piece.length; i++) piece[i] = (i * 2654435761) >>> 24;
  for (let k = 0; k < mb; k++) {
    const name = `ppt/media/big${k}.jpg`;
    const data = piece.slice();
    data[0] = k;
    zip.file(name, data, { compression: "STORE" });
    media.push(name);
  }
  for (const n of names.slice(cut)) zip.file(n, await src.files[n].async("uint8array"));
  const bytes = await zip.generateAsync({ type: "uint8array", compression: "DEFLATE" });
  return { bytes, media };
}

describe("reading by range", () => {
  it.each([false, true])("opens a deck by reading its directory and XML, media only when asked (pictures mid-package: %s)", async (split) => {
    const { bytes, media } = await bigDeck(64, split);
    const raw = new FakeRaw(bytes);
    const zip = await raw.open();
    const files = await readPptxFiles(zip);
    const openRequests = raw.requests.length;
    const openBytes = raw.bytesSent;
    console.log(
      `[rangeZip] ${largestDeck} + 64 MB of pictures${split ? " between its parts" : ""}: ${(bytes.length / 1e6).toFixed(1)} MB deck opened in ${openRequests} requests, ${(openBytes / 1024).toFixed(1)} KiB read`,
    );
    expect(openRequests).toBeLessThanOrEqual(4);
    expect(openBytes).toBeLessThan(256 * 1024);
    // Past the tail (the last 66 KiB, whatever they hold), no picture's
    // bytes were read to open it.
    for (const name of media) {
      const e = zip.get(name)!;
      for (const r of raw.requests.slice(1)) expect(r.end <= e.offset + 30 || r.start >= e.offset + 30 + e.compressedSize + 64).toBe(true);
    }
    // Two pictures side by side, asked for in one task: one request.
    const before = raw.requests.length;
    const [a, b] = await Promise.all([files.mediaResolver!.resolve("../media/big3.jpg"), files.mediaResolver!.resolve("../media/big4.jpg")]);
    expect(raw.requests.length - before).toBe(1);
    expect(a?.data.length).toBe(1024 * 1024);
    expect(a?.data[0]).toBe(3);
    expect(b?.data[0]).toBe(4);
    // Kept: asked again, no request.
    await files.mediaResolver!.resolve("../media/big3.jpg");
    expect(raw.requests.length - before).toBe(1);
    expect(files.mediaResolver!.loadedCount).toBe(2);
  });

  it("reuses one ticket, and mints another when it expires", async () => {
    // Larger than the tail: its first bytes are read over the network.
    const raw = new FakeRaw((await bigDeck(1)).bytes);
    const { source } = await RawRanges.open("/w/deck.pptx", { deps: { fetch: raw.fetch, mint: raw.mint } });
    await source.read(0, 100);
    await source.read(100, 200);
    expect(raw.mints).toBe(1);
    raw.live.clear();
    expect(await source.read(0, 4)).toEqual(raw.bytes.slice(0, 4));
    expect(raw.mints).toBe(2);
    // Refused with a fresh ticket too: the file is gone.
    const refuse = new FakeRaw(raw.bytes);
    const r2 = await RawRanges.open("/w/deck.pptx", { deps: { fetch: refuse.fetch, mint: async () => "/raw/dead" } }).catch((e: unknown) => e);
    expect(r2).toBeInstanceOf(RawReadError);
    expect((r2 as Error).message).toBe("the file is gone");
  });

  it("fails a read whose file was rewritten mid-load instead of mixing versions", async () => {
    const bytes = deckBytes("morph-pairs.pptx");
    const { bytes: big } = await bigDeck(2);
    const raw = new FakeRaw(big);
    // Rewritten right after the tail was read.
    raw.onRequest = (n) => {
      if (n === 1) raw.rewrite(bytes);
    };
    await expect(raw.open().then((z) => readPptxFiles(z))).rejects.toBeInstanceOf(FileChangedError);

    // Same size, another version: the ETag tells.
    const same = new FakeRaw(big);
    const zip = await same.open();
    const flipped = big.slice();
    flipped[100] ^= 0xff;
    same.rewrite(flipped);
    await expect(readPptxFiles(zip)).rejects.toBeInstanceOf(FileChangedError);

    // No ETag from the daemon: the size still tells.
    const bare = new FakeRaw(big);
    bare.sendEtag = false;
    const z2 = await bare.open();
    bare.rewrite(bytes);
    await expect(readPptxFiles(z2)).rejects.toBeInstanceOf(FileChangedError);
  });

  it("keeps showing media across a rewrite that left them unchanged", async () => {
    const { bytes } = await bigDeck(3);
    const raw = new FakeRaw(bytes);
    const files = await readPptxFiles(await raw.open());
    // An edit saved: a slide changed, every offset after it moved.
    const zip = await JSZip.loadAsync(bytes);
    zip.file("ppt/slides/slide1.xml", (await zip.file("ppt/slides/slide1.xml")!.async("string")) + "<!-- edited -->".repeat(500));
    zip.file("ppt/media/big2.jpg", new Uint8Array(1024 * 1024).fill(7), { compression: "STORE" });
    raw.rewrite(await zip.generateAsync({ type: "uint8array", compression: "DEFLATE" }));
    const got = await files.mediaResolver!.resolve("../media/big1.jpg");
    expect(got?.data[0]).toBe(1);
    // A picture that changed isn't this deck's: not shown.
    await expect(files.mediaResolver!.resolve("../media/big2.jpg")).rejects.toBeInstanceOf(FileChangedError);
  });

  it("stops requesting when the load is aborted", async () => {
    const { bytes } = await bigDeck(2);
    const raw = new FakeRaw(bytes);
    const zip = await raw.open();
    const ctl = new AbortController();
    raw.onRequest = () => ctl.abort();
    await expect(readPptxFiles(zip, ctl.signal)).rejects.toMatchObject({ name: "AbortError" });
    const n = raw.requests.length;
    await new Promise((r) => setTimeout(r, 10));
    expect(raw.requests.length).toBe(n);
    // Media reads stop with the deck's life.
    const life = new AbortController();
    const files = await readPptxFiles(await raw.open(), undefined, life.signal);
    life.abort();
    const before = raw.requests.length;
    await expect(files.mediaResolver!.resolve("../media/big0.jpg")).rejects.toMatchObject({ name: "AbortError" });
    expect(raw.requests.length).toBe(before);
  });

  it("refuses a deflate bomb without inflating it", async () => {
    const zip = await JSZip.loadAsync(deckBytes("morph.pptx"));
    // 40 MB of XML that deflates to ~40 KB, declared honestly: over the
    // renderer's 32 MiB a part, refused before any of it is read.
    zip.file("ppt/slides/slide1.xml", `<p:sld>${"A".repeat(40 * 1024 * 1024)}</p:sld>`);
    const big = await zip.generateAsync({ type: "uint8array", compression: "DEFLATE" });
    expect(big.length).toBeLessThan(1024 * 1024);
    const raw = new FakeRaw(big);
    await expect(readPptxFiles(await raw.open())).rejects.toBeInstanceOf(ZipLimitError);
    expect(raw.bytesSent).toBeLessThan(200 * 1024);

    // 8 MB declared as 20,000 bytes (its ~8 KB of deflate could hold
    // that many): inflating stops past the 20,000.
    const lying = makeZip([
      { name: "[Content_Types].xml", data: text("<Types/>"), deflate: true },
      { name: "ppt/slides/slide1.xml", data: text(`<p:sld>${"B".repeat(8 * 1024 * 1024)}</p:sld>`), deflate: true },
    ]);
    const lie = lieAboutSize(lying, "ppt/slides/slide1.xml", 20_000);
    const z = await RangeZip.open(new MemorySource(lie));
    await expect(z.read(z.get("ppt/slides/slide1.xml")!, { cap: 32 * 1024 * 1024 })).rejects.toThrow(/inflates past/);
    await expect(readPptxFiles(z)).rejects.toBeInstanceOf(ZipFormatError);
    // Declared as 200 bytes, its 8 KB can't be them: refused unread.
    const z200 = await RangeZip.open(new MemorySource(lieAboutSize(lying, "ppt/slides/slide1.xml", 200)));
    await expect(z200.read(z200.get("ppt/slides/slide1.xml")!, { cap: 32 * 1024 * 1024 })).rejects.toThrow(/declares \d+ bytes of data for 200 bytes/);
  });

  it("checks every entry's CRC and length", async () => {
    const data = text("<p:sld>hello</p:sld>");
    const bytes = makeZip([{ name: "ppt/slides/slide1.xml", data }]);
    const bad = bytes.slice();
    bad[30 + "ppt/slides/slide1.xml".length + 3] ^= 1;
    const z = await RangeZip.open(new MemorySource(bad));
    await expect(z.read(z.get("ppt/slides/slide1.xml")!, { cap: 1024 })).rejects.toThrow(/CRC/);
    const ok = await RangeZip.open(new MemorySource(bytes));
    expect(await ok.read(ok.get("ppt/slides/slide1.xml")!, { cap: 1024 })).toEqual(data);
    await expect(ok.read(ok.get("ppt/slides/slide1.xml")!, { cap: 4 })).rejects.toBeInstanceOf(ZipLimitError);
  });

  it("reads Zip64, a stub before the package, a comment, and long local headers", async () => {
    const files = [
      { name: "a.xml", data: text("<a/>".repeat(100)), deflate: true },
      { name: "./dir/../b.bin", data: new Uint8Array(5000).fill(9), localExtra: 300 },
      { name: "c/", data: new Uint8Array(0) },
      { name: "d.xml", data: text("<d/>"), deflate: true, localExtra: 40 },
    ];
    for (const opts of [{}, { zip64: true }, { prefix: 777 }, { zip64: true, prefix: 33, comment: "made by hand" }]) {
      const bytes = makeZip(files, opts);
      const raw = new FakeRaw(bytes);
      const zip = await raw.open();
      expect([...zip.entries.keys()]).toEqual(["a.xml", "b.bin", "d.xml"]);
      const got = await zip.readMany([...zip.entries.values()], { cap: 1 << 20 });
      expect(got.get(zip.get("a.xml")!)).toEqual(files[0].data);
      expect(got.get(zip.get("b.bin")!)).toEqual(files[1].data);
      expect(got.get(zip.get("d.xml")!)).toEqual(files[3].data);
      // The same answer from JSZip.
      const j = await JSZip.loadAsync(bytes);
      expect(Object.keys(j.files).filter((k) => !j.files[k].dir)).toEqual(["a.xml", "b.bin", "d.xml"]);
    }
  });

  it("never reads more of an entry than its declared size can take", async () => {
    // A 100-byte part whose directory says 3 MB of deflated data follow it,
    // inside a file large enough to hold them: refused before any is read.
    const part = text("<p:sld>" + "x".repeat(80) + "</p:sld>");
    const bytes = makeZip([
      { name: "a.xml", data: part, deflate: true },
      { name: "pad.bin", data: new Uint8Array(4 * 1024 * 1024) },
      { name: "s.bin", data: new Uint8Array(1000).fill(3) },
    ]);
    const src = new CountingSource(lieAboutCompressedSize(lieAboutCompressedSize(bytes, "a.xml", 3 * 1024 * 1024), "s.bin", 999));
    const zip = await RangeZip.open(src);
    src.bytesRead = 0;
    const got = await zip.readMany([zip.get("a.xml")!, zip.get("s.bin")!], { cap: 32 * 1024 * 1024 });
    expect(got.get(zip.get("a.xml")!)).toBeInstanceOf(ZipFormatError);
    // A stored entry's two sizes must agree.
    expect(got.get(zip.get("s.bin")!)).toBeInstanceOf(ZipFormatError);
    expect(src.bytesRead).toBe(0);

    // Declared within bounds but running into the next part (a local
    // header claiming a longer extra than its directory): no follow-up read.
    const next = makeZip([
      { name: "b.xml", data: part, deflate: true },
      { name: "pad.bin", data: new Uint8Array(512 * 1024) },
    ]);
    const long = next.slice();
    new DataView(long.buffer).setUint16(28, 0xffff, true);
    const src2 = new CountingSource(long);
    const z2 = await RangeZip.open(src2);
    src2.reads.length = 0;
    src2.bytesRead = 0;
    await expect(z2.read(z2.get("b.xml")!, { cap: 1 << 20 })).rejects.toThrow(/runs into the next part/);
    expect(src2.reads).toHaveLength(1);
    expect(src2.bytesRead).toBeLessThan(1024);

    // Honest encoders stay inside the bound, incompressible data included.
    const noise = new Uint8Array(300_000);
    for (let i = 0; i < noise.length; i++) noise[i] = (i * 2654435761 + (i >> 7) * 40503) >>> 24;
    for (const n of [0, 1, 100, 16 * 1024, 65_535, 65_537, noise.length]) {
      const d = noise.subarray(0, n);
      for (const opts of [{}, { level: 0 }, { strategy: zlib.constants.Z_FIXED }, { strategy: zlib.constants.Z_HUFFMAN_ONLY }]) {
        expect(zlib.deflateRawSync(d, opts).length).toBeLessThanOrEqual(deflateBound(n));
      }
    }
  });

  it("coalesces neighbours and splits at wide gaps", async () => {
    const gap = new Uint8Array(COALESCE_GAP * 2);
    const bytes = makeZip([
      { name: "x1.xml", data: text("<x1/>") },
      { name: "x2.xml", data: text("<x2/>") },
      { name: "pad.bin", data: gap },
      { name: "x3.xml", data: text("<x3/>") },
    ]);
    const raw = new FakeRaw(bytes);
    raw.onRequest = null;
    const zip = await RangeZip.open((await RawRanges.open("/w/x.zip", { tailBytes: 64, deps: { fetch: raw.fetch, mint: raw.mint } })).source);
    const n = raw.requests.length;
    await zip.readMany(["x1.xml", "x2.xml", "x3.xml"].map((k) => zip.get(k)!), { cap: 1024 });
    expect(raw.requests.length - n).toBe(2);
  });

  it("inflates without DecompressionStream (older WebKit)", async () => {
    vi.stubGlobal("DecompressionStream", undefined);
    const data = text("<p:sld>" + "hello ".repeat(2000) + "</p:sld>");
    const z = await RangeZip.open(new MemorySource(makeZip([{ name: "s.xml", data, deflate: true }])));
    expect(await z.read(z.get("s.xml")!, { cap: 1 << 20 })).toEqual(data);
    const lie = lieAboutSize(makeZip([{ name: "s.xml", data, deflate: true }]), "s.xml", 100);
    const zl = await RangeZip.open(new MemorySource(lie));
    await expect(zl.read(zl.get("s.xml")!, { cap: 1 << 20 })).rejects.toThrow(/inflates past/);
  });

  it("refuses a package with more parts than the renderer reads", async () => {
    const many = Array.from({ length: 12 }, (_, i) => ({ name: `p${i}.xml`, data: text("<p/>") }));
    await expect(RangeZip.open(new MemorySource(makeZip(many)), { maxEntries: 10 })).rejects.toThrow(/12 parts, more than the 10/);
    await expect(RangeZip.open(new MemorySource(text("not a zip at all, just text")))).rejects.toBeInstanceOf(ZipFormatError);
  });

  it("reads speaker notes from a package read by range", async () => {
    const bytes = deckBytes("morph-pairs.pptx");
    const raw = new FakeRaw(bytes);
    const zip = await raw.open();
    const files = await readPptxFiles(zip);
    const slides = [...files.slides.keys()].map((p) => ({ slidePath: p, rels: new Map<string, { type: string; target: string }>() }));
    const { xml, skipped } = await readNotesParts(zip, slides);
    expect(xml.every((x) => x === null)).toBe(true);
    expect(skipped.size).toBe(0);
  });
});

/** A deck written the way python-pptx and PowerPoint write one: each
 *  slide's XML and relationships, then its picture (stored), so the slides'
 *  parts sit `picBytes` apart. */
async function interleavedDeck(slides: number, picBytes: number): Promise<Uint8Array> {
  const src = await JSZip.loadAsync(deckBytes("morph.pptx"));
  const zip = new JSZip();
  const slideXml = await src.file("ppt/slides/slide1.xml")!.async("string");
  const slideRels = await src.file("ppt/slides/_rels/slide1.xml.rels")!.async("string");
  for (const n of Object.keys(src.files)) {
    if (src.files[n].dir || /^ppt\/slides\//.test(n)) continue;
    zip.file(n, await src.files[n].async("uint8array"));
  }
  const pic = new Uint8Array(picBytes);
  for (let i = 0; i < pic.length; i++) pic[i] = (i * 2654435761) >>> 24;
  for (let k = 1; k <= slides; k++) {
    zip.file(`ppt/slides/slide${k}.xml`, slideXml);
    zip.file(`ppt/slides/_rels/slide${k}.xml.rels`, slideRels.replace("</Relationships>", `<Relationship Id="rIdPic" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image${k}.png"/></Relationships>`));
    const data = pic.slice();
    data[0] = k;
    zip.file(`ppt/media/image${k}.png`, data, { compression: "STORE" });
  }
  return zip.generateAsync({ type: "uint8array", compression: "DEFLATE" });
}

describe("open cost", () => {
  it("reads a small deck whole on a fast link, by range otherwise", async () => {
    const bytes = await interleavedDeck(8, 2 * 1024 * 1024);
    const signal = new AbortController().signal;
    const firstSlide = async (rttMs: number | null, sizeHint: number | null, latencyMs = 0) => {
      const raw = new FakeRaw(bytes);
      raw.latencyMs = latencyMs;
      const zip = await openPackageAt("/w/deck.pptx", signal, { deps: { fetch: raw.fetch, mint: raw.mint }, rttMs, sizeHint });
      const files = await readPptxFiles(zip);
      const pic = await files.mediaResolver!.resolve("../media/image1.png");
      expect(pic?.data[0]).toBe(1);
      return raw.requests.length;
    };
    const ranged = await firstSlide(60, null);
    const slow = await firstSlide(60, bytes.length);
    const fast = await firstSlide(1, null);
    // No sample of the link yet: the tail's answer time (instant here) decides.
    const unmeasured = await firstSlide(null, null);
    const unmeasuredSlow = await firstSlide(null, null, 40);
    const fastKnown = await firstSlide(1, bytes.length);
    console.log(
      `[rangeZip] ${(bytes.length / 1e6).toFixed(1)} MB deck, 8 slides × a 2 MB picture, open + first slide's picture: ` +
        `whole-file reader before: 1 request; by range: ${ranged}; fast link: ${fast}; fast link with its size known: ${fastKnown}`,
    );
    expect(slow).toBe(ranged);
    expect(ranged).toBeGreaterThan(8);
    expect(fast).toBe(2);
    expect(unmeasured).toBe(2);
    expect(unmeasuredSlow).toBe(ranged);
    expect(fastKnown).toBe(1);
    // Past WHOLE_READ_MAX a fast link reads by range too.
    const big = await interleavedDeck(13, 2 * 1024 * 1024);
    expect(big.length).toBeGreaterThan(WHOLE_READ_MAX);
    const raw = new FakeRaw(big);
    const zip = await openPackageAt("/w/deck.pptx", signal, { deps: { fetch: raw.fetch, mint: raw.mint }, rttMs: 1 });
    await readPptxFiles(zip);
    expect(raw.bytesSent).toBeLessThan(1024 * 1024);
  });

  it("reads slides' scattered XML six at a time at a 60 ms round trip", async () => {
    // 60 slides, their parts 128 KiB apart (past the coalescing gap): one
    // request per slide, as the 260 MB deck's open made.
    const bytes = await interleavedDeck(60, 128 * 1024);
    const time = async (max: number) => {
      const raw = new FakeRaw(bytes);
      raw.latencyMs = 60;
      raw.connections = 6;
      const { source, tail } = await RawRanges.open("/w/deck.pptx", { deps: { fetch: raw.fetch, mint: raw.mint } });
      const zip = await RangeZip.open(source, { tail, gate: new RequestGate(max), maxEntries: 4000 });
      const t0 = performance.now();
      await readPptxFiles(zip);
      return { ms: performance.now() - t0, requests: raw.requests.length };
    };
    const before = await time(4);
    const after = await time(GATE_MAX);
    console.log(
      `[rangeZip] 60 scattered slides at 60 ms RTT, 6 browser connections: open's XML reads ${before.requests - 1} requests, ` +
        `4 in flight ${Math.round(before.ms)} ms → ${GATE_MAX} in flight ${Math.round(after.ms)} ms (plus the tail's one round trip)`,
    );
    expect(after.ms).toBeLessThan(before.ms * 0.8);
  });
});

describe("the stage's pictures go first", () => {
  it("lets a background read start only while no urgent one waits, and promotes one", async () => {
    const gate = new RequestGate(3, 1);
    const order: string[] = [];
    const bg = { urgent: false };
    const held: (() => void)[] = [];
    const take = (name: string, prio: { urgent: boolean }) =>
      gate.take(prio).then((release) => {
        order.push(name);
        held.push(release);
      });
    const all = [take("b1", bg), take("b2", bg), take("u1", { urgent: true }), take("u2", { urgent: true })];
    await Promise.resolve();
    await Promise.resolve();
    // b1 took the one background share; b2 waits even with a slot free.
    expect(order).toEqual(["b1", "u1", "u2"]);
    bg.urgent = true;
    gate.pump();
    expect(order).toEqual(["b1", "u1", "u2"]); // full: 3 in flight
    held.shift()!();
    await Promise.all(all);
    expect(order).toEqual(["b1", "u1", "u2", "b2"]);
  });

  it("starts the stage's picture before the thumbnails' waiting ones", async () => {
    const bytes = await interleavedDeck(10, 128 * 1024);
    const raw = new FakeRaw(bytes);
    raw.latencyMs = 20;
    raw.connections = 6;
    const zip = await raw.open();
    const files = await readPptxFiles(zip);
    const media = files.mediaResolver as RangeMedia;
    const before = raw.started.length;
    // The strip draws eight thumbnails, one task each.
    const thumbs: Promise<unknown>[] = [];
    for (let k = 1; k <= 8; k++) {
      thumbs.push(media.background(() => media.resolve(`../media/image${k}.png`)));
      await Promise.resolve();
    }
    // Then the stage draws slide 10.
    const stage = media.resolve("../media/image10.png");
    await Promise.all([stage, ...thumbs]);
    const asked = raw.started.slice(before).map((r) => [...zip.entries.values()].find((e) => e.offset >= r.start && e.offset < r.end)!.name);
    const at = asked.indexOf("ppt/media/image10.png");
    // At most the background share went out ahead of it.
    expect(at).toBeLessThanOrEqual(2);
    expect(asked).toHaveLength(9);
  });

  it("promotes only the picture the stage asks for, not the thumbnails read with it", async () => {
    // Every other picture: 128 KiB between them, so one request each. One
    // connection, so the order requests start in is the order the gate let
    // them go.
    const bytes = await interleavedDeck(8, 128 * 1024);
    const raw = new FakeRaw(bytes);
    raw.latencyMs = 5;
    const { source, tail } = await RawRanges.open("/w/deck.pptx", { deps: { fetch: raw.fetch, mint: raw.mint } });
    const zip = await RangeZip.open(source, { tail, gate: new RequestGate(1, 1), maxEntries: 4000 });
    const files = await readPptxFiles(zip);
    const media = files.mediaResolver as RangeMedia;
    const before = raw.started.length;
    // The strip draws four thumbnails in one task: image1 starts, the rest wait.
    const thumbs = media.background(() => [1, 3, 5, 7].map((k) => media.resolve(`../media/image${k}.png`)));
    await new Promise((r) => setTimeout(r, 0));
    // The stage shows a slide with image5 (a thumbnail's, waiting) and image8.
    const stage = [media.resolve("../media/image5.png"), media.resolve("../media/image8.png")];
    await Promise.all([...thumbs, ...stage]);
    const asked = raw.started.slice(before).map((r) => [...zip.entries.values()].find((e) => e.offset >= r.start && e.offset < r.end)!.name.replace("ppt/media/", ""));
    expect(asked).toEqual(["image1.png", "image5.png", "image8.png", "image3.png", "image7.png"]);
  });

  it("a package opened again after a rewrite keeps its gate", async () => {
    const { bytes } = await bigDeck(1);
    const raw = new FakeRaw(bytes);
    const zip = await raw.open();
    const edited = bytes.slice();
    edited[bytes.length - 30] ^= 0; // same bytes, a new version all the same
    raw.rewrite(edited);
    const again = await zip.reopen();
    expect(again).not.toBeNull();
    expect(again!.gate).toBe(zip.gate);
  });

  it("lets the pictures used longest ago go past its budget, never the ones just drawn", async () => {
    const raw = new FakeRaw(await interleavedDeck(4, 256 * 1024));
    const zip = await raw.open();
    const store = new MediaStore();
    const entries = new Map([...zip.entries.values()].filter((e) => e.name.startsWith("ppt/media/")).map((e) => [e.name, { path: e.name, entry: e }]));
    const media = new RangeMedia(zip, entries, store, undefined, 600 * 1024);
    await media.resolve("../media/image1.png");
    await media.resolve("../media/image2.png");
    // The renderer draws image1 again from what is held.
    expect(store.get("ppt/media/image1.png")?.[0]).toBe(1);
    await media.resolve("../media/image3.png");
    expect(media.loadedBytes).toBeLessThanOrEqual(600 * 1024);
    expect([...store.keys()].sort()).toEqual(["ppt/media/image1.png", "ppt/media/image3.png"]);
    // Let go, it is read again when asked.
    const before = raw.requests.length;
    expect((await media.resolve("../media/image2.png"))?.data[0]).toBe(2);
    expect(raw.requests.length - before).toBe(1);
  });

  it("a new version takes the pictures it left unchanged, and reads only the rest", async () => {
    const src = await JSZip.loadAsync(await interleavedDeck(4, 256 * 1024));
    const pack = async (edit: (name: string, data: Uint8Array) => { data: Uint8Array; store: boolean }) => {
      const z = new JSZip();
      for (const n of Object.keys(src.files)) {
        if (src.files[n].dir) continue;
        const r = edit(n, await src.files[n].async("uint8array"));
        z.file(n, r.data, { compression: r.store ? "STORE" : "DEFLATE" });
      }
      return z.generateAsync({ type: "uint8array" });
    };
    const v1 = await pack((n, d) => ({ data: d, store: n.startsWith("ppt/media/") }));
    // An agent's write: slide 1's XML grew (every offset after it moved),
    // image2 changed, image3 is the same bytes deflated instead of stored.
    const v2 = await pack((n, d) => {
      if (n === "ppt/slides/slide1.xml") return { data: new Uint8Array([...d, ...text("<!-- edited -->".repeat(200))]), store: false };
      if (n === "ppt/media/image2.png") return { data: d.map((x) => x ^ 0xff), store: true };
      return { data: d, store: n.startsWith("ppt/media/") && n !== "ppt/media/image3.png" };
    });
    const raw = new FakeRaw(v1);
    const zipA = await raw.open();
    const filesA = await readPptxFiles(zipA);
    for (const k of [1, 2, 3, 4]) await filesA.mediaResolver!.resolve(`../media/image${k}.png`);
    raw.rewrite(v2);
    const zipB = await raw.open();
    const filesB = await readPptxFiles(zipB);
    expect(zipB.get("ppt/media/image1.png")!.offset).not.toBe(zipA.get("ppt/media/image1.png")!.offset);
    const deckOf = (f: typeof filesA) => ({ presentation: { mediaResolver: f.mediaResolver, media: f.media } }) as unknown as Deck;
    const [a, b] = [deckOf(filesA), deckOf(filesB)];
    expect(carryMedia(a, b)).toBe(2);
    expect(mediaUnchanged(a, b, "ppt/media/image1.png")).toBe(true);
    expect(mediaUnchanged(a, b, "ppt/media/image4.png:emf-bitmap")).toBe(true);
    expect(mediaUnchanged(a, b, "ppt/media/image2.png")).toBe(false);
    expect(mediaUnchanged(a, b, "ppt/media/image3.png")).toBe(false);
    expect(mediaUnchanged(a, b, "shape3d-lighting:1|ppt/media/image1.png")).toBe(false);
    const before = raw.requests.length;
    for (const k of [1, 4]) expect((await filesB.mediaResolver!.resolve(`../media/image${k}.png`))?.data[0]).toBe(k);
    expect(raw.requests.length).toBe(before);
    // Changed or written another way: read from the new version.
    expect((await filesB.mediaResolver!.resolve("../media/image2.png"))?.data[0]).toBe(2 ^ 0xff);
    expect((await filesB.mediaResolver!.resolve("../media/image3.png"))?.data[0]).toBe(3);
    expect(raw.requests.length).toBe(before + 2);
  });

  it("counts what a deck holds, not its file's size", async () => {
    const raw = new FakeRaw(await interleavedDeck(3, 512 * 1024));
    const files = await readPptxFiles(await raw.open());
    const deck = { partBytes: 1000, presentation: { mediaResolver: files.mediaResolver } } as unknown as Deck;
    expect(deckHeldBytes(deck)).toBe(1000);
    await files.mediaResolver!.resolve("../media/image2.png");
    expect(deckHeldBytes(deck)).toBe(1000 + 512 * 1024);
  });

  it("weighs a media URL by the part behind it", async () => {
    const raw = new FakeRaw(await interleavedDeck(2, 300 * 1024));
    const files = await readPptxFiles(await raw.open());
    const deck = { presentation: { mediaResolver: files.mediaResolver, media: files.media } } as unknown as Deck;
    expect(mediaBytes(deck, "ppt/media/image1.png")).toBe(300 * 1024);
    // Rasterized by the renderer, its Blob unseen: estimated high.
    expect(mediaBytes(deck, "ppt/media/image2.png:emf-bitmap")).toBe(RASTER_URL_MIN);
    const bigRaw = new FakeRaw(await interleavedDeck(1, 3 * 1024 * 1024));
    const bigFiles = await readPptxFiles(await bigRaw.open());
    const bigDeck = { presentation: { mediaResolver: bigFiles.mediaResolver } } as unknown as Deck;
    expect(mediaBytes(bigDeck, "ppt/media/image1.png:emf-bitmap")).toBe(6 * 1024 * 1024);
    expect(mediaBytes(deck, "shape3d-lighting:3|shape|M0 0|100.5x40|1200x900|2400x1800|4:4")).toBe(2400 * 1800 * 4);
    expect(mediaBytes(deck, "shape3d-lighting:3|shape|M0 0|10x4|12x9|24x18|4:4")).toBe(RASTER_URL_MIN);
    expect(mediaBytes(deck, "something-else")).toBe(RASTER_URL_MIN);
  });
});

/** Bytes in memory, every read counted. */
class CountingSource implements ByteSource {
  readonly #inner: MemorySource;
  readonly reads: [number, number][] = [];
  bytesRead = 0;
  constructor(bytes: Uint8Array) {
    this.#inner = new MemorySource(bytes);
  }
  get size(): number {
    return this.#inner.size;
  }
  read(start: number, end: number, signal?: AbortSignal): Promise<Uint8Array> {
    this.reads.push([start, end]);
    this.bytesRead += end - start;
    return this.#inner.read(start, end, signal);
  }
}

/** Rewrite `name`'s compressed size in its central record: a directory
 *  that lies about how many bytes of data follow the local header. */
function lieAboutCompressedSize(src: Uint8Array, name: string, size: number): Uint8Array {
  const bytes = src.slice();
  const view = new DataView(bytes.buffer);
  const want = new TextEncoder().encode(name);
  for (let at = 0; at + 46 < bytes.length; at++) {
    const len = view.getUint16(at + 28, true);
    if (view.getUint32(at, true) === 0x02014b50 && len === want.length && want.every((b, k) => bytes[at + 46 + k] === b)) view.setUint32(at + 20, size, true);
  }
  return bytes;
}

/** Rewrite every size field of `name` to `size`: a central directory that
 *  lies about how big the part inflates. */
function lieAboutSize(src: Uint8Array, name: string, size: number): Uint8Array {
  const bytes = src.slice();
  const view = new DataView(bytes.buffer);
  const want = new TextEncoder().encode(name);
  const nameAt = (at: number, len: number) => len === want.length && want.every((b, k) => bytes[at + k] === b);
  for (let at = 0; at + 46 < bytes.length; at++) {
    const sig = view.getUint32(at, true);
    if (sig === 0x04034b50 && nameAt(at + 30, view.getUint16(at + 26, true))) view.setUint32(at + 22, size, true);
    if (sig === 0x02014b50 && nameAt(at + 46, view.getUint16(at + 28, true))) view.setUint32(at + 24, size, true);
  }
  return bytes;
}
