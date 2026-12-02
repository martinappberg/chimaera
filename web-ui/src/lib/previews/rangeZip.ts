/**
 * A zip package read by byte range, so a viewer opens a 260 MB deck by
 * reading its directory and the few parts it shows, never the whole file.
 *
 * - `RangeZip.open` reads the tail (the end-of-directory record, and Zip64's
 *   locator and record when present) and then the central directory: two
 *   reads, one when the directory fits in the tail.
 * - `readMany` reads entries on demand: a local header and its data per
 *   entry, neighbouring entries (gaps under `COALESCE_GAP`) folded into one
 *   request of at most `RUN_MAX`. Every request of one package passes its
 *   `RequestGate`: at most `GATE_MAX` in flight, background reads (a
 *   thumbnail's pictures) at most `GATE_BACKGROUND` of them and only when
 *   no urgent read (opening, the slide on the stage) waits.
 * - Every entry is checked against its directory record: stored or
 *   deflated only, never inflated past the size its directory declares nor
 *   past the caller's cap (a deflate stream of a few KB can expand a
 *   thousandfold), its length exact, its CRC-32 equal. Nor is more read
 *   than its declared size can take (`deflateBound`; a stored entry's two
 *   sizes equal), and never past where the next entry begins: a directory
 *   declaring 100 bytes deflated from 900 MB would otherwise have that
 *   much fetched for a thumbnail.
 * - Names are read the way JSZip reads them (UTF-8, Info-ZIP's Unicode path
 *   field, `.` and `..` resolved, a later duplicate replacing an earlier
 *   one), from the central directory: JSZip takes the local header's copy,
 *   which only differs in a malformed package.
 *
 * The source (`ByteSource`) owns the transport and the version: the HTTP
 * one (`rawBytes.ts` `RawRanges`) fails a read whose file changed since the
 * tail was read, so one `RangeZip` never mixes two versions of a file.
 */

/** Bytes of a file by range. */
export interface ByteSource {
  readonly size: number;
  /** Bytes `[start, end)`; rejects when the file is no longer the one opened. */
  read(start: number, end: number, signal?: AbortSignal): Promise<Uint8Array>;
  /** The file as it is now (a new version after a rewrite), with its tail. */
  reopen?(signal?: AbortSignal): Promise<{ source: ByteSource; tail: Uint8Array }>;
}

/** A file already in memory. */
export class MemorySource implements ByteSource {
  readonly #bytes: Uint8Array;
  constructor(bytes: ArrayBuffer | Uint8Array) {
    this.#bytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  }
  get size(): number {
    return this.#bytes.byteLength;
  }
  read(start: number, end: number, signal?: AbortSignal): Promise<Uint8Array> {
    signal?.throwIfAborted();
    return Promise.resolve(this.#bytes.subarray(start, end));
  }
}

/** The package isn't a zip this reader takes, or an entry is corrupt. */
export class ZipFormatError extends Error {
  override name = "ZipFormatError";
}

/** Something in the package is past a limit; the message says what. */
export class ZipLimitError extends Error {
  override name = "ZipLimitError";
}

export interface ZipEntry {
  /** As JSZip names it (see the header). */
  readonly name: string;
  readonly method: number;
  readonly crc: number;
  readonly compressedSize: number;
  /** Uncompressed size, as the central directory declares it. */
  readonly size: number;
  /** The local header's offset in the file. */
  readonly offset: number;
  /** Where this entry's local record must end: the next entry's local
   *  header, or the central directory. */
  readonly bound: number;
  /** The central record's name and extra lengths: the local header's
   *  usually match, which sizes the first read. */
  readonly nameLen: number;
  readonly extraLen: number;
}

/** Bytes read from the end: the end record (22) with the longest comment
 *  (65,535), Zip64's locator (20) and record (56), rounded up. A small
 *  package's directory usually comes with it. */
export const ZIP_TAIL = 66 * 1024;
/** Neighbouring entries closer than this are read in one request. */
export const COALESCE_GAP = 64 * 1024;
/** Most bytes one coalesced request covers (one entry may exceed it alone). */
export const RUN_MAX = 8 * 1024 * 1024;
/** Requests in flight at once for one package: the browsers' connection
 *  limit per host on HTTP/1.1 (the daemon's `/raw` is plain HTTP, also
 *  through a tunnel). More would only queue inside the browser, where the
 *  gate's priorities can't reach them. */
export const GATE_MAX = 6;
/** Of those, the most background reads may hold, so an urgent read always
 *  finds a free connection. */
export const GATE_BACKGROUND = 2;
/** Largest central directory read (4,000 records with long names is ~1 MB). */
export const CENTRAL_DIR_MAX = 16 * 1024 * 1024;
/** Local header bytes past the central record's lengths a first read takes. */
const LOCAL_SLACK = 64;
/** Most a local header can outgrow its central record by (its own name
 *  and extra lengths are 16-bit): all a follow-up read may ask for. */
const LOCAL_SURPLUS_MAX = 2 * 0xffff;

const SIG_LOCAL = 0x04034b50;
const SIG_CENTRAL = 0x02014b50;
const SIG_END = 0x06054b50;
const SIG_Z64_LOCATOR = 0x07064b50;
const SIG_Z64_END = 0x06064b50;
const U16 = 0xffff;
const U32 = 0xffffffff;

// --- CRC-32 --------------------------------------------------------------------------

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

/** CRC-32 (the zip polynomial) of `bytes`, continuing from `crc`. */
export function crc32(bytes: Uint8Array, crc = 0): number {
  let c = (crc ^ U32) >>> 0;
  for (let i = 0; i < bytes.length; i++) c = CRC_TABLE[(c ^ bytes[i]) & 0xff] ^ (c >>> 8);
  return (c ^ U32) >>> 0;
}

// --- little-endian reads --------------------------------------------------------------

function u16(b: Uint8Array, at: number): number {
  return b[at] | (b[at + 1] << 8);
}
function u32(b: Uint8Array, at: number): number {
  return (b[at] | (b[at + 1] << 8) | (b[at + 2] << 16)) + b[at + 3] * 0x1000000;
}
/** A 64-bit field; past 2^53 it can't be an offset in any real file. */
function u64(b: Uint8Array, at: number): number {
  const hi = u32(b, at + 4);
  if (hi >= 0x200000) throw new ZipFormatError("a Zip64 size past what this reader takes");
  return hi * 0x100000000 + u32(b, at);
}

const utf8 = new TextDecoder("utf-8");

/** JSZip's `utils.resolve`: `.` and empty segments dropped (a leading and a
 *  trailing one kept), `..` going up. */
function resolveName(path: string): string {
  const parts = path.split("/");
  const out: string[] = [];
  for (let i = 0; i < parts.length; i++) {
    const p = parts[i];
    if (p === "." || (p === "" && i !== 0 && i !== parts.length - 1)) continue;
    if (p === "..") out.pop();
    else out.push(p);
  }
  return out.join("/");
}

interface Raw {
  name: string;
  dir: boolean;
  flags: number;
  method: number;
  crc: number;
  compressedSize: number;
  size: number;
  offset: number;
  nameLen: number;
  extraLen: number;
}

/** The central directory's records, as JSZip would read them. */
function parseCentral(cd: Uint8Array, expected: number, shift: number): Raw[] {
  const out: Raw[] = [];
  let p = 0;
  while (p + 46 <= cd.length && u32(cd, p) === SIG_CENTRAL) {
    const madeBy = u16(cd, p + 4);
    const flags = u16(cd, p + 8);
    const method = u16(cd, p + 10);
    const crc = u32(cd, p + 16);
    let compressedSize = u32(cd, p + 20);
    let size = u32(cd, p + 24);
    const nameLen = u16(cd, p + 28);
    const extraLen = u16(cd, p + 30);
    const commentLen = u16(cd, p + 32);
    const ext = u32(cd, p + 38);
    let offset = u32(cd, p + 42);
    const nameAt = p + 46;
    const extraAt = nameAt + nameLen;
    const end = extraAt + extraLen + commentLen;
    if (end > cd.length) throw new ZipFormatError("the central directory is cut short");
    if (flags & 1) throw new ZipFormatError("this package is encrypted");
    if (method !== 0 && method !== 8) throw new ZipFormatError(`an entry is compressed with method ${method}, which this reader doesn't take`);
    const rawName = cd.subarray(nameAt, extraAt);
    let unicodePath: string | null = null;
    for (let q = extraAt; q + 4 <= extraAt + extraLen; ) {
      const id = u16(cd, q);
      const len = u16(cd, q + 2);
      const v = q + 4;
      if (v + len > extraAt + extraLen) break;
      if (id === 0x0001) {
        let z = v;
        if (size === U32 && z + 8 <= v + len) (size = u64(cd, z)), (z += 8);
        if (compressedSize === U32 && z + 8 <= v + len) (compressedSize = u64(cd, z)), (z += 8);
        if (offset === U32 && z + 8 <= v + len) offset = u64(cd, z);
      } else if (id === 0x7075 && len >= 5 && cd[v] === 1 && u32(cd, v + 1) === crc32(rawName)) {
        unicodePath = utf8.decode(cd.subarray(v + 5, v + len));
      }
      q = v + len;
    }
    const decoded = flags & 0x800 ? utf8.decode(rawName) : (unicodePath ?? utf8.decode(rawName));
    const unixDir = madeBy >> 8 === 3 && ((ext >>> 16) & 0x4000) !== 0;
    const dir = (ext & 0x10) !== 0 || unixDir || decoded.endsWith("/");
    out.push({ name: resolveName(decoded), dir, flags, method, crc, compressedSize, size, offset: offset + shift, nameLen, extraLen });
    p = end;
  }
  if (out.length === 0 && expected > 0) throw new ZipFormatError(`the central directory lists ${expected} entries but none could be read`);
  return out;
}

/** `[start, end)` of `src`, from `tail` (whose first byte is `tailStart`) when it holds them. */
function slice(src: ByteSource, tail: Uint8Array, tailStart: number, start: number, end: number, signal?: AbortSignal): Promise<Uint8Array> {
  if (start >= tailStart && end <= tailStart + tail.length) return Promise.resolve(tail.subarray(start - tailStart, end - tailStart));
  return src.read(start, end, signal);
}

function lastIndexOf(b: Uint8Array, sig: number, from: number, to = 0): number {
  for (let i = Math.min(from, b.length - 4); i >= to; i--) if (u32(b, i) === sig) return i;
  return -1;
}

export interface OpenOptions {
  /** The file's last bytes, when the source already read them. */
  tail?: Uint8Array;
  signal?: AbortSignal;
  /** Most non-folder entries (the renderer's 4,000). */
  maxEntries?: number;
  /** The package's request gate (a fresh `RequestGate` by default). */
  gate?: RequestGate;
}

export interface ReadOptions {
  signal?: AbortSignal;
  /** No entry is inflated past this many bytes, whatever it declares. */
  cap: number;
  /** Urgent unless `urgent` is false (read when the gate has room for a
   *  background read). Mutable: a waiting background read set urgent later
   *  is served as one (`RequestGate.pump`). */
  priority?: Priority;
  /** Per entry instead, read live while a request waits: a request is
   *  urgent while any entry it carries is, so promoting one entry promotes
   *  only the request it rides in. */
  urgentOf?: (entry: ZipEntry) => boolean;
}

export interface Priority {
  urgent: boolean;
}

const URGENT: Priority = { urgent: true };

/**
 * Most bytes a raw deflate stream of `size` bytes takes from any honest
 * encoder: zlib's `deflateBound` for any settings (fixed-Huffman blocks
 * grow incompressible data by under an eighth, stored blocks by 5 bytes
 * each), with a few bytes of slack. Bounded by the caller's cap, so an
 * entry whose directory declares more is refused before it is read.
 */
export function deflateBound(size: number): number {
  return size + Math.ceil(size / 8) + Math.ceil(size / 64) + 16;
}

/** Why `e`'s compressed size can't be its data's, or null when it can. */
function sizesDisagree(e: ZipEntry): ZipFormatError | null {
  if (e.method === 0 ? e.compressedSize === e.size : e.compressedSize <= deflateBound(e.size)) return null;
  return new ZipFormatError(`${e.name} declares ${e.compressedSize} bytes of data for ${e.size} bytes`);
}

/** One package's requests in flight (see the header). */
export class RequestGate {
  readonly max: number;
  readonly background: number;
  #active = 0;
  #activeBackground = 0;
  readonly #waiting: { prio: Priority; go: (bg: boolean) => void }[] = [];

  constructor(max = GATE_MAX, background = GATE_BACKGROUND) {
    this.max = max;
    this.background = background;
  }

  /** A slot for one request; call the returned function when it ends. */
  take(prio: Priority, signal?: AbortSignal): Promise<() => void> {
    signal?.throwIfAborted();
    return new Promise((resolve, reject) => {
      const waiter = {
        prio,
        go: (bg: boolean) => {
          signal?.removeEventListener("abort", abort);
          let done = false;
          resolve(() => {
            if (done) return;
            done = true;
            this.#active -= 1;
            if (bg) this.#activeBackground -= 1;
            this.pump();
          });
        },
      };
      const abort = () => {
        const i = this.#waiting.indexOf(waiter);
        if (i >= 0) this.#waiting.splice(i, 1);
        reject(signal?.reason);
      };
      signal?.addEventListener("abort", abort, { once: true });
      this.#waiting.push(waiter);
      this.pump();
    });
  }

  /** Start what may start: urgent waiters first, in order, then background
   *  ones while no urgent read waits and they hold fewer than their share. */
  pump(): void {
    while (this.#active < this.max) {
      let i = this.#waiting.findIndex((w) => w.prio.urgent);
      let bg = false;
      if (i < 0) {
        if (this.#activeBackground >= this.background || this.#waiting.length === 0) return;
        i = 0;
        bg = true;
      }
      const [w] = this.#waiting.splice(i, 1);
      this.#active += 1;
      if (bg) this.#activeBackground += 1;
      w.go(bg);
    }
  }
}

/** One request's span and the entries it carries. */
interface Run {
  start: number;
  end: number;
  entries: ZipEntry[];
}

export class RangeZip {
  /** Non-folder entries by name, in central-directory order. */
  readonly entries: ReadonlyMap<string, ZipEntry>;
  readonly source: ByteSource;
  /** Every request this package makes goes through it. */
  readonly gate: RequestGate;
  readonly #maxEntries: number | undefined;

  private constructor(source: ByteSource, entries: Map<string, ZipEntry>, maxEntries: number | undefined, gate: RequestGate) {
    this.source = source;
    this.entries = entries;
    this.#maxEntries = maxEntries;
    this.gate = gate;
  }

  get size(): number {
    return this.source.size;
  }

  get(name: string): ZipEntry | undefined {
    return this.entries.get(name);
  }

  static async open(source: ByteSource, opts: OpenOptions = {}): Promise<RangeZip> {
    const { signal } = opts;
    const size = source.size;
    if (size < 22) throw new ZipFormatError("too short to be a zip package");
    const tail = opts.tail ?? (await source.read(Math.max(0, size - ZIP_TAIL), size, signal));
    const tailStart = size - tail.length;
    // The last end record whose comment ends at the file's end, else the last one.
    let eocd = -1;
    for (let i = tail.length - 22; i >= Math.max(0, tail.length - 22 - U16); i--) {
      if (u32(tail, i) !== SIG_END) continue;
      if (eocd < 0) eocd = i;
      if (i + 22 + u16(tail, i + 20) === tail.length) {
        eocd = i;
        break;
      }
    }
    if (eocd < 0) throw new ZipFormatError("no end of central directory: not a zip package");
    let records = u16(tail, eocd + 10);
    let cdSize = u32(tail, eocd + 12);
    let cdOffset = u32(tail, eocd + 16);
    const eocdAbs = tailStart + eocd;
    let expectedEnd = cdOffset + cdSize;
    const zip64 = u16(tail, eocd + 4) === U16 || u16(tail, eocd + 6) === U16 || u16(tail, eocd + 8) === U16 || records === U16 || cdSize === U32 || cdOffset === U32;
    if (zip64) {
      if (eocdAbs < 20) throw new ZipFormatError("a Zip64 package without its locator");
      const loc = await slice(source, tail, tailStart, eocdAbs - 20, eocdAbs, signal);
      if (u32(loc, 0) !== SIG_Z64_LOCATOR) throw new ZipFormatError("a Zip64 package without its locator");
      if (u32(loc, 16) > 1) throw new ZipFormatError("a multi-volume zip");
      let recAt = u64(loc, 8);
      let rec = recAt + 56 <= size ? await slice(source, tail, tailStart, recAt, recAt + 56, signal) : new Uint8Array(0);
      if (rec.length < 56 || u32(rec, 0) !== SIG_Z64_END) {
        // Shifted by bytes before the package: look for it in the tail.
        const found = lastIndexOf(tail, SIG_Z64_END, eocd - 20 - 56);
        if (found < 0) throw new ZipFormatError("the Zip64 end record is missing");
        recAt = tailStart + found;
        rec = tail.subarray(found, found + 56);
      }
      const recSize = u64(rec, 4);
      records = u64(rec, 32);
      cdSize = u64(rec, 40);
      cdOffset = u64(rec, 48);
      expectedEnd = cdOffset + cdSize + 20 + 12 + recSize;
    }
    const extra = eocdAbs - expectedEnd;
    if (extra < 0) throw new ZipFormatError(`the package is missing ${-extra} bytes`);
    // Bytes before the package (a self-extractor's stub): every offset moves.
    const shift = extra;
    if (cdSize > CENTRAL_DIR_MAX) throw new ZipLimitError(`its directory is ${cdSize} bytes, more than this viewer reads`);
    const cdStart = cdOffset + shift;
    if (cdStart + cdSize > size) throw new ZipFormatError("the central directory runs past the end of the file");
    const cd = await slice(source, tail, tailStart, cdStart, cdStart + cdSize, signal);
    const raws = parseCentral(cd, records, shift);
    // Each local record ends where the next begins.
    const starts = [...new Set(raws.map((r) => r.offset))].sort((a, b) => a - b);
    const next = (at: number): number => {
      let lo = 0;
      let hi = starts.length;
      while (lo < hi) {
        const mid = (lo + hi) >> 1;
        if (starts[mid] <= at) lo = mid + 1;
        else hi = mid;
      }
      return lo < starts.length ? starts[lo] : cdStart;
    };
    const entries = new Map<string, ZipEntry>();
    for (const r of raws) {
      if (r.dir) continue;
      if (r.offset + 30 > cdStart) throw new ZipFormatError(`${r.name} starts past the entries`);
      entries.set(r.name, {
        name: r.name,
        method: r.method,
        crc: r.crc,
        compressedSize: r.compressedSize,
        size: r.size,
        offset: r.offset,
        bound: next(r.offset),
        nameLen: r.nameLen,
        extraLen: r.extraLen,
      });
    }
    const max = opts.maxEntries;
    if (max !== undefined && entries.size > max) {
      throw new ZipLimitError(`it has ${entries.size.toLocaleString("en-US")} parts, more than the ${max.toLocaleString("en-US")} this viewer reads`);
    }
    return new RangeZip(source, entries, max, opts.gate ?? new RequestGate());
  }

  /** The package as its file is now (after a rewrite): null when the
   *  source can't tell. */
  async reopen(signal?: AbortSignal): Promise<RangeZip | null> {
    const again = await this.source.reopen?.(signal);
    if (again === undefined) return null;
    // The same gate: the connection limit is the host's, whatever the version.
    return RangeZip.open(again.source, { tail: again.tail, signal, maxEntries: this.#maxEntries, gate: this.gate });
  }

  /** The whole file, of the version this package was opened at. */
  whole(signal?: AbortSignal): Promise<Uint8Array> {
    return this.source.read(0, this.size, signal);
  }

  /** One entry's bytes (see `readMany`). */
  async read(entry: ZipEntry, opts: ReadOptions): Promise<Uint8Array> {
    const got = (await this.readMany([entry], opts)).get(entry);
    if (got instanceof Error) throw got;
    if (got === undefined) throw new ZipFormatError(`${entry.name} wasn't read`);
    return got;
  }

  /**
   * Entries' bytes, neighbours read together. An entry that fails its own
   * checks (too large, corrupt) maps to its error; a failed request (the
   * file changed, gone, the signal aborted) rejects the whole call.
   */
  async readMany(list: readonly ZipEntry[], opts: ReadOptions): Promise<Map<ZipEntry, Uint8Array | Error>> {
    const out = new Map<ZipEntry, Uint8Array | Error>();
    const wanted: ZipEntry[] = [];
    for (const e of new Set(list)) {
      if (e.size > opts.cap) out.set(e, new ZipLimitError(`${e.name} is ${e.size} bytes, more than the ${opts.cap} a part may be`));
      else {
        const bad = sizesDisagree(e);
        if (bad !== null) out.set(e, bad);
        else wanted.push(e);
      }
    }
    wanted.sort((a, b) => a.offset - b.offset);
    const runs: Run[] = [];
    for (const e of wanted) {
      const start = e.offset;
      const guess = start + 30 + e.nameLen + e.extraLen + LOCAL_SLACK + e.compressedSize;
      const end = Math.min(Math.max(e.bound, start + 30), guess, this.size);
      const last = runs[runs.length - 1];
      if (last !== undefined && start - last.end < COALESCE_GAP && Math.max(end, last.end) - last.start <= RUN_MAX) {
        last.end = Math.max(last.end, end);
        last.entries.push(e);
      } else {
        runs.push({ start, end, entries: [e] });
      }
    }
    const urgentOf = opts.urgentOf;
    const prio = opts.priority ?? URGENT;
    // One failed request fails the call: the runs still waiting don't ask.
    let failed = false;
    await Promise.all(
      runs.map(async (run) => {
        const runPrio: Priority =
          urgentOf === undefined
            ? prio
            : {
                get urgent() {
                  return run.entries.some((e) => urgentOf(e));
                },
              };
        const release = await this.gate.take(runPrio, opts.signal);
        try {
          if (!failed) await this.#readRun(run, opts, out);
        } catch (e) {
          failed = true;
          throw e;
        } finally {
          release();
        }
      }),
    );
    return out;
  }

  async #readRun(run: Run, opts: ReadOptions, out: Map<ZipEntry, Uint8Array | Error>): Promise<void> {
    let buf = await this.source.read(run.start, run.end, opts.signal);
    for (const e of run.entries) {
      const at = e.offset - run.start;
      if (at + 30 > buf.length) {
        // The run was cut short by the file's end: nothing to read here.
        out.set(e, new ZipFormatError(`${e.name} runs past the end of the file`));
        continue;
      }
      if (u32(buf, at) !== SIG_LOCAL) {
        out.set(e, new ZipFormatError(`${e.name} has no local header where the directory says`));
        continue;
      }
      const dataStart = at + 30 + u16(buf, at + 26) + u16(buf, at + 28);
      const dataEnd = dataStart + e.compressedSize;
      if (run.start + dataEnd > this.size) {
        out.set(e, new ZipFormatError(`${e.name} runs past the end of the file`));
        continue;
      }
      if (run.start + dataEnd > e.bound) {
        out.set(e, new ZipFormatError(`${e.name} runs into the next part`));
        continue;
      }
      if (dataEnd > buf.length) {
        // A local header longer than its central record: read the rest,
        // which only its own name and extra can account for.
        if (dataEnd - buf.length > LOCAL_SURPLUS_MAX) {
          out.set(e, new ZipFormatError(`${e.name}'s local header doesn't match its directory record`));
          continue;
        }
        const more = await this.source.read(run.start + buf.length, run.start + dataEnd, opts.signal);
        const joined = new Uint8Array(buf.length + more.length);
        joined.set(buf, 0);
        joined.set(more, buf.length);
        buf = joined;
      }
      opts.signal?.throwIfAborted();
      try {
        out.set(e, await unpack(e, buf.subarray(dataStart, dataEnd)));
      } catch (err) {
        if (opts.signal?.aborted) throw err;
        out.set(e, err instanceof Error ? err : new ZipFormatError(`${e.name} couldn't be read`));
      }
    }
  }
}

/** An entry's data, inflated and checked against its directory record. */
async function unpack(e: ZipEntry, data: Uint8Array): Promise<Uint8Array> {
  let bytes: Uint8Array;
  if (e.method === 0) {
    if (e.compressedSize !== e.size) throw new ZipFormatError(`${e.name} is stored with two different sizes`);
    // A copy: a slice of the request's buffer would keep all of it alive.
    bytes = data.slice();
  } else {
    bytes = await inflateRaw(data, e.size, e.name);
  }
  if (crc32(bytes) !== e.crc >>> 0) throw new ZipFormatError(`${e.name} fails its CRC check`);
  return bytes;
}

/** Raw deflate data inflated to exactly `size` bytes; refused the moment
 *  it passes them. */
export async function inflateRaw(data: Uint8Array, size: number, name = "an entry"): Promise<Uint8Array> {
  if (typeof DecompressionStream === "undefined") return inflateWithJSZip(data, size, name);
  const ds = new DecompressionStream("deflate-raw");
  const writer = ds.writable.getWriter();
  const reader = ds.readable.getReader();
  const out = new Uint8Array(size);
  let at = 0;
  // The write settles once the reader has drained it (or was cancelled).
  const written = writer
    .write(data as Uint8Array<ArrayBuffer>)
    .then(() => writer.close())
    .catch(() => {});
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (at + value.byteLength > size) throw new ZipFormatError(`${name} inflates past the size its directory declares`);
      out.set(value, at);
      at += value.byteLength;
    }
  } catch (err) {
    await reader.cancel().catch(() => {});
    await writer.abort().catch(() => {});
    if (err instanceof ZipFormatError) throw err;
    throw new ZipFormatError(`${name} isn't valid deflate data`);
  }
  await written;
  if (at !== size) throw new ZipFormatError(`${name} inflates to ${at} bytes, not the ${size} its directory declares`);
  return out;
}

/** JSZip's streaming reader: public in its source, missing from its types. */
interface ZipStream {
  on(event: "data", fn: (chunk: Uint8Array) => void): ZipStream;
  on(event: "error", fn: (e: Error) => void): ZipStream;
  on(event: "end", fn: () => void): ZipStream;
  pause(): ZipStream;
  resume(): ZipStream;
}

/** Engines without `DecompressionStream("deflate-raw")` (WebKit before
 *  16.4): JSZip's inflater, fed a one-entry package around the data and
 *  stopped as soon as it passes `size`. */
async function inflateWithJSZip(data: Uint8Array, size: number, name: string): Promise<Uint8Array> {
  const { default: JSZip } = await import("jszip");
  const wrap = new Uint8Array(30 + 1 + data.length + 46 + 1 + 22);
  const v = new DataView(wrap.buffer);
  v.setUint32(0, SIG_LOCAL, true);
  v.setUint16(8, 8, true);
  v.setUint32(18, data.length, true);
  v.setUint32(22, size, true);
  v.setUint16(26, 1, true);
  wrap[30] = 0x78;
  wrap.set(data, 31);
  const cd = 31 + data.length;
  v.setUint32(cd, SIG_CENTRAL, true);
  v.setUint16(cd + 10, 8, true);
  v.setUint32(cd + 20, data.length, true);
  v.setUint32(cd + 24, size, true);
  v.setUint16(cd + 28, 1, true);
  wrap[cd + 46] = 0x78;
  const end = cd + 47;
  v.setUint32(end, SIG_END, true);
  v.setUint16(end + 8, 1, true);
  v.setUint16(end + 10, 1, true);
  v.setUint32(end + 12, 47, true);
  v.setUint32(end + 16, cd, true);
  const zip = await JSZip.loadAsync(wrap);
  const file = zip.file("x");
  if (file === null) throw new ZipFormatError(`${name} couldn't be read`);
  const stream = (file as unknown as { internalStream(type: "uint8array"): ZipStream }).internalStream("uint8array");
  return new Promise((resolve, reject) => {
    const out = new Uint8Array(size);
    let at = 0;
    let settled = false;
    const fail = (e: Error) => {
      if (settled) return;
      settled = true;
      stream.pause();
      reject(e);
    };
    stream
      .on("data", (chunk) => {
        if (settled) return;
        if (at + chunk.byteLength > size) return fail(new ZipFormatError(`${name} inflates past the size its directory declares`));
        out.set(chunk, at);
        at += chunk.byteLength;
      })
      .on("error", () => fail(new ZipFormatError(`${name} isn't valid deflate data`)))
      .on("end", () => {
        if (settled) return;
        if (at !== size) return fail(new ZipFormatError(`${name} inflates to ${at} bytes, not the ${size} its directory declares`));
        settled = true;
        resolve(out);
      })
      .resume();
  });
}
