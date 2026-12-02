/**
 * `/raw` reads for the viewers that parse a file in the browser.
 *
 * - `fetchRawBytes`: the whole file (Word, the diagram boards, publishing):
 *   one fresh ticket, one streamed GET, refused past a per-format cap
 *   before the body is read.
 * - `RawRanges`: a file read by byte range (PowerPoint, through
 *   `rangeZip.ts`): one ticket reused for every read and minted again when
 *   it expires, every read pinned to the version the first one saw (its
 *   `ETag` and size), so a file rewritten mid-read fails the read instead of
 *   mixing two versions. Reads inside the bytes it already holds (the tail,
 *   or the whole of a small file read at open: `wholeUnder`) cost nothing.
 *
 * The daemon streams the bytes and holds none of them.
 */

import { fsRawUrl, humanSize } from "./files";
import { ZIP_TAIL, type ByteSource } from "./rangeZip";

/** The file is past what the viewer opens. `size`/`cap` when the file's
 *  size is what was too large; else `message` says what was. */
export class TooLargeError extends Error {
  readonly size: number;
  readonly cap: number;
  constructor(size: number, cap: number, message?: string) {
    super(message ?? `this file is ${humanSize(size)}, over the ${humanSize(cap)} this viewer opens`);
    this.name = "TooLargeError";
    this.size = size;
    this.cap = cap;
  }
}

/** Read `path` whole, refusing it (without downloading) when over `cap` bytes. */
export async function fetchRawBytes(path: string, cap: number, signal?: AbortSignal): Promise<ArrayBuffer> {
  const url = await fsRawUrl(path);
  const res = await fetch(url, { signal });
  if (!res.ok) {
    await res.body?.cancel().catch(() => {});
    throw new Error(res.status === 404 ? "the file is gone" : `the file could not be read (${res.status})`);
  }
  const declared = Number(res.headers.get("content-length"));
  if (Number.isFinite(declared) && declared > cap) {
    await res.body?.cancel().catch(() => {});
    throw new TooLargeError(declared, cap);
  }
  const buf = await res.arrayBuffer();
  if (buf.byteLength > cap) throw new TooLargeError(buf.byteLength, cap);
  return buf;
}

/** Reading the file over `/raw` failed; the message is the viewer's words. */
export class RawReadError extends Error {
  override name = "RawReadError";
}

/** The file changed between two reads of one version. */
export class FileChangedError extends RawReadError {
  override name = "FileChangedError";
  constructor() {
    super("the file changed while it was being read");
  }
}

/** Requests and bytes a file's reads took (shared across `reopen`). */
export interface RangeStats {
  requests: number;
  bytes: number;
}

export interface RawDeps {
  fetch?: typeof fetch;
  /** A `/raw/{ticket}` URL for the path (`fsRawUrl`). */
  mint?: (path: string) => Promise<string>;
}

const CONTENT_RANGE = /^bytes (\d+)-(\d+)\/(\d+)$/;

/** A file on the daemon read by range (see the header). */
export class RawRanges implements ByteSource {
  readonly path: string;
  readonly size: number;
  /** The version every read must match (null: the daemon sent none, and
   *  the size is all a read is checked by). */
  readonly etag: string | null;
  readonly stats: RangeStats;
  /** Bytes already read: the file's last ones, or all of it. */
  readonly #held: Uint8Array;
  #url: string;
  readonly #fetch: typeof fetch;
  readonly #mint: (path: string) => Promise<string>;

  private constructor(
    path: string,
    url: string,
    size: number,
    etag: string | null,
    stats: RangeStats,
    deps: Required<RawDeps>,
    held: Uint8Array = new Uint8Array(0),
  ) {
    this.path = path;
    this.#held = held;
    this.#url = url;
    this.size = size;
    this.etag = etag;
    this.stats = stats;
    this.#fetch = deps.fetch;
    this.#mint = deps.mint;
  }

  /** Open `path` at its current version: one request for its last
   *  `tailBytes`, which also says its size and version. A file of at most
   *  `wholeUnder` bytes is then read whole in one more request and every
   *  later read is served from memory. `wholeUnder` may instead be worked
   *  out from how long the tail took to answer (ms to its headers), for a
   *  caller with no measure of the link yet. */
  static async open(
    path: string,
    opts: {
      signal?: AbortSignal;
      tailBytes?: number;
      wholeUnder?: number | ((answeredMs: number) => number);
      deps?: RawDeps;
      stats?: RangeStats;
    } = {},
  ): Promise<{ source: RawRanges; tail: Uint8Array }> {
    const deps: Required<RawDeps> = {
      fetch: opts.deps?.fetch ?? ((input, init) => fetch(input, init)),
      mint: opts.deps?.mint ?? fsRawUrl,
    };
    const stats = opts.stats ?? { requests: 0, bytes: 0 };
    const want = opts.tailBytes ?? ZIP_TAIL;
    const url = await mintUrl(deps.mint, path, opts.signal);
    const probe = new RawRanges(path, url, 0, null, stats, deps);
    const asked = performance.now();
    const res = await probe.#get(`bytes=-${want}`, opts.signal);
    const answeredMs = performance.now() - asked;
    if (res.status === 416) {
      await res.body?.cancel().catch(() => {});
      throw new RawReadError("the file is empty");
    }
    let size: number;
    if (res.status === 206) {
      const m = CONTENT_RANGE.exec(res.headers.get("content-range") ?? "");
      if (m === null) {
        await res.body?.cancel().catch(() => {});
        throw new RawReadError("the daemon answered a range without saying which");
      }
      size = Number(m[3]);
    } else if (res.status === 200) {
      // A daemon that ignores ranges sends everything: taken only when the
      // whole file is the tail anyway.
      const declared = Number(res.headers.get("content-length"));
      if (!Number.isFinite(declared) || declared > want) {
        await res.body?.cancel().catch(() => {});
        throw new RawReadError("this daemon can't serve the file in parts; update it");
      }
      size = declared;
    } else {
      throw await failure(res);
    }
    const tail = await body(res, stats, opts.signal);
    if (tail.length !== Math.min(want, size)) throw new RawReadError("the daemon sent a short read");
    const etag = res.headers.get("etag");
    const source = new RawRanges(path, probe.#url, size, etag, stats, deps, tail);
    const wholeUnder = typeof opts.wholeUnder === "function" ? opts.wholeUnder(answeredMs) : (opts.wholeUnder ?? 0);
    if (tail.length === size || size > wholeUnder) return { source, tail };
    const head = await source.read(0, size - tail.length, opts.signal);
    const whole = new Uint8Array(size);
    whole.set(head, 0);
    whole.set(tail, head.length);
    return { source: new RawRanges(path, source.#url, size, etag, stats, deps, whole), tail };
  }

  async read(start: number, end: number, signal?: AbortSignal): Promise<Uint8Array> {
    if (start < 0 || end > this.size || start > end) throw new RangeError(`bytes ${start}-${end} of ${this.size}`);
    if (start === end) return new Uint8Array(0);
    const heldFrom = this.size - this.#held.length;
    if (start >= heldFrom) {
      signal?.throwIfAborted();
      return this.#held.subarray(start - heldFrom, end - heldFrom);
    }
    const res = await this.#get(`bytes=${start}-${end - 1}`, signal);
    // Shorter now than the range asked: rewritten.
    if (res.status === 416) {
      await res.body?.cancel().catch(() => {});
      throw new FileChangedError();
    }
    if (res.status !== 206) {
      if (res.ok) {
        await res.body?.cancel().catch(() => {});
        throw new RawReadError("the daemon didn't answer a byte range");
      }
      throw await failure(res);
    }
    const m = CONTENT_RANGE.exec(res.headers.get("content-range") ?? "");
    const etag = res.headers.get("etag");
    if (m === null || Number(m[3]) !== this.size || (this.etag !== null && etag !== null && etag !== this.etag)) {
      await res.body?.cancel().catch(() => {});
      throw new FileChangedError();
    }
    if (Number(m[1]) !== start || Number(m[2]) !== end - 1) {
      await res.body?.cancel().catch(() => {});
      throw new RawReadError("the daemon answered another range than the one asked");
    }
    const got = await body(res, this.stats, signal);
    if (got.length !== end - start) throw new RawReadError("the daemon sent a short read");
    return got;
  }

  reopen(signal?: AbortSignal): Promise<{ source: ByteSource; tail: Uint8Array }> {
    return RawRanges.open(this.path, { signal, deps: { fetch: this.#fetch, mint: this.#mint }, stats: this.stats });
  }

  /** One ranged GET. A ticket lives ~10 minutes: an expired one (the
   *  daemon's 404) is minted again once; a second 404 is the file gone. */
  async #get(range: string, signal?: AbortSignal): Promise<Response> {
    for (let attempt = 0; ; attempt++) {
      signal?.throwIfAborted();
      let res: Response;
      try {
        res = await this.#fetch(this.#url, { headers: { Range: range }, signal });
      } catch (e) {
        if (signal?.aborted) throw e;
        throw new RawReadError("the file could not be read (the connection failed)");
      }
      this.stats.requests += 1;
      if (attempt === 0 && (res.status === 404 || res.status === 401 || res.status === 403)) {
        await res.body?.cancel().catch(() => {});
        this.#url = await mintUrl(this.#mint, this.path, signal);
        continue;
      }
      return res;
    }
  }
}

async function mintUrl(mint: (path: string) => Promise<string>, path: string, signal?: AbortSignal): Promise<string> {
  signal?.throwIfAborted();
  try {
    return await mint(path);
  } catch (e) {
    if (signal?.aborted) throw signal.reason;
    throw new RawReadError(e instanceof Error && e.message !== "" ? e.message : "the file could not be read");
  }
}

async function failure(res: Response): Promise<RawReadError> {
  await res.body?.cancel().catch(() => {});
  return new RawReadError(res.status === 404 ? "the file is gone" : `the file could not be read (${res.status})`);
}

async function body(res: Response, stats: RangeStats, signal?: AbortSignal): Promise<Uint8Array> {
  let buf: ArrayBuffer;
  try {
    buf = await res.arrayBuffer();
  } catch (e) {
    if (signal?.aborted) throw e;
    throw new RawReadError("the file could not be read (the connection dropped)");
  }
  stats.bytes += buf.byteLength;
  return new Uint8Array(buf);
}

/** Save `blob` as `name` through a transient link (object URL revoked later). */
export function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.rel = "noopener";
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
