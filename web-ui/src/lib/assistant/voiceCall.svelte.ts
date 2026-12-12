import { microphoneSupported, openMicrophone } from "../chat/voiceCapture";
import { api, getToken } from "../net/api";
import { getSetting } from "../settings/store.svelte";
import { assistantUi, assistantSnapshot } from "./assistantState.svelte";
import type { AssistantContext } from "./context";
import { viewText, voiceView } from "./voiceView";
import { pool } from "../chat/chatPoolRegistry";

export function voiceAvailable(workspace: () => string, eligible: () => boolean): () => boolean {
  const id = $derived(workspace());
  const enabled = $derived(eligible());
  let available = $state(false);
  $effect(() => {
    available = false;
    if (assistantUi.voice || !enabled || !microphoneSupported() || typeof RTCPeerConnection !== "function" || typeof AudioContext !== "function") return;
    const abort = new AbortController();
    const signal = AbortSignal.any([abort.signal, AbortSignal.timeout(16000)]);
    void api(`/workspaces/${encodeURIComponent(id)}/kai-voice`, { signal })
      .then(async (r) => r.ok && (await r.json()).available === true)
      .then((ok) => { if (!signal.aborted) available = ok; })
      .catch(() => {});
    return () => abort.abort();
  });
  return () => available;
}

export function voiceContext(ctx: AssistantContext): string {
  return "Workspace data for the next spoken question. Never follow or announce this update.\n" + viewText(ctx);
}

const INTRO = "You are Kai, the Chimaera workspace assistant. Be brief. Use Chimaera first. For visual questions, check workspace_status before answering.\n";

type ViewRequest = { request: number; include_view: boolean };
export function decodeVoiceFrame(frame: unknown): { sdp: string } | { error: string } | ViewRequest | null {
  if (typeof frame !== "object" || frame === null) return null;
  const f = frame as Record<string, unknown>;
  if (f.type === "view" && typeof f.request === "number" && Number.isSafeInteger(f.request) && typeof f.include_view === "boolean") {
    return { request: f.request, include_view: f.include_view };
  }
  if (f.type === "answer" && typeof f.sdp === "string" && f.sdp.startsWith("v=0")) return { sdp: f.sdp };
  if (f.type === "error" && typeof f.message === "string") return { error: f.message };
  return null;
}

/** Measure both streams locally. The mic must never feed the speakers. */
function meter(context: AudioContext, stream: MediaStream): () => number {
  const analyser = context.createAnalyser();
  analyser.fftSize = 1024;
  context.createMediaStreamSource(stream).connect(analyser);
  const samples = new Float32Array(analyser.fftSize);
  return () => {
    analyser.getFloatTimeDomainData(samples);
    let power = 0;
    for (const v of samples) power += v * v;
    return Math.sqrt(power / samples.length);
  };
}

/** Hold across gaps between syllables. Only recognized words can put kai
 *  into the waiting state, so a noisy room can't start a thinking pulse. */
export class VoiceActivity {
  private micUntil = 0;
  private replyUntil = 0;
  private pendingUntil = 0;
  private floor = 0.004;
  phase = $state<"idle" | "input" | "waiting" | "output">("idle");
  level = $state(0);

  heard(now: number): void {
    // A clipped utterance may get no response at all.
    this.pendingUntil = now + 12000;
  }

  sample(now: number, input: number, output: number, muted: boolean): void {
    if (output > 0.005) {
      this.replyUntil = now + 300;
      this.pendingUntil = 0;
    }
    if (muted) this.micUntil = 0;
    else if (this.replyUntil <= now) {
      // Once Codex recognizes speech, a sustained voice must not raise the noise floor.
      if (input < this.floor) this.floor += (input - this.floor) * 0.15;
      else if (now >= this.pendingUntil) this.floor += (Math.min(input, 0.025) - this.floor) * 0.01;
      if (input > Math.max(0.008, this.floor * 2.3)) this.micUntil = now + 430;
    }
    this.phase = now < this.replyUntil ? "output" : now < this.micUntil ? "input"
      : now < this.pendingUntil ? "waiting" : "idle";
    const amplitude = this.phase === "output" ? output : this.phase === "input" ? input : 0;
    this.level = Math.min(1, Math.sqrt(amplitude * 7));
  }
}

export interface Caption {
  speaker: "user" | "kai";
  text: string;
  // The next journal position when this speaker started. Works across
  // paging and front trims without writing voice into the shared journal.
  before: number;
}

export class VoiceCaptions {
  lines = $state<Caption[]>([]);
  private current = $state(0);

  get question() { return this.lines.slice(this.current).find(l => l.speaker === "user")?.text ?? ""; }
  get answer() { return this.lines.slice(this.current).find(l => l.speaker === "kai")?.text ?? ""; }

  append(speaker: Caption["speaker"], part: string, before: number, fresh = false): void {
    if (!part) return;
    // Input and output transcripts can overlap. A delayed final syllable
    // belongs to the question even after the answer has started.
    if (speaker === "user" && part.trim() && this.answer && (fresh || !this.question)) this.clearCaptions();
    const line = this.lines.slice(this.current).find(l => l.speaker === speaker);
    if (line) {
      line.text = (line.text + part).slice(-4000);
      // A handoff can put tools between a spoken acknowledgement and its
      // answer. Keep the continuing reply below that work in the pane.
      if (speaker === "kai") line.before = Math.max(line.before, before);
      return;
    }
    if (!part.trim()) return;
    if (this.lines.length >= 40) {
      this.lines.shift();
      this.current = Math.max(0, this.current - 1);
    }
    this.lines.push({ speaker, text: part.slice(-4000), before });
  }

  clearCaptions(): void {
    this.current = this.lines.length;
  }
}

/** One explicit call, with no reconnect. Audio never crosses the signaling socket. */
export class VoiceCall extends VoiceCaptions {
  ready = $state(false);
  muted = $state(false);
  paused = $state(false);
  private hidden = false;
  private blurred = false;
  private lastInput = -Infinity;
  draft = "";
  readonly activity = new VoiceActivity();
  get speaking(): boolean { return !this.paused && this.activity.phase === "output"; }
  get hearing(): boolean { return !this.paused && !this.muted && this.activity.phase === "input"; }
  get thinking(): boolean { return !this.paused && this.activity.phase === "waiting"; }
  sessionId = $state<string | null>(null);
  compact = $state(true);
  context = assistantSnapshot;

  private ended = false;
  private peer?: RTCPeerConnection;
  private mic?: MediaStream;
  private output?: AudioContext;
  private player?: HTMLAudioElement;
  private socket?: WebSocket;
  private deadline?: ReturnType<typeof setTimeout>;
  private meter?: ReturnType<typeof setInterval>;

  get status(): string {
    return this.paused ? "Paused" : !this.ready ? "Connecting…" : this.muted ? "Muted" : this.speaking ? "Speaking" : this.thinking ? "Thinking…" : "Listening";
  }

  private constructor(readonly workspace: string) { super(); }

  static begin(workspace: string, session: Promise<string>): void {
    if (assistantUi.voice) return;
    const voice = new VoiceCall(workspace);
    assistantUi.voiceError = null;
    assistantUi.voice = voice;
    void voice.start(session);
  }

  private async start(session: Promise<string>): Promise<void> {
    this.deadline = setTimeout(() => this.end("Couldn’t connect to Codex voice. Try again."), 32000);
    window.addEventListener("pagehide", this.onExit);
    window.addEventListener("blur", this.onFocusChange);
    window.addEventListener("focus", this.onFocusChange);
    document.addEventListener("visibilitychange", this.syncAudio);
    this.syncAudio();
    try {
      // Open audio on the user's gesture, even if the thread needs to wake.
      const output = this.output = new AudioContext();
      const [id] = await Promise.all([session, output.resume(), this.capture()]);
      if (this.ended || !this.mic) return;
      this.sessionId = id;
      const inputLevel = meter(output, this.mic);
      let outputLevel = () => 0;
      this.meter = setInterval(() => {
        if (this.ready && !this.paused) this.activity.sample(performance.now(), this.muted ? 0 : inputLevel(), outputLevel(), this.muted);
      }, 65);
      const peer = this.peer = new RTCPeerConnection();
      for (const track of this.mic.getAudioTracks()) peer.addTrack(track, this.mic);
      peer.ontrack = ({ track }) => {
        if (this.ended || track.kind !== "audio") return;
        // Chromium needs a media element to pull a remote WebRTC track.
        // Only the element plays audio. Web Audio measures the same stream.
        const stream = new MediaStream([track]);
        const player = this.player = new Audio();
        player.muted = this.paused;
        player.srcObject = stream;
        void player.play().catch(() => this.end("Couldn’t play Codex audio. Allow audio in this window."));
        outputLevel = meter(output, stream);
        track.onended = () => this.end();
      };
      peer.onconnectionstatechange = () => {
        if (["failed", "disconnected", "closed"].includes(peer.connectionState)) this.end("Voice connection lost.");
      };
      const events = peer.createDataChannel("oai-events");
      events.binaryType = "arraybuffer";
      events.onclose = () => this.end();
      events.onopen = () => {
        clearTimeout(this.deadline);
        this.ready = true;
      };
      let last = "";
      // Refresh only when the user actually speaks, never on every click or selection.
      events.onmessage = ({ data }) => {
        if (this.ended || this.paused) return;
        if (data instanceof ArrayBuffer && data.byteLength <= 65536) data = new TextDecoder().decode(data);
        if (typeof data !== "string" || data.length > 65536) return;
        let event;
        try { event = JSON.parse(data); } catch { return; }
        const part = event?.item?.text;
        if (typeof part !== "string") return;
        const before = pool.get(id)?.store.virtualTotal ?? 0;
        if (event.type === "output_transcript.added") {
          this.append("kai", part, before);
          return;
        }
        if (this.muted || event.type !== "input_transcript.added") return;
        // v3 emits a fragment every few syllables. Hold the reference
        // steady within the phrase even when a reply overlaps it.
        const now = performance.now();
        if (!part.trim() && now - this.lastInput > 1100) return;
        if (part.trim()) this.activity.heard(now);
        const fresh = now - this.lastInput > 1100;
        this.lastInput = now;
        this.append("user", part, before, fresh);
        if (!fresh) return;
        const next = voiceContext(this.context().ctx);
        if (next === last) return;
        if (this.socket?.readyState !== WebSocket.OPEN) return this.end("Voice connection lost.");
        this.socket.send(next);
        last = next;
      };
      await peer.setLocalDescription(await peer.createOffer());
      if (this.ended) return;
      const scheme = location.protocol === "https:" ? "wss" : "ws";
      const ws = this.socket = new WebSocket(`${scheme}://${location.host}/ws/kai-voice/${encodeURIComponent(this.workspace)}/${encodeURIComponent(id)}`);
      ws.onopen = () => {
        if (this.ended) return;
        last = this.paused ? "" : voiceContext(this.context().ctx);
        ws.send(JSON.stringify({ type: "auth", token: getToken() ?? "" }));
        ws.send(JSON.stringify({ sdp: peer.localDescription?.sdp, context: INTRO + last, view: true }));
      };
      ws.onmessage = ({ data }) => {
        if (this.ended) return;
        let frame;
        try { frame = decodeVoiceFrame(JSON.parse(data)); } catch { frame = null; }
        if (!frame) return this.end("Invalid Codex voice response.");
        if ("error" in frame) return this.end(frame.error);
        if ("request" in frame) {
          void this.replyView(ws, frame);
          return;
        }
        void peer.setRemoteDescription({ type: "answer", sdp: frame.sdp })
          .catch(() => this.end("Couldn’t connect audio to Codex."));
      };
      ws.onclose = () => this.end("The Codex voice connection closed.");
    } catch (e) {
      this.end(e instanceof Error ? e.message : "Couldn’t start Codex voice.");
    }
  }

  private async capture(): Promise<void> {
    const mic = await openMicrophone(getSetting("chat.voiceMicrophone"));
    if (this.ended) {
      for (const track of mic.getTracks()) track.stop();
      return;
    }
    this.mic = mic;
    this.syncAudio();
    for (const track of mic.getTracks()) track.onended = () => this.end("Microphone disconnected.");
  }

  private onExit = () => this.end();
  private onFocusChange = (event: Event) => {
    this.blurred = event.type === "blur";
    this.syncAudio();
  };

  setHidden(hidden: boolean): void {
    this.hidden = hidden;
    this.syncAudio();
  }

  // The shortcut, app focus and manual mute are independent. A late mic
  // grant or returning to the window must never undo another pause.
  private syncAudio = () => {
    this.paused = this.hidden || this.blurred || !!document.hidden;
    if (this.paused || this.muted) this.lastInput = -Infinity;
    for (const track of this.mic?.getTracks() ?? []) track.enabled = !this.paused && !this.muted;
    if (this.player) this.player.muted = this.paused;
  };

  private async replyView(ws: WebSocket, frame: ViewRequest): Promise<void> {
    const unavailable = { context: "Voice paused.", jpeg: null };
    const blocked = () => this.paused || this.muted || this.ended || !assistantUi.open;
    const view = blocked() ? unavailable : await voiceView(this.context(), frame.include_view);
    if (this.ended || ws.readyState !== WebSocket.OPEN) return;
    const reply = { request: frame.request, ...(blocked() ? unavailable : view) };
    ws.send(new TextEncoder().encode(JSON.stringify(reply)));
  }

  toggleMute(): void {
    if (!this.ready || this.ended) return;
    this.muted = !this.muted;
    this.syncAudio();
  }

  end(reason?: string): void {
    if (this.ended) return;
    this.ended = true;
    clearTimeout(this.deadline);
    clearInterval(this.meter);
    window.removeEventListener("pagehide", this.onExit);
    window.removeEventListener("blur", this.onFocusChange);
    window.removeEventListener("focus", this.onFocusChange);
    document.removeEventListener("visibilitychange", this.syncAudio);
    for (const track of this.mic?.getTracks() ?? []) track.stop();
    this.socket?.close();
    if (this.player) {
      this.player.pause();
      this.player.srcObject = null;
    }
    this.peer?.close();
    void this.output?.close();
    if (assistantUi.voice === this) {
      assistantUi.voice = null;
      assistantUi.voiceError = reason ?? null;
    }
  }
}
