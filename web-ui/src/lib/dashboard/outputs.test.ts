import { describe, expect, it } from "vitest";
import type { TimelineEntry } from "../workspace/timeline.svelte";
import { evidencePath, parseEntry } from "../workspace/timeline.svelte";
import {
  OUTPUTS_PREF_MAX,
  deriveOutputs,
  gridColumns,
  outputName,
  readOutputPrefs,
  removeOutput,
  toggleKeep,
  writeOutputPrefs,
  arrangeOutputs,
  pickHeadline,
  type OutputPrefs,
  type PrefStorage,
} from "./outputs";

function ep(seq: number, outputs: string[], sid = "s1", name = "chat"): TimelineEntry {
  return {
    seq,
    ts: seq * 1000,
    kind: "episode",
    sid,
    name,
    evidence: { files: [], files_n: 0, tools: 0, outputs },
  };
}

const none = { keep: [], remove: [] };

describe("deriveOutputs", () => {
  it("lists distinct paths newest first; the newest episode wins", () => {
    const tiles = deriveOutputs([ep(1, ["a.png", "b.pdf"]), ep(3, ["a.png"], "s2", "other"), ep(2, ["c.html"])], none);
    expect(tiles.map((t) => t.path)).toEqual(["a.png", "c.html", "b.pdf"]);
    expect(tiles[0]).toMatchObject({ seq: 3, sid: "s2", name: "other", kept: false });
  });

  it("drops removed paths and skips entries without outputs", () => {
    const entries: TimelineEntry[] = [ep(1, ["a.png", "b.pdf"]), { seq: 2, ts: 2, kind: "command" }];
    expect(deriveOutputs(entries, { keep: [], remove: [{ path: "a.png", at: 1000 }] }).map((t) => t.path)).toEqual(["b.pdf"]);
  });

  it("brings a removed path back when a later episode produces it again", () => {
    const remove = [{ path: "a.png", at: 2000 }];
    // The removed version (ts 2000) and an older one stay hidden …
    expect(deriveOutputs([ep(1, ["a.png"]), ep(2, ["a.png"])], { keep: [], remove })).toEqual([]);
    // … a newer one is new information.
    const back = deriveOutputs([ep(2, ["a.png"]), ep(3, ["a.png"], "s9", "rerun")], { keep: [], remove });
    expect(back.map((t) => [t.path, t.seq, t.name])).toEqual([["a.png", 3, "rerun"]]);
  });

  it("lists kept paths first, including ones that rotated out", () => {
    const tiles = deriveOutputs([ep(5, ["new.png"]), ep(4, ["k1.png"])], { keep: ["gone.pdf", "k1.png"], remove: [] });
    expect(tiles.map((t) => [t.path, t.kept, t.seq])).toEqual([
      ["k1.png", true, 4],
      ["gone.pdf", true, null],
      ["new.png", false, 5],
    ]);
  });

  it("caps the grid", () => {
    const many = Array.from({ length: 15 }, (_, i) => ep(i + 1, [`f${i}.png`]));
    const tiles = deriveOutputs(many, none);
    expect(tiles).toHaveLength(9);
    expect(tiles[0].path).toBe("f14.png");
  });
});

describe("absolute outputs (a chat in a worktree outside the root)", () => {
  const abs = "/Users/me/.chimaera/worktrees/ws-1/fix/figures/umap.png";

  it("lists them beside relative ones, keyed on the path as written", () => {
    const tiles = deriveOutputs([ep(1, ["figures/umap.png"]), ep(2, [abs])], none);
    expect(tiles.map((t) => t.path)).toEqual([abs, "figures/umap.png"]);
    expect(outputName(abs)).toBe("umap.png");
  });

  it("keeps and removes them by that path", () => {
    const kept = toggleKeep(none, abs);
    expect(deriveOutputs([], kept).map((t) => [t.path, t.kept])).toEqual([[abs, true]]);
    const gone = removeOutput(kept, abs, 2000);
    expect(deriveOutputs([ep(2, [abs])], gone)).toEqual([]);
    expect(deriveOutputs([ep(3, [abs])], gone).map((t) => t.path)).toEqual([abs]);
  });

  it("resolves relative paths against the root and leaves absolute ones alone", () => {
    expect(evidencePath("/w", "figures/a.png")).toBe("/w/figures/a.png");
    expect(evidencePath("/w", abs)).toBe(abs);
    expect(evidencePath(null, "figures/a.png")).toBe("figures/a.png");
    // A Windows daemon's paths: a drive path is absolute as it is.
    expect(evidencePath("C:/w", "figures/a.png")).toBe("C:/w/figures/a.png");
    expect(evidencePath("C:/w", "D:/out/a.png")).toBe("D:/out/a.png");
  });
});

describe("keep and remove", () => {
  it("toggles keep and un-removes", () => {
    const kept = toggleKeep({ keep: [], remove: [{ path: "a", at: 5 }] }, "a");
    expect(kept).toEqual({ keep: ["a"], remove: [] });
    expect(toggleKeep(kept, "a")).toEqual({ keep: [], remove: [] });
  });

  it("remove takes a path out of the kept set", () => {
    expect(removeOutput({ keep: ["a", "b"], remove: [] }, "a", 7)).toEqual({ keep: ["b"], remove: [{ path: "a", at: 7 }] });
    // Removing again replaces the stamp.
    expect(removeOutput({ keep: [], remove: [{ path: "a", at: 7 }] }, "a", 9).remove).toEqual([{ path: "a", at: 9 }]);
  });

  it("bounds each list, dropping the oldest", () => {
    let p: OutputPrefs = { keep: [], remove: [] };
    for (let i = 0; i < OUTPUTS_PREF_MAX + 5; i++) p = removeOutput(p, `f${i}`, i);
    expect(p.remove).toHaveLength(OUTPUTS_PREF_MAX);
    expect(p.remove[0]).toEqual({ path: "f5", at: 5 });
  });
});

describe("prefs storage", () => {
  function mem(): PrefStorage & { data: Map<string, string> } {
    const data = new Map<string, string>();
    return { data, getItem: (k) => data.get(k) ?? null, setItem: (k, v) => void data.set(k, v) };
  }

  it("round-trips per workspace", () => {
    const s = mem();
    writeOutputPrefs("w1", { keep: ["a"], remove: [{ path: "b", at: 3 }] }, s);
    expect(readOutputPrefs("w1", s)).toEqual({ keep: ["a"], remove: [{ path: "b", at: 3 }] });
    expect(readOutputPrefs("w2", s)).toEqual({ keep: [], remove: [] });
    expect([...s.data.keys()]).toEqual(["chimaera.dashboard.outputs.w1"]);
  });

  it("reads each path once, whatever was stored", () => {
    const s = mem();
    s.data.set(
      "chimaera.dashboard.outputs.w1",
      JSON.stringify({
        keep: ["a.png", "b.png", "a.png"],
        remove: [
          { path: "c.png", at: 1 },
          { path: "c.png", at: 9 },
        ],
      }),
    );
    const prefs = readOutputPrefs("w1", s);
    expect(prefs).toEqual({ keep: ["b.png", "a.png"], remove: [{ path: "c.png", at: 9 }] });
    // So the tiles' keys stay unique.
    const tiles = deriveOutputs([], prefs);
    expect(new Set(tiles.map((t) => t.path)).size).toBe(tiles.length);
    expect(tiles.map((t) => t.path)).toEqual(["a.png", "b.png"]);
  });

  it("survives garbage and a throwing store", () => {
    const s = mem();
    s.data.set("chimaera.dashboard.outputs.w1", "{not json");
    expect(readOutputPrefs("w1", s)).toEqual({ keep: [], remove: [] });
    s.data.set("chimaera.dashboard.outputs.w1", JSON.stringify({ keep: [1, "a", ""], remove: "x" }));
    expect(readOutputPrefs("w1", s)).toEqual({ keep: ["a"], remove: [] });
    s.data.set(
      "chimaera.dashboard.outputs.w1",
      JSON.stringify({ keep: [], remove: ["plain", { path: "ok", at: 4 }, { path: "", at: 1 }, { path: "x" }, null] }),
    );
    expect(readOutputPrefs("w1", s).remove).toEqual([{ path: "ok", at: 4 }]);
    const bad: PrefStorage = {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("denied");
      },
    };
    expect(readOutputPrefs("w1", bad)).toEqual({ keep: [], remove: [] });
    expect(() => writeOutputPrefs("w1", { keep: [], remove: [] }, bad)).not.toThrow();
  });
});

describe("parseEntry outputs", () => {
  it("keeps only strings, at most 12", () => {
    const raw = {
      seq: 1,
      ts: 1,
      kind: "episode",
      evidence: { files: [], files_n: 0, tools: 0, outputs: ["a.png", 3, "", ...Array.from({ length: 20 }, (_, i) => `f${i}`)] },
    };
    const e = parseEntry(raw);
    expect(e?.evidence?.outputs?.[0]).toBe("a.png");
    expect(e?.evidence?.outputs).toHaveLength(12);
  });

  it("leaves rows without outputs alone", () => {
    const raw = { seq: 1, ts: 1, kind: "episode", evidence: { files: [], files_n: 0, tools: 0 } };
    expect(parseEntry(raw)?.evidence?.outputs).toBeUndefined();
  });
});

describe("gridColumns", () => {
  it("mirrors auto-fill", () => {
    expect(gridColumns(600, 180, 12)).toBe(3);
    expect(gridColumns(372, 180, 12)).toBe(2);
    expect(gridColumns(100, 180, 12)).toBe(1);
    expect(gridColumns(0, 180, 12)).toBe(1);
  });
});

describe("the headline", () => {
  const isPicture = (p: string) => p.endsWith(".png");
  function shown(seq: number, outputs: string[], shownList: { path: string; caption?: string }[]): TimelineEntry {
    const e = ep(seq, outputs);
    e.evidence = { ...e.evidence!, shown: shownList };
    return e;
  }

  it("carries whether a tile was shown and its newest caption", () => {
    const tiles = deriveOutputs(
      [shown(1, ["a.png"], [{ path: "a.png", caption: "old" }]), shown(2, ["b.png"], [{ path: "a.png", caption: "UMAP after Harmony" }])],
      none,
    );
    const a = tiles.find((t) => t.path === "a.png")!;
    expect([a.shown, a.caption]).toEqual([true, "UMAP after Harmony"]);
    const b = tiles.find((t) => t.path === "b.png")!;
    expect([b.shown, b.caption]).toEqual([false, null]);
  });

  it("is the most recently kept picture, over a shown one and the newest", () => {
    const entries = [ep(1, ["kept.png", "old-kept.png"]), shown(2, ["shown.png"], [{ path: "shown.png" }]), ep(3, ["newest.png"])];
    const prefs = { keep: ["kept.png", "old-kept.png"].reverse(), remove: [] };
    // keep is oldest first: "kept.png" was kept last.
    const tiles = deriveOutputs(entries, prefs);
    expect(pickHeadline(tiles, prefs.keep, isPicture)?.path).toBe("kept.png");
  });

  it("is the newest shown picture when nothing is kept, else the newest picture", () => {
    const tiles = deriveOutputs([shown(1, ["s1.png"], [{ path: "s1.png" }]), shown(2, ["s2.png"], [{ path: "s2.png" }]), ep(3, ["n.png"])], none);
    expect(pickHeadline(tiles, [], isPicture)?.path).toBe("s2.png");
    const plain = deriveOutputs([ep(1, ["a.png"]), ep(2, ["b.png"])], none);
    expect(pickHeadline(plain, [], isPicture)?.path).toBe("b.png");
  });

  it("is never a non-picture, even kept or shown", () => {
    const entries = [ep(1, ["pic.png"]), shown(2, ["report.pdf"], [{ path: "report.pdf", caption: "Report" }])];
    const prefs = { keep: ["report.pdf"], remove: [] };
    expect(pickHeadline(deriveOutputs(entries, prefs), prefs.keep, isPicture)?.path).toBe("pic.png");
  });

  it("is absent without pictures", () => {
    expect(pickHeadline(deriveOutputs([ep(1, ["a.pdf", "b.tsv"])], none), [], isPicture)).toBeNull();
  });

  it("goes first; the rest keep their order", () => {
    const tiles = deriveOutputs([ep(1, ["old.png"]), ep(2, ["t.tsv"]), ep(3, ["p.pdf"])], none);
    expect(tiles.map((t) => t.path)).toEqual(["p.pdf", "t.tsv", "old.png"]);
    const arranged = arrangeOutputs(tiles, pickHeadline(tiles, [], isPicture));
    expect(arranged.map((t) => t.path)).toEqual(["old.png", "p.pdf", "t.tsv"]);
    expect(arrangeOutputs(tiles, null).map((t) => t.path)).toEqual(["p.pdf", "t.tsv", "old.png"]);
  });
});

describe("parseShown", () => {
  it("keeps paths with string captions, tolerantly", () => {
    const e = parseEntry({
      seq: 1,
      ts: 1,
      kind: "episode",
      evidence: { files: [], files_n: 0, tools: 0, shown: [{ path: "a.png", caption: " UMAP " }, "b.png", { path: 3 }, { caption: "x" }, null, { path: "c.png", caption: 4 }] },
    });
    expect(e?.evidence?.shown).toEqual([{ path: "a.png", caption: "UMAP" }, { path: "b.png" }, { path: "c.png" }]);
  });
});
