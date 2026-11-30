import JSZip from "jszip";
import { describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  drafts: {
    WRITER: "this-window",
    journal: vi.fn(async () => ({ local: true, remote: "ok" })),
    journaled: () => true,
    clear: vi.fn(async () => {}),
    find: vi.fn(async () => null),
  },
  patch: vi.fn(),
}));

vi.mock("./drafts", () => mocks.drafts);
vi.mock("./files", async (orig) => ({
  ...(await orig<typeof import("./files")>()),
  fsPatchPackage: mocks.patch,
}));
vi.mock("./fileStore.svelte", () => ({ noteWrite: () => {} }));

import { deckEdits } from "./pptxEditStore.svelte";
import { readXfrm } from "./pptxXml";

const NS = 'xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"';
const S1 = "ppt/slides/slide1.xml";
const slide = (x: number) =>
  `<p:sld ${NS}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="b"/></p:nvSpPr><p:spPr><a:xfrm><a:off x="${x}" y="0"/><a:ext cx="10" cy="10"/></a:xfrm></p:spPr></p:sp></p:spTree></p:cSld></p:sld>`;
const deck = async (x: number) => {
  const z = new JSZip();
  z.file(S1, slide(x));
  return (await z.generateAsync({ type: "uint8array" })).slice().buffer;
};
const move = (from: number, to: number) => ({
  kind: "xfrm" as const,
  part: S1,
  shape: "2",
  from: { x: from, y: 0, cx: 10, cy: 10 },
  to: { x: to, y: 0, cx: 10, cy: 10 },
});

describe("deck edits behind a version not yet read", () => {
  it("a clean history drops its undo and redo at once, so ⌘Z can't revert the newer version", async () => {
    mocks.patch.mockResolvedValue({ hash: "h1", mtime: 2 });
    const edits = deckEdits("/w/superseded.pptx");
    edits.retainView();
    await edits.attach(await deck(0), "h0");
    await edits.ensure(S1);
    expect(edits.edit(move(0, 5))).toBe(true);
    expect(await edits.save()).toBe(true);
    expect([edits.dirty, edits.canUndo]).toEqual([false, true]);

    // An agent wrote the deck; the view shows it, the history isn't on it.
    edits.superseded();
    expect([edits.canUndo, edits.canRedo, edits.dirty]).toEqual([false, false, false]);
    expect(edits.undo()).toBeNull();

    // The next press of edit attaches it: nothing of the old steps comes back.
    await edits.attach(await deck(40), "h2");
    expect(edits.dirty).toBe(false);
    expect(readXfrm(edits.partText(S1)!, "2")?.x).toBe(40);
    edits.releaseView();
  });

  it("unsaved edits are kept for the rebase", async () => {
    const edits = deckEdits("/w/superseded-dirty.pptx");
    edits.retainView();
    await edits.attach(await deck(0), "h0");
    await edits.ensure(S1);
    edits.edit(move(0, 5));
    edits.superseded();
    expect([edits.dirty, edits.canUndo]).toEqual([true, true]);
    edits.discard();
    edits.releaseView();
  });
});
