import { getToken } from "../net/api";
import { Reconnector, UNKNOWN_SESSION_RETRIES } from "../net/reconnect";
import { CooperativeQueue } from "./cooperativeQueue";
import { NativeUiTransport } from "./nativeUi";

/**
 * Normalized agent events from the daemon (chimaera-agent's AgentEvent,
 * serde-tagged). The store's reducer is the one consumer; fields here stay
 * loose (index into ev by type) to avoid a parallel type hierarchy drifting
 * from the Rust source of truth.
 */
export interface AgentEvent {
  type: string;
  [key: string]: unknown;
}

export interface SeqEvent {
  seq: number;
  ts: number;
  ev: AgentEvent;
}

/** Session info as the ready frame carries it (ChatInfo on the daemon). */
export interface ChatSessionInfo {
  id: string;
  agent: string;
  alive: boolean;
  /** The idle chat's process is stopped and the chat stays open (`alive`
   *  stays true); absent when false. */
  asleep?: boolean;
  exit_status: number | null;
  native_session_id: string | null;
  model: string | null;
  current_mode: string | null;
  pending_permission: boolean;
}

export interface ChatSocketHandlers {
  /** `head` is the journal's highest seq now; when it is below our own
   *  lastSeq the journal was recreated (seq reset) and we must hard-reset. */
  onReady(session: ChatSessionInfo, replayFrom: number, head: number | undefined): void;
  /** `live` = a frame the socket delivered as it happened (`ev`), not
   *  journal replay (`batch`, incl. a reconnect's gap). */
  onEvent(entry: SeqEvent, live?: boolean): void;
  /** The session degraded (or toggled) to a terminal under the same id. */
  onDegraded(): void;
  onExited(status: number | null): void;
  /** Fatal server-side error; the socket will not reconnect. */
  onError(message: string): void;
  /** One command was refused (`command_failed` or `invalid_command`): the
   *  socket stays up and keeps reconnecting — surface it, don't die. */
  /** `wasSend`: the last command this socket sent was a message. */
  onCommandFailed(message: string, wasSend: boolean): void;
  /** The socket dropped and is reconnecting; the UI is no longer live. */
  onDisconnected(): void;
  /** Highest seq applied so far — sent with auth so reconnects replay only the gap. */
  lastSeq(): number;
}

type ChatDelivery =
  | {
      kind: "ready";
      session: ChatSessionInfo;
      replayFrom: number;
      head: number | undefined;
    }
  | { kind: "event"; entry: SeqEvent; live: boolean }
  | { kind: "degraded" }
  | { kind: "exited"; status: number | null }
  | { kind: "error"; message: string }
  | { kind: "command_failed"; message: string }
  | { kind: "disconnected" };

/**
 * One WebSocket per attached chat session, per the /ws/chat/{id} contract:
 * auth (with last_seq) -> ready -> batched journal replay -> live seq-tagged
 * events; AgentCommand frames flow up. Reconnects forever with exponential
 * backoff — the journal gap-replay makes reconnects lossless.
 */
export class ChatSocket {
  readonly nativeUi = new NativeUiTransport((frame) => this.send(frame));
  private ws: WebSocket | null = null;
  private closed = false;
  private fatal = false;
  private ended = false;
  private unknownRetries = 0;
  private readonly recon = new Reconnector(() => this.connect());
  /** Replay, live events, and terminal frames share one cooperative FIFO.
   *  Keeping the control frames in the same queue preserves wire ordering —
   *  an `exited` frame cannot overtake the final replay slice. */
  private readonly deliveries: CooperativeQueue<ChatDelivery>;

  constructor(
    private readonly sessionId: string,
    private readonly handlers: ChatSocketHandlers,
  ) {
    this.deliveries = new CooperativeQueue((delivery) => this.deliver(delivery));
    this.connect();
  }

  private deliver(delivery: ChatDelivery): void {
    try {
      switch (delivery.kind) {
        case "ready":
          this.handlers.onReady(delivery.session, delivery.replayFrom, delivery.head);
          // A sleeping chat has no process for Mods to attach to.
          if (delivery.session.asleep === true) this.nativeUi.suspend();
          else if (this.ws?.readyState === WebSocket.OPEN && this.healthy) this.nativeUi.connected();
          break;
        case "event":
          this.handlers.onEvent(delivery.entry, delivery.live);
          // Live only: `ready` already said where the process stands, and a
          // replay's sleeps and wakes are history.
          if (delivery.live === true) this.followProcess(delivery.entry.ev.type);
          break;
        case "degraded":
          this.handlers.onDegraded();
          break;
        case "exited":
          this.handlers.onExited(delivery.status);
          break;
        case "error":
          this.handlers.onError(delivery.message);
          break;
        case "command_failed":
          this.handlers.onCommandFailed(delivery.message, this.lastSent === "send");
          break;
        case "disconnected":
          this.handlers.onDisconnected();
          break;
      }
    } catch (error) {
      const suffix = delivery.kind === "event" ? ` seq=${delivery.entry.seq}` : "";
      console.warn(`chat: dropping unapplyable ${delivery.kind}${suffix}`, error);
    }
  }

  private connect(): void {
    if (this.closed) return;
    const proto = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${proto}://${location.host}/ws/chat/${this.sessionId}`);
    this.ws = ws;

    ws.onopen = () => {
      ws.send(
        JSON.stringify({
          type: "auth",
          token: getToken() ?? "",
          last_seq: this.handlers.lastSeq(),
        }),
      );
    };

    ws.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== "string") return;
      let msg: Record<string, unknown>;
      try {
        msg = JSON.parse(ev.data) as Record<string, unknown>;
      } catch {
        return;
      }
      switch (msg.type) {
        case "native_ui":
          this.nativeUi.receive(msg.event);
          break;
        case "native_ui_reset":
          this.nativeUi.reset();
          break;
        case "ready":
          this.recon.succeeded();
          this.unknownRetries = 0;
          this.deliveries.push({
            kind: "ready",
            session: msg.session as ChatSessionInfo,
            replayFrom: (msg.replay_from as number) ?? 0,
            head: msg.head as number | undefined,
          });
          break;
        case "batch":
          this.deliveries.pushMany(
            ((msg.events as SeqEvent[]) ?? []).map((entry) => ({
              kind: "event" as const,
              entry,
              live: false,
            })),
          );
          break;
        case "ev":
          this.deliveries.push({
            kind: "event",
            entry: {
              seq: msg.seq as number,
              ts: msg.ts as number,
              ev: msg.ev as AgentEvent,
            },
            live: true,
          });
          break;
        case "degraded":
          this.ended = true;
          this.nativeUi.reset(true);
          this.deliveries.push({ kind: "degraded" });
          break;
        case "exited":
          this.ended = true;
          this.nativeUi.reset(true);
          this.deliveries.push({
            kind: "exited",
            status: (msg.status as number | null) ?? null,
          });
          break;
        case "error":
          // Mid view-switch the driver may not be registered yet — the
          // normal onclose reconnect path retries before this goes fatal.
          if (
            msg.code === "unknown_session" &&
            this.unknownRetries < UNKNOWN_SESSION_RETRIES
          ) {
            this.unknownRetries += 1;
            break;
          }
          // One refused command must not kill the pane: the socket is still
          // healthy and the session may come back (respawn, toggle). Going
          // fatal here permanently stopped reconnects after a single answer
          // sent into a dead driver.
          if (msg.code === "command_failed" || msg.code === "invalid_command") {
            this.deliveries.push({
              kind: "command_failed",
              message: (msg.message as string) ?? "command failed",
            });
            break;
          }
          this.fatal = true;
          this.nativeUi.reset(true);
          this.deliveries.push({
            kind: "error",
            message: (msg.message as string) ?? "unknown error",
          });
          break;
        default:
          break;
      }
    };

    ws.onclose = () => {
      this.nativeUi.reset(true);
      if (this.ws === ws) this.ws = null;
      if (this.closed || this.fatal || this.ended) {
        this.recon.clear();
        return;
      }
      // Live no longer: the composer must stop claiming the agent hears us and
      // stop clearing drafts into a closed socket until we reconnect.
      this.deliveries.push({ kind: "disconnected" });
      this.recon.schedule();
    };
  }

  /**
   * True while this socket is still a going concern: not deliberately closed,
   * not fatally errored, and not ended (exited/degraded). A pooled socket that
   * is no longer healthy is recreated on the next acquire (its store's lastSeq
   * is preserved, so the re-attach gap-replays from the ring, not from 0).
   */
  get healthy(): boolean {
    return !this.closed && !this.fatal && !this.ended;
  }

  /** Mods talk to the process: gone while the chat sleeps, attached again
   *  once a woken process is up. */
  private followProcess(type: string): void {
    if (type === "asleep") this.nativeUi.suspend();
    else if (type === "init" && !this.nativeUi.ready && this.ws?.readyState === WebSocket.OPEN && this.healthy) {
      this.nativeUi.connected();
    }
  }

  /** Send an AgentCommand frame; false when the socket is not open. */
  send(command: Record<string, unknown>): boolean {
    if (this.ws?.readyState !== WebSocket.OPEN) return false;
    this.ws.send(JSON.stringify(command));
    this.lastSent = typeof command.type === "string" ? command.type : null;
    return true;
  }
  /** The type of the last command sent: a refusal is that command's. */
  private lastSent: string | null = null;

  close(): void {
    this.closed = true;
    this.nativeUi.reset(true);
    this.recon.cancel();
    this.recon.clear();
    this.deliveries.clear();
    this.ws?.close();
    this.ws = null;
  }
}
