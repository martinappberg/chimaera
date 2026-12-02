import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DeckEmbedError, DeckPool, type DeckCarry, type HeldDeck } from "./pptxEmbedDecks";
import { MediaUrls } from "./pptxMediaUrls";

/** A loader that records what it was asked and resolves on demand. */
function fakeLoader() {
  const calls: { path: string; signal: AbortSignal; done: (d: HeldDeck) => void; fail: (e: Error) => void }[] = [];
  const load = (path: string, signal: AbortSignal): Promise<HeldDeck> =>
    new Promise<HeldDeck>((done, fail) => calls.push({ path, signal, done, fail }));
  return { calls, load };
}

/** A held deck whose media URLs are real (`revoke` stubbed). */
const held = (name: string): HeldDeck =>
  ({ name, mediaUrls: new MediaUrls(() => 1, 1024, () => {}) }) as unknown as HeldDeck;

/** A carry that records who handed what to whom. */
function fakeCarry() {
  const bytes: [HeldDeck, HeldDeck][] = [];
  const urls: [HeldDeck, HeldDeck][] = [];
  const carry: DeckCarry = { bytes: (from, to) => void bytes.push([from, to]), urls: (from, to) => void urls.push([from, to]) };
  return { carry, bytes, urls };
}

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
    const one = held("one");
    calls[0].done(one);
    expect(await a.ready).toBe(await b.ready);
    expect(await c.ready).toBe(one);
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
    const one = held("one");
    const revoke = vi.spyOn(one.mediaUrls, "revokeAll");
    calls[0].done(one);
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
    const decks = calls.map((_, i) => held(String(i)));
    calls.forEach((c, i) => c.done(decks[i]));
    await Promise.all(leases.map((l) => l.ready));
    const revoked = decks.map((d) => vi.spyOn(d.mediaUrls, "revokeAll"));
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

  it("drops a version a newer one replaced once that one is read, handing it the pictures", async () => {
    const { calls, load } = fakeLoader();
    const { carry, bytes, urls } = fakeCarry();
    const pool = new DeckPool(load, 60_000, 2, carry);
    const v1 = pool.lease("/w/deck.pptx", "v1");
    const other = pool.lease("/w/other.pptx", "v1");
    const one = held("one");
    calls[0].done(one);
    calls[1].done(held("other"));
    await Promise.all([v1.ready, other.ready]);
    const revoked = vi.spyOn(one.mediaUrls, "revokeAll");
    // An agent rewrote the deck: the card leases v2 before it lets v1 go.
    // v2 is still being read, so v1 waits for it.
    const v2 = pool.lease("/w/deck.pptx", "v2");
    v1.release();
    expect(pool.size).toBe(3);
    // Another file's idle deck is not touched by this one's versions.
    other.release();
    expect(pool.size).toBe(3);
    // Rewritten again before v2 finished reading: v2 stops and goes.
    const v3 = pool.lease("/w/deck.pptx", "v3");
    v2.release();
    expect(calls[2].signal.aborted).toBe(true);
    expect(pool.size).toBe(3); // v1 waiting, v3, the other file's idle deck
    const three = held("three");
    calls[3].done(three);
    await v3.ready;
    // v3 took v1's pictures, then v1 went with its URLs handed over.
    expect(bytes).toEqual([[one, three]]);
    expect(urls).toEqual([[one, three]]);
    expect(revoked).not.toHaveBeenCalled();
    expect(calls[0].signal.aborted).toBe(true);
    expect(pool.size).toBe(2);
  });

  it("carries the pictures when several cards follow a rewrite one by one", async () => {
    const { calls, load } = fakeLoader();
    const { carry, bytes, urls } = fakeCarry();
    const pool = new DeckPool(load, 60_000, 2, carry);
    const x1 = pool.lease("/w/deck.pptx", "v1");
    const y1 = pool.lease("/w/deck.pptx", "v1");
    const one = held("one");
    calls[0].done(one);
    await x1.ready;
    // Each card's effect re-runs in turn: let v1 go, take v2.
    x1.release();
    const x2 = pool.lease("/w/deck.pptx", "v2");
    y1.release(); // v1 at no lease while v2 is still read
    const y2 = pool.lease("/w/deck.pptx", "v2");
    expect(calls).toHaveLength(2);
    expect(calls[0].signal.aborted).toBe(false);
    const two = held("two");
    calls[1].done(two);
    await Promise.all([x2.ready, y2.ready]);
    expect(bytes).toEqual([[one, two]]);
    expect(urls).toEqual([[one, two]]);
    expect(pool.size).toBe(1);
  });

  it("lets an idle older version go once a newer one has loaded", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 60_000, 2);
    const v1 = pool.lease("/w/deck.pptx", "v1");
    calls[0].done(held("one"));
    await v1.ready;
    v1.release();
    expect(pool.size).toBe(1); // nothing newer yet: kept idle for a scroll back
    const v2 = pool.lease("/w/deck.pptx", "v2");
    expect(pool.size).toBe(2);
    calls[1].done(held("two"));
    await v2.ready;
    expect(pool.size).toBe(1);
    expect(calls[0].signal.aborted).toBe(true);
  });

  it("does not rank an older version asked for again above the newer one", async () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 60_000, 2);
    const v1 = pool.lease("/w/deck.pptx", "v1");
    calls[0].done(held("one"));
    await v1.ready;
    const v2 = pool.lease("/w/deck.pptx", "v2");
    calls[1].done(held("two"));
    await v2.ready;
    v1.release();
    expect(pool.size).toBe(1); // v1 replaced: gone
    // A card that missed the change asks for v1 again.
    const stale = pool.lease("/w/deck.pptx", "v1");
    calls[2].done(held("one again"));
    await stale.ready;
    // v2 is still the newer: going idle it waits, and v1 goes at once.
    v2.release();
    expect(pool.size).toBe(2);
    stale.release();
    expect(pool.size).toBe(1);
    expect(calls[2].signal.aborted).toBe(true);
    expect(calls[1].signal.aborted).toBe(false);
  });

  it("hands a new version the pictures of the one before: bytes when it loads, URLs when the old goes", async () => {
    const { calls, load } = fakeLoader();
    const { carry, bytes, urls } = fakeCarry();
    const pool = new DeckPool(load, 60_000, 2, carry);
    const v1 = pool.lease("/w/deck.pptx", "v1");
    const one = held("one");
    calls[0].done(one);
    await v1.ready;
    expect(bytes).toEqual([]); // nothing to carry from
    // The card follows the rewrite: v2 leased while v1 still shows.
    const v2 = pool.lease("/w/deck.pptx", "v2");
    const two = held("two");
    calls[1].done(two);
    await v2.ready;
    expect(bytes).toEqual([[one, two]]);
    expect(urls).toEqual([]); // v1 is still drawn: its URLs stay its own
    const revoked = vi.spyOn(one.mediaUrls, "revokeAll");
    v1.release();
    expect(urls).toEqual([[one, two]]);
    expect(revoked).not.toHaveBeenCalled();
    expect(pool.size).toBe(1);
    // The last version of a file goes with its URLs revoked.
    const revokedTwo = vi.spyOn(two.mediaUrls, "revokeAll");
    v2.release();
    vi.advanceTimersByTime(60_000);
    expect(pool.size).toBe(0);
    expect(revokedTwo).toHaveBeenCalledTimes(1);
    // Another file's deck is never a source.
    const a = pool.lease("/w/a.pptx", "v1");
    calls[2].done(held("a"));
    await a.ready;
    const b = pool.lease("/w/b.pptx", "v1");
    calls[3].done(held("b"));
    await b.ready;
    expect(bytes).toHaveLength(1);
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

  it("reads a deck whatever its file size (it is read by range)", () => {
    const { calls, load } = fakeLoader();
    const pool = new DeckPool(load, 1000, 2);
    const a = pool.lease("/w/huge.pptx", "v1", 300 * 1024 * 1024);
    expect(calls).toHaveLength(1);
    a.release();
    // Handed back before it was read: stopped, its media reads with it.
    expect(calls[0].signal.aborted).toBe(true);
  });
});
