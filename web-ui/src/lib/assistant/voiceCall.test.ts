import { afterEach, describe, expect, it, vi } from "vitest";
import { assistantUi } from "./assistantState.svelte";
import { decodeVoiceFrame, voiceContext, VoiceCall } from "./voiceCall.svelte";

describe("kai voice", () => {
  it("keeps the view and selection bounded and never promises pixels", () => {
    const ctx = voiceContext({
      focused: "diff of notes", open: [], agents: [],
      selection: { where: "page 2", text: "x".repeat(2500), image: true },
    });
    expect(ctx).toContain("diff of notes");
    expect(ctx).toContain("page 2 (no image shared)");
    expect(ctx).not.toContain("attached as an image");
    expect(ctx).not.toContain("x".repeat(2001));
  });

  it("ignores malformed signaling", () => {
    expect(decodeVoiceFrame({ type: "answer", sdp: 42 })).toBeNull();
    expect(decodeVoiceFrame({ type: "answer", sdp: "" })).toBeNull();
    expect(decodeVoiceFrame({ type: "error" })).toBeNull();
    expect(decodeVoiceFrame(null)).toBeNull();
  });
});

describe("kai voice lifetime", () => {
  afterEach(() => {
    assistantUi.voice?.end();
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
