import { describe, expect, it } from "vitest";
import { thoughtHeading, thoughtLiveWhisper, thoughtPreview, thoughtTokenEstimate } from "./thoughtText";

describe("thoughtPreview", () => {
  it("reads a codex section title as plain text", () => {
    expect(thoughtPreview("**Checking the screen**\n\nI need to look at the pane.")).toBe("Checking the screen");
  });

  it("drops a still-streaming title's unclosed markers", () => {
    expect(thoughtPreview("**Writing test")).toBe("Writing test");
  });

  it("follows the newest section, before and after the row settles", () => {
    const text = "**Reading the diff**\n\nLooks fine.\n\n**Waiting for build completion**\r\n\r\nThe build";
    expect(thoughtPreview(text)).toBe("Waiting for build completion");
    // A newer title still streaming (no closing `**`) doesn't count yet.
    expect(thoughtPreview(`${text}\n\n**Writing te`)).toBe("Waiting for build completion");
  });

  it("keeps a plain first line, minus inline markdown", () => {
    expect(thoughtPreview("  The user wants `foo_bar` **fixed**.\nMore.")).toBe("The user wants foo_bar fixed.");
    expect(thoughtPreview("## Plan\n- a")).toBe("Plan");
    expect(thoughtPreview("snake_case_name stays")).toBe("snake_case_name stays");
  });

  it("leaves code spans' contents alone", () => {
    expect(thoughtPreview("Editing `__init__.py` next")).toBe("Editing __init__.py next");
    expect(thoughtPreview("**Handling `**kwargs` in `run`**\n\nbody")).toBe("Handling **kwargs in run");
    expect(thoughtPreview("Use **`foo`** here")).toBe("Use foo here");
  });

  it("caps a long line", () => {
    expect(thoughtPreview("x".repeat(200))).toBe(`${"x".repeat(160)}…`);
  });
});

describe("thoughtHeading", () => {
  it("extracts explicit section headings and never falls back to raw prose", () => {
    expect(thoughtHeading("**Checking the screen**\n\nLet me inspect the pane.")).toBe("Checking the screen");
    expect(thoughtHeading("## Investigating build failure\n\nDetails here.")).toBe("Investigating build failure");
    expect(thoughtHeading("Let me think about how to refactor this parser step by step.")).toBeNull();
    expect(thoughtHeading("First I should **read** the file.")).toBeNull();
  });

  it("tracks the newest heading and tolerates an unclosed streaming header only while live", () => {
    const text = "**Reading the diff**\n\nLooks fine.\n\n**Running tests";
    expect(thoughtHeading(text, true)).toBe("Running tests");
    expect(thoughtHeading(text, false)).toBe("Reading the diff");
  });

  it("ignores code-fence # comments and prose lines with two separate bold spans", () => {
    expect(thoughtHeading("Inspecting scripts.\n\n```bash\n# Check whether port is open\nlsof -i :8080\n```")).toBeNull();
    expect(thoughtHeading("**ChatView.svelte** delegates to **transcriptWindow.ts**")).toBeNull();
  });
});

describe("thoughtLiveWhisper", () => {
  it("prefers explicit section headings when present", () => {
    expect(thoughtLiveWhisper("**Checking WebKit scroll**\n\nInspecting onScroll.")).toBe("Checking WebKit scroll");
  });

  it("extracts a clean first sentence from the newest legible paragraph and strips filler", () => {
    expect(
      thoughtLiveWhisper("Hmm, wait, let me check why followAfterScroll dropped atBottom. Then verify tests."),
    ).toBe("Let me check why followAfterScroll dropped atBottom.");
    // A brand-new tiny fragment on paragraph 2 holds the previous legible paragraph steady.
    expect(
      thoughtLiveWhisper("Checking how Codex emits reasoning summaries.\n\nSo"),
    ).toBe("Checking how Codex emits reasoning summaries.");
  });

  it("returns null while only a tiny fragment has streamed and skips fenced code blocks", () => {
    expect(thoughtLiveWhisper("Hmm, ok")).toBeNull();
    expect(
      thoughtLiveWhisper("Comparing the two scroll paths.\n\n```ts\nconst held = true;\n```"),
    ).toBe("Comparing the two scroll paths.");
    expect(thoughtLiveWhisper("```json\n{\"a\": 1}\n```")).toBeNull();
  });

  it("clips long clauses at a word boundary", () => {
    const long =
      "Investigating why the transcript scroll anchor loses bottom lock when a running turn finishes cleanly";
    const out = thoughtLiveWhisper(long);
    expect(out).toBe("Investigating why the transcript scroll anchor loses bottom…");
  });
});

describe("thoughtTokenEstimate", () => {
  it("stays silent on short thoughts and rounds calmly into ~N / ~X.Xk tokens", () => {
    expect(thoughtTokenEstimate("short thought")).toBeNull();
    expect(thoughtTokenEstimate("a".repeat(200))).toBe("~50 tokens");
    expect(thoughtTokenEstimate("a".repeat(920))).toBe("~250 tokens");
    expect(thoughtTokenEstimate("a".repeat(3940))).toBe("~1.0k tokens");
    expect(thoughtTokenEstimate("a".repeat(5400))).toBe("~1.4k tokens");
  });
});
