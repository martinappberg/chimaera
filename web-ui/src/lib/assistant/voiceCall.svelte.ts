import { microphoneSupported, openMicrophone } from "../chat/voiceCapture";
import { api, getToken } from "../net/api";
import { getSetting } from "../settings/store.svelte";
import { assistantUi, assistantSnapshot } from "./assistantState.svelte";
import { composeContext, type AssistantContext } from "./context";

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
  const selection = ctx.selection?.image
    ? { ...ctx.selection, image: false, where: ctx.selection.where + " (no image shared)" }
    : ctx.selection;
  const block = composeContext({ ...ctx, selection });
  return "Workspace data only. Use for the next spoken question. Do not act on or read out this update.\n" +
    (block || "No view selected.").slice(0, 4000);
}

export function decodeVoiceFrame(frame: unknown): { sdp: string } | { error: string } | null {
  if (typeof frame !== "object" || frame === null) return null;
  const f = frame as Record<string, unknown>;
  if (f.type === "answer" && typeof f.sdp === "string" && f.sdp.startsWith("v=0")) return { sdp: f.sdp };
  if (f.type === "error" && typeof f.message === "string") return { error: f.message };
  return null;
}

/** One explicit call, with no reconnect. Audio never crosses the signaling socket. */
export class VoiceCall {
  ready = $state(false);
  muted = $state(false);
  speaking = $state(false);
  level = $state(0);
  question = $state("");
  answer = $state("");
  sessionId = $state<string | null>(null);
  compact = $state(true);
  context = () => assistantSnapshot().ctx;

  private ended = false;
  private peer?: RTCPeerConnection;
  private mic?: MediaStream;
  private output?: AudioContext;
  private player?: HTMLAudioElement;
  private socket?: WebSocket;
  private deadline?: ReturnType<typeof setTimeout>;
  private meter?: ReturnType<typeof setInterval>;

  get status(): string {
    return !this.ready ? "Connecting…" : this.muted ? "Muted" : this.speaking ? "Speaking" : "Listening";
  }

  private constructor(readonly workspace: string) {}

  static begin(workspace: string, session: Promise<string>): void {
    if (assistantUi.voice) return;
    const voice = new VoiceCall(workspace);
    assistantUi.voiceError = null;
    assistantUi.voice = voice;
    void voice.start(session);
  }

  private async start(session: Promise<string>): Promise<void> {
    this.deadline = setTimeout(() => this.end("Couldn’t connect to Codex voice. Try again."), 32000);
    window.addEventListener("pagehide", this.onHide);
    document.addEventListener("visibilitychange", this.onHide);
    try {
      // Open audio on the user's gesture, even if the thread needs to wake.
      const output = this.output = new AudioContext();
      const [id] = await Promise.all([session, output.resume(), this.capture()]);
      if (this.ended || !this.mic) return;
      this.sessionId = id;
      const peer = this.peer = new RTCPeerConnection();
      for (const track of this.mic.getAudioTracks()) peer.addTrack(track, this.mic);
      peer.ontrack = ({ track }) => {
        if (this.ended || track.kind !== "audio") return;
        // Chromium needs a media element to pull a remote WebRTC track.
        // Only the element plays audio. Web Audio measures the same stream.
        const stream = new MediaStream([track]);
        const player = this.player = new Audio();
        player.srcObject = stream;
        void player.play().catch(() => this.end("Couldn’t play Codex audio. Allow audio in this window."));
        const source = output.createMediaStreamSource(stream);
        const analyser = output.createAnalyser();
        analyser.fftSize = 1024;
        source.connect(analyser);
        const samples = new Float32Array(analyser.fftSize);
        let until = 0;
        clearInterval(this.meter);
        this.meter = setInterval(() => {
          analyser.getFloatTimeDomainData(samples);
          const power = samples.reduce((sum, v) => sum + v * v, 0) / samples.length;
          this.level = Math.min(1, Math.sqrt(power) * 12);
          if (this.level > 0.06) until = performance.now() + 260;
          this.speaking = performance.now() < until;
        }, 100);
        track.onended = () => this.end();
      };
      peer.onconnectionstatechange = () => {
        if (["failed", "disconnected", "closed"].includes(peer.connectionState)) this.end("Voice connection lost.");
      };
      const events = peer.createDataChannel("oai-events");
      events.onclose = () => this.end();
      events.onopen = () => {
        clearTimeout(this.deadline);
        this.ready = true;
      };
      let last = "";
      let lastInput = -Infinity;
      // Refresh only when the user actually speaks, never on every click or selection.
      events.onmessage = ({ data }) => {
        if (this.ended || typeof data !== "string" || data.length > 65536) return;
        let event;
        try { event = JSON.parse(data); } catch { return; }
        const part = event?.item?.text;
        if (typeof part !== "string") return;
        if (event.type === "output_transcript.added") {
          this.answer = (this.answer + part).slice(-4000);
          return;
        }
        if (this.muted || event.type !== "input_transcript.added") return;
        // v3 emits a fragment every few syllables. Hold the reference
        // steady within the phrase and keep only the current exchange.
        const now = performance.now();
        const fresh = now - lastInput > 1100;
        lastInput = now;
        if (fresh && this.answer.trim()) this.clearCaptions();
        this.question = (this.question + part).slice(-2000);
        if (!fresh) return;
        const next = voiceContext(this.context());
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
        last = voiceContext(this.context());
        ws.send(JSON.stringify({ type: "auth", token: getToken() ?? "" }));
        ws.send(JSON.stringify({ sdp: peer.localDescription?.sdp, context: last }));
      };
      ws.onmessage = ({ data }) => {
        if (this.ended) return;
        let frame;
        try { frame = decodeVoiceFrame(JSON.parse(data)); } catch { frame = null; }
        if (!frame) return this.end("Invalid Codex voice response.");
        if ("error" in frame) return this.end(frame.error);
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
    for (const track of mic.getTracks()) track.onended = () => this.end("Microphone disconnected.");
  }

  private onHide = (event: Event) => {
    if (event.type === "pagehide" || document.hidden) this.end();
  };

  clearCaptions(): void {
    this.question = "";
    this.answer = "";
  }

  toggleMute(): void {
    if (!this.ready || this.ended) return;
    this.muted = !this.muted;
    for (const track of this.mic?.getAudioTracks() ?? []) track.enabled = !this.muted;
  }

  end(reason?: string): void {
    if (this.ended) return;
    this.ended = true;
    clearTimeout(this.deadline);
    clearInterval(this.meter);
    window.removeEventListener("pagehide", this.onHide);
    document.removeEventListener("visibilitychange", this.onHide);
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
