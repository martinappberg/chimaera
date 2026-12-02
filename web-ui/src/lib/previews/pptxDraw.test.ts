import { describe, expect, it } from "vitest";
import type { PresentationData } from "@aiden0z/pptx-renderer";
import { FontHolds, keeperXml } from "./pptxDraw";
import { attr, scan } from "./pptxXml";

/**
 * A stand-in for the renderer's embedded-font count and the page's font
 * set, as `useEmbeddedFonts` keeps them: a draw counts each face it uses,
 * a face is added on its first count, and once a dispose drops its count to
 * zero it is deleted in a microtask (after its load settles).
 */
class FakeFonts {
  refs = new Map<string, number>();
  adds = 0;
  deletes = 0;
  draw(families: readonly string[]): () => void {
    for (const f of families) {
      const n = this.refs.get(f) ?? 0;
      if (n === 0 && !this.refs.has(f)) this.adds++;
      this.refs.set(f, n + 1);
    }
    let done = false;
    return () => {
      if (done) return;
      done = true;
      for (const f of families) {
        this.refs.set(f, this.refs.get(f)! - 1);
        queueMicrotask(() => {
          if (this.refs.get(f) === 0) {
            this.refs.delete(f);
            this.deletes++;
          }
        });
      }
    };
  }
}

/** A deck with embedded faces `families` (typeface `T<family>`). */
function deckWith(families: string[]): PresentationData {
  return {
    embeddedFonts: families.map((f) => ({ family: `T ${f}`, renderFamily: f, data: new Uint8Array(), weight: "400", style: "normal" })),
  } as unknown as PresentationData;
}

function setup() {
  const fonts = new FakeFonts();
  const kept: string[][] = [];
  const holds = new FontHolds({
    registered: () => fonts.refs.keys(),
    keep: (pres, typefaces) => {
      kept.push([...typefaces]);
      const byFace = new Map((pres.embeddedFonts ?? []).map((f) => [f.family, f.renderFamily]));
      return fonts.draw(typefaces.map((t) => byFace.get(t)!));
    },
  });
  /** A draw of `pres` using `families`, its dispose letting go as `drawSlide`'s does. */
  const draw = (pres: PresentationData, families: string[]) => {
    const dispose = fonts.draw(families);
    return () => {
      holds.letGo(pres);
      dispose();
    };
  };
  return { fonts, kept, holds, draw };
}

const settle = () => new Promise<void>((r) => setTimeout(r, 0));

describe("a deck's embedded fonts while a surface holds it", () => {
  it("thumbnails coming and going add each face once and delete none until the hold ends", async () => {
    const { fonts, holds, draw } = setup();
    const pres = deckWith(["F1", "F2", "F3"]);
    const release = holds.hold(pres);
    // A strip paged back and forth: each slide uses its own face.
    const slides = [["F1"], ["F2"], ["F3"], ["F1", "F2"]];
    for (let round = 0; round < 5; round++) {
      for (const used of slides) {
        const dispose = draw(pres, used);
        await settle();
        dispose();
        await settle();
      }
    }
    expect(fonts.adds).toBe(3);
    expect(fonts.deletes).toBe(0);
    expect([...holds.held(pres)].sort()).toEqual(["F1", "F2", "F3"]);
    release();
    await settle();
    expect(fonts.deletes).toBe(3);
    expect(fonts.refs.size).toBe(0);
  });

  it("without a hold the faces churn, as the renderer does by itself", async () => {
    const { fonts, holds, draw } = setup();
    const pres = deckWith(["F1"]);
    void holds;
    for (let k = 0; k < 4; k++) {
      const dispose = draw(pres, ["F1"]);
      dispose();
      await settle();
    }
    expect(fonts.adds).toBe(4);
    expect(fonts.deletes).toBe(4);
  });

  it("a keeper names only the faces registered and not yet kept", async () => {
    const { kept, holds, draw } = setup();
    const pres = deckWith(["F1", "F2", "F3"]);
    holds.hold(pres);
    draw(pres, ["F2"])();
    await settle();
    draw(pres, ["F2"])();
    await settle();
    draw(pres, ["F1", "F2"])();
    await settle();
    expect(kept).toEqual([["T F2"], ["T F1"]]);
  });

  it("draws no keeper when the hold ends in the task that let its draws go", async () => {
    const { fonts, kept, holds, draw } = setup();
    const pres = deckWith(["F1"]);
    const release = holds.hold(pres);
    const a = draw(pres, ["F1"]);
    const b = draw(pres, ["F1"]);
    await settle();
    a();
    b();
    release();
    await settle();
    expect(kept).toEqual([]);
    expect(fonts.refs.size).toBe(0);
  });

  it("a version replaced draws no keeper only when its hold ends before its draws go", async () => {
    // PptxView's presentation effect ends the old hold in a later microtask
    // than the draws' let-go: a keeper was drawn per version, then dropped.
    // `applyVersion` now ends the hold first.
    for (const holdFirst of [false, true]) {
      const { kept, holds, draw } = setup();
      const pres = deckWith(["F1"]);
      const release = holds.hold(pres);
      const stage = draw(pres, ["F1"]);
      await settle();
      if (holdFirst) release();
      stage();
      if (!holdFirst) queueMicrotask(release);
      await settle();
      expect(kept).toEqual(holdFirst ? [] : [["T F1"]]);
    }
  });

  it("keeps the faces until the last holder lets go; a release is idempotent", async () => {
    const { fonts, holds, draw } = setup();
    const pres = deckWith(["F1"]);
    const one = holds.hold(pres);
    const two = holds.hold(pres);
    draw(pres, ["F1"])();
    await settle();
    one();
    one();
    await settle();
    expect(fonts.refs.get("F1")).toBe(1);
    two();
    await settle();
    expect(fonts.refs.size).toBe(0);
    expect(holds.held(pres).size).toBe(0);
  });

  it("holds nothing for a deck without embedded fonts", async () => {
    const { kept, holds, draw } = setup();
    const pres = deckWith([]);
    const release = holds.hold(pres);
    draw(pres, [])();
    await settle();
    release();
    expect(kept).toEqual([]);
  });

  it("writes a hostile typeface as text, never markup", () => {
    const evil = `A" onload="x()"><p:sp/><a:t>&amp;\t</a:t>`;
    const xml = keeperXml(["Lato", evil]);
    const latin: string[] = [];
    const walk = (el: ReturnType<typeof scan>): void => {
      if (el.local === "latin") latin.push(attr(xml, el, "typeface") ?? "");
      el.children.forEach(walk);
    };
    walk(scan(xml));
    expect(latin).toEqual(["Lato", evil]);
  });
});
