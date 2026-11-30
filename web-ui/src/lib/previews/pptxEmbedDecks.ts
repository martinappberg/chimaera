/**
 * Decks held for slides drawn outside the viewer: a slide embedded in a
 * chat, a deck chip's hover card, the Finder's preview. A transcript is
 * long-lived and may show many slides of one deck, so a deck is read and
 * parsed once per version however many of its slides are on screen
 * (`leaseDeck`), shared by every chat and card in the window, and let go
 * when nothing shows it any more:
 *
 * - a lease is taken while a slide of the deck is near a viewport and
 *   handed back when it scrolls away or its card goes;
 * - a deck nobody leases is kept `IDLE_MS` (scrolling back, or the next
 *   reply about the same deck, costs nothing), then dropped with its media
 *   URLs revoked; at most `IDLE_MAX` such decks wait at once;
 * - a read still running when its last lease is handed back is stopped at
 *   once, and a dropped deck's media reads stop with it;
 * - a version a newer one of the same file replaced is dropped as soon as
 *   nobody shows it and the newer one is read, not kept idle (an agent
 *   rewriting a deck would otherwise hold a parsed copy per write);
 * - a version takes from another of the same file held at once the
 *   pictures it left unchanged, as the viewer does: their bytes when it
 *   loads (`carryMedia`), their URLs when the other is dropped
 *   (`mediaUnchanged`, `MediaUrls.handTo`), so a rewrite that changed only
 *   slides reads and decodes no picture again;
 * - a deck's media URLs are a `MediaUrls` under `EMBED_MEDIA_URLS_MAX`:
 *   each drawn slide holds its own until it goes, and past the budget the
 *   least recently used no slide holds are revoked.
 *
 * A deck is hostile input here as in the viewer, and goes through the same
 * loader (`readDeckAt`: read by range, zip limits, external relationships
 * stripped). Its file size doesn't matter: a card reads the package's
 * directory and XML, and only the media of the slides it draws.
 */

import { carryMedia, mediaBytes, mediaUnchanged, readDeckAt, type Deck } from "./pptxDeck";
import { MediaUrls } from "./pptxMediaUrls";
import type { Palette } from "./pptxPlay";
import { SlideTimings } from "./pptxStage.svelte";
import { RawReadError } from "./rawBytes";
import { ZipLimitError } from "./rangeZip";
/** How long a deck nobody shows is kept. */
export const IDLE_MS = 20_000;
/** Decks kept with nobody showing them. */
export const IDLE_MAX = 2;
/** Versions whose first sighting is remembered (a few dozen bytes each). */
const SEEN_MAX = 256;
/** Bytes of media URLs a deck keeps past what its drawn slides hold: a card
 *  shows one slide, so the rest only spares a scroll back a re-decode (the
 *  viewer, paging a whole deck, keeps `MEDIA_URLS_MAX`). */
export const EMBED_MEDIA_URLS_MAX = 64 * 1024 * 1024;

/** A deck ready to draw slides from. */
export interface HeldDeck {
  deck: Deck;
  /** Every slide's timing, read before any slide was laid out (the
   *  renderer drops a slide's source once it lays it out). */
  timings: SlideTimings;
  /** Each slide's theme palette, by part (`slidePalette`'s cache). */
  palettes: Map<string, Palette>;
  /** Blob URLs for the deck's media, shared by every slide drawn from it:
   *  each draw takes `mediaUrls.user()` and releases it when it goes. */
  mediaUrls: MediaUrls;
}

/** Why a deck can't be drawn in a card, in the card's words. */
export class DeckEmbedError extends Error {}

export interface DeckLease {
  /** The deck; rejects with a `DeckEmbedError` saying why not. */
  ready: Promise<HeldDeck>;
  /** Hand the lease back (idempotent). */
  release(): void;
}

interface Entry {
  key: string;
  path: string;
  /** When this window first saw the version (`DeckPool.#bornOf`). The
   *  token is a hash, not a time, so the order versions first appeared in
   *  stands in for their age. */
  born: number;
  uses: number;
  ready: Promise<HeldDeck>;
  /** The deck once read. */
  held: HeldDeck | null;
  abort: AbortController;
  idle: ReturnType<typeof setTimeout> | null;
  /** Bumped at each release to zero: the order idle decks are dropped in. */
  idleSince: number;
  /** The read finished (with a deck). */
  loaded: boolean;
}

export type DeckLoader = (path: string, signal: AbortSignal, size: number | null) => Promise<HeldDeck>;

/** What one version of a file hands another held at once (the tests'
 *  stand-ins; the viewer's own `carryMedia` and `mediaUnchanged` here). */
export interface DeckCarry {
  /** `to`, just read, takes the picture bytes `from` holds that it left
   *  unchanged. */
  bytes(from: HeldDeck, to: HeldDeck): void;
  /** `from`, dropped with no slide drawn, hands `to` the URLs of the
   *  pictures they share and revokes the rest. */
  urls(from: HeldDeck, to: HeldDeck): void;
}

const deckCarry: DeckCarry = {
  bytes: (from, to) => void carryMedia(from.deck, to.deck),
  urls: (from, to) => from.mediaUrls.handTo(to.mediaUrls, (key) => mediaUnchanged(from.deck, to.deck, key)),
};

/** `signal` is the entry's: it ends the read and, once the deck is held,
 *  its media reads (the entry is dropped). */
async function readDeck(path: string, signal: AbortSignal, size: number | null): Promise<HeldDeck> {
  let deck: Deck;
  try {
    deck = await readDeckAt(path, signal, signal, { sizeHint: size });
  } catch (e) {
    if (signal.aborted) throw e;
    if (e instanceof ZipLimitError) throw new DeckEmbedError("too large to draw here");
    if (e instanceof RawReadError) throw new DeckEmbedError(e.message !== "" ? e.message : "the deck could not be read");
    const msg = e instanceof Error ? e.message : "";
    throw new DeckEmbedError(/limit exceeded/i.test(msg) ? "past the viewer's safety limits" : "not a readable PowerPoint deck");
  }
  if (deck.presentation.slides.length === 0) throw new DeckEmbedError("this deck has no slides");
  const timings = new SlideTimings();
  timings.reset(deck.presentation.slides);
  return { deck, timings, palettes: new Map(), mediaUrls: new MediaUrls((key) => mediaBytes(deck, key), EMBED_MEDIA_URLS_MAX) };
}

/** The pool's logic, with its loader and clock handed in (the tests'). */
export class DeckPool {
  readonly #entries = new Map<string, Entry>();
  readonly #load: DeckLoader;
  readonly #carry: DeckCarry;
  readonly #idleMs: number;
  readonly #idleMax: number;
  #tick = 0;
  #born = 0;
  /** Each version's first sighting, kept after its deck is dropped so a
   *  card that missed a change and asks for an older version again does
   *  not rank it above the newer one. Oldest forgotten past `SEEN_MAX`. */
  readonly #firstSeen = new Map<string, number>();

  constructor(load: DeckLoader = readDeck, idleMs = IDLE_MS, idleMax = IDLE_MAX, carry: DeckCarry = deckCarry) {
    this.#load = load;
    this.#carry = carry;
    this.#idleMs = idleMs;
    this.#idleMax = idleMax;
  }

  /** Decks held now (leased or waiting out their idle time). */
  get size(): number {
    return this.#entries.size;
  }

  /**
   * The deck at `path` in its `version` (the resolve answer's token: a
   * rewritten file is another deck). `size`, the file's size when known,
   * lets a small deck on a fast link be read in one request; a deck of any
   * size is drawn.
   */
  lease(path: string, version: string, size: number | null = null): DeckLease {
    const key = `${path}\u0000${version}`;
    let e = this.#entries.get(key);
    if (e === undefined) {
      const abort = new AbortController();
      const ready = this.#load(path, abort.signal, size);
      const made: Entry = { key, path, born: this.#bornOf(key), uses: 0, ready, held: null, abort, idle: null, idleSince: 0, loaded: false };
      // A deck that failed is not kept: the next ask tries again (the file
      // may have been half-written). Whoever leased it has the rejection.
      // Runs before any leaseholder's own `then` (registered first), so the
      // carried pictures are in place before a slide is drawn.
      ready.then(
        (held) => {
          if (this.#entries.get(key) !== made) return;
          made.loaded = true;
          made.held = held;
          const other = this.#otherVersion(made);
          if (other?.held) {
            try {
              this.#carry.bytes(other.held, held);
            } catch {
              // Carrying is a saving; the version reads its own pictures.
            }
          }
          // Older versions nobody shows any more go now, not after `IDLE_MS`.
          for (const old of [...this.#entries.values()]) if (old.path === path && old.born < made.born && old.uses === 0) this.#drop(old);
        },
        () => {
          if (this.#entries.get(key) === made) this.#drop(made);
        },
      );
      this.#entries.set(key, made);
      e = made;
    }
    const entry = e;
    entry.uses += 1;
    if (entry.idle !== null) {
      clearTimeout(entry.idle);
      entry.idle = null;
    }
    let released = false;
    return {
      ready: entry.ready,
      release: () => {
        if (released) return;
        released = true;
        entry.uses -= 1;
        if (entry.uses > 0 || this.#entries.get(key) !== entry) return;
        // Still reading, and nobody is waiting: stop, rather than fetch a
        // deck to the end for a tile that scrolled past. Replaced by a
        // version still being read: kept idle until that one is read (it
        // drops this one then, taking its pictures), so several cards
        // following a rewrite one by one still carry them.
        if (!entry.loaded || this.#superseded(entry)) {
          this.#drop(entry);
          return;
        }
        entry.idleSince = this.#tick += 1;
        entry.idle = setTimeout(() => this.#drop(entry), this.#idleMs);
        this.#trimIdle();
      },
    };
  }

  /** Drop every deck nobody leases (a test's, and a low-memory hook's, reset). */
  clearIdle(): void {
    for (const e of [...this.#entries.values()]) if (e.uses === 0) this.#drop(e);
  }

  #bornOf(key: string): number {
    const seen = this.#firstSeen.get(key);
    if (seen !== undefined) return seen;
    const born = (this.#born += 1);
    this.#firstSeen.set(key, born);
    if (this.#firstSeen.size > SEEN_MAX) this.#firstSeen.delete(this.#firstSeen.keys().next().value as string);
    return born;
  }

  /** The most recently seen other version of `e`'s file held now. */
  #otherVersion(e: Entry): Entry | null {
    let best: Entry | null = null;
    for (const o of this.#entries.values()) {
      if (o !== e && o.path === e.path && o.held !== null && (best === null || o.born > best.born)) best = o;
    }
    return best;
  }

  /** A newer version of the same file has been read: nothing will ask for
   *  this one again (a card follows its file's latest version), and the
   *  newer one can take its pictures now. */
  #superseded(e: Entry): boolean {
    for (const o of this.#entries.values()) if (o.path === e.path && o.born > e.born && o.held !== null) return true;
    return false;
  }

  #trimIdle(): void {
    const idle = [...this.#entries.values()].filter((e) => e.uses === 0).sort((a, b) => a.idleSince - b.idleSince);
    for (const e of idle.slice(0, Math.max(0, idle.length - this.#idleMax))) this.#drop(e);
  }

  #drop(e: Entry): void {
    if (e.idle !== null) clearTimeout(e.idle);
    e.idle = null;
    if (this.#entries.get(e.key) === e) this.#entries.delete(e.key);
    // A load still running has nobody left to draw for.
    e.abort.abort();
    const held = e.held;
    e.held = null;
    if (held === null) return;
    // No slide of it is drawn (dropped at zero leases): the pictures another
    // version held now shares keep their URLs there. A hand-over cut short
    // revokes only what it had not handed (`handTo` moves key by key).
    const to = this.#otherVersion(e)?.held;
    try {
      if (to) this.#carry.urls(held, to);
      else held.mediaUrls.revokeAll();
    } catch {
      held.mediaUrls.revokeAll();
    }
  }
}

const pool = new DeckPool();

/** Lease the deck at `path` (see `DeckPool.lease`). */
export function leaseDeck(path: string, version: string, size: number | null = null): DeckLease {
  return pool.lease(path, version, size);
}

// --- drawing, a little each frame ----------------------------------------------------

/** Most time spent drawing slides in one frame before the rest wait for
 *  the next (one slide is always drawn, however long it takes). */
const DRAW_BUDGET_MS = 6;

const drawQueue: (() => void)[] = [];
let drawing = false;

function pumpDraws(): void {
  const t0 = performance.now();
  do {
    const job = drawQueue.shift();
    try {
      job?.();
    } catch {
      // One slide failing must not stop the others; its tile says so itself.
    }
  } while (drawQueue.length > 0 && performance.now() - t0 < DRAW_BUDGET_MS);
  if (drawQueue.length > 0) requestAnimationFrame(pumpDraws);
  else drawing = false;
}

/**
 * Draw a slide when the frame has room for it. A reply that shows twenty
 * slides, or a scroll that brings a strip into reach, would otherwise lay
 * them all out in one task and hold the frame for as long: queued, they
 * arrive a few per frame while scrolling stays smooth. On an animation
 * frame, so nothing is drawn while the window is hidden. Returns a cancel
 * for a tile that goes before its turn.
 */
export function queueDraw(job: () => void): () => void {
  drawQueue.push(job);
  if (!drawing) {
    drawing = true;
    requestAnimationFrame(pumpDraws);
  }
  return () => {
    const i = drawQueue.indexOf(job);
    if (i >= 0) drawQueue.splice(i, 1);
  };
}
