import { describe, expect, it } from "vitest";
import {
  artifactMentions,
  artifactShape,
  chipLabels,
  embedsAsChip,
  embedsAsSlide,
  keptByMachinery,
  fileStateAfter,
  foldedChips,
  isArtifactPath,
  namesFile,
  proseCovered,
  proseEmbedTargets,
  writtenDuring,
} from "./artifacts";

describe("isArtifactPath", () => {
  it("keeps outputs, not source code", () => {
    for (const p of ["figs/umap.png", "report.html", "paper.pdf", "notes.md", "t.tsv.gz", "run.ipynb", "a.mp4", "deck.pptx"]) {
      expect(isArtifactPath(p), p).toBe(true);
    }
    for (const p of ["main.rs", "plot.py", "Makefile", "data.json", "run.log"]) {
      expect(isArtifactPath(p), p).toBe(false);
    }
  });
});

describe("artifactShape", () => {
  it("tells what is looked at from what is opened", () => {
    // Every image the previews render is a visual (favicon.ico included).
    for (const p of ["figs/umap.png", "fig.svg", "favicon.ico", "report.html", "paper.pdf", "clip.mp4", "talk.mp3"]) {
      expect(artifactShape(p), p).toBe("visual");
    }
    for (const p of ["notes.md", "out/summary.csv", "t.tsv.gz", "run.ipynb", "deck.pptx", "memo.docm", "calls.vcf"]) {
      expect(artifactShape(p), p).toBe("document");
    }
    for (const p of ["main.rs", "run.log", "flow.mmd", "config.json"]) {
      expect(artifactShape(p), p).toBeNull();
    }
  });
});

describe("embedsAsChip", () => {
  it("names documents on a chip and keeps results as cards", () => {
    for (const t of ["analysis/PLAN.md", "notes.md#Results", "my%20plan.markdown", "memo.docx", "deck.pptx"]) {
      expect(embedsAsChip(t), t).toBe(true);
    }
    for (const t of [
      "figs/umap.png",
      "report.html",
      "paper.pdf#page=3",
      "out/summary.csv#row=1-10",
      "run.ipynb#cell=4",
      "book.xlsx",
      "run.py#L10-L30",
      // A deck's slide is a picture of the deck.
      "talk.md#slide=3",
      "talks/deck.pptx#slide=6",
      "talks/deck.pptx#slide=id:257&click=2",
      "talks/deck.pptx#click=1&slide=6",
    ]) {
      expect(embedsAsChip(t), t).toBe(false);
    }
    // A deck with no slide named, or with something that names none, stays a chip.
    for (const t of [
      "deck.pptx#click=2",
      "deck.pptx#slide=",
      "deck.pptx#slide=id:",
      "deck.pptx#slides=3",
      "deck.pptx#notes",
      // What the references' grammar reads as no slide is no slide here.
      "deck.pptx#slide=0",
      "deck.pptx#slide=id:0",
      "deck.pptx#slide=abc",
      "deck.pptx#slide=2x",
      "deck.pptx#myslide=2",
    ]) {
      expect(embedsAsChip(t), t).toBe(true);
    }
  });

  it("knows a PowerPoint slide embed from every other card", () => {
    for (const t of ["deck.pptx#slide=6", "my%20deck.PPTX#slide=id:257&click=0", "a/b.pptx#click=1&slide=2"]) {
      expect(embedsAsSlide(t), t).toBe(true);
    }
    for (const t of ["deck.pptx", "deck.pptx#click=2", "deck.pptx#slide=0", "talk.md#slide=3", "figs/slide=3.png", "deck.pptx.png#slide=3"]) {
      expect(embedsAsSlide(t), t).toBe(false);
    }
  });
});

describe("keptByMachinery", () => {
  it("knows a plugin's output folder and the agent CLI's tool results by where they are", () => {
    for (const p of [
      "/Users/me/.cache/chimaera/plugins/pptx/w-1a2b3c4d/renders/9f8e7d.png",
      "/scratch/xdg/chimaera/plugins/latex/w-1a2b3c4d/build/paper.pdf",
      "/data/chimaera-home/cache/plugins/pptx/w-1a2b3c4d/x.png",
      "/Users/me/.claude/projects/-Users-me-proj/0b0e7c9a-1111-4222-8333-444455556666/tool-results/mcp-chimaera-blob-17.png",
      "/opt/claude-config/projects/p/0B0E7C9A-1111-4222-8333-444455556666/tool-results/toolu_01.txt",
      "/Users/me/.claude/projects/p/0b0e7c9a-1111-4222-8333-444455556666/tool-results/deep/er/x.png",
      // A plugin's folder for no workspace (an empty id is `_` on disk).
      "/Users/me/.cache/chimaera/plugins/pptx/_/renders/9f8e7d.png",
      // A Windows host's separators.
      "C:\\Users\\me\\.cache\\chimaera\\plugins\\pptx\\w-1a2b3c4d\\renders\\9f8e7d.png",
      "C:\\Users\\me\\.claude\\projects\\p\\0b0e7c9a-1111-4222-8333-444455556666\\tool-results\\blob.png",
    ]) {
      expect(keptByMachinery(p), p).toBe(true);
    }
  });

  it("leaves the agent's own files alone, whatever they are called", () => {
    for (const p of [
      // The same names, saved where work goes.
      "/Users/me/proj/figs/9f8e7d.png",
      "/Users/me/proj/mcp-chimaera-blob-17.png",
      "/tmp/mcp-chimaera-blob-17.png",
      // A repository that happens to have such folders: this one does.
      "/Users/me/dev/chimaera/plugins/dist-test/fixture/shot.png",
      "/Users/me/dev/chimaera/plugins/pptx/docs/w-shot.png",
      "/Users/me/proj/cache/plugins/a/b/c.png",
      // A workspace folder is `w-` and eight hex digits, nothing looser.
      "/Users/me/proj/cache/plugins/slides/w-notes/c.png",
      "/Users/me/dev/chimaera/plugins/pptx/w-1a2b3c4d5/shot.png",
      "/Users/me/.cache/chimaera/plugins/pptx/W-1A2B3C4D/shot.png",
      "/Users/me/proj/tool-results/plot.png",
      "/Users/me/proj/projects/x/run-1/tool-results/plot.png",
      // The folders themselves, and a file beside them.
      "/Users/me/.cache/chimaera/plugins/pptx/w-1a2b3c4d",
      "/Users/me/.cache/chimaera/plugins/pptx/notes.png",
      "/Users/me/.claude/projects/p/0b0e7c9a-1111-4222-8333-444455556666/shot.png",
      "figs/plot.png",
      "",
    ]) {
      expect(keptByMachinery(p), p).toBe(false);
    }
  });
});

describe("prose embeds", () => {
  it("lists the local files the prose embeds, fragments off, URLs skipped", () => {
    const texts = [
      "Here it is:\n\n![umap](figs/umap.png)\n\nand page 3: ![p](<paper.pdf#page=3>)",
      "![again](figs/umap.png) ![web](https://x.test/a.png) ![abs](/home/me/proj/out/report.html)",
      "![spaced](<figs/my plot.png>)",
      // Quoted in code, an embed is text, not a card.
      "Use `![x](inline.png)` like so:\n\n```md\n![y](fenced.png)\n```\n",
    ];
    expect(proseEmbedTargets(texts)).toEqual([
      "figs/umap.png",
      "paper.pdf",
      "/home/me/proj/out/report.html",
      "figs/my plot.png",
    ]);
  });

  it("reads a local file: URL as the path it names, as the chat renders it", () => {
    const texts = [
      "![plot](file:///tmp/run/plot.png) ![s](file://localhost/d/deck.pptx#slide=3)",
      "![far](file://server/share/x.png) ![win](file:///C:/x.png)",
    ];
    // Another host's stays out; a drive's is the drive path, as a Windows
    // host's agent means it.
    expect(proseEmbedTargets(texts)).toEqual(["/tmp/run/plot.png", "/d/deck.pptx", "C:/x.png"]);
    expect([...proseCovered(["/tmp/run/plot.png"], proseEmbedTargets(texts))]).toEqual(["/tmp/run/plot.png"]);
    expect(artifactMentions(["[plot.png](file:///tmp/run/plot.png) and file://server/x.png"])).toEqual([
      "plot.png",
      "/tmp/run/plot.png",
    ]);
  });

  it("tells whether a written name refers to a file", () => {
    expect(namesFile("figs/umap.png", "/home/me/proj/figs/umap.png")).toBe(true);
    expect(namesFile("./figs/umap.png", "figs/umap.png")).toBe(true);
    expect(namesFile("notes.md", "./notes.md")).toBe(true);
    expect(namesFile("/home/me/proj/out/report.html", "/home/me/proj/out/report.html")).toBe(true);
    // A suffix match needs a directory boundary; an absolute name is one file.
    expect(namesFile("figs/umap.png", "/home/me/proj/oldfigs/umap.png")).toBe(false);
    expect(namesFile("figs/umap.png", "/home/me/proj/figs/xumap.png")).toBe(false);
    expect(namesFile("/home/me/proj/out/report.html", "/tmp/out/report.html")).toBe(false);
    expect(namesFile("notes.md", "other.md")).toBe(false);
  });

  it("a name covers the shallowest file it matches, never a family", () => {
    const paths = ["/p/docs/notes.md", "/p/notes.md", "/p/out/summary.csv", "/p/figs/umap.png"];
    expect([...proseCovered(paths, ["notes.md", "summary.csv"])]).toEqual(["/p/notes.md", "/p/out/summary.csv"]);
    expect([...proseCovered(paths, ["docs/notes.md"])]).toEqual(["/p/docs/notes.md"]);
    expect([...proseCovered(paths, ["/p/figs/umap.png", "missing.md"])]).toEqual(["/p/figs/umap.png"]);
    expect(proseCovered(paths, []).size).toBe(0);
  });
});

describe("artifactMentions", () => {
  it("finds paths in commands, outputs and prose", () => {
    const texts = [
      "python scripts/plot.py --out figs/umap.png && open 'results/report.html'",
      "Saved figure to /home/me/proj/figs/umap.png.\nWrote `out/summary.csv`",
      "I've written **notes/findings.md** and the deck (slides.md).",
    ];
    expect(artifactMentions(texts)).toEqual([
      "figs/umap.png",
      "results/report.html",
      "/home/me/proj/figs/umap.png",
      "out/summary.csv",
      "notes/findings.md",
      "slides.md",
    ]);
  });

  it("skips URLs, hidden files, dupes and non-artifacts, and caps", () => {
    expect(
      artifactMentions([
        "see https://example.com/a.png and file:///x/b.pdf, .cache/c.png, ./d.png, ../e.pdf, d.png d.png, main.rs",
      ]),
    ).toEqual(["/x/b.pdf", "./d.png", "../e.pdf", "d.png"]);
    const many = Array.from({ length: 40 }, (_, i) => `f${i}.png`).join(" ");
    expect(artifactMentions([many], 5)).toHaveLength(5);
  });

  it("scans the head and tail of a long output", () => {
    const long = `start.png ${"x ".repeat(20_000)} middle.png ${"y ".repeat(20_000)} end.png`;
    expect(artifactMentions([long])).toEqual(["start.png", "end.png"]);
  });
});

describe("writtenDuring", () => {
  it("keeps files modified inside the turn, with slack", () => {
    expect(writtenDuring(10_000, 9_000, 20_000)).toBe(true);
    expect(writtenDuring(8_000, 9_000, 20_000)).toBe(true); // clock slack
    expect(writtenDuring(1_000, 9_000, 20_000)).toBe(false); // older: merely mentioned
    expect(writtenDuring(60_000, 9_000, 20_000)).toBe(false); // rewritten by a later turn
    expect(writtenDuring(60_000, 9_000, null)).toBe(true);
    expect(writtenDuring(null, 9_000, 20_000)).toBe(false);
    expect(writtenDuring(10_000, null, 20_000)).toBe(false);
  });
});

describe("fileStateAfter", () => {
  const info = (mtime_ms: number | null) =>
    ({ path: "/p/a.md", kind: "file", size: 1, version: "v", mtime_ms, mime: "text/markdown" }) as const;
  it("tells present from changed-later from gone", () => {
    expect(fileStateAfter({ missing: true }, 20_000)).toBe("gone");
    expect(fileStateAfter(info(19_000), 20_000)).toBe("present");
    expect(fileStateAfter(info(22_000), 20_000)).toBe("present"); // clock slack
    expect(fileStateAfter(info(60_000), 20_000)).toBe("changed");
    expect(fileStateAfter(info(60_000), null)).toBe("present"); // turn still open
    expect(fileStateAfter(info(null), 20_000)).toBe("present");
  });
});

describe("foldedChips", () => {
  const f = (path: string) => ({ path });
  it("keeps every file when they fit", () => {
    const files = ["a.png", "b.png", "notes.md"].map(f);
    expect(foldedChips(files, 6)).toEqual(files);
  });

  it("hides a family's tail, never the odd one out, in the files' own order", () => {
    const panels = Array.from({ length: 14 }, (_, i) => f(`figs/p${i}.png`));
    const files = [...panels, f("report.html"), f("notes.md")];
    expect(foldedChips(files, 6).map((x) => x.path)).toEqual([
      "figs/p0.png",
      "figs/p1.png",
      "figs/p2.png",
      "figs/p3.png",
      "report.html",
      "notes.md",
    ]);
  });

  it("takes one of each kind before a second of any", () => {
    const files = ["a.png", "b.png", "c.csv", "d.csv", "e.md", "f.md", "g.pdf"].map(f);
    expect(foldedChips(files, 4).map((x) => x.path)).toEqual(["a.png", "c.csv", "e.md", "g.pdf"]);
  });
});

describe("chipLabels", () => {
  it("names files, widening only where names collide", () => {
    const labels = chipLabels(["/p/notes.md", "/p/a/README.md", "/p/b/README.md", "/p/out/summary.csv"]);
    expect([...labels.values()]).toEqual(["notes.md", "a/README.md", "b/README.md", "summary.csv"]);
  });
  it("keeps widening until distinct, and stops at the root", () => {
    const labels = chipLabels(["/x/a/docs/README.md", "/y/a/docs/README.md", "README.md"]);
    expect(labels.get("/x/a/docs/README.md")).toBe("x/a/docs/README.md");
    expect(labels.get("/y/a/docs/README.md")).toBe("y/a/docs/README.md");
    expect(labels.get("README.md")).toBe("README.md");
    expect(chipLabels([])).toEqual(new Map());
  });
});

describe("Windows-host paths", () => {
  it("mentions drive paths in wire form, other URLs still skipped", () => {
    expect(
      artifactMentions([
        "Saved C:/Users/me/proj/figs/umap.png and C:\\Users\\me\\proj\\report.html; see https://x.org/a.png",
      ]),
    ).toEqual(["C:/Users/me/proj/figs/umap.png", "C:/Users/me/proj/report.html"]);
    // A local `file:` URL on a drive names that drive path.
    expect(artifactMentions(["file:///C:/x/a.png"])).toEqual(["C:/x/a.png"]);
  });

  it("matches a drive path exactly and a relative name by suffix", () => {
    expect(namesFile("figs/umap.png", "C:/proj/figs/umap.png")).toBe(true);
    expect(namesFile("C:/proj/figs/umap.png", "C:/proj/figs/umap.png")).toBe(true);
    expect(namesFile("C:/other/umap.png", "C:/proj/umap.png")).toBe(false);
  });

  it("embeds a drive path from prose", () => {
    expect(proseEmbedTargets(["![u](C:/proj/figs/u.png)"])).toEqual(["C:/proj/figs/u.png"]);
  });
});
