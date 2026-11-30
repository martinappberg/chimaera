import { describe, expect, it } from "vitest";
import { MediaUrls } from "./pptxMediaUrls";

const MB = 1024 * 1024;

/** The renderer's `si`: a URL from the cache, else one minted and set. */
function show(cache: Map<string, string>, key: string, mint: () => string): string {
  const have = cache.get(key);
  if (have !== undefined) return have;
  const url = mint();
  cache.set(key, url);
  return url;
}

function setup(budget: number) {
  const revoked: string[] = [];
  let n = 0;
  const urls = new MediaUrls(() => 10 * MB, budget, (u) => revoked.push(u));
  const mint = () => `blob:${(n += 1)}`;
  return { urls, revoked, mint, minted: () => n };
}

describe("a viewer's media blob URLs", () => {
  it("keeps every URL under budget and shares one between draws", () => {
    const { urls, revoked, mint, minted } = setup(100 * MB);
    const a = urls.user();
    const b = urls.user();
    const u1 = show(a.cache, "ppt/media/image1.png", mint);
    expect(show(b.cache, "ppt/media/image1.png", mint)).toBe(u1);
    expect(minted()).toBe(1);
    a.release();
    b.release();
    expect(revoked).toEqual([]);
    expect(urls.bytes).toBe(10 * MB);
  });

  it("paging a deck of pictures far past the budget keeps only the budget's worth", () => {
    const { urls, revoked, mint } = setup(50 * MB);
    // 200 slides of one 10 MB picture each, a stage slide at a time.
    let stage = urls.user();
    for (let k = 0; k < 200; k++) {
      const next = urls.user();
      show(next.cache, `ppt/media/image${k}.jpg`, mint);
      stage.release();
      stage = next;
      expect(urls.bytes).toBeLessThanOrEqual(50 * MB);
    }
    expect(revoked).toHaveLength(195);
    expect(urls.size).toBe(5);
  });

  it("never revokes a URL a live draw holds, and re-mints one shown again", () => {
    const { urls, revoked, mint } = setup(20 * MB);
    const stage = urls.user();
    const kept = show(stage.cache, "ppt/media/stage.jpg", mint);
    const thumbs = Array.from({ length: 6 }, (_, k) => {
      const t = urls.user();
      show(t.cache, `ppt/media/t${k}.jpg`, mint);
      return t;
    });
    // Seven live draws hold 70 MB: over budget, nothing revoked.
    expect(revoked).toEqual([]);
    for (const t of thumbs) t.release();
    expect(revoked).not.toContain(kept);
    expect(urls.bytes).toBeLessThanOrEqual(20 * MB);
    // A thumbnail scrolled back resolves its picture again.
    const again = urls.user();
    const url = show(again.cache, "ppt/media/t0.jpg", mint);
    expect(revoked).toContain("blob:2");
    expect(url).not.toBe("blob:2");
  });

  it("revokes the least recently used first", () => {
    const { urls, revoked, mint } = setup(30 * MB);
    const shown = (key: string) => {
      const u = urls.user();
      show(u.cache, key, mint);
      u.release();
    };
    shown("a");
    shown("b");
    shown("c");
    shown("a"); // used again: b is now the oldest
    shown("d");
    expect(revoked).toEqual(["blob:2"]);
  });

  it("a set after the draw was let go holds nothing; revokeAll takes everything", () => {
    const { urls, revoked, mint } = setup(10 * MB);
    const u = urls.user();
    u.release();
    show(u.cache, "late", mint);
    const other = urls.user();
    show(other.cache, "next", mint);
    expect(revoked).toEqual(["blob:1"]);
    urls.revokeAll();
    expect(revoked).toEqual(["blob:1", "blob:2"]);
    expect(urls.bytes).toBe(0);
  });

  it("hands the URLs of unchanged pictures to the next version and revokes the rest", () => {
    const { urls, revoked, mint } = setup(100 * MB);
    const shown = (u: MediaUrls, key: string) => {
      const d = u.user();
      const url = show(d.cache, key, mint);
      d.release();
      return url;
    };
    const kept = shown(urls, "ppt/media/same.jpg");
    shown(urls, "ppt/media/changed.jpg");
    const next = urls.next((k) => k.includes("same"), () => 4 * MB);
    expect(revoked).toEqual(["blob:2"]);
    expect(urls.size).toBe(0);
    expect(next.bytes).toBe(4 * MB);
    // The next version's draw finds the same URL: no new Blob.
    expect(shown(next, "ppt/media/same.jpg")).toBe(kept);
    next.revokeAll();
    expect(revoked).toEqual(["blob:2", kept]);
  });

  it("hands another version in use the URLs of shared pictures, keeping its own", () => {
    const { urls, revoked, mint } = setup(100 * MB);
    const to = new MediaUrls(() => 4 * MB, 100 * MB, (u) => revoked.push(u));
    const shown = (u: MediaUrls, key: string) => {
      const d = u.user();
      const url = show(d.cache, key, mint);
      d.release();
      return url;
    };
    const same = shown(urls, "ppt/media/same.jpg");
    shown(urls, "ppt/media/changed.jpg");
    shown(urls, "ppt/media/both.jpg");
    // The other version drew one of the shared pictures already, and holds it.
    const drawing = to.user();
    const own = show(drawing.cache, "ppt/media/both.jpg", mint);
    urls.handTo(to, (k) => !k.includes("changed"));
    expect(revoked).toEqual(["blob:2", "blob:3"]);
    expect(urls.size).toBe(0);
    expect(urls.bytes).toBe(0);
    expect(to.size).toBe(2);
    expect(to.bytes).toBe(8 * MB);
    // A draw there finds the handed URL; the one it had stays its own.
    expect(shown(to, "ppt/media/same.jpg")).toBe(same);
    expect(shown(to, "ppt/media/both.jpg")).toBe(own);
    drawing.release();
    to.revokeAll();
    expect(revoked.slice(2).sort()).toEqual([same, own].sort());
  });

  it("a hand-over cut short leaves here only what was not handed", () => {
    const { urls, revoked, mint } = setup(100 * MB);
    const to = new MediaUrls(() => 4 * MB, 100 * MB, (u) => revoked.push(u));
    for (const key of ["a.jpg", "b.jpg", "c.jpg"]) {
      const d = urls.user();
      show(d.cache, key, mint);
      d.release();
    }
    expect(() =>
      urls.handTo(to, (k) => {
        if (k === "b.jpg") throw new Error("unreadable");
        return true;
      }),
    ).toThrow("unreadable");
    // a moved; b and c still here, so the fallback revokes them and not a.
    urls.revokeAll();
    expect(to.size).toBe(1);
    expect(revoked.sort()).toEqual(["blob:2", "blob:3"]);
    expect(urls.bytes).toBe(0);
  });

  it("forgets a URL the renderer revoked itself", () => {
    const { urls, mint } = setup(100 * MB);
    const u = urls.user();
    show(u.cache, "bad.png", mint);
    expect(u.cache.delete("bad.png")).toBe(true);
    expect(u.cache.has("bad.png")).toBe(false);
    expect(urls.bytes).toBe(0);
  });
});
