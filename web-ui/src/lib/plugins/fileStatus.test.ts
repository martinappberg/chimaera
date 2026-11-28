import { afterEach, describe, expect, it, vi } from "vitest";
import {
  FileStatusWatch,
  namesStatus,
  normalizeStatus,
  plainText,
  statusesFrom,
  statusTooltip,
  type FileStatus,
} from "./fileStatus";
import type { PlatformFrame } from "./platform";

describe("normalizeStatus", () => {
  it("keeps a well-formed status and ignores unknown fields", () => {
    const s = normalizeStatus({
      plugin: "pptx",
      key: "talks/a.pptx",
      extra: 1,
      data: {
        text: "2 changes waiting until PowerPoint closes",
        tone: "warn",
        detail: "Slides 3 and 4.\nThey apply when the deck closes.",
        colour: "#f00",
        actions: [
          { id: "apply", label: "Apply now", tone: "primary", icon: "play" },
          { id: "discard", label: "Discard", tone: "danger" },
          { id: "show", label: "Show", tone: "loud" },
        ],
      },
    });
    expect(s).toEqual({
      plugin: "pptx",
      text: "2 changes waiting until PowerPoint closes",
      tone: "warn",
      detail: "Slides 3 and 4.\nThey apply when the deck closes.",
      actions: [
        { id: "apply", label: "Apply now", tone: "primary" },
        { id: "discard", label: "Discard", tone: "danger" },
        { id: "show", label: "Show", tone: null },
      ],
    });
  });

  it("defaults the tone and drops what it cannot draw", () => {
    expect(normalizeStatus({ plugin: "p", data: { text: "ok", tone: "fatal" } })?.tone).toBe("info");
    expect(normalizeStatus({ plugin: "p", data: { text: "" } })).toBeNull();
    expect(normalizeStatus({ plugin: "p", data: { text: 7 } })).toBeNull();
    expect(normalizeStatus({ plugin: "p", data: null })).toBeNull();
    expect(normalizeStatus({ plugin: "p", data: ["x"] })).toBeNull();
    expect(normalizeStatus({ data: { text: "x" } })).toBeNull();
    expect(normalizeStatus("x")).toBeNull();
    expect(normalizeStatus(null)).toBeNull();
  });

  it("caps what it draws: three buttons, valid unique ids, labels and lines cut", () => {
    const s = normalizeStatus({
      plugin: "p",
      data: {
        text: "x".repeat(300),
        detail: "d".repeat(900),
        actions: [
          { id: "Bad", label: "Upper" },
          { id: "a", label: "" },
          { id: "a", label: "A" },
          { id: "a", label: "A again" },
          "nope",
          { id: "b", label: "L".repeat(40) },
          { id: "c", label: "C" },
          { id: "d", label: "D" },
        ],
      },
    }) as FileStatus;
    expect(Array.from(s.text)).toHaveLength(120);
    expect(s.text.endsWith("…")).toBe(true);
    expect(Array.from(s.detail ?? "")).toHaveLength(400);
    expect(s.actions.map((a) => a.id)).toEqual(["a", "b", "c"]);
    expect(Array.from(s.actions[1].label)).toHaveLength(24);
  });

  it("keeps one status per plugin", () => {
    const list = statusesFrom([
      { plugin: "p", data: { text: "first" } },
      { plugin: "p", data: { text: "second" } },
      { plugin: "q", data: { text: "other" } },
      { plugin: "r", data: {} },
    ]);
    expect(list.map((s) => `${s.plugin}:${s.text}`)).toEqual(["p:first", "q:other"]);
    expect(statusesFrom(undefined)).toEqual([]);
  });
});

describe("plainText", () => {
  it("is one plain line, characters counted, never markup-aware", () => {
    expect(plainText("a\nb\tc\u001b[2Kd", 50)).toBe("a b c [2Kd");
    expect(plainText("evil‮txt.exe", 50)).toBe("eviltxt.exe");
    expect(plainText("<b>bold</b>", 50)).toBe("<b>bold</b>");
    expect(plainText("変".repeat(10), 5)).toBe("変変変変…");
    expect(plainText(null, 5)).toBe("");
  });
  it("keeps the detail's line breaks", () => {
    expect(plainText("one\r\ntwo\u0000three", 50, true)).toBe("one\ntwo three");
  });
});

describe("namesStatus", () => {
  const f = (over: Partial<PlatformFrame>): PlatformFrame => ({
    type: "surface",
    plugin: "p",
    workspace: "w",
    surface: "status/1",
    key: "a.pptx",
    ...over,
  });
  it("matches this workspace's status frames for this file", () => {
    expect(namesStatus(f({}), "w", "a.pptx")).toBe(true);
    expect(namesStatus(f({ key: undefined }), "w", "a.pptx")).toBe(true);
    expect(namesStatus(f({ key: "b.pptx" }), "w", "a.pptx")).toBe(false);
    expect(namesStatus(f({ workspace: "v" }), "w", "a.pptx")).toBe(false);
    expect(namesStatus(f({ surface: "diagnostics/1" }), "w", "a.pptx")).toBe(false);
    expect(namesStatus(f({ type: "view" }), "w", "a.pptx")).toBe(false);
  });
});

describe("statusTooltip", () => {
  it("leads with the plugin's name", () => {
    const s: FileStatus = { plugin: "pptx", text: "2 changes waiting", tone: "warn", detail: null, actions: [] };
    expect(statusTooltip("PowerPoint", s)).toBe("PowerPoint: 2 changes waiting");
    expect(statusTooltip("PowerPoint", { ...s, detail: "Slides 3, 4" })).toBe("PowerPoint: 2 changes waiting\n\nSlides 3, 4");
  });
});

describe("FileStatusWatch", () => {
  afterEach(() => vi.useRealTimers());

  function setup(visible = true) {
    let emit: (f: PlatformFrame) => void = () => {};
    let unsubscribed = false;
    const reads: AbortSignal[] = [];
    const answers: ((s: FileStatus[]) => void)[] = [];
    const seen: FileStatus[][] = [];
    const watch = new FileStatusWatch("w", "a.pptx", (s) => seen.push(s), {
      visible,
      read: (_ws, _rel, signal) =>
        new Promise<FileStatus[]>((resolve) => {
          reads.push(signal as AbortSignal);
          answers.push(resolve);
        }),
      subscribe: (fn) => {
        emit = fn;
        return () => {
          unsubscribed = true;
        };
      },
    });
    return { watch, emit: (f: PlatformFrame) => emit(f), reads, answers, seen, unsubscribed: () => unsubscribed };
  }
  const frame: PlatformFrame = { type: "surface", plugin: "p", workspace: "w", surface: "status/1", key: "a.pptx" };
  const one = (text: string): FileStatus[] => [{ plugin: "p", text, tone: "info", detail: null, actions: [] }];

  it("reads on open and on a frame naming the file; a newer read wins", async () => {
    const t = setup();
    expect(t.reads).toHaveLength(1);
    t.emit({ ...frame, key: "other.pptx" });
    expect(t.reads).toHaveLength(1);
    t.emit(frame);
    expect(t.reads).toHaveLength(2);
    expect(t.reads[0].aborted).toBe(true);
    t.answers[0](one("old"));
    t.answers[1](one("new"));
    await Promise.resolve();
    await Promise.resolve();
    expect(t.seen.map((s) => s[0].text)).toEqual(["new"]);
    t.watch.destroy();
    expect(t.unsubscribed()).toBe(true);
    expect(t.reads[1].aborted).toBe(true);
  });

  it("hidden, a frame waits for the window's return", () => {
    const t = setup(false);
    expect(t.reads).toHaveLength(0);
    t.emit(frame);
    expect(t.reads).toHaveLength(0);
    t.watch.setVisible(true);
    expect(t.reads).toHaveLength(1);
    t.watch.setVisible(false);
    t.watch.setVisible(true);
    expect(t.reads).toHaveLength(1);
  });

  it("gives up on a read that hangs", () => {
    vi.useFakeTimers();
    const t = setup();
    vi.advanceTimersByTime(8000);
    expect(t.reads[0].aborted).toBe(true);
    t.watch.destroy();
  });
});
