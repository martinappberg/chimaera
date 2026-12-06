import { beforeEach, describe, expect, it, vi } from "vitest";
import { linkNotice, transferBlock, transferInto } from "./fileTransfer";
import { clearClip, copyFile, cutFile, fileClip, pasteInto } from "./fileClipboard.svelte";
import { fsCopyOp, fsMoveOp } from "./fsEvents";
import { reportFileNotice, reportUploadError } from "../net/uploads";
import { copyFileToOs } from "../shared/clipboard";

vi.mock("../shared/clipboard", () => ({ copyFileToOs: vi.fn(async () => true) }));
vi.mock("./fsEvents", () => ({ fsCopyOp: vi.fn(), fsMoveOp: vi.fn() }));
vi.mock("../net/uploads", () => ({
  reportUploadError: vi.fn(),
  reportFileNotice: vi.fn(),
  trackFileOp: async <T,>(_label: string, op: () => Promise<T>) => {
    try { return await op(); } catch { return null; }
  },
}));

beforeEach(() => { vi.clearAllMocks(); clearClip(); });

describe("file transfer destinations", () => {
  it("blocks self, descendant, and root-directory transfers without matching sibling prefixes", () => {
    const dir = { path: "/work/data", kind: "dir" } as const;
    for (const operation of ["copy", "move"] as const) {
      for (const to of ["/work/data", "/work/data/", "/work/data/sub"]) {
        expect(transferBlock(dir, to, operation)).not.toBeNull();
      }
      expect(transferBlock(dir, "/work/database", operation)).toBeNull();
      expect(transferBlock({ path: "/", kind: "dir" }, "/tmp", operation)).not.toBeNull();
    }
  });

  it("permits a same-folder copy while treating a move as a no-op", async () => {
    const source = { path: "/work/note.txt", kind: "file" } as const;
    expect(transferBlock(source, "/work/", "move")).toBe("Already in this folder");
    expect(transferBlock(source, "/work", "copy")).toBeNull();
    for (const dest of ["/work", "/work/"]) await transferInto(source, dest, "move");
    expect(fsMoveOp).not.toHaveBeenCalled();
    expect(reportUploadError).not.toHaveBeenCalled();
    vi.mocked(fsCopyOp).mockResolvedValue({ path: "/work/note copy.txt" });
    expect(await transferInto(source, "/work", "copy")).toBe("/work/note copy.txt");
    expect(fsCopyOp).toHaveBeenCalledWith(source.path, source.path, "unique");
  });

  it("moves directory paths with trailing slashes using the directory's name", async () => {
    vi.mocked(fsMoveOp).mockResolvedValue({ path: "/dest/data" });
    expect(await transferInto({ path: "/work/data/", kind: "dir" }, "/dest/", "move"))
      .toBe("/dest/data");
    expect(fsMoveOp).toHaveBeenCalledWith("/work/data", "/dest/data");
  });

  it("uses the move API without opting into collision replacement", async () => {
    vi.mocked(fsMoveOp).mockResolvedValue({ path: "/dest/note.txt" });
    expect(await transferInto({ path: "/note.txt", kind: "file" }, "/dest", "move"))
      .toBe("/dest/note.txt");
    expect(fsMoveOp).toHaveBeenCalledWith("/note.txt", "/dest/note.txt");
    expect(fsCopyOp).not.toHaveBeenCalled();
  });

  it("refuses a recursive transfer before calling the daemon", async () => {
    await transferInto({ path: "/work", kind: "dir" }, "/work/nested", "copy");
    expect(reportUploadError).toHaveBeenCalled();
    expect(fsCopyOp).not.toHaveBeenCalled();
  });
});

describe("clipboard transfer lifecycle", () => {
  it("offers a copy to the OS clipboard too, but never a pending cut", () => {
    cutFile("/work/figure.png", "file");
    expect(copyFileToOs).not.toHaveBeenCalled();
    copyFile("/work/figure.png", "file");
    expect(copyFileToOs).toHaveBeenCalledWith("/work/figure.png", "file");
  });

  it("keeps a newer clipboard selection when a previous move finishes", async () => {
    let finish!: (result: { path: string }) => void;
    vi.mocked(fsMoveOp).mockReturnValue(new Promise((resolve) => { finish = resolve; }));
    cutFile("/source/first", "file");
    const moving = pasteInto("/dest");
    copyFile("/source/second", "file");
    finish({ path: "/dest/first" });
    await moving;
    expect(fileClip()?.path).toBe("/source/second");
  });

  it("clears only a successful cut, keeping failed moves retryable", async () => {
    cutFile("/source/first", "file");
    vi.mocked(fsMoveOp).mockRejectedValueOnce(new Error("destination exists"));
    await pasteInto("/dest");
    expect(fileClip()?.path).toBe("/source/first");
    vi.mocked(fsMoveOp).mockResolvedValueOnce({ path: "/dest/first" });
    await pasteInto("/dest");
    expect(fileClip()).toBeNull();
  });
});

describe("file transfer on a Windows daemon's paths", () => {
  it("blocks self, descendant and drive-root transfers", () => {
    const dir = { path: "C:/work/data", kind: "dir" } as const;
    for (const to of ["C:/work/data", "C:/work/data/", "C:/work/data/sub"]) {
      expect(transferBlock(dir, to, "copy")).not.toBeNull();
    }
    expect(transferBlock(dir, "C:/work/database", "copy")).toBeNull();
    expect(transferBlock({ path: "C:/", kind: "dir" }, "D:/x", "copy")).not.toBeNull();
    expect(transferBlock({ path: "C:/note.txt", kind: "file" }, "C:/", "move")).toBe("Already in this folder");
  });

  it("joins the destination once, including at a drive root", async () => {
    vi.mocked(fsMoveOp).mockResolvedValue({ path: "D:/note.txt" });
    await transferInto({ path: "C:/work/note.txt", kind: "file" }, "D:/", "move");
    expect(fsMoveOp).toHaveBeenCalledWith("C:/work/note.txt", "D:/note.txt");
  });
});

describe("links a copy could not recreate", () => {
  const links = (over: Partial<Parameters<typeof linkNotice>[2] & object>) => ({
    copied_targets: 0,
    skipped: 0,
    copied_target_paths: [],
    skipped_paths: [],
    ...over,
  });

  it("says nothing when every link came across", () => {
    expect(linkNotice("data", "copy", undefined)).toBeNull();
    expect(linkNotice("data", "copy", links({}))).toBeNull();
  });

  it("names links left out and links copied as their targets", () => {
    const notice = linkNotice(
      "data",
      "copy",
      links({ skipped: 1, skipped_paths: ["outside"], copied_targets: 2, copied_target_paths: ["a.txt", "sub/b"] }),
    );
    expect(notice).toContain("Copied data");
    expect(notice).toContain("1 link left out (outside)");
    expect(notice).toContain("2 links are now a copy of their target (a.txt, sub/b)");
  });

  it("counts the names the daemon did not list", () => {
    const notice = linkNotice("data", "move", links({ copied_targets: 25, copied_target_paths: ["a", "b"] }));
    expect(notice).toContain("Moved data");
    expect(notice).toContain("(a, b and 23 more)");
  });

  it("surfaces the notice after a copy, never for a plain one", async () => {
    vi.mocked(fsCopyOp).mockResolvedValueOnce({ path: "/dest/data" });
    await transferInto({ path: "/work/data", kind: "dir" }, "/dest", "copy");
    expect(reportFileNotice).not.toHaveBeenCalled();
    vi.mocked(fsCopyOp).mockResolvedValueOnce({
      path: "/dest/data copy",
      links: links({ skipped: 1, skipped_paths: ["up"] }),
    });
    expect(await transferInto({ path: "/work/data", kind: "dir" }, "/dest", "copy")).toBe("/dest/data copy");
    expect(reportFileNotice).toHaveBeenCalledWith(expect.stringContaining("1 link left out (up)"));
  });
});
