import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OwnedUrls } from "./blobUrls";
import { DeckEmbedError, DeckPool, EMBED_DECK_MAX_BYTES, type HeldDeck } from "./pptxEmbedDecks";

/** A loader that records what it was asked and resolves on demand. */
function fakeLoader() {
  const calls: { path: string; signal: AbortSignal; urls: OwnedUrls; done: (d: HeldDeck) => void; fail: (e: Error) => void }[] = [];
  const load = (path: string, signal: AbortSignal, urls: OwnedUrls): Promise<HeldDeck> =>
    new Promise<HeldDeck>((done, fail) => calls.push({ path, signal, urls, done, fail }));
  return { calls, load };
}

const held = (name: string): HeldDeck => ({ name }) as unknown as HeldDeck;

describe("DeckPool", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("reads a deck once however many slides lease it", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/deck.pptx", "v1");
    const b = pool.lease("/w/deck.pptx", "v1");
    const c = pool.lease("/w/deck.pptx", "v1");
    expect(calls).toHaveLength(1);
    calls[0].done(held("one"));
    expect(await a.ready).toBe(await b.ready);
    expect(await c.ready).toEqual({ name: "one" });
    expect(pool.size).toBe(1);
  });

  it("takes a rewritten file as another deck", () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    pool.lease("/w/deck.pptx", "v1");
    pool.lease("/w/deck.pptx", "v2");
    pool.lease("/w/other.pptx", "v1");
    expect(calls.map((c) => c.path)).toEqual(["/w/deck.pptx", "/w/deck.pptx", "/w/other.pptx"]);
  });

  it("keeps a deck nobody shows for a while, then lets it go with its media", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/deck.pptx", "v1");
    const b = pool.lease("/w/deck.pptx", "v1");
    const revoke = vi.spyOn(calls[0].urls, "revokeAll");
    calls[0].done(held("one"));
    await a.ready;
    a.release();
    a.release(); // handing back twice is one hand-back
    vi.advanceTimersByTime(5000);
    expect(pool.size).toBe(1); // b still shows it
    b.release();
    vi.advanceTimersByTime(999);
    expect(pool.size).toBe(1);
    // Scrolling back inside the wait costs nothing: the same deck, no read.
    const c = pool.lease("/w/deck.pptx", "v1");
    expect(calls).toHaveLength(1);
    vi.advanceTimersByTime(5000);
    expect(pool.size).toBe(1);
    c.release();
    vi.advanceTimersByTime(1000);
    expect(pool.size).toBe(0);
    expect(revoke).toHaveBeenCalledTimes(1);
    expect(calls[0].signal.aborted).toBe(true);
    // Shown again later: read again.
    pool.lease("/w/deck.pptx", "v1");
    expect(calls).toHaveLength(2);
  });

  it("holds only so many decks that nobody shows, the longest idle going first", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 60_000, 2);
    const leases = ["a", "b", "c", "d"].map((n) => pool.lease(`/w/${n}.pptx`, "v1"));
    calls.forEach((c, i) => c.done(held(String(i))));
    await Promise.all(leases.map((l) => l.ready));
    const revoked = calls.map((c) => vi.spyOn(c.urls, "revokeAll"));
    leases[1].release();
    leases[0].release();
    expect(pool.size).toBe(4);
    leases[2].release();
    // b went idle first.
    expect(pool.size).toBe(3);
    expect(revoked.map((r) => r.mock.calls.length)).toEqual([0, 1, 0, 0]);
    // A deck in use never counts against the idle ones.
    pool.clearIdle();
    expect(pool.size).toBe(1);
    expect(revoked.map((r) => r.mock.calls.length)).toEqual([1, 1, 1, 0]);
  });

  it("stops a read at once when its last lease is handed back", () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/deck.pptx", "v1");
    const b = pool.lease("/w/deck.pptx", "v1");
    a.release();
    // Another slide of the deck still waits for it.
    expect(calls[0].signal.aborted).toBe(false);
    b.release();
    expect(calls[0].signal.aborted).toBe(true);
    expect(pool.size).toBe(0);
    // Asked for again: a new read, not the stopped one.
    pool.lease("/w/deck.pptx", "v1");
    expect(calls).toHaveLength(2);
    expect(calls[1].signal.aborted).toBe(false);
  });

  it("does not keep a deck that failed: the next ask reads again", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/deck.pptx", "v1");
    calls[0].fail(new DeckEmbedError("not a readable PowerPoint deck"));
    await expect(a.ready).rejects.toThrow("not a readable PowerPoint deck");
    expect(pool.size).toBe(0);
    // Handing back a lease on a deck already dropped is harmless.
    a.release();
    vi.advanceTimersByTime(5000);
    pool.lease("/w/deck.pptx", "v1");
    expect(calls).toHaveLength(2);
    expect(pool.size).toBe(1);
  });

  it("refuses a deck past the cap without reading it", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/huge.pptx", "v1", EMBED_DECK_MAX_BYTES + 1);
    await expect(a.ready).rejects.toThrow("too large to draw here");
    expect(calls).toHaveLength(0);
    const b = pool.lease("/w/fine.pptx", "v1", EMBED_DECK_MAX_BYTES);
    expect(calls).toHaveLength(1);
    b.release();
  });
});
