import { afterEach, describe, expect, it, vi } from "vitest";
import { assistantUi, setAssistantOpen, summonAssistant } from "./assistantState.svelte";
import { decodeVoiceFrame, textViews, voiceContext, VoiceActivity, VoiceCall, VoiceCaptions } from "./voiceCall.svelte";
import { voiceView } from "./voiceView";
import * as visual from "../shared/visualView";

describe("kai voice", () => {
  it("crops a rendered mark unless the tool explicitly asks for the surrounding view", async () => {
    const target = {
      node: {} as HTMLElement, info: { label: "slide 1" },
      box: {} as DOMRect, mark: {} as HTMLElement,
    };
    const snapshot = {
      ctx: { focused: "deck", open: [], agents: [], selection: { where: "slide 1", text: "", image: false } },
      region: true, image: null, label: "deck",
    };
    const focus = vi.spyOn(visual, "focusedVisual").mockReturnValue(target);
    const capture = vi.spyOn(visual, "captureVisual").mockImplementation(async (_, detail) => ({
      toDataURL: () => "data:image/jpeg;base64," + (detail ? "crop" : "overview"),
    } as HTMLCanvasElement));
    try {
      const selection = await voiceView(snapshot, false);
      expect(selection.jpeg).toBe("crop");
      expect(selection.context).not.toContain("Visible preview");
      const view = await voiceView(snapshot, true);
      expect(view.jpeg).toBe("overview");
      expect(view.context).toContain("selection outlined");
      capture.mockResolvedValueOnce(null);
      expect((await voiceView(snapshot, false)).jpeg).toBeNull();
      expect(capture).toHaveBeenCalledTimes(3);
    } finally {
      focus.mockRestore();
      capture.mockRestore();
    }
  });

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
    assistantUi.cardContext = undefined;
    vi.unstubAllGlobals();
  });

  function prepare(getUserMedia: () => Promise<MediaStream>) {
    const close = vi.fn();
    vi.stubGlobal("window", new EventTarget());
    vi.stubGlobal("document", new EventTarget());
    vi.stubGlobal("navigator", { mediaDevices: { getUserMedia } });
    vi.stubGlobal("AudioContext", class {
      createAnalyser = () => ({});
      createMediaStreamSource = () => ({ connect: vi.fn(), disconnect: vi.fn() });
      resume = vi.fn();
      close = close;
    });
    return close;
  }

  it("only registers a view-only window while focused, without starting voice", async () => {
    const mic = vi.fn();
    prepare(mic);
    vi.stubGlobal("location", { protocol: "https:", host: "test" });
    let focused = true;
    Object.assign(document, { hasFocus: () => focused, hidden: false });
    class Socket {
      static OPEN = 1;
      readyState = 1;
      send = vi.fn();
      close = vi.fn();
      onopen?: () => void;
      onmessage?: (event: { data: string }) => void;
      constructor(readonly url: string) { sockets.push(this); }
    }
    const sockets: Socket[] = [];
    vi.stubGlobal("WebSocket", Socket);
    assistantUi.available = true;
    setAssistantOpen(true);
    const stop = textViews("paper", "kai");
    const socket = sockets[0];
    expect(socket.url).toBe("wss://test/ws/kai-voice/paper/kai");
    socket.onopen?.();
    expect(socket.send).toHaveBeenLastCalledWith(JSON.stringify("view"));
    const request = { data: JSON.stringify({ type: "view", request: 4, include_view: true }) };
    let focusedFile = "secret.png";
    assistantUi.cardContext = () => ({
      ctx: { focused: focusedFile, selection: null, open: [], agents: [] }, label: focusedFile, image: null,
    });
    socket.onmessage?.(request);
    focusedFile = "report.md";
    await Promise.resolve();
    const latest = () => JSON.parse(new TextDecoder().decode(socket.send.mock.calls.at(-1)![0]));
    expect(latest()).toEqual({ request: 4, context: "Window unavailable.", jpeg: null });
    socket.onmessage?.(request);
    await Promise.resolve();
    expect(latest().context).toContain("report.md");
    socket.onmessage?.(request);
    focused = false;
    await Promise.resolve();
    expect(latest()).toEqual({ request: 4, context: "Window unavailable.", jpeg: null });
    window.dispatchEvent(new Event("blur"));
    expect(socket.close).toHaveBeenCalledOnce();
    focused = true;
    window.dispatchEvent(new Event("focus"));
    expect(sockets).toHaveLength(2);
    stop();
    expect(sockets[1].close).toHaveBeenCalledOnce();
    window.dispatchEvent(new Event("focus"));
    expect(sockets).toHaveLength(2);
    expect(mic).not.toHaveBeenCalled();
  });

  function microphone() {
    const track = { stop: vi.fn() };
    const tracks = () => [track];
    return { track, stream: { getTracks: tracks, getAudioTracks: tracks } as unknown as MediaStream };
  }

  it("releases capture on hide, retains the session and respects blur and manual mute", async () => {
    const devices = Array.from({ length: 4 }, microphone);
    let index = 0;
    const getMedia = vi.fn(async () => devices[index++].stream);
    prepare(getMedia);
    assistantUi.available = true;
    setAssistantOpen(true);
    VoiceCall.begin("workspace", new Promise(() => {}));
    const voice = assistantUi.voice!;
    await vi.waitFor(() => expect(devices[0].track).toHaveProperty("onended"));
    summonAssistant();
    expect(devices[0].track.stop).toHaveBeenCalledOnce();
    expect(voice.status).toBe("Paused");
    expect(assistantUi.offerSelection).toBe(true);
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    expect(getMedia).toHaveBeenCalledTimes(1);
    summonAssistant();
    expect(assistantUi.voice).toBe(voice);
    expect(assistantUi.offerSelection).toBe(false);
    await vi.waitFor(() => expect(devices[1].track).toHaveProperty("onended"));
    voice.ready = true;
    voice.toggleMute();
    expect(devices[1].track.stop).toHaveBeenCalledOnce();
    summonAssistant();
    summonAssistant();
    expect(voice.status).toBe("Muted");
    expect(getMedia).toHaveBeenCalledTimes(2);
    voice.toggleMute();
    await vi.waitFor(() => expect(devices[2].track).toHaveProperty("onended"));
    Object.assign(document, { hidden: true });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(devices[2].track.stop).toHaveBeenCalledOnce();
    window.dispatchEvent(new Event("blur"));
    Object.assign(document, { hidden: false });
    document.dispatchEvent(new Event("visibilitychange"));
    expect(getMedia).toHaveBeenCalledTimes(3);
    window.dispatchEvent(new Event("focus"));
    await vi.waitFor(() => expect(devices[3].track).toHaveProperty("onended"));
    setAssistantOpen(false);
    expect(devices[3].track.stop).toHaveBeenCalledOnce();
    expect(assistantUi.voice).toBeNull();
  });

  it("stops permission grants that arrive while hidden and acquires once on return", async () => {
    const { promise, resolve } = Promise.withResolvers<MediaStream>();
    const late = microphone(), current = microphone();
    const getMedia = vi.fn(async () => current.stream).mockReturnValueOnce(promise);
    prepare(getMedia);
    assistantUi.available = true;
    setAssistantOpen(true);
    VoiceCall.begin("workspace", new Promise(() => {}));
    summonAssistant();
    resolve(late.stream);
    await vi.waitFor(() => expect(late.track.stop).toHaveBeenCalledOnce());
    expect(getMedia).toHaveBeenCalledTimes(1);
    summonAssistant();
    window.dispatchEvent(new Event("focus"));
    await vi.waitFor(() => expect(current.track).toHaveProperty("onended"));
    expect(getMedia).toHaveBeenCalledTimes(2);
    expect(current.track.stop).not.toHaveBeenCalled();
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
    const { track: { stop }, stream } = microphone();
    const close = prepare(async () => stream);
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
