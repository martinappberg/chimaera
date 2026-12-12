import { describe, expect, it } from "vitest";
import {
  applyEdits,
  commonDir,
  docTargets,
  htmlPage,
  isInside,
  localTarget,
  planBundle,
  planInline,
  relPath,
  stemOf,
  titleBlock,
  type DocTarget,
  type FoundTarget,
} from "./publish";

const hrefs = (src: string) => docTargets(src).map((t) => `${t.kind}:${t.href}`);

describe("the files a document names", () => {
  it("reads links, images, definitions, wikilinks and raw HTML in order", () => {
    const src = [
      "---",
      "title: [not](a-link.md)",
      "---",
      "# Title",
      "",
      "See [methods](methods.md#setup) and ![plot](figs/plot.png).",
      "",
      "[![badge](figs/badge.svg)](https://example.com)",
      "",
      "[ref]: data/table.csv",
      "",
      "A [[note]] and ![[deck.pdf#page=2]] by name.",
      "",
      '<img src="figs/raw.png" alt="x"> and <a href=\'other.md\'>o</a>',
    ].join("\n");
    expect(hrefs(src)).toEqual([
      "link:methods.md#setup",
      "image:figs/plot.png",
      "link:https://example.com",
      "image:figs/badge.svg",
      "link:data/table.csv",
      "wikilink:note.md",
      "wikilink:deck.pdf#page=2",
      "html:figs/raw.png",
      "html:other.md",
    ]);
  });

  it("skips code, math and comments", () => {
    const src = "`[x](a.md)`\n\n```\n![y](b.png)\n```\n\n$[z](c.md)$\n\n<!-- [w](d.md) -->\n";
    expect(docTargets(src)).toEqual([]);
  });

  it("escapes destinations as the renderer's hrefs, spans on the source", () => {
    const src = "[a](<my file.md>) [b](/abs/x.png)";
    const [a, b] = docTargets(src);
    expect(a.href).toBe("my%20file.md");
    expect(src.slice(a.span!.from, a.span!.to)).toBe("<my file.md>");
    expect(src.slice(b.span!.from, b.span!.to)).toBe("/abs/x.png");
  });

  it("maps spans back through CRLF line ends and frontmatter", () => {
    const src = "---\r\ntitle: t\r\n---\r\n\r\nOne\r\ntwo [x](/p/x.md)\r\n\r\n<img src='/p/y.png'>\r\n";
    const spans = docTargets(src).map((t) => src.slice(t.span!.from, t.span!.to));
    expect(spans).toEqual(["/p/x.md", "/p/y.png"]);
  });

  it("tells local targets from web, mail and in-page ones", () => {
    expect(localTarget("figs/a%20b.png#xywh=0,0,1,1")).toEqual({ path: "figs/a b.png", fragment: "xywh=0,0,1,1" });
    expect(localTarget("/abs/x.md")).toEqual({ path: "/abs/x.md", fragment: null });
    expect(localTarget("https://example.com/x.png")).toBeNull();
    expect(localTarget("www.example.com")).toBeNull();
    expect(localTarget("mailto:a@b.c")).toBeNull();
    expect(localTarget("#heading")).toBeNull();
    expect(localTarget("data:image/png;base64,AA")).toBeNull();
  });
});

describe("paths", () => {
  it("relates, contains and joins", () => {
    expect(relPath("/ws/docs", "/ws/docs/a.md")).toBe("a.md");
    expect(relPath("/ws/docs", "/ws/data/x.csv")).toBe("../data/x.csv");
    expect(relPath("/ws", "/ws")).toBe(".");
    expect(isInside("/ws/a/b", "/ws")).toBe(true);
    expect(isInside("/ws", "/ws/")).toBe(true);
    expect(isInside("/wsx/a", "/ws")).toBe(false);
    expect(isInside("/x", "/")).toBe(true);
    expect(commonDir(["/ws/docs", "/ws/data/raw", "/ws/docs/figs"])).toBe("/ws");
    expect(commonDir(["/a", "/b"])).toBe("/");
    expect(stemOf("/ws/QC report.v2.md")).toBe("QC report.v2");
    expect(stemOf("/ws/a:b.md")).toBe("a-b");
  });

  it("keeps a Windows drive or share root", () => {
    expect(relPath("C:/ws/docs", "C:/ws/data/x.csv")).toBe("../data/x.csv");
    expect(isInside("C:/ws/a", "C:/ws")).toBe(true);
    expect(isInside("C:/wsx/a", "C:/ws")).toBe(false);
    expect(isInside("C:/x", "C:/")).toBe(true);
    expect(isInside("D:/x", "C:/")).toBe(false);
    expect(commonDir(["C:/ws/docs", "C:/ws/data"])).toBe("C:/ws");
    expect(commonDir(["C:/a", "C:/b"])).toBe("C:/");
    expect(commonDir(["//srv/share/a/b", "//srv/share/a/c"])).toBe("//srv/share/a");
    expect(stemOf("C:/ws/report.md")).toBe("report");
  });

  it("roots the archive in a name Windows accepts", () => {
    const plan = planBundle("/ws/nul.tar.md", "/ws", []);
    expect(plan.doc).toBe("nul-document.tar/nul-file.tar.md");
  });

  it("renames device-named entries and the links that name them", () => {
    const src = "![a](con.png) [b](docs/aux/x.css) [c](/ws/nul/p.png#z) [d](ok.png)";
    const ts = docTargets(src);
    const f = (i: number, written: string, real: string): FoundTarget => ({
      target: ts[i],
      written,
      fragment: localTarget(ts[i].href)?.fragment ?? null,
      real,
      kind: "file",
      size: 1,
    });
    const plan = planBundle("/ws/nul.md", "/ws", [
      f(0, "con.png", "/ws/con.png"),
      f(1, "docs/aux/x.css", "/ws/docs/aux/x.css"),
      f(2, "/ws/nul/p.png#z", "/ws/nul/p.png"),
      f(3, "ok.png", "/ws/ok.png"),
    ]);
    expect(plan.doc).toBe("nul-document/nul-file.md");
    expect(plan.files.map((x) => x.entry)).toEqual([
      "nul-document/con-file.png",
      "nul-document/docs/aux-file/x.css",
      "nul-document/nul-file/p.png",
      "nul-document/ok.png",
    ]);
    expect(applyEdits(src, plan.rewrites)).toBe("![a](con-file.png) [b](docs/aux-file/x.css) [c](nul-file/p.png#z) [d](ok.png)");
  });

  it("never lets two renamed entries share a path", () => {
    const ts = docTargets("![a](con.png) ![b](con-file.png)");
    const plan = planBundle("/ws/r.md", "/ws", [
      { target: ts[0], written: "con.png", fragment: null, real: "/ws/con.png", kind: "file", size: 1 },
      { target: ts[1], written: "con-file.png", fragment: null, real: "/ws/con-file.png", kind: "file", size: 1 },
    ]);
    const entries = plan.files.map((x) => x.entry);
    expect(new Set(entries).size).toBe(2);
    expect(entries[0]).toBe("r/con-file.png");
  });

  it("names exports Windows accepts", () => {
    expect(stemOf("/ws/CON.md")).toBe("CON-document");
    expect(stemOf("/ws/NUL.md")).toBe("NUL-document");
    expect(stemOf("/ws/nul.tar.md")).toBe("nul-document.tar");
    expect(stemOf("/ws/con .md")).toBe("con-document");
    expect(stemOf("/ws/con .tar.md")).toBe("con-document.tar");
    expect(stemOf("/ws/lpt1.md")).toBe("lpt1-document");
    expect(stemOf("/ws/COM0.md")).toBe("COM0-document");
    expect(stemOf("/ws/com\u00b2.md")).toBe("com\u00b2-document");
    expect(stemOf("/ws/LPT\u00b3.txt")).toBe("LPT\u00b3-document");
    expect(stemOf("/ws/CONIN$.md")).toBe("CONIN$-document");
    expect(stemOf("/ws/conout$.tar.gz")).toBe("conout$-document.tar");
    expect(stemOf("/ws/nul")).toBe("nul-document");
    for (const kept of ["null.md", "console.md", "com10.md", "com\u00b9\u00b2.md", "conin.md", "my.nul.md"]) {
      expect(stemOf(`/ws/${kept}`)).toBe(kept.replace(/\.md$/, ""));
    }
    expect(stemOf("/ws/notes. .md")).toBe("notes");
    expect(stemOf("/ws/....md")).toBe("document");
  });
});

describe("the bundle", () => {
  const target = (href: string, span: DocTarget["span"] = null, kind: DocTarget["kind"] = "link"): DocTarget => ({
    href,
    span,
    kind,
    byName: kind === "wikilink",
  });
  const found = (t: DocTarget, written: string, real: string, size = 10, kind: "file" | "dir" = "file"): FoundTarget => ({
    target: t,
    written,
    fragment: localTarget(t.href)?.fragment ?? null,
    real,
    kind,
    size,
  });

  it("keeps the folder structure the links name, under one folder", () => {
    const plan = planBundle("/ws/docs/report.md", "/ws", [
      found(target("figs/plot.png", null, "image"), "figs/plot.png", "/ws/docs/figs/plot.png"),
      found(target("../data/x.csv#row=1-5"), "../data/x.csv", "/ws/data/x.csv"),
      // A symlink: placed where the link names it, read from where it points.
      found(target("latest.png", null, "image"), "latest.png", "/ws/runs/42/plot.png"),
    ]);
    expect(plan.root).toBe("/ws");
    expect(plan.doc).toBe("report/docs/report.md");
    expect(plan.files).toEqual([
      { entry: "report/docs/figs/plot.png", real: "/ws/docs/figs/plot.png", size: 10 },
      { entry: "report/data/x.csv", real: "/ws/data/x.csv", size: 10 },
      { entry: "report/docs/latest.png", real: "/ws/runs/42/plot.png", size: 10 },
    ]);
    expect(plan.rewrites).toEqual([]);
    expect(plan.bytes).toBe(30);
  });

  it("lays out a bundle on a Windows drive", () => {
    const src = "![p](figs/p.png) and [m](C:/ws/docs/methods.md)";
    const [p] = docTargets(src);
    const from = src.indexOf("C:/");
    const m = target("C:/ws/docs/methods.md", { from, to: from + "C:/ws/docs/methods.md".length });
    const plan = planBundle("C:/ws/docs/report.md", "C:/ws", [
      found(p, "figs/p.png", "C:/ws/docs/figs/p.png"),
      found(m, "C:/ws/docs/methods.md", "C:/ws/docs/methods.md"),
      found(target("../../out.png", null, "image"), "../../out.png", "C:/out.png"),
    ]);
    expect(plan.root).toBe("C:/ws/docs");
    expect(plan.doc).toBe("report/report.md");
    expect(plan.files.map((f) => f.entry)).toEqual(["report/figs/p.png", "report/methods.md"]);
    expect(plan.skipped).toEqual([{ href: "../../out.png", why: "outside" }]);
    expect(applyEdits(src, plan.rewrites)).toBe("![p](figs/p.png) and [m](methods.md)");
  });

  it("rewrites absolute paths to relative ones, fragment kept", () => {
    const src = "[m](/ws/docs/methods.md#setup) and ![p](/ws/figs/p.png)";
    const [m, p] = docTargets(src);
    const plan = planBundle("/ws/docs/report.md", "/ws", [
      found(m, "/ws/docs/methods.md", "/ws/docs/methods.md"),
      found(p, "/ws/figs/p.png", "/ws/figs/p.png"),
    ]);
    expect(applyEdits(src, plan.rewrites)).toBe("[m](methods.md#setup) and ![p](../figs/p.png)");
    expect(plan.files.map((f) => f.entry)).toEqual(["report/docs/methods.md", "report/figs/p.png"]);
  });

  it("places a wikilink's note where it is, and never rewrites it", () => {
    const plan = planBundle("/ws/a/doc.md", "/ws", [found(target("note.md", null, "wikilink"), "note.md", "/ws/b/note.md")]);
    expect(plan.files.map((f) => f.entry)).toEqual(["doc/b/note.md"]);
    expect(plan.rewrites).toEqual([]);
  });

  it("leaves out folders, files outside the workspace, the document itself and repeats", () => {
    const plan = planBundle(
      "/ws/doc.md",
      "/ws",
      [
        found(target("../../etc/passwd"), "../../etc/passwd", "/etc/passwd"),
        found(target("data/"), "data/", "/ws/data", 0, "dir"),
        found(target("doc.md#top"), "doc.md", "/ws/doc.md"),
        found(target("a.png"), "a.png", "/ws/a.png"),
        found(target("./a.png"), "./a.png", "/ws/a.png"),
      ],
      [target("gone.md")],
    );
    expect(plan.files.map((f) => f.entry)).toEqual(["doc/a.png"]);
    expect(plan.skipped).toEqual([
      { href: "gone.md", why: "missing" },
      { href: "../../etc/passwd", why: "outside" },
      { href: "data/", why: "folder" },
    ]);
  });

  it("stops at the caps and says so", () => {
    const many = ["a", "b", "c", "d"].map((n) => found(target(`${n}.bin`), `${n}.bin`, `/ws/${n}.bin`, 40));
    const byBytes = planBundle("/ws/doc.md", "/ws", many, [], { files: 10, bytes: 100 });
    expect(byBytes.files.map((f) => f.entry)).toEqual(["doc/a.bin", "doc/b.bin"]);
    expect(byBytes.skipped.map((s) => s.why)).toEqual(["cap", "cap"]);
    const byCount = planBundle("/ws/doc.md", "/ws", many, [], { files: 3, bytes: 1e9 });
    expect(byCount.files).toHaveLength(3);
  });
});

describe("inlining pictures", () => {
  it("inlines in document order until the cap, then links", () => {
    const items = [{ size: 30 }, { size: 50 }, { size: 30 }, { size: 20 }];
    const plan = planInline(items, 100);
    expect(plan.inline).toEqual([items[0], items[1], items[3]]);
    expect(plan.over).toEqual([items[2]]);
    expect(plan.bytes).toBe(100);
  });
});

describe("the page", () => {
  it("takes the title block from the frontmatter, without repeating the first heading", () => {
    const fm = "title: QC report, batch 7\nsummary: One-sentence abstract.\nupdated: 2026-09-25\nstatus: draft";
    expect(titleBlock(fm, "QC report,  batch 7", "/ws/qc.md")).toEqual({
      title: "QC report, batch 7",
      heading: null,
      summary: "One-sentence abstract.",
      updated: "2026-09-25",
    });
    expect(titleBlock(fm, "Results", "/ws/qc.md").heading).toBe("QC report, batch 7");
    expect(titleBlock(null, "Results", "/ws/qc.md")).toEqual({ title: "Results", heading: null, summary: null, updated: null });
    expect(titleBlock(null, null, "/ws/qc.md").title).toBe("qc");
  });

  it("escapes the block and forbids loading and scripts", () => {
    const page = htmlPage({ title: "<x>", heading: "a & b", summary: null, updated: "today" }, "p{}", "<p>hi</p>");
    expect(page).toContain("<title>&lt;x&gt;</title>");
    expect(page).toContain('<h1 class="doc-title">a &amp; b</h1>');
    expect(page).toContain('<p class="doc-updated">Updated today</p>');
    expect(page).toContain("default-src 'none'; img-src data:");
    expect(page).not.toContain("<script");
  });
});
