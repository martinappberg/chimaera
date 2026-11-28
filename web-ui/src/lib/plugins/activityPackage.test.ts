import { describe, expect, it } from "vitest";
import { officeApp, packageWriteWords, shortHash } from "./activityPackage";

const OLD = "1a2b3c4d".padEnd(64, "0");
const NEW = "5e6f7a8b".padEnd(64, "f");

describe("packageWriteWords", () => {
  it("says what changed, in parts", () => {
    const w = packageWriteWords({
      kind: "package-write",
      ts: 1,
      path: "talks/a.pptx",
      old: OLD,
      new: NEW,
      source: null,
      parts: { replaced: 2, added: 1, removed: 0 },
      over_hold: null,
      note: "added slide 3",
    });
    expect(w).toEqual({ text: "Changed talks/a.pptx (3 parts)", note: "added slide 3", hashes: "1a2b3c4d → 5e6f7a8b" });
    expect(packageWriteWords({ kind: "package-write", ts: 1, path: "a.pptx", old: OLD, new: NEW, parts: { replaced: 1 } }).text).toBe(
      "Changed a.pptx (1 part)",
    );
  });

  it("says a file was created, from a template or a file", () => {
    expect(
      packageWriteWords({ kind: "package-write", ts: 1, path: "decks/new.pptx", old: null, new: NEW, source: "output:themes/x.potx" }),
    ).toEqual({ text: "Created decks/new.pptx from a template", note: null, hashes: "new 5e6f7a8b" });
    expect(
      packageWriteWords({ kind: "package-write", ts: 1, path: "decks/new.pptx", old: null, new: NEW, source: "decks/t.pptx" }).text,
    ).toBe("Created decks/new.pptx from decks/t.pptx");
    expect(
      packageWriteWords({ kind: "package-write", ts: 1, path: "a.pptx", old: OLD, new: NEW, source: "b.pptx", parts: { added: 2 } }).text,
    ).toBe("Rewrote a.pptx from b.pptx (2 parts)");
  });

  it("says when it was written over a file a person had open", () => {
    const base = { kind: "package-write", ts: 1, old: OLD, new: NEW, parts: { replaced: 1 } };
    expect(packageWriteWords({ ...base, path: "a.pptx", over_hold: "office" }).text).toBe(
      "Changed a.pptx (1 part) while it was open in PowerPoint",
    );
    expect(packageWriteWords({ ...base, path: "r.docx", over_hold: "app" }).text).toBe(
      "Changed r.docx (1 part) while it was open in Word on another computer",
    );
    expect(packageWriteWords({ ...base, path: "t.xlsx", over_hold: "office" }).text).toBe(
      "Changed t.xlsx (1 part) while it was open in Excel",
    );
  });

  it("tolerates a partial or future entry", () => {
    expect(packageWriteWords({ kind: "package-write", ts: 1 })).toEqual({ text: "Created a file", note: null, hashes: null });
    expect(packageWriteWords({ kind: "package-write", ts: 1, path: "a.pptx", old: OLD, new: 7, note: "  " }).hashes).toBeNull();
  });
});

describe("helpers", () => {
  it("names the app and shortens a hash", () => {
    expect(officeApp("x/y.POTX")).toBe("PowerPoint");
    expect(officeApp("y.zip")).toBe("an office app");
    expect(shortHash(NEW.toUpperCase())).toBe("5e6f7a8b");
    expect(shortHash("nope")).toBe("");
  });
});
