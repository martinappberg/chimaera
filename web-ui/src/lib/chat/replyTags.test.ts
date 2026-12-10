import { describe, expect, it } from "vitest";
import { draftWithInsert } from "./composer";
import { adoptTags, openItemTag, quoteTag, replyTagKind, sentShownText, sentTagSegments, tagLines } from "./replyTags";
import { expandUploadMentions, renameTags, settleEdit, snapRange, tagTypingTarget, tokenSpans, withoutTag, type UploadTokens } from "./uploadTokens";

const batch = openItemTag({ question: "Which batch correction?", pick: "Harmony" });
const cells = openItemTag({ question: "Drop the 212 low-quality cells?", pick: "Dropping them" });
const passage = "Batches 1 and 2 still separate by donor after normalization";
const quote = quoteTag(passage)!;

function tokensWith(...tags: { short: string; whole: string }[]): UploadTokens {
  const tokens: UploadTokens = new Map();
  adoptTags(tags, tokens);
  return tokens;
}

describe("tag shapes", () => {
  it("an open item reads as its question and sends what the agent went with", () => {
    expect(batch).toEqual({
      short: "◇ Which batch correction?",
      whole: "> Which batch correction? (you recommended: Harmony)",
    });
    expect(openItemTag({ question: "Keep it?", pick: "" }).whole).toBe("> Keep it?");
    // Settled: what it went with only when it said so.
    expect(openItemTag({ question: "Drop them?", pick: "Dropping them", settled: "decided" }).whole).toBe(
      "> Drop them? (you went with: Dropping them)",
    );
    expect(openItemTag({ question: "Drop them?", pick: "Dropping them", settled: "dropped" }).whole).toBe(
      "> Drop them? (you closed it; you had recommended: Dropping them)",
    );
    expect(replyTagKind(batch.short)).toBe("open");
  });

  it("a passage reads as its first words and sends the whole blockquote", () => {
    expect(quote.short).toBe("“Batches 1 and 2 still separate by donor…");
    expect(quote.whole).toBe(`> ${passage}`);
    expect(replyTagKind(quote.short)).toBe("quote");
    expect(quoteTag("short one")).toEqual({ short: "“short one”", whole: "> short one" });
    expect(quoteTag("line one\n\n\nline two")!.whole).toBe("> line one\n>\n> line two");
    expect(quoteTag("   \n ")).toBeNull();
    expect(replyTagKind("@plot.png")).toBeNull();
  });

  it("tells apart two tags that read alike, without touching any text", () => {
    const tokens: UploadTokens = new Map();
    const other = openItemTag({ question: "Which batch correction?", pick: "scVI" });
    // Two items with the same question: each its own short form, each its own text.
    const finals = adoptTags([batch, other], tokens);
    expect(finals).toEqual(["◇ Which batch correction?", "◇ Which batch correction? (2)"]);
    expect(tagLines(finals, "ok")).toBe("◇ Which batch correction? ok\n◇ Which batch correction? (2) ");
    expect(expandUploadMentions(tagLines(finals, "ok"), tokens)).toBe(`${batch.whole}\n\nok\n${other.whole}`);
    // The same tag again is the same short form.
    expect(adoptTags([batch], tokens)).toEqual([batch.short]);
  });

  it("renames only the tag spans of a carried draft, never the words", () => {
    const longer = openItemTag({ question: "Which batch correction? (2)", pick: "x" });
    const tokens: UploadTokens = new Map([[batch.short, "something else"]]);
    const tags = [batch, longer];
    const finals = adoptTags(tags, tokens);
    expect(finals[0]).toBe("◇ Which batch correction? (2)");
    // The user's own words mention the question; only the tag moves.
    const draft = `${batch.short} Which batch correction? is what you asked\n${longer.short} fine`;
    const renamed = renameTags(draft, tags, finals);
    expect(renamed.endsWith(`is what you asked\n${finals[1]} fine`)).toBe(true);
    expect(renamed.startsWith(`${finals[0]} Which batch correction? is`)).toBe(true);
  });
});

describe("tags in a draft", () => {
  const tokens = tokensWith(batch, cells, quote);

  it("are found wherever they sit, several to a draft", () => {
    const draft = `${batch.short} Use scVI.\n${cells.short} Yes.\nalso ${quote.short} before or after?`;
    expect(tokenSpans(draft, tokens).map((s) => s.token)).toEqual([batch.short, cells.short, quote.short]);
  });

  it("are one unit for the caret and for a deletion", () => {
    const draft = `${batch.short} ok`;
    // Inside a tag the caret always goes after it, never to its front.
    expect(snapRange(tokenSpans(draft, tokens), 5, 5)).toEqual([batch.short.length, batch.short.length]);
    expect(snapRange(tokenSpans(draft, tokens), 1, 1)).toEqual([batch.short.length, batch.short.length]);
    expect(snapRange(tokenSpans(draft, tokens), 20, 20)).toEqual([batch.short.length, batch.short.length]);
    // Backspace that cut into it took the whole tag.
    const cut = `${batch.short.slice(0, -1)} ok`;
    expect(settleEdit(draft, cut, batch.short.length - 1, tokens)?.text).toBe(" ok");
  });

  it("typed text never sticks to a tag's front: at or inside a tag it goes after it", () => {
    const draft = `Use scVI.\n${cells.short} \n${batch.short}`;
    const line2 = draft.indexOf(cells.short);
    // At the tag's first character (an ArrowDown landed there): past the
    // tag and its space.
    expect(tagTypingTarget(draft, line2, tokens)).toEqual({ at: line2 + cells.short.length + 1, space: false });
    // Inside it, the same.
    expect(tagTypingTarget(draft, line2 + 5, tokens)).toEqual({ at: line2 + cells.short.length + 1, space: false });
    // A tag at the very end, no space after it yet: a space first.
    const last = draft.indexOf(batch.short);
    expect(tagTypingTarget(draft, last + 2, tokens)).toEqual({ at: draft.length, space: true });
    // Right after a tag, or in plain text: typing goes where the caret is.
    expect(tagTypingTarget(draft, line2 + cells.short.length, tokens)).toBeNull();
    expect(tagTypingTarget(draft, 3, tokens)).toBeNull();
  });

  it("expand at the start of a line, a blank line, then the user's words", () => {
    expect(expandUploadMentions(`${batch.short} Use scVI, we have the GPU.`, tokens)).toBe(
      "> Which batch correction? (you recommended: Harmony)\n\nUse scVI, we have the GPU.",
    );
  });

  it("a quote tag mid-line: its blockquote on lines of its own, a blank line after it", () => {
    expect(expandUploadMentions(`About this ${quote.short} is that before filtering?`, tokens)).toBe(
      `About this\n> ${passage}\n\nis that before filtering?`,
    );
  });

  it("expand last, with nothing after", () => {
    expect(expandUploadMentions(`Agreed.\n${cells.short} `, tokens)).toBe(
      "Agreed.\n> Drop the 212 low-quality cells? (you recommended: Dropping them)",
    );
    expect(expandUploadMentions(cells.short, tokens)).toBe(cells.whole);
  });

  it("several tags, each answered, a blank line after each", () => {
    const draft = `${batch.short} Use scVI.\n${cells.short} Yes, drop them.\n${quote.short} Before or after filtering?`;
    expect(expandUploadMentions(draft, tokens)).toBe(
      [batch.whole, "", "Use scVI.", cells.whole, "", "Yes, drop them.", `> ${passage}`, "", "Before or after filtering?"].join("\n"),
    );
    // Two tags on one line, or with nothing between them.
    expect(expandUploadMentions(`${batch.short} ${cells.short} both fine`, tokens)).toBe(
      `${batch.whole}\n\n${cells.whole}\n\nboth fine`,
    );
    expect(expandUploadMentions(`${batch.short} \n${cells.short} `, tokens)).toBe(`${batch.whole}\n\n${cells.whole}`);
  });

  it("leave an @ mention after a tag on a line of its own", () => {
    const withFile: UploadTokens = new Map(tokens);
    withFile.set("@plot.png", "@/u/.chimaera/uploads/s-1/plot.png");
    expect(expandUploadMentions(`${batch.short} @plot.png`, withFile)).toBe(`${batch.whole}\n\n@/u/.chimaera/uploads/s-1/plot.png`);
  });

  it("an edited or orphaned short form is sent as the text it shows", () => {
    // Its question edited: no longer a tag.
    expect(expandUploadMentions("◇ Which batch correction?! fine", tokens)).toBe("◇ Which batch correction?! fine");
    // Typed by hand in a draft that never had the tag.
    expect(expandUploadMentions("◇ Something else? fine", tokens)).toBe("◇ Something else? fine");
    expect(expandUploadMentions(`${batch.short} fine`, new Map())).toBe(`${batch.short} fine`);
  });

  it("the saved draft keeps them short", () => {
    const withFile: UploadTokens = new Map(tokens);
    withFile.set("@plot.png", "@/u/plot.png");
    expect(expandUploadMentions(`${batch.short} see @plot.png`, withFile, true)).toBe(`${batch.short} see @/u/plot.png`);
  });

  it("go on a new line of the draft, not a new paragraph", () => {
    expect(draftWithInsert("", tagLines([batch.short]), "line")).toBe(`${batch.short} `);
    expect(draftWithInsert("hello  ", tagLines([batch.short, cells.short]), "line")).toBe(`hello\n${batch.short} \n${cells.short} `);
    expect(draftWithInsert("hello\n", tagLines([quote.short], "why?"), "line")).toBe(`hello\n${quote.short} why?`);
  });
});

describe("a sent message's tag lines", () => {
  const known = new Set(["Which batch correction?", "Drop the 212 low-quality cells?", "Drop them?", "Min genes?"]);

  it("draws what the tags sent as pills, the words after each on its line", () => {
    const sent = expandUploadMentions(
      `${batch.short} Tell me more about this.\n${cells.short} What do you think?`,
      tokensWith(batch, cells),
    );
    expect(sentTagSegments(sent, known)).toEqual([
      { tag: "Which batch correction?", line: batch.whole },
      { text: " Tell me more about this.\n" },
      { tag: "Drop the 212 low-quality cells?", line: cells.whole },
      { text: " What do you think?" },
    ]);
    // A message sent before the blank line existed reads the same.
    expect(sentTagSegments(`${batch.whole}\nok`, known)).toEqual([
      { tag: "Which batch correction?", line: batch.whole },
      { text: " ok" },
    ]);
  });

  it("tags back to back, a tag last, and text before a tag", () => {
    const tokens = tokensWith(batch, cells);
    expect(sentTagSegments(expandUploadMentions(`${batch.short} \n${cells.short} `, tokens), known)).toEqual([
      { tag: "Which batch correction?", line: batch.whole },
      { text: "\n" },
      { tag: "Drop the 212 low-quality cells?", line: cells.whole },
    ]);
    expect(sentTagSegments(expandUploadMentions(`About it ${batch.short} yes`, tokens), known)).toEqual([
      { text: "About it\n" },
      { tag: "Which batch correction?", line: batch.whole },
      { text: " yes" },
    ]);
  });

  it("reads the settled forms; a question this chat never had is a plain quote", () => {
    const went = openItemTag({ question: "Drop them?", pick: "yes", settled: "decided" }).whole;
    const closed = openItemTag({ question: "Min genes?", pick: "", settled: "dropped" }).whole;
    expect(sentTagSegments(`${went}\n\n${closed}`, known)).toEqual([
      { tag: "Drop them?", line: went },
      { text: "\n" },
      { tag: "Min genes?", line: closed },
    ]);
    // The tag's shape, but a question this chat never had: a quoted passage.
    const typed = "> Is it fine (you recommended: yes)\nreally";
    expect(sentTagSegments(typed, known)).toEqual([
      { quote: "Is it fine (you recommended: yes)", short: "“Is it fine (you recommended: yes)”", line: "> Is it fine (you recommended: yes)" },
      { text: " really" },
    ]);
  });

  it("draws a quoted passage as the tag the composer showed, its words on the same line", () => {
    const two = quoteTag("line one\n\nline two")!;
    const sent = expandUploadMentions(`${quote.short} why is that?\n${two.short} and this`, tokensWith(quote, two));
    expect(sent).toBe(`${quote.whole}\n\nwhy is that?\n${two.whole}\n\nand this`);
    expect(sentTagSegments(sent, known)).toEqual([
      { quote: passage, short: quote.short, line: quote.whole },
      { text: " why is that?\n" },
      { quote: "line one\n\nline two", short: two.short, line: two.whole },
      { text: " and this" },
    ]);
  });

  it("quotes back to back, beside an open item, and a bare marker", () => {
    const tokens = tokensWith(quote, batch);
    expect(sentTagSegments(expandUploadMentions(`${quote.short} \n${batch.short} ok`, tokens), known)).toEqual([
      { quote: passage, short: quote.short, line: quote.whole },
      { text: "\n" },
      { tag: "Which batch correction?", line: batch.whole },
      { text: " ok" },
    ]);
    // Nothing quoted: the text as sent. A `>` that leads no quote stays too.
    expect(sentTagSegments(">\nwords", known)).toEqual([{ text: ">\nwords" }]);
    expect(sentTagSegments("a >b\n>c", known)).toEqual([{ text: "a >b\n>c" }]);
  });

  it("weighs a sent message as the bubble shows it", () => {
    expect(sentShownText("plain words")).toBe("plain words");
    expect(sentShownText(`${quote.whole}\n\nwhy?`)).toBe(`${quote.short} why?`);
  });
});

describe("letting a tag go", () => {
  it("takes the tag and its space, and the line when nothing else is on it", () => {
    const tokens = tokensWith(quote, batch);
    expect(withoutTag(`${quote.short} why?`, tokens, quote.whole)).toBe("why?");
    expect(withoutTag(`first\n${quote.short} \n${batch.short} ok`, tokens, quote.whole)).toBe(`first\n${batch.short} ok`);
    expect(withoutTag(`${batch.short} ok\n${quote.short} `, tokens, quote.whole)).toBe(`${batch.short} ok`);
    expect(withoutTag(`${quote.short} `, tokens, quote.whole)).toBe("");
    // Another tag's whole text: nothing changes.
    expect(withoutTag(`${quote.short} why?`, tokens, "> something else")).toBe(`${quote.short} why?`);
  });
});
