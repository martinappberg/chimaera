import { afterEach, describe, expect, it, vi } from "vitest";
import { assistantUi, setAssistantOpen, summonAssistant } from "./assistantState.svelte";
import { decodeVoiceFrame, voiceContext, VoiceActivity, VoiceCall, VoiceCaptions } from "./voiceCall.svelte";

describe("kai voice", () => {
  it("keeps the view and selection bounded and points to the workspace tool for pixels", () => {
    const ctx = voiceContext({
      focused: "diff of notes", open: [], agents: [],
      selection: { where: "page 2", text: "x".repeat(2500), image: true },
    });
    expect(ctx).toContain("diff of notes");
    expect(ctx).toContain("page 2 (region available via workspace_status)");
    expect(ctx).not.toContain("attached as an image");
    expect(ctx).not.toContain("x".repeat(2001));
  });

  it("keeps the selection and workspace totals when the tab list is long", () => {
    const text = voiceContext({
      workspace: "Paper · 41 tabs · 1 agent",
      focused: "file paper.pdf", open: Array(40).fill("x".repeat(1000)),
      agents: [{ id: "a", name: "Review", state: "turn finished, unread" }],
      selection: { where: "page 2", text: "methods", image: false },
    });
    expect(text).toContain("41 tabs");
    expect(text).toContain("> methods");
    expect(text).toContain("[end of context]");
    expect(text.length).toBeLessThan(4000);
  });

  it("groups interleaved transcripts and keeps questions before tool work and replies after it", () => {
    const v = new VoiceCaptions();
    v.append("user", "Which", 2, true);
    v.append("kai", "sample", 5);
    v.append("user", " file?", 6);
    v.append("kai", ".md", 7);
    expect(v.question).toBe("Which file?");
    expect(v.answer).toBe("sample.md");
    v.append("user", "And now?", 12, true);
    expect(v.answer).toBe("");
    expect(v.lines.map(l => l.before)).toEqual([2, 7, 12]);
    v.clearCaptions();
    expect(v.question).toBe("");
    expect(v.lines).toHaveLength(3);
    for (let i = 0; i < 50; i++) {
      v.append("user", String(i), i, true);
      v.append("kai", "hello", i);
    }
    expect(v.lines).toHaveLength(40);
    expect(v.question).toBe("49");
  });

  it("ignores malformed signaling", () => {
    expect(decodeVoiceFrame({ type: "answer", sdp: 42 })).toBeNull();
    expect(decodeVoiceFrame({ type: "answer", sdp: "" })).toBeNull();
    expect(decodeVoiceFrame({ type: "error" })).toBeNull();
    expect(decodeVoiceFrame({ type: "view", request: 1, include_view: "true" })).toBeNull();
    expect(decodeVoiceFrame(null)).toBeNull();
  });
});

describe("kai voice activity", () => {
  it("holds the waveform through pauses, waits for a reply, then settles", () => {
    const activity = new VoiceActivity();
    activity.sample(0, 0.04, 0, false);
    expect(activity.phase).toBe("input");
    expect(activity.level).toBeGreaterThan(0);
    activity.heard(100);
    activity.sample(350, 0, 0, false);
    expect(activity.phase).toBe("input");
    activity.sample(450, 0, 0, false);
    expect(activity.phase).toBe("waiting");
    activity.sample(900, 0.03, 0.2, false);
    expect(activity.phase).toBe("output");
    expect(activity.level).toBe(1);
    activity.sample(1000, 0, 0, false);
    expect(activity.phase).toBe("output");
    activity.sample(1300, 0, 0, false);
    expect(activity.phase).toBe("idle");
  });

  it("ignores muted input and never pulses for noise alone", () => {
    const activity = new VoiceActivity();
    activity.sample(0, 0.002, 0, false);
    expect(activity.phase).toBe("idle");
    activity.sample(100, 0.06, 0, false);
    activity.sample(150, 0.06, 0, true);
    expect(activity.phase).toBe("idle");
    expect(activity.level).toBe(0);
    activity.sample(700, 0, 0, false);
    expect(activity.phase).toBe("idle");
  });

  it("doesn't mistake a long question for a wait or pulse indefinitely", () => {
    const activity = new VoiceActivity();
    activity.heard(100);
    for (let now = 100; now < 10000; now += 65) activity.sample(now, 0.045, 0, false);
    expect(activity.phase).toBe("input");
    activity.sample(11000, 0, 0, false);
    expect(activity.phase).toBe("waiting");
    activity.sample(13000, 0, 0, false);
    expect(activity.phase).toBe("idle");
  });
});

describe("kai voice lifetime", () => {
  afterEach(() => {
    assistantUi.voice?.end();
    setAssistantOpen(false);
    assistantUi.available = false;
    assistantUi.voiceError = null;
    vi.unstubAllGlobals();
  });

  function prepare(getUserMedia: () => Promise<MediaStream>) {
    const close = vi.fn();
    vi.stubGlobal("window", new EventTarget());
    vi.stubGlobal("document", new EventTarget());
    vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
    vi.stubGlobal("AudioContext", class {
      resume = vi.fn();
      close = close;
    });
    return close;
  }

  it("keeps a single connection through blur and shortcut hides without overriding mute", async () => {
    const track = { enabled: true, stop: vi.fn() };
    prepare(async () => ({ getTracks: () => [track] }) as unknown as MediaStream);
    assistantUi.available = true;
    setAssistantOpen(true);
    VoiceCall.begin("workspace", new Promise(() => {}));
    const voice = assistantUi.voice!;
    window.dispatchEvent(new Event("blur"));
    await vi.waitFor(() => expect(track.enabled).toBe(false));
    expect(voice.status).toBe("Paused");
    expect(assistantUi.offerSelection).toBe(false);
    summonAssistant();
    window.dispatchEvent(new Event("focus"));
    expect(track.enabled).toBe(false);
    expect(assistantUi.offerSelection).toBe(true);
    summonAssistant();
    expect(assistantUi.voice).toBe(voice);
    expect(track.enabled).toBe(true);
    voice.ready = true;
    voice.toggleMute();
    summonAssistant();
    summonAssistant();
    expect(track.enabled).toBe(false);
    expect(voice.status).toBe("Muted");
    voice.toggleMute();
    Object.assign(document, { hidden: true });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(track.enabled).toBe(false);
    Object.assign(document, { hidden: false });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(track.enabled).toBe(true);
    setAssistantOpen(false);
    expect(track.stop).toHaveBeenCalledOnce();
    expect(assistantUi.voice).toBeNull();
  });

  it("releases a late permission grant if the user stopped or left", async () => {
    const { promise, resolve } = Promise.withResolvers<MediaStream>();
    const getMedia = vi.fn(() => promise);
    const close = prepare(getMedia);
    VoiceCall.begin("workspace", Promise.resolve("kai"));
    const voice = assistantUi.voice!;
    expect(getMedia).toHaveBeenCalledTimes(1);
    voice.compact = false;
    voice.compact = true;
    VoiceCall.begin("workspace", Promise.resolve("kai"));
    expect(assistantUi.voice).toBe(voice);
    expect(getMedia).toHaveBeenCalledTimes(1);
    window.dispatchEvent(new Event("pagehide"));
    expect(assistantUi.voice).toBeNull();
    const stop = vi.fn();
    resolve({ getTracks: () => [{ stop }] } as unknown as MediaStream);
    await vi.waitFor(() => expect(stop).toHaveBeenCalledOnce());
    voice.end();
    expect(close).toHaveBeenCalledOnce();
  });

  it("stops a live stream when the thread fails to start", async () => {
    const stop = vi.fn();
    const close = prepare(async () => ({ getTracks: () => [{ stop }] }) as unknown as MediaStream);
    const { promise, reject } = Promise.withResolvers<string>();
    VoiceCall.begin("workspace", promise);
    await Promise.resolve();
    await Promise.resolve();
    reject(new Error("Unavailable"));
    await vi.waitFor(() => expect(assistantUi.voice).toBeNull());
    expect(assistantUi.voiceError).toBe("Unavailable");
    expect(close).toHaveBeenCalledOnce();
    expect(stop).toHaveBeenCalledOnce();
  });
});
