import JSZip from "jszip";
import { describe, expect, it } from "vitest";
import type { PresentationData } from "@aiden0z/pptx-renderer";
import {
  absoluteTarget,
  isOwnerFile,
  loadDeck,
  NOTES_PART_MAX,
  readNotesParts,
  readSlideIds,
  reindexLayouts,
  slideIndex,
  type Deck,
  type NotesSlideRef,
} from "./pptxDeck";

const NOTES_REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide";

function slide(n: number): NotesSlideRef {
  return {
    slidePath: `ppt/slides/slide${n}.xml`,
    rels: new Map([["rId2", { type: NOTES_REL, target: `../notesSlides/notesSlide${n}.xml` }]]),
  };
}

const small = (text: string) => `<p:notes><p:txBody><a:p><a:r><a:t>${text}</a:t></a:r></a:p></p:txBody></p:notes>`;

/** A package whose notes parts are `parts` (slide n → notesSlide n). */
async function deck(parts: string[]): Promise<ArrayBuffer> {
  const zip = new JSZip();
  zip.file("[Content_Types].xml", "<Types/>");
  parts.forEach((xml, i) => zip.file(`ppt/notesSlides/notesSlide${i + 1}.xml`, xml));
  return zip.generateAsync({ type: "arraybuffer", compression: "DEFLATE" });
}

/** Rewrite every size field of `name` to `size`: a central directory that
 *  lies about how big the part inflates. */
function lieAboutSize(buf: ArrayBuffer, name: string, size: number): ArrayBuffer {
  const bytes = new Uint8Array(buf.slice(0));
  const view = new DataView(bytes.buffer);
  const want = new TextEncoder().encode(name);
  const nameAt = (at: number, len: number) => len === want.length && want.every((b, k) => bytes[at + k] === b);
  for (let at = 0; at + 46 < bytes.length; at++) {
    const sig = view.getUint32(at, true);
    if (sig === 0x04034b50 && nameAt(at + 30, view.getUint16(at + 26, true))) view.setUint32(at + 22, size, true);
    if (sig === 0x02014b50 && nameAt(at + 46, view.getUint16(at + 28, true))) view.setUint32(at + 24, size, true);
  }
  return bytes.buffer;
}

describe("speaker notes stay bounded", () => {
  it("reads ordinary notes", async () => {
    const bytes = await deck([small("first"), small("second")]);
    const { xml, skipped } = await readNotesParts(bytes, [slide(1), slide(2), slide(3)]);
    expect(xml[0]).toContain("first");
    expect(xml[1]).toContain("second");
    expect(xml[2]).toBeNull();
    expect(skipped.size).toBe(0);
  });

  it("skips a notes part that declares more than the cap, without inflating it", async () => {
    // ~8 MB of XML that deflates to a few KB.
    const bomb = `<p:notes>${"A".repeat(8 * 1024 * 1024)}</p:notes>`;
    const bytes = await deck([bomb, small("after")]);
    expect(bytes.byteLength).toBeLessThan(64 * 1024);
    const { xml, skipped } = await readNotesParts(bytes, [slide(1), slide(2)]);
    expect(xml[0]).toBeNull();
    expect([...skipped]).toEqual([0]);
    expect(xml[1]).toContain("after");
  });

  it("stops inflating at the cap when the declared size lies", async () => {
    const bomb = `<p:notes>${"B".repeat(8 * 1024 * 1024)}</p:notes>`;
    const bytes = lieAboutSize(await deck([small("before"), bomb]), "ppt/notesSlides/notesSlide2.xml", 200);
    const { xml, skipped } = await readNotesParts(bytes, [slide(1), slide(2)]);
    expect(xml[0]).toContain("before");
    expect(xml[1]).toBeNull();
    expect([...skipped]).toEqual([1]);
  });

  it("reads a part right at the cap and skips one byte over", async () => {
    const at = `<x>${"c".repeat(NOTES_PART_MAX - 7)}</x>`;
    expect(new TextEncoder().encode(at).byteLength).toBe(NOTES_PART_MAX);
    const over = `${at} `;
    const { xml, skipped } = await readNotesParts(await deck([at, over]), [slide(1), slide(2)]);
    expect(xml[0]?.length).toBe(NOTES_PART_MAX);
    expect(xml[1]).toBeNull();
    expect([...skipped]).toEqual([1]);
  });
});

describe("PowerPoint's owner file", () => {
  it("is the prefix and the deck's name, whichever way Unicode spells its accents", () => {
    const prefix = "~" + "$";
    const composed = "Résumé talk.pptx";
    const decomposed = "Résumé talk.pptx";
    expect(composed).not.toBe(decomposed);
    expect(isOwnerFile(prefix + composed, composed)).toBe(true);
    // macOS lists the name decomposed; the view holds it composed (and the reverse).
    expect(isOwnerFile(prefix + decomposed, composed)).toBe(true);
    expect(isOwnerFile(prefix + composed, decomposed)).toBe(true);
    expect(isOwnerFile(composed, composed)).toBe(false);
    expect(isOwnerFile(prefix + "Other talk.pptx", composed)).toBe(false);
  });
});

describe("every slide is laid out through materializeSlide", () => {
  // A slide laid out by the renderer's own function first would be drawn
  // without what its placeholders take from the layout, for good.
  type Fs = { readdirSync(p: URL, o: { recursive: true }): string[]; readFileSync(p: URL, e: "utf8"): string };
  const fs = (globalThis as unknown as { process: { getBuiltinModule(id: "node:fs"): Fs } }).process.getBuiltinModule("node:fs");

  it("nothing in the previews calls the renderer's materializeSlideNodes but pptxDeck.ts", () => {
    const dir = new URL("./", import.meta.url);
    const callers = fs
      .readdirSync(dir, { recursive: true })
      .filter((f) => /\.(ts|svelte)$/.test(f) && !/\.test\.ts$/.test(f) && !f.includes("fixtures"))
      .filter((f) => /\bmaterialize(All)?SlideNodes\b/.test(fs.readFileSync(new URL(f, dir), "utf8")));
    expect(callers).toEqual(["pptxDeck.ts"]);
  });
});

describe("a deck's parts and places", () => {
  it("a relationship target is read from the package root, as the renderer reads one", () => {
    expect(absoluteTarget("ppt/slideLayouts/slideLayout1.xml", "../media/image1.png")).toBe("/ppt/media/image1.png");
    expect(absoluteTarget("ppt/slideLayouts/slideLayout1.xml", "media/image1.png")).toBe("/ppt/slideLayouts/media/image1.png");
    expect(absoluteTarget("ppt/slideLayouts/slideLayout1.xml", "/ppt/media/image1.png")).toBe("/ppt/media/image1.png");
    expect(absoluteTarget("ppt/slideLayouts/slideLayout1.xml", "..\\media\\image1.png")).toBe("/ppt/media/image1.png");
    expect(absoluteTarget("ppt/slideLayouts/slideLayout1.xml", "/ppt/a/../media/./x.png")).toBe("/ppt/media/x.png");
    // Above the root stays at the root.
    expect(absoluteTarget("a.xml", "../../x.png")).toBe("/x.png");
  });

  it("after a reorder each place has the layout of the slide now standing there", () => {
    const slides = [
      { index: 0, layoutIndex: "ppt/slideLayouts/slideLayout2.xml" },
      { index: 1, layoutIndex: "ppt/slideLayouts/slideLayout1.xml" },
      { index: 2, layoutIndex: "" },
    ];
    // As loaded: slide 0 on layout 1, slide 1 on layout 2, and a stale third place.
    const pres = { slides, slideToLayout: new Map([[0, "ppt/slideLayouts/slideLayout1.xml"], [1, "ppt/slideLayouts/slideLayout2.xml"], [2, "ppt/slideLayouts/slideLayout9.xml"]]) } as unknown as PresentationData;
    reindexLayouts(pres);
    expect([...pres.slideToLayout]).toEqual([
      [0, "ppt/slideLayouts/slideLayout2.xml"],
      [1, "ppt/slideLayouts/slideLayout1.xml"],
    ]);
  });
});

describe("a slide by its own id", () => {
  const NS = 'xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"';
  const PRES = `<p:presentation ${NS}><p:sldIdLst><p:sldId id="256" r:id="rId2"/><p:sldId id="300" r:id="rId3"/><p:sldId id="257" r:id="rId4"/></p:sldIdLst></p:presentation>`;
  const RELS = `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="m" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="s" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="s" Target="slides/slide7.xml"/><Relationship Id="rId4" Type="s" Target="/ppt/slides/slide2.xml"/></Relationships>`;

  it("maps each slide part to the id the deck gives it", () => {
    expect([...readSlideIds(PRES, RELS)]).toEqual([
      ["ppt/slides/slide1.xml", 256],
      ["ppt/slides/slide7.xml", 300],
      ["ppt/slides/slide2.xml", 257],
    ]);
    expect(readSlideIds("not xml <", RELS).size).toBe(0);
  });

  it("finds the slide wherever it stands now, and says when there is none", () => {
    const slides = ["ppt/slides/slide1.xml", "ppt/slides/slide7.xml", "ppt/slides/slide2.xml"].map((slidePath) => ({ slidePath }));
    const d = { presentation: { slides }, slideIds: readSlideIds(PRES, RELS) } as unknown as Deck;
    expect(slideIndex(d, { slideId: 257 })).toBe(2);
    expect(slideIndex(d, { slide: 2 })).toBe(1);
    expect(slideIndex(d, {})).toBe(0);
    // Moved in the viewer's edit mode: the id still names the same slide.
    slides.reverse();
    expect(slideIndex(d, { slideId: 257 })).toBe(0);
    expect(slideIndex(d, { slideId: 999 })).toBeNull();
    expect(slideIndex(d, { slide: 4 })).toBeNull();
    expect(slideIndex(d, { slide: 0 })).toBeNull();
  });
});

describe("loadDeck", () => {
  it("stops a superseded read after the unzip, before the model is built", async () => {
    const bytes = await deck([small("first")]);
    const ctl = new AbortController();
    ctl.abort();
    await expect(loadDeck(bytes, ctl.signal)).rejects.toMatchObject({ name: "AbortError" });
  });
});
