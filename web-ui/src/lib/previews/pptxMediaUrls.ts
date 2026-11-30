/**
 * The blob URLs a deck viewer's slide draws share (the renderer's
 * `mediaUrlCache`), under a byte budget. The renderer makes one Blob per
 * media part the first time any draw shows it and, given a shared cache,
 * never revokes it; paging through a deck of a few GB of photos would keep
 * a Blob of every picture ever shown. Here each draw gets its own view of
 * the shared URLs (`user`), which counts the URLs it took until the draw is
 * let go; past `budget` bytes the least recently used URLs no live draw
 * holds are revoked, so a slide shown again resolves its pictures again
 * (from the bytes `RangeMedia` keeps, or by range).
 *
 * Revoking only URLs no live draw took is what makes this safe: a stage
 * slide, a mounted thumbnail or the presenter's next click keeps its own
 * pictures, and a transition's or Morph's copies are made of live slides.
 * What live draws hold together may pass the budget; nothing else does.
 */

/** Bytes of blob URLs a viewer keeps past what its live draws hold (the
 *  renderer's own media limit). */
export const MEDIA_URLS_MAX = 192 * 1024 * 1024;

interface Url {
  url: string;
  bytes: number;
  /** Live draws holding it. */
  users: number;
}

/** One draw's cache: what the renderer mints into and reads from. */
export interface MediaUrlUser {
  cache: Map<string, string>;
  /** The draw was let go: its URLs may be revoked once over budget. */
  release(): void;
}

/**
 * The renderer's view of the shared URLs for one draw. It only calls `get`,
 * `set`, `has` and `delete` on a cache it was given (it clears and walks
 * only one it made itself); the inherited storage stays empty.
 */
class UserCache extends Map<string, string> {
  readonly #owner: MediaUrls;
  readonly #held = new Set<Url>();
  #released = false;

  constructor(owner: MediaUrls) {
    super();
    this.#owner = owner;
  }

  override get(key: string): string | undefined {
    const u = this.#owner.touch(key);
    if (u === undefined) return undefined;
    this.#take(u);
    return u.url;
  }

  override set(key: string, url: string): this {
    const u = this.#owner.put(key, url);
    this.#take(u);
    this.#owner.trim();
    return this;
  }

  override has(key: string): boolean {
    return this.#owner.touch(key) !== undefined;
  }

  override delete(key: string): boolean {
    return this.#owner.drop(key);
  }

  #take(u: Url): void {
    // A late set from a draw already let go holds nothing.
    if (this.#released || this.#held.has(u)) return;
    this.#held.add(u);
    u.users += 1;
  }

  release(): void {
    if (this.#released) return;
    this.#released = true;
    for (const u of this.#held) u.users = Math.max(0, u.users - 1);
    this.#held.clear();
    this.#owner.trim();
  }
}

export class MediaUrls {
  readonly budget: number;
  readonly #sizeOf: (key: string) => number;
  readonly #revoke: (url: string) => void;
  /** By key, least recently used first. */
  readonly #urls = new Map<string, Url>();
  /** URLs a set replaced while a draw held them: revoked with the rest. */
  readonly #orphans: string[] = [];
  #bytes = 0;

  /** `sizeOf`: the bytes behind a key's URL (a media part's size). */
  constructor(sizeOf: (key: string) => number, budget = MEDIA_URLS_MAX, revoke: (url: string) => void = (u) => URL.revokeObjectURL(u)) {
    this.#sizeOf = sizeOf;
    this.budget = budget;
    this.#revoke = revoke;
  }

  /** Bytes behind the URLs kept now. */
  get bytes(): number {
    return this.#bytes;
  }

  get size(): number {
    return this.#urls.size;
  }

  /** A cache for one draw; `release` it when the draw is let go. */
  user(): MediaUrlUser {
    const cache = new UserCache(this);
    return { cache, release: () => cache.release() };
  }

  /** Revoke every URL (a new version, the view gone). */
  revokeAll(): void {
    for (const u of this.#urls.values()) this.#revoke(u.url);
    for (const url of this.#orphans.splice(0)) this.#revoke(url);
    this.#urls.clear();
    this.#bytes = 0;
  }

  /**
   * The URLs for the next version of the deck: those `keep` says stand for
   * the same bytes there move to a fresh set weighed by `sizeOf`, in the
   * order they were used; the rest are revoked, and this set is left empty.
   * Call once no draw of this version is live (each draw's hold is this
   * set's, and ends with it).
   */
  next(keep: (key: string) => boolean, sizeOf: (key: string) => number): MediaUrls {
    const out = new MediaUrls(sizeOf, this.budget, this.#revoke);
    for (const [key, u] of this.#urls) {
      if (keep(key)) out.put(key, u.url);
      else this.#revoke(u.url);
    }
    for (const url of this.#orphans.splice(0)) this.#revoke(url);
    this.#urls.clear();
    this.#bytes = 0;
    out.trim();
    return out;
  }

  /**
   * Hand the URLs `keep` says stand for the same bytes in `to` (another
   * version of the deck, its own set, which may be in use) over to it, in
   * the order they were used; a key `to` already has keeps `to`'s URL. The
   * rest are revoked, and this set is left empty. Call once no draw of this
   * version is live.
   */
  handTo(to: MediaUrls, keep: (key: string) => boolean): void {
    // Key by key, each gone from here before it moves: if `keep` throws,
    // what is left here is only what `to` never took.
    for (const [key, u] of [...this.#urls]) {
      const move = keep(key) && to.touch(key) === undefined;
      this.#urls.delete(key);
      this.#bytes -= u.bytes;
      if (move) to.put(key, u.url);
      else this.#revoke(u.url);
    }
    for (const url of this.#orphans.splice(0)) this.#revoke(url);
    to.trim();
  }

  /** `key`'s entry, marked most recently used. */
  touch(key: string): Url | undefined {
    const u = this.#urls.get(key);
    if (u === undefined) return undefined;
    this.#urls.delete(key);
    this.#urls.set(key, u);
    return u;
  }

  put(key: string, url: string): Url {
    const have = this.touch(key);
    if (have !== undefined) {
      if (have.url !== url) {
        if (have.users > 0) this.#orphans.push(have.url);
        else this.#revoke(have.url);
        have.url = url;
      }
      return have;
    }
    const u: Url = { url, bytes: Math.max(0, this.#sizeOf(key)), users: 0 };
    this.#urls.set(key, u);
    this.#bytes += u.bytes;
    return u;
  }

  /** The renderer revoked `key`'s URL itself (a picture that failed to load). */
  drop(key: string): boolean {
    const u = this.#urls.get(key);
    if (u === undefined) return false;
    this.#urls.delete(key);
    this.#bytes -= u.bytes;
    return true;
  }

  /** Revoke the least recently used URLs no live draw holds while over budget. */
  trim(): void {
    if (this.#bytes <= this.budget) return;
    for (const [key, u] of this.#urls) {
      if (this.#bytes <= this.budget) return;
      if (u.users > 0) continue;
      this.#urls.delete(key);
      this.#bytes -= u.bytes;
      this.#revoke(u.url);
    }
  }
}
