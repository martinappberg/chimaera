import { describe, expect, it } from "vitest";
import {
  extractFileRefs,
  FILE_REF_MAX_BYTES,
  findFileRef,
  parseFileRef,
  quotedMentionBody,
  quotedMentions,
  resolveBases,
  straightenQuotedMentions,
  type FileRef,
} from "./fileRef";
import fixture from "./fileRefs.fixture.json";

interface Expected {
  path: string;
  line?: number;
  col?: number;
  endLine?: number;
  at?: FileRef["at"];
}

/** The parse, as the fixture spells it (absent fields omitted). */
function shape(ref: FileRef): Expected {
  const out: Expected = { path: ref.path };
  if (ref.line !== undefined) out.line = ref.line;
  if (ref.col !== undefined) out.col = ref.col;
  if (ref.endLine !== undefined) out.endLine = ref.endLine;
  if (ref.at !== undefined) out.at = ref.at;
  return out;
}

describe("fileRefs.fixture.json: one reference", () => {
  it("has a realistic spread", () => {
    expect(fixture.refs.length + fixture.text.length).toBeGreaterThanOrEqual(60);
    for (const style of ["claude", "codex", "gemini"]) {
      expect(fixture.refs.some((c) => c.style === style)).toBe(true);
      expect(fixture.text.some((c) => c.style === style)).toBe(true);
    }
  });
  for (const c of fixture.refs) {
    const flags = [c.delimited === true ? "delimited" : "", c.bare === true ? "bare" : ""].filter(Boolean);
    it(`${c.style}: ${JSON.stringify(c.input)}${flags.length > 0 ? ` (${flags.join(", ")})` : ""}`, () => {
      const ref = parseFileRef(c.input, { delimited: c.delimited === true, bare: c.bare === true });
      expect(ref === null ? null : shape(ref)).toEqual(c.expect);
    });
  }
});

describe("fileRefs.fixture.json: references in text", () => {
  for (const c of fixture.text) {
    it(`${c.style}: ${JSON.stringify(c.input)}`, () => {
      const found = extractFileRefs(c.input).map((f) => ({
        text: c.input.slice(f.start, f.end),
        ...shape(f.ref),
      }));
      expect(found).toEqual(c.expect);
    });
  }
});

describe("findFileRef offsets", () => {
  it("underlines the reference, not its wrappers or punctuation", () => {
    const t = '("src/x.rs:12").';
    const f = findFileRef(t);
    expect(f).not.toBeNull();
    expect(t.slice(f!.start, f!.end)).toBe("src/x.rs:12");
  });
  it("keeps grep's content out of the link", () => {
    const t = "src/x.rs:12:3:let x = 1;";
    const f = findFileRef(t.split(" ")[0]);
    expect(t.slice(f!.start, f!.end)).toBe("src/x.rs:12:3");
    expect(shape(f!.ref)).toEqual({ path: "src/x.rs", line: 12, col: 3 });
  });
  it("covers a mention's @ and a URL's scheme", () => {
    expect(findFileRef("@src/x.ts")).toMatchObject({ start: 0, end: 9 });
    const url = "file:///tmp/x.log";
    expect(findFileRef(url)).toMatchObject({ start: 0, end: url.length });
  });
});

describe("a deck's slide in prose", () => {
  it("keeps the id form and the click with the reference", () => {
    const t = "see talks/deck.pptx#slide=id:257&click=2, then talks/deck.pptx#slide=3.";
    expect(extractFileRefs(t).map((f) => [t.slice(f.start, f.end), f.ref.path, f.ref.at])).toEqual([
      ["talks/deck.pptx#slide=id:257&click=2", "talks/deck.pptx", { slideId: 257, click: 2 }],
      ["talks/deck.pptx#slide=3", "talks/deck.pptx", { slide: 3 }],
    ]);
  });
});

describe("quoted mentions", () => {
  it("never offers claude's agent mention, even to the terminal's bare hover", () => {
    expect(extractFileRefs('> @"code-reviewer (agent)"', { bare: true })).toEqual([]);
    expect(extractFileRefs('> @"raw data"', { bare: true }).map((f) => f.ref.path)).toEqual(["raw data"]);
  });
  it("offers nothing from inside one that is not a path, and its neighbours keep their spans", () => {
    expect(extractFileRefs('@"a b.rs:12" is broken')).toEqual([]);
    const t = 'src/a.ts @"a b.rs:12" src/b.ts:4';
    expect(extractFileRefs(t).map((f) => [t.slice(f.start, f.end), f.ref.path])).toEqual([
      ["src/a.ts", "src/a.ts"],
      ["src/b.ts:4", "src/b.ts"],
    ]);
  });
});

describe("quoted mentions smart quotes rewrote", () => {
  // macOS smart quotes in the native app's web view curl the closing quote
  // of a dropped mention once the user types on past it.
  const shot = "/Users/me/Desktop/Screenshot 2026-12-04 at 22.49.59.png";
  const spans = (t: string) => extractFileRefs(t).map((f) => [t.slice(f.start, f.end), f.ref.path]);

  it("reads a curled closing quote as the mention's end", () => {
    const t = `@"${shot}” also an image`;
    expect(spans(t)).toEqual([[`@"${shot}”`, shot]]);
  });
  it("reads curled opening quotes too, either way round", () => {
    expect(spans(`see @“${shot}” now`)).toEqual([[`@“${shot}”`, shot]]);
    expect(spans(`see @”${shot}” now`)).toEqual([[`@”${shot}”`, shot]]);
  });
  it("keeps a typographic pair inside a name, closed by either quote", () => {
    const name = "my “best” plot.png";
    expect(spans(`@"${name}" and more`)).toEqual([[`@"${name}"`, name]]);
    expect(spans(`@"${name}” and more`)).toEqual([[`@"${name}”`, name]]);
  });
  it("is not swallowed by straight quotes later in the sentence", () => {
    const t = `@"${shot}” said "hi" there`;
    expect(spans(t)).toEqual([[`@"${shot}”`, shot]]);
  });
  it("reads two in a row, the first straight and the second curled", () => {
    const a = "/Users/me/Desktop/Screenshot 2026-12-04 at 22.49.52.png";
    const t = `@"${a}" @"${shot}” also`;
    expect(spans(t).map((s) => s[1])).toEqual([a, shot]);
  });
  it("handles names with parentheses, unicode and a narrow no-break space", () => {
    for (const name of [
      "/Users/me/Desktop/Screenshot 2026-12-04 at 10.49.59\u202fPM.png",
      "/Users/me/Desktop/Screenshot 2026-12-04 at 22.49.59 (2).png",
      "/Users/me/Desktop/Skärmavbild 2026-12-04 kl. 22.49.59.png",
    ]) {
      expect(spans(`@"${name}” x`)).toEqual([[`@"${name}”`, name]]);
    }
  });
  it("keeps a typographic quote that is part of the name", () => {
    // Swedish quotes ”like this”: the mention was written whole, so its own
    // straight quote closes it.
    for (const name of ["/Users/me/Offert ”Lund”.pdf", "/a/it’s ”x.png", "/Users/me/Offert ”Lund” final.pdf"]) {
      expect(spans(`@"${name}" thanks`)).toEqual([[`@"${name}"`, name]]);
      expect(straightenQuotedMentions(`@"${name}" thanks`)).toBe(`@"${name}" thanks`);
    }
  });
  it("closes a curled mention before sentence punctuation, and a folder before later quotes", () => {
    expect(spans(`see @"${shot}”, then`)).toEqual([[`@"${shot}”`, shot]]);
    expect(spans(`(see @"${shot}”).`)).toEqual([[`@"${shot}”`, shot]]);
    expect(spans(`@"/a/My Folder” and "this" too`)).toEqual([[`@"/a/My Folder”`, "/a/My Folder"]]);
    expect(spans(`@"/a/My Folder” and @"/b/c d.txt"`).map((s) => s[1])).toEqual(["/a/My Folder", "/b/c d.txt"]);
  });
  it("stays quick on a long line of mentions that never close", () => {
    for (const unit of ["@“x ", '@"x ', "@“x “y ”"]) {
      const long = unit.repeat(60_000);
      const started = performance.now();
      quotedMentions(long);
      // Linear in practice: a scan to the end of the line per opener took seconds.
      expect(performance.now() - started).toBeLessThan(1500);
    }
  });
  it("still needs a lead and a closing quote on the same line", () => {
    expect(spans(`x@"${shot}”`).map((s) => s[1])).not.toContain(shot);
    expect(spans(`@"${shot}\nmore”`).map((s) => s[1])).not.toContain(shot);
  });
  it("gives the body of a whole quoted mention, straight or curled", () => {
    expect(quotedMentionBody('@"a b.png"')).toBe("a b.png");
    expect(quotedMentionBody("@\"a b.png”")).toBe("a b.png");
    expect(quotedMentionBody("@“a b.png”")).toBe("a b.png");
    expect(quotedMentionBody("@a.png")).toBeNull();
    expect(quotedMentionBody('@"a b.png" x')).toBeNull();
  });
});

describe("straightenQuotedMentions", () => {
  const shot = "/Users/me/Desktop/Screenshot 2026-12-04 at 22.49.59.png";
  it("puts claude's straight quotes back on a curled mention", () => {
    expect(straightenQuotedMentions(`@"${shot}” also an image`)).toBe(`@"${shot}" also an image`);
    expect(straightenQuotedMentions(`look @“${shot}”.`)).toBe(`look @"${shot}".`);
    expect(straightenQuotedMentions(`@"${shot}” and @"b c.txt”`)).toBe(`@"${shot}" and @"b c.txt"`);
  });
  it("keeps a curly pair inside the name", () => {
    expect(straightenQuotedMentions("@\"my “best” plot.png” x")).toBe('@"my “best” plot.png" x');
  });
  it("leaves straight mentions, plain text and curly-quoted prose alone", () => {
    for (const t of [`@"${shot}" fine`, "no mention here", "ask @“John” about it", "mail “hi”"]) {
      expect(straightenQuotedMentions(t)).toBe(t);
    }
  });
  it("fixes a straight-opened agent mention too: the opener says it was written as one", () => {
    expect(straightenQuotedMentions("@\"reviewer (agent)” go")).toBe('@"reviewer (agent)" go');
  });
});

describe("length ceiling", () => {
  it("admits a path up to the daemon's byte cap", () => {
    const long = `${"a/".repeat(509)}x.md`; // 1022 bytes
    expect(parseFileRef(long)?.path).toBe(long);
  });
  it("rejects one past it, counting UTF-8 bytes", () => {
    const seg = "é".repeat(100); // 200 bytes
    const long = `${`${seg}/`.repeat(6)}x.md`;
    expect(new TextEncoder().encode(long).length).toBeGreaterThan(FILE_REF_MAX_BYTES);
    expect(parseFileRef(long)).toBeNull();
  });
});

describe("resolveBases", () => {
  it("needs one base for an absolute path, on either host", () => {
    const ctx = { cwd: "/w/sub", spawnCwd: "/w", root: "/w", workspaceId: "ws" };
    expect(resolveBases(ctx, "/abs/x.rs")).toEqual(["/w/sub"]);
    expect(resolveBases(ctx, "~/x.rs")).toEqual(["/w/sub"]);
    expect(resolveBases(ctx, "./x.rs")).toEqual(["/w/sub", "/w"]);
    expect(resolveBases(ctx, "x.rs")).toEqual(["/w/sub", "/w"]);
    const win = { cwd: "C:/w/sub", spawnCwd: "C:/w", root: "C:/w", workspaceId: "ws" };
    expect(resolveBases(win, "C:/abs/x.rs")).toEqual(["C:/w/sub"]);
    expect(resolveBases(win, "./x.rs")).toEqual(["C:/w/sub", "C:/w"]);
    expect(resolveBases(win, "x.rs")).toEqual(["C:/w/sub", "C:/w"]);
    expect(resolveBases({ cwd: null, root: "//srv/share/w", workspaceId: null }, "x.rs")).toEqual(["//srv/share/w"]);
  });

  it("sends a UNC path with the whole ladder (the daemon trusts those servers)", () => {
    const win = { cwd: "C:/w/sub", spawnCwd: "C:/w/sub", root: "//fs/share/w", workspaceId: "ws" };
    expect(resolveBases(win, "//fs/share/w/x.rs")).toEqual(["C:/w/sub", "//fs/share/w"]);
  });
});

describe("UNC paths", () => {
  const unc = (s: string) => parseFileRef(s, { native: false, unc: true });

  it("are candidates only when the caller asks", () => {
    expect(parseFileRef("//srv/share/x.rs")).toBeNull();
    expect(unc("//srv/share/x.rs")).toEqual({ path: "//srv/share/x.rs" });
    expect(unc("//srv/share/src/x.rs:12")).toEqual({ path: "//srv/share/src/x.rs", line: 12 });
    expect(unc("//srv/share")).toEqual({ path: "//srv/share" });
  });

  it("keep a share's or server's $ and refuse one anywhere else", () => {
    expect(unc("//srv/C$/x.rs")?.path).toBe("//srv/C$/x.rs");
    expect(unc("//wsl$/Ubuntu/home/me")?.path).toBe("//wsl$/Ubuntu/home/me");
    expect(unc("//srv/share/$HOME/x.rs")).toBeNull();
  });

  it("never admit a device namespace or a comment", () => {
    expect(unc("//./pipe/chimaera")).toBeNull();
    expect(unc("//?/C:/x.rs")).toBeNull();
    expect(unc("//?/UNC/srv/share")).toBeNull();
    expect(unc("//comment")).toBeNull();
    expect(unc("//")).toBeNull();
    expect(unc("//srv/share:x/y")).toBeNull();
  });
});
