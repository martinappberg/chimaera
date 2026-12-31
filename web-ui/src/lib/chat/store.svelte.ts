import { goalLines, parseGoal, parseSchedule, type GoalInfo, type ScheduledJob, type ScheduledWakeup } from "./ahead";
import { usageRows, type UsageRow } from "../shared/usage";
import { SvelteMap } from "svelte/reactivity";
import type { PendingElicitation } from "./elicitation";
/**
 * Per-session chat state: a pure reducer over the normalized agent-event
 * stream. Journal replay and live frames go through the SAME `apply` path
 * (dedup by seq), so reconnects and multi-window views are correct by
 * construction — there is no separate "catch up" code to get wrong.
 */

import { isRealModel } from "./modelPicker";
import { isImagePath } from "../previews/files";
import { artifactMentions, isArtifactPath, keptByMachinery, proseCovered, proseEmbedTargets } from "./artifacts";
import { agentMessageFromEvent, isAgentOrigin, parseAgentText, type AgentMessage } from "./agentMessages";
import type { AgentEvent, ChatSessionInfo, SeqEvent } from "./chatWs";
import { parseCapabilities, type ChatCapabilities } from "./capabilities";
import { agentProductName } from "../shared/agentNames";
import {
  openTurnSummary,
  parseClosedItems,
  parseOpenItems,
  type ClosedOpenItem,
  type OpenItem,
  type OpenTurnSummary,
} from "./openItems";

/** Names a reply may use that still cover their files (a reply listing
 *  thirty outputs covers thirty); resolve candidates from shell text stay
 *  capped (`artifactMentions`' default: one daemon round trip per gallery,
 *  `RESOLVE_MAX` server-side). */
const PROSE_NAMES_MAX = 512;
/** Tool-written files one turn lists: a chip each, so a turn that saved a
 *  directory's worth still ends in a short line. */
const ARTIFACTS_MAX = 24;

/** The single leading notice a client-side transcript trim leaves behind. */
const TRIM_NOTICE = "earlier history trimmed";

/** Client-side cap for LIVE tool output accumulated from `tool_output_delta`.
 *  The server caps the AUTHORITATIVE result it journals (chimaera-agent
 *  `cap_output`: 12 KiB head + 4 KiB tail behind a "[N bytes omitted]"
 *  marker), but the deltas streamed AHEAD of that result used to accumulate
 *  unboundedly here. Mirror the server's budget and marker so the live and
 *  settled presentations agree: keep the fixed head, roll the tail. All
 *  budgets are UTF-8 BYTES, like the server's — counted incrementally (one
 *  TextEncoder pass per delta), never by re-encoding the accumulation. */
const TOOL_OUTPUT_HEAD = 12 * 1024;
const TOOL_OUTPUT_TAIL = 4 * 1024;
/** Trim hysteresis: let the rolling tail run this far past its budget, then
 *  re-slice once — one string rebuild per ~4 KiB of overflow, not per delta. */
const TOOL_OUTPUT_SLACK = 4 * 1024;

const utf8 = new TextEncoder();
const utf8Len = (s: string): number => utf8.encode(s).length;

function codePointBytes(cp: number): number {
  return cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
}

/** Largest UTF-16 index whose prefix fits `budget` UTF-8 bytes — always a
 *  code-point boundary (surrogate pairs move as one). */
function byteFloorIndex(s: string, budget: number): number {
  let bytes = 0;
  let i = 0;
  while (i < s.length) {
    const cp = s.codePointAt(i) as number;
    const size = codePointBytes(cp);
    if (bytes + size > budget) break;
    bytes += size;
    i += cp > 0xffff ? 2 : 1;
  }
  return i;
}

/** Smallest UTF-16 index from which the suffix fits `budget` UTF-8 bytes,
 *  plus that suffix's exact byte size — code-point boundaries throughout. */
function byteTailIndex(s: string, budget: number): { index: number; bytes: number } {
  let bytes = 0;
  let i = s.length;
  while (i > 0) {
    let j = i - 1;
    const unit = s.charCodeAt(j);
    if (unit >= 0xdc00 && unit <= 0xdfff && j > 0) j -= 1; // low surrogate → whole pair
    const size = codePointBytes(s.codePointAt(j) as number);
    if (bytes + size > budget) break;
    bytes += size;
    i = j;
  }
  return { index: i, bytes };
}

/** Bookkeeping for one live output stream — the sole holder of the byte
 *  counts and (once capped) the head/tail split, so the rendered text is
 *  rebuilt without re-parsing its own elision marker back out of display
 *  text (agent output could forge one). */
type OutputClip =
  | { capped: false; bytes: number }
  | { capped: true; head: string; tail: string; tailBytes: number; omittedBytes: number };

/** The server's own marker shape (model.rs `cap_head_tail`). */
function clipText(clip: { head: string; tail: string; omittedBytes: number }): string {
  return `${clip.head}\n… [${clip.omittedBytes} bytes omitted] …\n${clip.tail}`;
}

/** That same marker, for ABSORBING an existing elision when re-capping text
 *  that already carries one (a straggler delta appended to a server-capped
 *  authoritative result) — the counts merge so markers can never nest. A
 *  forged marker in agent output merges too; that only perturbs the
 *  display-only byte count, never what is retained. */
const ELISION_MARKER = /\n… \[(\d+) bytes omitted\] …\n/;

/** Events that materially change the scrollable conversation. The socket seq
 * also advances for header/control telemetry (models, rate limits, context),
 * which must not read as unread chat activity. */
const TRANSCRIPT_EVENTS = new Set([
  "init",
  "user_message",
  "user_message_update",
  "agent_message",
  // "checkpoint" is deliberately absent: it touches the version conditionally
  // (only when it mutates a rendered block — see its reducer case), because a
  // checkpoint landing on a still-queued send changes nothing the reader sees
  // and must not defeat the activation early-out or light the unread chip.
  "message_chunk",
  "thought_chunk",
  "tool_call",
  "tool_call_update",
  "tool_output_delta",
  "tool_summary",
  "subagent_finished",
  "permission_request",
  "permission_resolved",
  "question_request",
  "question_resolved",
  "elicitation_request",
  "elicitation_resolved",
  "usage_report",
  "messages_superseded",
  "thought_retracted",
  "notice",
  "turn_completed",
  "turn_aborted",
  "turn_cause",
  "turn_waiting",
  "thread_suggestion",
  // "goal" is deliberately absent: a Codex goal reports its token count
  // every few seconds; only the lines it adds touch the transcript.
  // "open_items" likewise: a restated list adds no line.
  "truncated",
  "mode_switch",
  "forked",
  "error",
  "exited",
]);

export interface ToolContent {
  kind: "output" | "diff" | "batch";
  text?: string;
  path?: string;
  old_text?: string | null;
  new_text?: string;
  truncated?: boolean;
  diffs?: ToolContent[];
}

/** One plan row. `content` is the display text every agent fills; the rest is
 *  richness only claude's `Task*` family carries, so it is all nullable — a
 *  TodoWrite or codex plan simply has none of it. */
export interface PlanEntry {
  content: string;
  status: "todo" | "in_progress" | "done";
  /** The agent's own task id ("1", "2", …) — what `blockedBy` refers to. */
  id: string | null;
  /** Present-continuous form ("Running tests"), shown while in progress. */
  activeForm: string | null;
  description: string | null;
  /** Owning agent name, once claimed. */
  owner: string | null;
  /** Ids of still-open tasks that must finish first (server-filtered to the
   *  ones still open). Orthogonal to `status` — a blocked task is still todo. */
  blockedBy: string[];
}

export interface PermissionOption {
  id: string;
  label: string;
  kind: "allow_once" | "allow_always" | "reject_once" | "reject_always";
}

/** How a tool's permission prompt ended (`ChatBlock` tool rows). */
export type ToolDecision = "allowed" | "always" | "denied" | "lapsed";

export interface PendingPermission {
  requestId: string;
  toolCallId: string | null;
  title: string;
  options: PermissionOption[];
  inputPreview: unknown;
  /** Plan markdown when this is a plan approval (claude ExitPlanMode) —
   *  non-null ⇒ rendered as the plan-approval card. */
  plan: string | null;
}

export interface QuestionOption {
  label: string;
  description: string;
}

export interface Question {
  id: string;
  header: string;
  question: string;
  options: QuestionOption[];
  multiSelect: boolean;
}

export interface PendingQuestion {
  requestId: string;
  questions: Question[];
  /** Absolute Unix-millisecond auto-skip deadline (Codex only). Absolute so
   *  journal replay preserves the original countdown rather than restarting. */
  expiresAtMs: number | null;
}

export interface CheckpointRef {
  /** The user message's own uuid — the rewind_files key. */
  id: string;
  /** The message preceding it — the conversation-fork resume point. */
  preceding: string | null;
  /** The checkpoint's journal seq (compared with `lastCompactionSeq`). */
  seq?: number;
}

/** A message sent to a sleeping chat, until its process echoes it. */
export interface SleepSend {
  key: number;
  text: string;
  /** Images sent with it: counted, since the saved copies come with the echo. */
  attachments: number;
  /** The wake failed (`exited`): kept, marked "not delivered", so the words
   *  are not lost. */
  dropped: boolean;
}

/** A user message the agent has NOT consumed yet — shown in the scrollable
 *  transcript tail, deliberately kept OUT of transcript `blocks` so it can
 *  never splice into a running turn's output. Rebuilt purely from journaled
 *  events (`UserMessage{queued}` + its `UserMessageUpdate`), so replay agrees:
 *  `sent` moves it into `blocks`, `cancelled` removes it, `dropped` keeps it
 *  here marked "not delivered". */
export interface PendingSend {
  /** Delivery key (the wire's client-minted uuid) — the `UserMessageUpdate` /
   *  `CancelQueued` match key. */
  id: string;
  text: string;
  attachments: number;
  /** The daemon's saved copies of the images (see the user block). */
  attachmentPaths: string[];
  /** Its checkpoint anchor arrives (claude) right after the queued echo; kept
   *  here so it rides along when the send is promoted into `blocks`. */
  checkpoint: CheckpointRef | null;
  /** queued = still waiting for the agent (a Stop does NOT drop it — the queue
   *  delivers after the aborted turn; its ✕ is how you discard one); dropped =
   *  genuinely undeliverable (the agent process died / a codex steer failed for
   *  good) — kept visible as "not delivered" so the text can be copied and
   *  re-sent, until its ✕ dismisses it (the same `cancel_queued` command; the
   *  driver's tombstone `Cancelled` makes the dismissal survive replay). */
  state: "queued" | "dropped";
  /** Sent with `send_after_turn`: held until the running turn ends instead of
   *  being read at the agent's next step (the wire's `after_turn`, absent =
   *  false). Fixed at the echo — Send now reads it early, never re-labels it. */
  afterTurn: boolean;
  /** The echo's origin: "agent"/"mastermind" is other agents' messages the
   *  daemon steered in (a Codex steer waiting for the next step) — it
   *  promotes to an `agent_message` block, and a drop means it stayed in the
   *  reader's inbox. Null = this workbench's user typed it. */
  origin: string | null;
}

/** A waiting message withdrawn to be edited: its words go back to the
 *  composer of the view that asked (`owner`). */
export interface EditedSend {
  id: string;
  text: string;
  attachmentPaths: string[];
  /** Null once the asking view closed: any view of the chat takes it. */
  owner: object | null;
}

/** Identity every transcript block carries alongside its variant body. */
interface BlockIdentity {
  /** Stable per-store row identity — the transcript's keyed-render key.
   *  Array indices shift when the cap trims the front, remounting every
   *  index-keyed row at once; this uid never does. Minted monotonically per
   *  store instance (the pooled store outlives tab switches and view
   *  eviction; a full page reload rebuilds everything anyway). */
  uid: number;
}

/** A block body before {@link ChatStore} stamps its identity. Distributes over
 *  the union so each variant keeps its discriminant. */
type BlockBody<T = ChatBlock> = T extends unknown ? Omit<T, "uid"> : never;

export type ChatBlock = BlockIdentity &
  ({
      /** A DELIVERED user message, in transcript order. A queued send is NOT a
       *  block — it lives in `pendingSends` until it resolves `sent`, then it
       *  is appended here at the current end (where the agent read it: a step
       *  boundary mid-turn, or the turn it opened), never spliced into output
       *  already rendered. So a user block in `blocks` is always one the agent
       *  received. */
      kind: "user";
      text: string;
      attachments: number;
      /** The daemon's saved copies of the image attachments (absolute paths
       *  on the session's host, in order) — the bubble's thumbnails. Can be
       *  shorter than `attachments` (a failed save; old journals, Remote
       *  Control and seeded history carry none), and the rest stay a count. */
      attachmentPaths: string[];
      checkpoint: CheckpointRef | null;
      /** Delivery key (the wire's client-minted uuid); null on old journals,
       *  transcript-seeded messages, and permission-feedback echoes. */
      id: string | null;
      /** "remote" when a Remote Control client (phone / claude.ai) injected
       *  the message through the agent's own bridge; null when this
       *  workbench sent it. */
      origin: string | null;
      /** Inclusive journal boundary for a portable fork through this row. */
      forkSeq: number;
      /** The agent read it inside a running turn (a waiting send taken at a
       *  step boundary), so it joined that turn instead of opening one. */
      midTurn?: true;
    }
  | {
      kind: "message";
      text: string;
      turnId: string;
      /** Native render-site identity, absent on older journals and other providers. */
      nativeMessageId?: string;
      nativeFirstOfReply?: boolean;
      /** Wall-clock timestamp of the first text chunk in this assistant block.
       *  Journal-backed so replay and reconnect preserve the original time. */
      sentAtMs: number;
      /** Inclusive journal boundary for a portable fork through this row. */
      forkSeq: number;
      /** Codex thread/fork can use turnId only after this is the completed
       *  turn's final assistant block. */
      nativeTurnComplete: boolean;
    }
  | {
      /** Messages from other agents in the workspace (agent communication).
       *  Two carriers, one card: a Claude chat's hook delivery (the journal's
       *  `agent_message` — context at the agent's next step, no user
       *  message), and a real send (`user_message` with origin "agent" /
       *  "mastermind": a Codex steer, a wake, the user's hand-over) whose
       *  text holds one or more header-framed messages (`agentMessages.ts`).
       *  Never a rewind or fork point: the reader didn't write it. */
      kind: "agent_message";
      via: "hook" | "send";
      /** In order; empty when no header parsed — the card shows `text`. */
      messages: AgentMessage[];
      /** The send's leading "why" line (brackets removed), if any. */
      caption: string | null;
      /** The delivered text as written. */
      text: string;
      /** Sent under the Mastermind's origin (the plain card's style when no
       *  header parsed; parsed cards carry their own flag). */
      mastermind: boolean;
      /** The send's delivery key (its checkpoint lands here, unused); null
       *  for a hook delivery. */
      id: string | null;
      /** Read inside a running turn (a hook, or a steer taken at a step) —
       *  it joined that turn instead of opening one. */
      midTurn?: true;
    }
  | {
      kind: "thought";
      text: string;
      turnId: string;
      /** Journal time the thought began (including an earlier `thinking_tokens`
       *  phase signal, e.g. Codex reasoning before its summary arrives), and
       *  the time its last chunk or the next step arrived. */
      startedAtMs?: number;
      endedAtMs?: number;
    }
  | {
      /** A structured question, folded into history at the position it was
       *  asked. While pending it renders nothing here (the interactive card
       *  is the overlay); once resolved it renders as a quiet answered card —
       *  question + chosen labels — and replay rebuilds the same. */
      kind: "question";
      id: string;
      questions: Question[];
      /** Chosen labels per question id; empty = resolved without an answer
       *  (cancelled/expired, or a pre-answers journal). */
      answers: Record<string, string[]>;
      resolved: boolean;
    }
  | {
      kind: "tool";
      id: string;
      nativeName?: string;
      nativeInput?: unknown;
      nativeOutput?: unknown;
      tool: string;
      title: string;
      locations: string[];
      status: "pending" | "in_progress" | "completed" | "failed";
      content: ToolContent | null;
      denied: boolean;
      /** The user answered this tool's permission prompt with an allow option
       *  (claude `allow_*`, codex `accept*`) — distinct from a plain completion
       *  so the card can read "allowed" rather than dumping the command. */
      allowed: boolean;
      /** How this call's permission prompt ended, in the user's terms: the
       *  row's own mark is the transcript's record of it (no separate line).
       *  `always` = an allow that also saved a rule; `lapsed` = the prompt
       *  went away unanswered (cancelled, expired). Absent: never asked. */
      decision?: ToolDecision;
      /** The option's label as the agent worded it ("Allow Always (risky)"). */
      decisionLabel?: string;
      /** Live output streamed ahead of the authoritative result. */
      streaming: boolean;
      /** Process-owned work that may outlive its parent turn (Codex collab
       *  agents). Turn-end reconciliation must leave this row live until its
       *  own completion event or driver exit. */
      crossTurn: boolean;
      /** The agent's past-tense label for the batch this call belonged to
       *  (claude `tool_use_summary`, "Listed files in directory") — the tool
       *  group's title once it lands, a model round after the batch. */
      summary: string | null;
      /** Journal time the call first appeared, and the time it reached a
       *  terminal status (absent on a row reconciled at turn end, whose real
       *  end was never seen). The row's elapsed/duration; journal-backed, so
       *  replay shows the same durations. */
      startedAtMs?: number;
      endedAtMs?: number;
      /** The whole command an execute tool ran (the title keeps ~120 chars,
       *  and claude's `cd "…/abs/path" && …` prefix eats them): what the
       *  turn-end gallery scans for the files a script wrote. */
      command: string | null;
    }
  | {
      kind: "notice";
      text: string;
      tone: "info" | "error";
      signIn?: boolean;
      /** The user stopped the turn here; drawn as a stop mark. */
      stop?: boolean;
      /** The turn failed here: the agent's reason as it gave it ("" when it
       *  gave none). Drawn as a failure row (`FailureRow`); `text` keeps the
       *  "turn failed: …" line for find and copy. */
      reason?: string;
    }
  | {
      /** A turn nobody typed: the agent woke on its own — a monitor event, a
       *  scheduled wake-up, work it left running. The wire never carries the
       *  trigger's text (the CLI injects it inside its own queue), so this
       *  names only what is knowable: which live watch could have fired. */
      kind: "wake";
      /** `wakeup` / `job` / `goal`: the driver named what fired (the
       *  `turn_cause` that follows the turn's start). */
      cause: "monitor" | "background" | "self" | "wakeup" | "job" | "goal";
      /** The one live monitor's description, when exactly one is watching;
       *  a wakeup's reason; the prompt a job sent. */
      label: string | null;
      /** A job's schedule in the agent's words ("Every 10 minutes"). */
      schedule?: string | null;
    }
  | {
      /** A goal moving: set, a failed check, paused, achieved, cleared —
       *  one quiet line in the agent's own words (see `ahead.ts`). */
      kind: "goal";
      label: string;
      detail: string | null;
      title: string | null;
      tone: "plain" | "done" | "warn";
    }
  | ({
      /** What a turn did to the agent's open items, closing the turn after
       *  its answer (and its "written this turn" line): the items it left
       *  open or reworded, how many earlier ones still wait, and what it
       *  settled. Built by the reducer at the turn's close from the list at
       *  its start and end (`openTurnSummary`), so replay rebuilds it. */
      kind: "open_turn";
      /** The journal seq of the event that closed the turn. */
      seq: number;
    } & OpenTurnSummary)
  | {
      /** Work that ran beside the conversation just ended — a subagent
       *  (with its report), a background command, or a monitor watch.
       *  Folded where the end landed, so the transcript says when the
       *  result arrived, not only when the work began. */
      kind: "finished";
      source: "agent" | "task" | "monitor";
      /** The agent's label ("Measure file sizes") or the CLI's own close
       *  sentence ('Background command "…" completed (exit code 0)'). */
      title: string;
      /** completed | failed | stopped — verbatim from the wire. */
      status: string;
      /** Footprint ("2 tools · 12.3k tokens · 4s"), when known. */
      stats: string | null;
      /** A subagent's report (untrusted markdown, capped by the driver). */
      result: string | null;
      /** File holding a background task's full output. */
      outputFile: string | null;
      /** The subagent's tool row, when its end named one — the key its
       *  model and conversation are known by (`ChatStore.subagents`). */
      rowId: string | null;
    }
  | {
      kind: "turn_end";
      costUsd: number | null;
      outputTokens: number;
      durationMs: number;
      /** Files this turn's edit tools wrote (absolute paths, the tools' own
       *  locations) that the prose did not already show — the "written this
       *  turn" gallery after the closing prose. */
      artifacts: string[];
      /** Artifact-shaped paths the turn's commands and outputs MENTION (as
       *  written): candidates for files written by shell commands. The gallery keeps
       *  those the daemon confirms were modified between `startedAtMs` and
       *  `endedAtMs` (artifacts.ts). */
      mentioned: string[];
      /** What the turn wrote that the prose already showed (an embedded
       *  figure, a linked file; tool paths absolute, shell names as
       *  written): the gallery is the remainder — it says "also", and widens
       *  a chip's name against these too (`docs/notes.md` beside a linked
       *  `notes.md`). */
      covered: string[];
      /** Journal timestamps of the turn's start and end (daemon clock). */
      startedAtMs: number | null;
      endedAtMs: number | null;
      /** The turn was stopped or failed; its files still show. */
      aborted: boolean;
    }
  | {
      /** An agent's suggestion to hand a side task to a new thread (a
       *  conversation under this one). Upserted by `id` where the first
       *  `thread_suggestion` landed; a later one fills fields and marks
       *  `started` (the new thread's origin). Every string is the agent's:
       *  plain text only. */
      kind: "thread_suggestion";
      id: string;
      title: string;
      prompt: string;
      why: string | null;
      /** The suggesting agent's proposal; the card lets the user change both. */
      agent: string | null;
      model: string | null;
      started: string | null;
      /** The user answered it another way: "here" (asked this agent to do
       *  it in this conversation) or "dismissed". */
      closed: "dismissed" | "here" | null;
      /** Proposed as a session of its own (a row beside this chat) instead
       *  of a thread under it; the card lets the user start it either way. */
      standalone: boolean;
    }
  | { kind: "usage"; windows: UsageWindow[] });

export interface RateLimitInfo {
  utilization: number;
  label: string | null;
  resetsAt: string | null;
  limitReached: boolean;
  /** Every window the agent reported with it (Claude's session + weekly,
   *  Codex's primary/secondary); empty from older journals and agents that
   *  report one window — the fields above are then the only one. */
  windows: UsageRow[];
}

export interface RewindReport {
  userMessageId: string;
  canRewind: boolean;
  filesChanged: string[];
  applied: boolean;
  error: string | null;
}

export interface McpServer {
  name: string;
  status: string;
  tools: number;
  error: string | null;
}

export interface UsageWindow {
  label: string;
  /** 0-100. */
  utilization: number;
  resets_at?: string | null;
}

/** One running background task (claude's backgrounded Bash / workflows).
 *  Mirrors the wire's `background_tasks` set member. */
export interface BackgroundTask {
  /** The agent's own task key — sent back verbatim as stop_task's task_id. */
  id: string;
  /** Lane name, verbatim (local_bash, local_workflow, …). */
  taskType: string;
  description: string;
  /** The agent's own status word (`running` until it patches it). */
  status: string;
  /** Driver-stamped epoch ms at first sight — the elapsed display's anchor. */
  startedAtMs: number;
  /** The workflow's meta.name (local_workflow lanes) — the row's title. */
  workflowName: string | null;
  /** Per-agent progress (capped server-side, newest kept) — the dot row. */
  agents: WorkflowAgent[];
  /** Aggregates counted over the WHOLE wire list — honest beyond the cap. */
  agentsTotal: number;
  agentsDone: number;
  /** A Monitor watch (streams events into the conversation until its source
   *  ends) rather than a job that runs to a result. */
  monitor: boolean;
  /** Housekeeping the agent flags ambient: listed, never announced. */
  ambient: boolean;
  /** The model serving a subagent lane, in the agent's own words. */
  model: string | null;
}

/** What the agent has said about one subagent (the `subagent_info` event,
 *  latest-wins per tool row). A field stays null until the wire names it. */
export interface SubagentInfo {
  /** The agent's own key for the subagent: what its conversation is read
   *  by (claude's task id, codex's child thread id). */
  agentId: string | null;
  /** The model serving it, in the agent's own words. */
  model: string | null;
  /** The agent's name for the kind of subagent ("general-purpose"). */
  agentType: string | null;
}

/** Subagents remembered per chat. Far above what one conversation spawns;
 *  past it the oldest are forgotten (their rows lose the model chip). */
const SUBAGENTS_CAP = 512;

/** One workflow agent's progress (a `BackgroundTask.agents` member). */
export interface WorkflowAgent {
  /** The workflow's own 1-based agent number. */
  index: number;
  label: string;
  /** The wire's state word verbatim (start | done | …) — never remapped. */
  state: string;
  /** Head of the agent's final text, once done. */
  resultPreview: string | null;
}

export interface RemoteControlInfo {
  state: "connecting" | "connected" | "error";
  /** The session's own page on the vendor's site (claude.ai/code/…). */
  sessionUrl: string | null;
  name: string | null;
  /** The vendor's words on an error (or a bridge detail). */
  detail: string | null;
}

/** A permission decision's history row. An agent's title can be a whole
 *  multi-line command, so the row names the request by its first line. */
function decisionLine(title: string, label: string): string {
  const trimmed = title.trim();
  const first = trimmed.split("\n", 1)[0].trimEnd();
  return `${first}${first.length < trimmed.length ? " …" : ""} — ${label}`;
}

/** The transcript line a finished compaction leaves. The agent's own
 *  compaction says so (both CLIs call it auto-compact); one the user asked
 *  for, or one whose trigger the wire didn't name, reads plain. */
export function compactionNotice(preTokens: unknown, trigger: unknown): string {
  const what = trigger === "auto" ? "context auto-compacted" : "context compacted";
  return typeof preTokens === "number"
    ? `${what} · ${preTokens.toLocaleString()} tokens summarized`
    : what;
}

/** Fold a wire `remote_control` event or an Init's `remote_control` snapshot
 *  (same field names) into the store's shape; off/absent = null. */
function foldRemoteControl(raw: unknown): RemoteControlInfo | null {
  if (raw === null || typeof raw !== "object") return null;
  const ev = raw as Record<string, unknown>;
  const state = ev.state;
  if (state !== "connecting" && state !== "connected" && state !== "error") return null;
  return {
    state,
    sessionUrl: typeof ev.session_url === "string" ? ev.session_url : null,
    name: typeof ev.name === "string" ? ev.name : null,
    detail: typeof ev.detail === "string" ? ev.detail : null,
  };
}

export interface ModeInfo {
  id: string;
  label: string;
}

export interface SlashCommand {
  name: string;
  description?: string;
  /** Codex `skills/list` path. Present only for real skill entries, so the
   *  composer can add the protocol-native skill block when the slash token is
   *  used inline or as a whole message. */
  skill_path?: string;
}

/** The daemon's bound on a slash catalog (`SLASH_COMMANDS_CAP`): Claude lists
 * 86 commands on an ordinary account, so the 64 that fits models and modes
 * cut the end of the list. */
const SLASH_COMMANDS_CAP = 256;

/** Provider/plugin catalogs can repeat ids. Bound and deduplicate before
 * they reach keyed menus; Init and later catalog updates use the same parser. */
function catalogRows(value: unknown, key: string, cap = 64): Record<string, unknown>[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  return value.slice(0, cap).filter((row): row is Record<string, unknown> => {
    if (row === null || typeof row !== "object") return false;
    const id = row[key];
    if (typeof id !== "string" || id.length === 0 || id.length > 512 || seen.has(id)) return false;
    seen.add(id);
    return true;
  });
}

/** A plan's steps and their states — what the agent changing its plan
 *  means, without the detail fields a resync may fill in or drop. */
function planSteps(plan: readonly PlanEntry[]): string {
  return JSON.stringify(plan.map((e) => [e.id, e.content, e.status]));
}

export class ChatStore {
  blocks = $state<ChatBlock[]>([]);
  pending = $state<PendingPermission[]>([]);
  /** Structured questions from the agent (claude AskUserQuestion / codex
   *  requestUserInput) — rendered as QuestionCards. */
  questions = $state<PendingQuestion[]>([]);
  elicitations = $state<PendingElicitation[]>([]);
  plan = $state<PlanEntry[]>([]);
  /** The plan changed since the latest turn started. A finished plan stays
   *  pinned (folded) while this holds; the next turn that starts without
   *  touching it means the agent moved on, and the card lets it go. */
  planTouched = $state(false);
  /** The agent's open items (`open_items`, a level-set): notes on what it
   *  decided for the user and left open. Ends with the chat. */
  openItems = $state<OpenItem[]>([]);
  /** Bumped when a turn's open-items block is added or the transcript is
   *  rebuilt: what a lookup of those blocks (`openMarkerUids`) re-reads on,
   *  with `trimmedCount`, instead of on every chunk. */
  openMarkerVersion = $state(0);
  /** The running turn's open items: the list at its start and what it
   *  closed so far. Null between turns. */
  private openTurn: { start: OpenItem[]; closed: ClosedOpenItem[]; startedMs: number; known: boolean } | null = null;
  /** Whether `openItems` is the whole truth: false from a journal that
   *  begins after a cut (compaction, a `truncated` marker) until the next
   *  `open_items` level-set restates the list. A turn begun on an unknown
   *  baseline tells raised items by their stamps (`openTurnSummary`). */
  private openBaselineKnown = true;
  /** The questions of every open item this chat's journal has named, open or
   *  closed: a sent line in a reply tag's form is drawn as its pill only for
   *  one of these (`replyTags.ts` `sentTagSegments`). Bounded. */
  readonly openQuestions = new Set<string>();
  /** Items the agent settled with its decision, by id (the newest record):
   *  a Reply to one on an old turn-end block says what it went with. */
  openSettled = $state.raw<ReadonlyMap<string, ClosedOpenItem>>(new Map());
  /** Journal time of the running turn's start (0 between turns). */
  get turnStartMs(): number {
    return this.running ? (this.turnStartedAt ?? 0) : 0;
  }
  initialized = $state(false);
  startupDetail = $state<string | null>(null);
  model = $state<string | null>(null);
  /** Accepted model command awaiting the provider's read-back. */
  pendingModel = $state<string | null>(null);
  modes = $state<ModeInfo[]>([]);
  capabilities = $state<ChatCapabilities | null>(null);
  currentMode = $state<string | null>(null);
  slashCommands = $state<SlashCommand[]>([]);
  running = $state(false);
  /** The agent is summarizing conversation history to reclaim its context
   *  window. Journal-derived (not an optimistic button state), so automatic
   *  compaction and reconnect/replay behave exactly like manual /compact. */
  compacting = $state(false);
  /** What the agent is doing RIGHT NOW, for the live status row:
   *  thinking (reasoning deltas), writing (prose deltas), a tool title,
   *  or waiting (turn open, nothing streaming yet). */
  activity = $state<null | { kind: "thinking" | "writing" | "tool" | "waiting"; detail: string }>(
    null,
  );
  /** Output tokens generated so far in the running turn (`turn_tokens`,
   *  latest-wins) — the status line's counter. 0 between turns. */
  turnTokens = $state(0);
  /** The agent's own phrase for what it is doing now (claude
   *  `task_summary`, "Counting files") — preferred over the generic phase
   *  word in the status line. Cleared at every turn boundary. */
  activityLine = $state<string | null>(null);
  exited = $state<null | { status: number | null }>(null);
  /** The daemon stopped this idle chat's process (`asleep`) and kept the
   *  chat: it looks and behaves like an idle one (`exited` stays null), and
   *  the next message starts a process again. A fresh `init` ends it. */
  asleep = $state(false);
  /** This view asked a sleeping chat to start (a send, or the composer's
   *  `wake`). Local, never replayed; it ends with the sleep. */
  private wakeAsked = $state(false);
  /** A sleeping chat's process is starting for someone: the quiet
   *  "Resuming…" line, in place of a startup screen. A wake from elsewhere
   *  shows through the `startup_progress` it journals. */
  get resuming(): boolean {
    return this.asleep && (this.wakeAsked || this.startupDetail !== null || this.sleepSends.some((s) => !s.dropped));
  }
  /** Note a wake this view asked for; nothing while the chat is awake. */
  markWakeAsked(): void {
    if (this.asleep) this.wakeAsked = true;
  }
  /** What this view sent a sleeping chat, drawn as sent at once: the daemon
   *  holds the command, and the new process echoes it only once started.
   *  Each leaves at the next echo of a message the user typed, in order;
   *  local, never replayed. */
  sleepSends = $state.raw<SleepSend[]>([]);
  private sleepSendKey = 0;
  /** A send that just left for a sleeping chat; nothing while awake.
   *  `rowAsleep`: the session row already says asleep while this socket's
   *  `asleep` event is still on its way. Held for an awake chat by a stale
   *  row, the bubble only gives way to the echo sooner. */
  holdSleepSend(text: string, attachments: number, rowAsleep = false): void {
    if (!this.asleep && !rowAsleep) return;
    this.sleepSends = [...this.sleepSends, { key: this.sleepSendKey++, text, attachments, dropped: false }];
  }
  /** The daemon refused a message. A send held for a sleeping chat has no
   *  echo to wait for then, so the newest one reads as not delivered
   *  instead of standing as sent. */
  refuseSleepSend(): void {
    const i = this.sleepSends.findLastIndex((s) => !s.dropped);
    if (i < 0) return;
    this.sleepSends = this.sleepSends.map((s, n) => (n === i ? { ...s, dropped: true } : s));
  }
  degraded = $state(false);
  connected = $state(false);
  fatalError = $state<string | null>(null);
  /** Where the fatal came from. A SOCKET fatal (handshake failure) is
   *  disproved by the next successful `ready` — chatPool recreates a fatal
   *  socket against this surviving store with `lastSeq` intact, so no reset
   *  or `init` would otherwise clear it. A JOURNAL fatal (`error{fatal}`) is
   *  the driver's death, not the socket's: it outlives reconnects until a
   *  fresh `init`, a fork, or a journal reset. */
  private fatalSource: "socket" | "journal" | null = null;
  /** Context-window occupancy, 0-100 (claude get_context_usage after each
   *  turn; codex tokenUsage vs modelContextWindow). */
  contextPct = $state<number | null>(null);
  contextTokens = $state<{ total: number; max: number } | null>(null);
  /** Where on that window the agent compacts on its own, in tokens, when it
   *  applies a threshold someone set (claude's percentage override, codex's
   *  post-turn percentage); null at its own default or when it doesn't say. */
  contextCompactAt = $state<number | null>(null);
  /** Journal seq of the latest completed compaction (0: none). Claude can't
   *  resume at a message from before it, so a rewind there is limited. */
  lastCompactionSeq = $state(0);
  /** Streamed account rate-limit telemetry (header chip). */
  rateLimit = $state<RateLimitInfo | null>(null);
  /** Agent's own model catalog (claude initialize.models / codex
   *  model/list), with per-model efforts. `resolved` is the runtime id a
   *  picker value maps to (claude's `model` reports resolvedModel). */
  modelCatalogReceived = $state(false);
  models = $state<
    {
      id: string;
      label: string;
      description: string | null;
      resolved: string | null;
      efforts: string[];
      defaultEffort: string | null;
    }[]
  >([]);
  /** Applied effort/ultracode truth (claude get_settings read-back). */
  effort = $state<string | null>(null);
  ultracode = $state(false);
  /** Whether the agent compacts on its own, as it reports it (claude: the
   *  session's setting, held off by the environment); null = the agent
   *  doesn't say, so no per-chat switch is offered. */
  autoCompact = $state<boolean | null>(null);
  /** The environment variable holding auto-compact off (no switch can turn
   *  it on), e.g. `DISABLE_AUTO_COMPACT`; null when nothing is in the way. */
  autoCompactDisabledBy = $state<string | null>(null);
  /** Latest rewind_files answer; the view gates dialogs on its own intent
   *  flag so replayed reports never reopen UI. */
  rewind = $state<RewindReport | null>(null);
  /** MCP inventory (the /mcp panel). */
  mcpServers = $state<McpServer[] | null>(null);
  /** CLI-suggested next prompt (claude prompt_suggestion) — composer ghost
   *  chip; cleared when the user sends anything. */
  promptSuggestion = $state<string | null>(null);
  /** The agent offers Remote Control here (claude `initialize` offer flags;
   *  codex reports false — its bridge is daemon-level). Init-scoped. */
  remoteControlAvailable = $state(false);
  remoteControlAutoEnable = $state(false);
  /** The live Remote Control bridge (`remote_control` level-set, latest
   *  wins): null = off. Process-owned — a fresh `init` or `exited` clears it. */
  remoteControl = $state<RemoteControlInfo | null>(null);
  /** The agent's live background tasks (the `background_tasks` level-set) —
   *  the background tray. Survives turn ends (background work is cross-turn);
   *  dies with the driver process (cleared on init/exited: the tasks are the
   *  CLI's children). */
  backgroundTasks = $state<BackgroundTask[]>([]);
  /** What the agent scheduled to resume itself (the `schedule` level-set):
   *  claude's pending wakeup and its session jobs. Process-owned like the
   *  background set — the daemon journals the new process's truth at spawn,
   *  and nothing fires in a dead process (cleared on `exited`). */
  wakeup = $state<ScheduledWakeup | null>(null);
  jobs = $state<ScheduledJob[]>([]);
  /** The session's goal (latest-wins `goal`); a finished Codex goal stays
   *  as `complete` until cleared or replaced. */
  goal = $state<GoalInfo | null>(null);
  /** The last goal this transcript named, so a restart re-reporting it is
   *  not a new "Goal set" line. */
  private lastGoalObjective: string | null = null;

  /** Live subagent rows (`tool === "agent"`, pending/in_progress) — the
   *  AgentsTray's source, maintained INCREMENTALLY by the reducer (the
   *  backgroundTasks level-set pattern). Entries are the same reactive block
   *  proxies that live in `blocks`, so in-place progress/status patches land
   *  in the tray directly — without the old per-event re-filter of EVERY
   *  block through its Svelte proxy (O(blocks) per structural/tool event). */
  activeAgents = $state<Extract<ChatBlock, { kind: "tool" }>[]>([]);
  /** What the agent has said about each subagent, by tool row id. Folded
   *  from the journal like everything else, so a replay names the same
   *  models; a row keeps its facts after it finishes (the finished line and
   *  the tool card still open the subagent's conversation). */
  subagents = new SvelteMap<string, SubagentInfo>();

  /** Extended-thinking preference (claude). NOT journal-derived — the CLI has
   *  no read-back — but kept HERE (pooled per session, surviving a ChatView
   *  tab remount) rather than in the view, so switching tabs can neither reset
   *  the chip nor override a choice the user already made. `null` = the user
   *  hasn't chosen, so the default (on for claude) applies; a bool is explicit.
   *  The view reads the EFFECTIVE value, toggles it, and pushes it to the live
   *  driver — it never re-forces a value, so a toggle-off always sticks. */
  thinkingEnabled = $state<boolean | null>(null);
  /** Whether the current preference has been pushed to the CURRENT driver
   *  process. Reset on every `init` (a fresh process — respawn/resume/rewind/
   *  view-toggle round-trip — starts with thinking OFF), so the view re-syncs
   *  it to that driver; the view only marks it once the `set_thinking` frame
   *  actually left the socket, so an undelivered push isn't silently lost. A
   *  plain reconnect (same process, no new `init`) keeps it, so it isn't
   *  re-pushed needlessly. */
  thinkingPushed = $state(false);
  setThinking(enabled: boolean): void {
    this.thinkingEnabled = enabled;
  }
  markThinkingPushed(): void {
    this.thinkingPushed = true;
  }
  /** A preference change missed the socket. Re-arm the reconnect effect so
   *  the pooled UI state cannot claim a thinking setting the driver never
   *  received. */
  markThinkingPending(): void {
    this.thinkingPushed = false;
  }

  /** Queued/undelivered user messages, in order — rendered in a holding stack
   *  at the scrollable transcript tail, NEVER inserted in `blocks`: a queued
   *  message is one you've typed and are waiting on. This is its OWN
   *  list, not a slice of `blocks`, so a queued send can't splice into a
   *  running turn's output. A `user_message_update{sent}` moves the entry into
   *  `blocks` at the current end — where the agent read it, possibly mid-turn
   *  (the reducer, so replay agrees); `cancelled`
   *  removes it; `dropped` marks it "not delivered" and it stays here. */
  pendingSends = $state<PendingSend[]>([]);

  /** Waiting messages this view asked to take back for editing (✎ or ↑ in
   *  an empty composer). Not replayed: an edit is one view's live gesture,
   *  so only a `cancelled` that answers it here returns the words. A message
   *  the agent read first resolves `sent` and is never returned. Bounded by
   *  the pending stack it is drawn from. */
  private editing = new Map<string, object | null>();
  /** Withdrawn messages whose words go back to the composer of the view
   *  that asked (its token), oldest first; that view drains them
   *  (`takeEdited`). */
  edited = $state.raw<EditedSend[]>([]);

  /** Mark waiting messages as being taken back for editing by `owner` (the
   *  asking view's token); the view sends their `cancel_queued`. */
  requestEdit(ids: string[], owner: object) {
    for (const id of ids) {
      if (this.pendingSends.some((p) => p.id === id && p.state === "queued")) {
        this.editing.set(id, owner);
      }
    }
  }

  /** Give up an edit whose cancel never left (closed socket). */
  forgetEdit(ids: string[]) {
    for (const id of ids) this.editing.delete(id);
  }

  /** `owner`'s withdrawn messages to put back in its composer, oldest
   *  first, with any a closed view left behind (`releaseEdits`). */
  takeEdited(owner: object): EditedSend[] {
    const mine = this.edited.filter((e) => e.owner === owner || e.owner === null);
    if (mine.length === 0) return [];
    this.edited = this.edited.filter((e) => e.owner !== owner && e.owner !== null);
    return mine;
  }

  /** A view is closing: what it asked to edit goes to whichever view of
   *  this chat drains next, instead of being lost with it. */
  releaseEdits(owner: object) {
    for (const [id, o] of this.editing) if (o === owner) this.editing.set(id, null);
    if (this.edited.some((e) => e.owner === owner)) {
      this.edited = this.edited.map((e) => (e.owner === owner ? { ...e, owner: null } : e));
    }
  }

  /** The NET front shift the client cap has applied to `blocks`, cumulative:
   *  each trim drops the oldest batch and inserts one notice in its place, so
   *  the counter advances by dropped − 1. That makes a block's virtual index
   *  (`trimmedCount + i`) invariant while it lives, and
   *  `blocks.length + trimmedCount` a monotonic VIRTUAL total — unlike the raw
   *  length (pinned near the cap), it still grows on every append — so saved
   *  window cursors stay coherent across trims. */
  trimmedCount = $state(0);

  /** `blocks.length + trimmedCount` — every block ever appended this
   *  generation; grows even while the cap pins the raw length. */
  get virtualTotal(): number {
    return this.blocks.length + this.trimmedCount;
  }

  /** Monotonic count of STRUCTURAL changes to `blocks` — insertions and
   *  removals ({@link stamp} bumps it on every insert; tail retractions,
   *  trims, and resets bump it too). In-place text/status mutation does not.
   *  Views key "the row set changed" on this, never on net lengths: a
   *  retracted-then-reappended tail leaves blocks.length AND the virtual
   *  total unchanged while the rows are new. Plain field, deliberately not
   *  reactive: every structural change also touches `transcriptVersion` (all
   *  block-producing events are TRANSCRIPT_EVENTS, `notice()` touches, and
   *  reset/retract paths touch), which wakes the view. */
  structuralVersion = 0;

  /** Transcript generation, bumped by {@link resetTranscript} when a
   *  server-side journal reset rebuilds the transcript. Every absolute range,
   *  trim count, and saved window cursor minted before the bump is
   *  dead-coordinate data — views and pool cursors must DISCARD across
   *  generations, never shift (trimmedCount restarts, so deltas spanning a
   *  reset are meaningless). Plain field: every bump rides a
   *  transcriptVersion touch for reactivity. */
  epoch = 0;

  /** Highest seq applied; the reconnect auth carries it for gap replay.
   *  Reactive so views can track "any event applied" (in-place chunk appends
   *  and tool patches change no collection lengths). */
  lastSeq = $state(0);
  /** Monotonic UI-only revision for transcript content. Unlike `lastSeq`, it
   *  ignores control-only frames and also covers local notices, so viewport
   *  follow/unread state describes what the reader can actually see. */
  transcriptVersion = $state(0);
  /** True only while a fresh/reset store is folding its initial journal gap.
   *  The reducer stays authoritative, but the view waits for the advertised
   *  head before mounting transcript DOM so replay cannot visibly paint from
   *  the oldest message down or eagerly load every historical artifact. */
  hydrating = $state(true);
  private replayHead = 0;
  /** Counts the connections that have caught up: each `ready` whose replay
   *  has reached the advertised head. A question card latches its answer
   *  to the epoch it was sent in; one still pending after a later catch-up
   *  never reached the daemon (its socket dropped), so it may be sent again. */
  liveEpoch = $state(0);
  /** A `ready` whose replay has not yet reached {@link replayHead}. */
  private catchingUp = $state(false);
  /** Connected and replayed up to the head the daemon advertised: the
   *  controls and `init` the store holds are the live process's. Mid-replay
   *  they can be an older process's, a fork's source agent among them, so
   *  nothing is pushed to the driver on their word until then. */
  get caughtUp(): boolean {
    return this.connected && !this.catchingUp;
  }
  /** Local clock minus the daemon's journal clock, sampled only from frames
   *  the socket delivered live past the replay head (a replayed frame's `ts`
   *  is its original time, so sampling one would read its age as skew): a
   *  running row's elapsed is `Date.now() - (startedAtMs + skew)`, so a
   *  remote daemon's clock offset never reads as time. 0 until a live frame. Deliberately not
   *  reactive (a per-event signal would churn every reader); the 1 Hz
   *  elapsed readers pick it up on their next tick. */
  clockSkewMs = 0;
  /** Uid mint for {@link stamp}. Deliberately NOT reset with the transcript:
   *  a keyed render may still hold the old rows, and recycled keys would make
   *  Svelte patch stale DOM into unrelated new blocks instead of remounting. */
  private uidSeq = 0;
  /** Stamp a block body with its stable row identity (see BlockIdentity) and
   *  count the insertion in `structuralVersion` — every stamped block enters
   *  `blocks` immediately. Bodies are freshly-built literals at every call
   *  site, so stamping in place is safe and avoids a second object per block. */
  private stamp(body: BlockBody): ChatBlock {
    const block = body as ChatBlock;
    block.uid = this.uidSeq++;
    this.structuralVersion += 1;
    return block;
  }
  /** tool_call id -> index into blocks, for in-place status/content patches. */
  private toolIndex = new Map<string, number>();
  /** tool_call id -> live-output byte accounting (see
   *  {@link appendToolOutput}) — one entry per stream receiving deltas; they
   *  die with the authoritative result, reconciliation, trim, or reset. */
  private outputClip = new Map<string, OutputClip>();
  /** user-message delivery id -> index into blocks (user_message_update). */
  private userIndex = new Map<string, number>();
  /** question request_id -> index into blocks, for the resolution fold. */
  private questionIndex = new Map<string, number>();
  private nativeMessage: { turnId: string; id: string; hasProse: boolean } | null = null;
  /** Journal time of the running turn's `turn_started` — the lower bound of
   *  the "made this turn" window. */
  private turnStartedAt: number | null = null;
  /** The footer of a turn that answered and waits (`turn_waiting`), by uid. */
  private waitingEnd: number | null = null;
  /** The open-items record written under it, by uid. */
  private waitingRecord: number | null = null;
  /** What that record was made from, taken up again if it works on. */
  private waitingOpenTurn: { start: OpenItem[]; closed: ClosedOpenItem[]; startedMs: number; known: boolean } | null = null;
  /** Journal time a `thinking_tokens` signal opened a reasoning pass whose
   *  first `thought_chunk` has not landed yet (Codex reasoning summaries
   *  arrive at the end of a reasoning item). Consumed by the next thought. */
  private pendingThinkingStartMs: number | null = null;

  onReady(session: ChatSessionInfo, _replayFrom: number, head: number | undefined): void {
    this.connected = true;
    // This handshake succeeded, which is the one fact a socket-level fatal
    // claimed was impossible; a journal fatal says nothing about the socket.
    if (this.fatalSource === "socket") this.clearFatal();
    // The journal's head is below our own lastSeq: it was pruned/recreated and
    // numbering restarted, so every replayed and live event would be dropped by
    // the seq-dedupe guard, freezing the pane. Rebuild from the new journal.
    if (head !== undefined && head < this.lastSeq) {
      this.resetTranscript();
    }
    if (head !== undefined) {
      // Preserve an interrupted initial hydration across reconnects. An
      // ordinary reconnect with an already-rendered store never hides it.
      const initial = this.hydrating || this.lastSeq === 0;
      this.replayHead = head;
      this.hydrating = initial && this.lastSeq < head;
      this.catchingUp = this.lastSeq < head;
    } else {
      // Compatibility with a server that predates the additive head field:
      // it cannot give us a hydration boundary, so preserve the old live fold.
      this.hydrating = false;
      this.catchingUp = false;
    }
    if (!this.catchingUp) this.liveEpoch += 1;
    if (isRealModel(session.model)) this.model = session.model;
    if (session.current_mode !== null) this.currentMode = session.current_mode;
    if (!session.alive && this.exited === null) {
      this.exited = { status: session.exit_status };
    }
    this.setAsleep(session.asleep === true);
  }

  private setAsleep(asleep: boolean): void {
    this.asleep = asleep;
    if (!asleep) this.wakeAsked = false;
  }

  /** The socket dropped; we are no longer live until the next `ready`. */
  onDisconnected(): void {
    this.connected = false;
  }

  /** The structured driver fell back to its terminal surface. */
  onDegraded(): void {
    this.hydrating = false;
    this.degraded = true;
    this.touchTranscript();
  }

  /** The driver closed before (or after) an initial journal replay. */
  onExited(status: number | null): void {
    this.hydrating = false;
    this.exited = { status };
    this.touchTranscript();
  }

  /** Keep the requested model distinct from the provider's confirmed model. */
  markModelPending(model: string): void {
    this.pendingModel = model;
  }

  /** A socket/handshake failure can precede `ready`; reveal it immediately. */
  onFatalError(message: string): void {
    this.pendingModel = null;
    this.hydrating = false;
    this.fatalError = message;
    this.fatalSource = "socket";
    this.touchTranscript();
  }

  private clearFatal(): void {
    this.fatalError = null;
    this.fatalSource = null;
  }

  /** Drop the rendered transcript and seq cursor so a fresh replay rebuilds it
   *  (a server-side journal reset — see {@link onReady}). */
  private resetTranscript(): void {
    this.blocks = [];
    this.toolIndex.clear();
    this.userIndex.clear();
    this.questionIndex.clear();
    this.nativeMessage = null;
    this.outputClip.clear();
    this.waitingEnd = null;
    this.turnStartedAt = null;
    this.pendingThinkingStartMs = null;
    this.activeAgents = [];
    this.subagents.clear();
    // Pending asks and sends belong to the journal being rebuilt; the fresh
    // replay re-delivers any that are still live.
    this.pending = [];
    this.pendingSends = [];
    this.sleepSends = [];
    this.editing.clear();
    this.questions = [];
    this.elicitations = [];
    // trimmedCount restarts with the transcript; the generation bump is what
    // tells views/cursors their old coordinates are dead (a trim delta across
    // a reset would be a comparison between unrelated numbering systems).
    this.trimmedCount = 0;
    this.epoch += 1;
    this.structuralVersion += 1;
    this.lastSeq = 0;
    this.lastCompactionSeq = 0;
    this.initialized = false;
    this.startupDetail = null;
    this.capabilities = null;
    this.model = null;
    this.pendingModel = null;
    this.currentMode = null;
    this.models = [];
    this.modelCatalogReceived = false;
    this.modes = [];
    this.slashCommands = [];
    this.hydrating = false;
    this.replayHead = 0;
    this.exited = null;
    this.degraded = false;
    // A fatal banner (a handshake failure, a replayed fatal `error`) belongs
    // to the dead journal too; the rebuilt replay re-raises one that is
    // still true.
    this.clearFatal();
    // Turn state and the plan belong to the dead journal too — a stale plan
    // (or a stuck "running") must not outlive the reset; the replay rebuilds
    // whatever is genuinely current.
    this.plan = [];
    this.planTouched = false;
    this.openItems = [];
    this.openTurn = null;
    this.openBaselineKnown = true;
    this.openQuestions.clear();
    this.openSettled = new Map();
    this.openMarkerVersion += 1;
    this.backgroundTasks = [];
    this.wakeup = null;
    this.jobs = [];
    this.goal = null;
    this.lastGoalObjective = null;
    this.running = false;
    this.compacting = false;
    this.activity = null;
    this.turnTokens = 0;
    this.activityLine = null;
    // The rebuilt replay re-drives the driver's `init`, but reset here too so
    // the preference is re-pushed even if this reset races ahead of it.
    this.thinkingPushed = false;
    this.touchTranscript();
  }

  private applyCatalog(ev: AgentEvent): void {
    this.modelCatalogReceived = true;
    const label = (value: unknown, fallback = "") => typeof value === "string" ? value.slice(0, 512) : fallback;
    this.modes = catalogRows(ev.modes, "id").map((m) => ({ id: m.id as string, label: label(m.label, m.id as string) }));
    this.slashCommands = catalogRows(ev.slash_commands, "name", SLASH_COMMANDS_CAP).map((c) => ({
      name: c.name as string, description: label(c.description),
      skill_path: typeof c.skill_path === "string" ? c.skill_path : undefined,
    }));
    this.models = catalogRows(ev.models, "id").map((m) => ({
      id: m.id as string, label: label(m.label, m.id as string),
      description: typeof m.description === "string" ? label(m.description) : null,
      resolved: typeof m.resolved === "string" ? label(m.resolved) : null,
      efforts: Array.isArray(m.efforts) ? [...new Set(m.efforts.filter((v): v is string => typeof v === "string" && v.length <= 128))].slice(0, 64) : [],
      defaultEffort: typeof m.default_effort === "string" ? m.default_effort : null,
    }));
  }

  apply(entry: SeqEvent, live = false): void {
    if (entry.seq <= this.lastSeq) return;
    // A journal that does not start at its first entry was cut (compacted):
    // the open items standing before the cut are not in it.
    if (this.lastSeq === 0 && entry.seq > 1) this.openBaselineKnown = false;
    this.lastSeq = entry.seq;
    if (this.hydrating && this.lastSeq >= this.replayHead) this.hydrating = false;
    if (this.catchingUp && this.lastSeq >= this.replayHead) {
      this.catchingUp = false;
      this.liveEpoch += 1;
    }
    if (live && entry.ts > 0 && entry.seq > this.replayHead) this.clockSkewMs = Date.now() - entry.ts;
    const ev = entry.ev;
    switch (ev.type) {
      case "startup_progress":
        this.startupDetail = typeof ev.detail === "string" ? ev.detail.slice(0, 512) : null;
        // A sleeping chat waking keeps the controls of the process it had:
        // its startup is the quiet `resuming` line, never a startup screen.
        if (!this.asleep) this.initialized = false;
        this.exited = null;
        this.clearFatal();
        break;
      case "catalog":
        this.applyCatalog(ev);
        break;
      case "capabilities":
        this.capabilities = parseCapabilities(ev.capabilities);
        break;
      case "init": {
        this.initialized = true;
        this.startupDetail = null;
        // A fresh driver handshake: the session is live again whatever a
        // replayed exit or fatal error said (toggle round-trips, resumes, a
        // relaunch after a protocol error) — a red banner pinned above a
        // typable composer is exactly the stale state this clears. Replay
        // order keeps a still-dead driver honest: its fatal `error` follows
        // its `init`, so it lands after this reset.
        this.exited = null;
        this.setAsleep(false);
        this.degraded = false;
        this.clearFatal();
        // This is a NEW driver process — the CLI defaults thinking OFF, so the
        // view must re-push the user's preference to it (seq-dedupe means only
        // a genuinely-new init re-applies here; a plain reconnect doesn't).
        this.thinkingPushed = false;
        // A new driver process cannot own work launched by the previous one.
        // Turn-end reconciliation deliberately preserves cross-turn Codex
        // agent rows, so close any that survived in the reused journal before
        // this process starts contributing events. Scan across turn markers:
        // the stale row may precede its parent's completed-turn boundary.
        this.reconcileOpenTools();
        // Deliberately NOT clearing backgroundTasks here: the manager journals
        // an empty level-set immediately before every new driver's Init, and
        // that event owns the process-boundary reset. Runtime model changes use
        // ModelSwitched and leave the live set alone; exit/fatal paths below
        // also clear it, so replay agrees without this case guessing.
        // Any ask still pending predates this driver process — its reply
        // route died with the old one, so an answer could never land. Seq
        // ordering makes this safe: a live driver's Init is journaled BEFORE
        // its asks, so only stale ones are cleared. (A still-parked claude
        // prompt is re-delivered as a fresh request right after this Init.)
        this.expirePendingAsks();
        // Init is a complete catalog snapshot. Optional/empty serde fields are
        // omitted on the wire, so absence must CLEAR prior process state — a
        // resumed agent with no commands/models must not inherit stale rows.
        this.model = isRealModel(ev.model) ? ev.model : null;
        this.currentMode = typeof ev.current_mode === "string" ? ev.current_mode : null;
        // Offer flags are Init-scoped (absent = false on the wire). The bridge
        // rides Init as a SNAPSHOT: claude re-emits system/init mid-process
        // (first prompt, background settles), so a live bridge must survive a
        // repeated Init — and a new process (snapshot absent) starts without.
        this.remoteControlAvailable = ev.remote_control_available === true;
        this.remoteControlAutoEnable = ev.remote_control_auto_enable === true;
        this.remoteControl = foldRemoteControl(ev.remote_control);
        this.applyCatalog(ev);
        break;
      }
      case "user_message": {
        const id = (ev.id as string) ?? null;
        const text = ev.text as string;
        const attachments = (ev.attachments as number) ?? 0;
        const attachmentPaths = Array.isArray(ev.attachment_paths)
          ? (ev.attachment_paths as unknown[]).filter((p): p is string => typeof p === "string")
          : [];
        const origin = typeof ev.origin === "string" ? ev.origin : null;
        // The woken process read what was sent while it slept: the echo
        // takes the held bubble's place, at the same end of the transcript.
        if (origin === null) {
          const held = this.sleepSends.findIndex((s) => !s.dropped);
          if (held >= 0) this.sleepSends = this.sleepSends.filter((_, i) => i !== held);
        }
        if (ev.queued === true && id !== null) {
          // Queued: park it in the pending stack, NOT in the transcript at its
          // mid-turn send position (that splice would split the agent's live
          // message in two). It enters `blocks` only once the agent reads it.
          this.pendingSends.push({
            id,
            text,
            attachments,
            attachmentPaths,
            checkpoint: null,
            state: "queued",
            afterTurn: ev.after_turn === true,
            origin,
          });
        } else if (isAgentOrigin(origin)) {
          // Other agents' messages, delivered as a send (a wake, the user's
          // hand-over): a card per message, not the user's bubble.
          this.pushAgentSend(text, id, false, origin === "mastermind");
        } else {
          // A fresh (turn-opening) send, or a permission-feedback echo — it was
          // received, so it goes straight into history.
          this.blocks.push(
            this.stamp({
              kind: "user",
              text,
              attachments,
              attachmentPaths,
              checkpoint: null,
              id,
              origin,
              forkSeq: entry.seq,
            }),
          );
          if (id !== null) this.userIndex.set(id, this.blocks.length - 1);
        }
        this.promptSuggestion = null;
        break;
      }
      case "remote_control": {
        // LEVEL-SET, latest wins; pure state fold. The transcript lines
        // (connected-with-link, a refusal) are journaled by the driver as
        // Notice events, so live and replayed transcripts agree.
        this.remoteControl = foldRemoteControl(ev);
        break;
      }
      case "schedule": {
        const { wakeup, jobs } = parseSchedule(ev);
        this.wakeup = wakeup;
        this.jobs = jobs;
        break;
      }
      case "goal": {
        const next = parseGoal(ev.goal);
        const ended = ev.ended && typeof ev.ended === "object" ? (ev.ended as Record<string, unknown>) : null;
        const lines = goalLines(this.goal, next, ended, this.lastGoalObjective);
        for (const line of lines) {
          this.blocks.push(this.stamp({ kind: "goal", ...line }));
        }
        if (lines.length > 0) this.touchTranscript();
        if (next !== null) this.lastGoalObjective = next.objective;
        this.goal = next;
        break;
      }
      case "turn_cause": {
        // Right behind its turn_started, which placed a wake line when no
        // message opened the turn: name what fired instead of guessing.
        const kind = ev.kind === "wakeup" || ev.kind === "job" || ev.kind === "goal" ? ev.kind : null;
        if (kind === null) break;
        const label = typeof ev.detail === "string" && ev.detail !== "" ? ev.detail.slice(0, 500) : null;
        const schedule = typeof ev.schedule === "string" && ev.schedule !== "" ? ev.schedule.slice(0, 500) : null;
        const last = this.blocks.at(-1);
        if (last?.kind === "wake") {
          last.cause = kind;
          last.label = label;
          last.schedule = schedule;
        } else {
          this.blocks.push(this.stamp({ kind: "wake", cause: kind, label, schedule }));
        }
        break;
      }
      case "background_tasks": {
        // LEVEL-SET: the event carries the whole set — replace, never patch,
        // so replay's final state is simply the last event seen. An id-less
        // entry (a corrupt journal line) is dropped rather than fed to the
        // tray's keyed render, where a duplicate/undefined key throws.
        this.backgroundTasks = ((ev.tasks as Record<string, unknown>[]) ?? [])
          .map((t) => ({
            id: (t.id as string) ?? "",
            taskType: (t.task_type as string) ?? "",
            description: (t.description as string) ?? "",
            status: (t.status as string) ?? "running",
            startedAtMs: (t.started_at_ms as number) ?? 0,
            workflowName: (t.workflow_name as string) ?? null,
            // Same keyed-render defense as the task ids above, one level
            // down: the dot row is keyed by agent.index, and a duplicate
            // (corrupt line, a journal from an older build) would throw.
            agents: ((t.agents as Record<string, unknown>[]) ?? [])
              .map((a) => ({
                index: (a.index as number) ?? 0,
                label: (a.label as string) ?? "",
                state: (a.state as string) ?? "start",
                resultPreview: (a.result_preview as string) ?? null,
              }))
              .filter((a, i, arr) => arr.findIndex((b) => b.index === a.index) === i),
            agentsTotal: (t.agents_total as number) ?? 0,
            agentsDone: (t.agents_done as number) ?? 0,
            monitor: t.monitor === true,
            ambient: t.ambient === true,
            model: typeof t.model === "string" && t.model !== "" ? t.model : null,
          }))
          // Keep the newest duplicate. Level-set producers should never emit
          // one, but an older/corrupt journal must not crash Svelte's keyed
          // task rows or show two contradictory states for one task.
          .filter(
            (t, i, arr) =>
              t.id !== "" && arr.findIndex((later, j) => j > i && later.id === t.id) === -1,
          );
        // Tasks that left the set WITH a verdict fold into history as a
        // finished row — completion is transcript-worthy; a set change alone
        // is not. The CLI's close summary is usually its own full sentence
        // ('Background command "…" completed (exit code 0)', 'Monitor "…"
        // stream ended'): it names the task, so it stands alone as the
        // title. Anything else composes description + verdict word. A
        // summary that merely echoes the description (a stop's shape, on
        // pre-fix journals) adds nothing.
        for (const c of (ev.closed as Record<string, unknown>[]) ?? []) {
          const desc = (c.description as string) ?? "background task";
          const status = (c.status as string) ?? "completed";
          const summary = ((c.summary as string) ?? "").trim();
          const monitor = c.monitor === true || /^Monitor\b/.test(summary);
          const selfContained =
            summary !== "" &&
            summary !== desc &&
            (summary.includes(desc) || summary.toLowerCase().includes(status.toLowerCase()));
          this.blocks.push(
            this.stamp({
              kind: "finished",
              source: monitor ? "monitor" : "task",
              title: selfContained ? summary : `“${desc}” ${status}`,
              status,
              stats: !selfContained && summary !== "" && summary !== desc ? summary : null,
              result: null,
              outputFile: (c.output_file as string) ?? null,
              rowId: null,
            }),
          );
          this.touchTranscript();
        }
        break;
      }
      case "user_message_update": {
        // Delivery resolution for a queued send. Driven purely by the reducer,
        // so live and replay build the identical transcript.
        const id = ev.id as string;
        const pIdx = this.pendingSends.findIndex((p) => p.id === id);
        if (pIdx === -1) break; // unknown / already resolved
        const pending = this.pendingSends[pIdx];
        const state = ev.state as string;
        const editor = this.editing.get(id);
        this.editing.delete(id);
        if (state === "sent") {
          // Read: leave the pending stack and enter the transcript at the
          // CURRENT end — where the agent read it (a step boundary mid-turn,
          // or the turn it opened), never at its send position. appendText
          // only inspects the tail, so a following agent chunk starts a fresh
          // block: the agent's message is never split.
          this.pendingSends.splice(pIdx, 1);
          if (isAgentOrigin(pending.origin)) {
            this.pushAgentSend(pending.text, pending.id, this.running, pending.origin === "mastermind");
            break;
          }
          this.blocks.push(
            this.stamp({
              kind: "user",
              text: pending.text,
              attachments: pending.attachments,
              attachmentPaths: pending.attachmentPaths,
              origin: pending.origin,
              checkpoint: pending.checkpoint,
              id: pending.id,
              forkSeq: entry.seq,
              ...(this.running ? { midTurn: true as const } : {}),
            }),
          );
          this.userIndex.set(pending.id, this.blocks.length - 1);
        } else if (state === "cancelled") {
          // Pulled back before the agent saw it — it never happened. Vanish
          // entirely (it was never in `blocks`), so nothing to clean up there.
          this.pendingSends.splice(pIdx, 1);
          if (editor !== undefined) {
            // (null: the asking view closed; any view takes the words back.)
            // Raw state: the owner token must keep its identity.
            this.edited = [
              ...this.edited,
              { id, text: pending.text, attachmentPaths: [...pending.attachmentPaths], owner: editor },
            ];
          }
        } else {
          // dropped: the agent never got it — keep it visible as "not
          // delivered" so the text can be copied and re-sent.
          pending.state = "dropped";
        }
        break;
      }
      case "agent_message": {
        // A hook carried another agent's message into this Claude chat at
        // its next step (daemon-journaled; the model saw it as context, so
        // no user message exists). It lands where it was read.
        const message = agentMessageFromEvent(ev);
        if (message === null) break;
        this.blocks.push(
          this.stamp({
            kind: "agent_message",
            via: "hook",
            messages: [message],
            caption: null,
            text: message.body,
            mastermind: message.mastermind,
            id: null,
            ...(this.running ? { midTurn: true as const } : {}),
          }),
        );
        break;
      }
      case "prompt_suggestion":
        this.promptSuggestion = ev.text as string;
        break;
      case "checkpoint": {
        // Stamps the user message it belongs to, matched by uuid (the driver
        // emits the checkpoint right after that message's echo, carrying its
        // id). A queued send is still in the pending stack at this point, so
        // check there first; the anchor rides along when it promotes to a block.
        const umid = ev.user_message_id as string;
        const cp: CheckpointRef = {
          id: umid,
          preceding: (ev.preceding_uuid as string) ?? null,
          seq: entry.seq,
        };
        const p = this.pendingSends.find((s) => s.id === umid);
        if (p !== undefined) {
          // Still queued: nothing rendered changes yet (the anchor rides
          // along at promotion), so no transcript-version bump here.
          p.checkpoint = cp;
          break;
        }
        const idx = this.userIndex.get(umid);
        if (idx !== undefined) {
          const block = this.blocks[idx];
          if (block.kind === "user") {
            block.checkpoint = cp;
            block.forkSeq = entry.seq;
            // In-place mutation of a rendered row (its rewind affordance) —
            // bump the version so a frozen view knows to reconcile.
            this.touchTranscript();
            break;
          }
          // Another agent's message offers no rewind; its anchor must not
          // fall through to an earlier user message below.
          if (block.kind === "agent_message") break;
        }
        // Fallback for pre-id journals (the user echo carried no id to match):
        // stamp the last delivered user block, the message this followed.
        for (let i = this.blocks.length - 1; i >= 0; i--) {
          const block = this.blocks[i];
          if (block.kind === "agent_message" && block.via === "send") break;
          if (block.kind === "user") {
            block.checkpoint = cp;
            block.forkSeq = entry.seq;
            this.touchTranscript();
            break;
          }
        }
        break;
      }
      case "turn_started":
        this.turnStartedAt = entry.ts;
        // A record opened between turns (an old journal) carries over.
        this.openTurn ??= { start: this.openItems, closed: [], startedMs: entry.ts, known: this.openBaselineKnown };
        this.pendingThinkingStartMs = null;
        this.running = true;
        this.planTouched = false;
        this.activity = { kind: "waiting", detail: "starting" };
        this.turnTokens = 0;
        this.activityLine = null;
        this.waitingEnd = null;
        this.markWake();
        break;
      case "turn_waiting": {
        // The turn answered and only waits for something it scheduled: it
        // reads as ended (footer and gallery too), until it works again or
        // its real end comes, which fills the same footer in.
        if (ev.waiting === true) {
          this.settleTrailingThought(entry.ts);
          this.pendingThinkingStartMs = null;
          this.running = false;
          this.activity = null;
          this.activityLine = null;
          this.reconcileOpenTools(true);
          this.blocks.push(
            this.stamp({
              kind: "turn_end",
              costUsd: null,
              outputTokens: 0,
              durationMs: 0,
              ...this.collectTurnArtifacts(),
              startedAtMs: this.turnStartedAt,
              endedAtMs: entry.ts,
              aborted: false,
            }),
          );
          this.waitingEnd = this.blocks.at(-1)?.uid ?? null;
          this.waitingOpenTurn = this.openTurn;
          this.closeOpenTurn(entry.seq);
          const record = this.blocks.at(-1);
          this.waitingRecord = record?.kind === "open_turn" ? record.uid : null;
        } else {
          // Its footer, and the open-items record under it, come at its end.
          // By uid: a notice may have landed under them meanwhile.
          for (const uid of [this.waitingRecord, this.waitingEnd]) {
            const at = uid === null ? -1 : this.blocks.findLastIndex((b) => b.uid === uid);
            if (at !== -1) this.blocks.splice(at, 1);
          }
          this.rebuildIndexes();
          this.openTurn = this.waitingOpenTurn;
          this.waitingEnd = null;
          this.running = true;
          this.activity = { kind: "waiting", detail: "" };
        }
        break;
      }
      case "turn_tokens":
        this.turnTokens = (ev.output as number) ?? 0;
        break;
      case "activity_line":
        this.activityLine = typeof ev.detail === "string" && ev.detail !== "" ? ev.detail : null;
        break;
      case "tool_summary": {
        // Label every row of the batch; ids of rows this view never rendered
        // (task-list bookkeeping, trimmed history) simply miss.
        const summary = ev.summary as string;
        for (const id of (ev.tool_ids as string[]) ?? []) {
          const idx = this.toolIndex.get(id);
          const block = idx === undefined ? undefined : this.blocks[idx];
          if (block !== undefined && block.kind === "tool") block.summary = summary;
        }
        break;
      }
      case "subagent_finished":
        this.settleTrailingThought(entry.ts);
        this.pendingThinkingStartMs = null;
        this.blocks.push(
          this.stamp({
            kind: "finished",
            source: "agent",
            title: (ev.label as string) ?? "subagent",
            status: (ev.status as string) ?? "completed",
            stats: (ev.stats as string) ?? null,
            result: (ev.result as string) ?? null,
            outputFile: null,
            rowId: typeof ev.id === "string" ? ev.id : null,
          }),
        );
        break;
      case "subagent_info": {
        if (typeof ev.id !== "string" || ev.id === "") break;
        const known = this.subagents.get(ev.id);
        const text = (value: unknown, prior: string | null) =>
          typeof value === "string" && value !== "" ? value.slice(0, 256) : prior;
        const next: SubagentInfo = {
          agentId: text(ev.agent_id, known?.agentId ?? null),
          model: text(ev.model, known?.model ?? null),
          agentType: text(ev.agent_type, known?.agentType ?? null),
        };
        if (known === undefined && this.subagents.size >= SUBAGENTS_CAP) {
          const oldest = this.subagents.keys().next().value;
          if (oldest !== undefined) this.subagents.delete(oldest);
        }
        this.subagents.set(ev.id, next);
        break;
      }
      case "message_identity":
        if (typeof ev.turn_id === "string" && typeof ev.message_id === "string" && (this.nativeMessage?.id !== ev.message_id || this.nativeMessage.turnId !== ev.turn_id)) this.nativeMessage = { turnId: ev.turn_id, id: ev.message_id, hasProse: false };
        break;
      case "tool_render_data": {
        const index = this.toolIndex.get(String(ev.id));
        const block = index === undefined ? undefined : this.blocks[index];
        if (block?.kind === "tool") {
          if (typeof ev.name === "string") block.nativeName = ev.name;
          if (ev.input !== undefined) block.nativeInput = ev.input;
          if (ev.output !== undefined) block.nativeOutput = ev.output;
        }
        break;
      }
      case "message_chunk":
        this.settleTrailingThought(entry.ts);
        this.pendingThinkingStartMs = null;
        this.appendText("message", ev, entry.seq, entry.ts);
        this.activity = { kind: "writing", detail: "" };
        break;
      case "thought_chunk":
        this.appendText("thought", ev, entry.seq, entry.ts);
        this.activity = { kind: "thinking", detail: "" };
        break;
      case "thinking_tokens": {
        // Fires even when no thought text streams (summarized display) —
        // the status row shows a live token estimate instead of "starting".
        // 0 is "thinking, no estimate" (codex at a reasoning item's start).
        if (
          this.pendingThinkingStartMs === null &&
          entry.ts > 0 &&
          this.blocks[this.blocks.length - 1]?.kind !== "thought"
        ) {
          this.pendingThinkingStartMs = entry.ts;
        }
        const tokens = (ev.tokens as number) ?? 0;
        this.activity = {
          kind: "thinking",
          detail:
            tokens <= 0 ? "" : tokens >= 1000 ? `~${(tokens / 1000).toFixed(1)}k tokens` : `~${tokens} tokens`,
        };
        break;
      }
      case "tool_call": {
        // Drivers may re-emit a call to enrich it (e.g. an image's saved
        // path arrives at completion, an ACP update names the MCP tool a
        // row opened without) — upsert by id, never duplicate. Only a brand-new
        // tool row settles an open trailing thought.
        const existing = this.toolIndex.get(ev.id as string);
        const row = existing !== undefined ? this.blocks[existing] : undefined;
        if (row !== undefined && row.kind === "tool") {
          row.title = ev.title as string;
          if (typeof ev.kind === "string") row.tool = ev.kind;
          row.locations = (ev.locations as string[]) ?? [];
          if (typeof ev.command === "string") row.command = ev.command;
          // A late enriching re-emit must never walk a finished tool back to
          // pending/in_progress — the authoritative result already landed.
          if (row.status !== "completed" && row.status !== "failed") {
            row.status = ev.status as "pending" | "in_progress";
          }
          if (ev.cross_turn === true) row.crossTurn = true;
          this.syncAgentRow(row);
        } else {
          this.settleTrailingThought(entry.ts);
          this.pendingThinkingStartMs = null;
          this.blocks.push(
            this.stamp({
              kind: "tool",
              id: ev.id as string,
              tool: ev.kind as string,
              title: ev.title as string,
              locations: (ev.locations as string[]) ?? [],
              status: ev.status as "pending" | "in_progress",
              content: null,
              denied: false,
              allowed: false,
              streaming: false,
              crossTurn: ev.cross_turn === true,
              summary: null,
              command: typeof ev.command === "string" ? ev.command : null,
              ...(entry.ts > 0 ? { startedAtMs: entry.ts } : {}),
            }),
          );
          this.toolIndex.set(ev.id as string, this.blocks.length - 1);
          // Register through the PROXY the array minted, so tray rows share
          // the transcript row's reactivity.
          const inserted = this.blocks[this.blocks.length - 1];
          if (inserted.kind === "tool") this.syncAgentRow(inserted);
        }
        this.activity = { kind: "tool", detail: ev.title as string };
        break;
      }
      case "tool_call_update": {
        const idx = this.toolIndex.get(ev.id as string);
        if (idx === undefined) break;
        const block = this.blocks[idx];
        if (block.kind !== "tool") break;
        // A late in_progress update (e.g. straggling subagent progress) must
        // never walk a finished tool back to running — mirror the tool_call
        // re-emit guard above. Content still applies below.
        const status = ev.status as "completed" | "failed" | "in_progress";
        const wasTerminal = block.status === "completed" || block.status === "failed";
        if (status !== "in_progress" || !wasTerminal) {
          block.status = status;
        }
        if (!wasTerminal && (status === "completed" || status === "failed") && entry.ts > 0) {
          block.endedAtMs = entry.ts;
        }
        const content = ev.content as ToolContent | null | undefined;
        // An Edit card's diff (from tool inputs) must not be clobbered by a
        // later status-only update.
        if (content != null) {
          block.content = content;
          block.streaming = false;
        }
        // The authoritative result (or a terminal status) ends the live
        // output stream — its cap bookkeeping is dead. A straggler delta
        // after this re-enters the cap from the rendered text; still bounded.
        if (content != null || block.status === "completed" || block.status === "failed") {
          this.outputClip.delete(block.id);
        }
        this.syncAgentRow(block);
        // A tool that JUST finished hands the floor back to the model: the
        // status row returns to "working" until the next delta names a
        // phase. Gated on the transition — updates to an already-terminal
        // card (a background workflow's "N/M agents done" ticks and its
        // close verdict, landing on the long-completed launch card) must
        // not flick the live activity of an unrelated running turn.
        if (
          this.running &&
          !wasTerminal &&
          (block.status === "completed" || block.status === "failed") &&
          this.activity?.kind === "tool"
        ) {
          this.activity = { kind: "waiting", detail: "" };
        }
        break;
      }
      case "tool_output_delta": {
        // Live output ahead of the authoritative result (which replaces it).
        const idx = this.toolIndex.get(ev.id as string);
        if (idx === undefined) break;
        const block = this.blocks[idx];
        if (block.kind !== "tool") break;
        const text = ev.text as string;
        const terminal = block.status === "completed" || block.status === "failed";
        this.appendToolOutput(block, text);
        // A delayed output frame may enrich a settled row, but it can never
        // resurrect the live cursor after completion/reconciliation.
        block.streaming = !terminal;
        break;
      }
      case "plan": {
        // LEVEL-SET, like background_tasks: every Plan carries the whole list,
        // so replace. Mapped field-by-field (not cast) because the rich fields
        // are omitted entirely by older journals, TodoWrite, and codex — the
        // panel reads `blockedBy.length`, which must never be undefined.
        const next: PlanEntry[] = ((ev.entries as Record<string, unknown>[]) ?? [])
          .map((e) => ({
            content: (e.content as string) ?? "",
            status: (e.status as PlanEntry["status"]) ?? "todo",
            id: (e.id as string) ?? null,
            activeForm: (e.active_form as string) ?? null,
            description: (e.description as string) ?? null,
            owner: (e.owner as string) ?? null,
            blockedBy: (e.blocked_by as string[]) ?? [],
          }))
          // Same keyed-render defense as backgroundTasks: both the plan panel
          // and the dashboard card key rows by `id`, and a duplicate (a
          // reworded TaskList line parsed twice, a journal from another build)
          // would throw and take the whole view down.
          .filter((e, i, arr) => e.id === null || arr.findIndex((o) => o.id === e.id) === i);
        // Touched means the steps or their states changed: a re-sent list
        // (a TaskList read, a repeated update_plan, a detail line filled in)
        // is not this turn's work.
        if (planSteps(next) !== planSteps(this.plan)) this.planTouched = true;
        this.plan = next;
        break;
      }
      case "open_items": {
        // LEVEL-SET, like plan: the whole list each time, plus what this
        // call closed (`closed`, additive). Nothing is drawn here: the turn's
        // close writes one block of what the turn did (`closeOpenTurn`). A
        // call outside a turn (an old journal) opens the record, so the next
        // close still accounts for it.
        const next = parseOpenItems(ev.items);
        this.openTurn ??= { start: this.openItems, closed: [], startedMs: entry.ts, known: this.openBaselineKnown };
        const closed = parseClosedItems(ev.closed);
        this.openTurn.closed.push(...closed);
        if (this.openTurn.closed.length > 64) this.openTurn.closed.splice(0, this.openTurn.closed.length - 64);
        this.noteOpenQuestions([...next, ...closed]);
        if (closed.some((c) => c.decided)) {
          const settled = new Map(this.openSettled);
          for (const c of closed) if (c.decided) settled.set(c.id, c);
          while (settled.size > 64) settled.delete(settled.keys().next().value!);
          this.openSettled = settled;
        }
        this.openItems = next;
        this.openBaselineKnown = true;
        break;
      }
      case "thread_suggestion":
        this.upsertThreadSuggestion(ev);
        break;
      case "permission_request": {
        const requestId = (ev.request_id as string) ?? "";
        if (requestId === "") break;
        const options = ((ev.options as PermissionOption[]) ?? []).filter(
          (option, i, all) =>
            typeof option.id === "string" &&
            option.id.length > 0 &&
            all.findIndex((other) => other.id === option.id) === i,
        );
        const request: PendingPermission = {
          requestId,
          toolCallId: (ev.tool_call_id as string) ?? null,
          title: ev.title as string,
          options,
          inputPreview: ev.input_preview,
          plan: (ev.plan as string) ?? null,
        };
        // A parked prompt may be described again with a newer seq during a
        // reconnect. Upsert by its wire identity so keyed cards cannot throw,
        // and so the existing component keeps any typed feedback/comment.
        const existing = this.pending.findIndex((p) => p.requestId === requestId);
        if (existing === -1) this.pending.push(request);
        else this.pending[existing] = request;
        break;
      }
      case "elicitation_request": {
        const requestId = (ev.request_id as string) ?? "";
        if (!requestId) break;
        const request: PendingElicitation = { requestId, server: ev.server as string, message: ev.message as string, elicitation: ev.elicitation as PendingElicitation["elicitation"] };
        const index = this.elicitations.findIndex((request) => request.requestId === requestId);
        if (index < 0) this.elicitations.push(request);
        else this.elicitations[index] = request;
        break;
      }
      case "elicitation_resolved": {
        const request = this.elicitations.find((request) => request.requestId === ev.request_id);
        this.elicitations = this.elicitations.filter((request) => request.requestId !== ev.request_id);
        if (request) this.notice(`${request.server} request — ${ev.action === "accept" ? "submitted" : ev.action === "decline" ? "declined" : ev.action === "cancel" ? "cancelled" : "no longer active"}`, "info");
        break;
      }
      case "question_request": {
        const requestId = (ev.request_id as string) ?? "";
        if (requestId === "") break;
        const questions = ((ev.questions as Record<string, unknown>[]) ?? [])
          .map((q) => ({
            id: (q.id as string) ?? "",
            header: (q.header as string) ?? "",
            question: (q.question as string) ?? "",
            options: ((q.options as Record<string, unknown>[]) ?? []).map((o) => ({
              label: o.label as string,
              description: (o.description as string) ?? "",
            })),
            multiSelect: q.multi_select === true,
          }))
          // Answers are keyed by question id. Duplicate/empty ids would make
          // one visible answer overwrite another at submit time.
          .filter(
            (question, i, all) =>
              question.id !== "" && all.findIndex((other) => other.id === question.id) === i,
          );
        // Twice: the overlay is the answerable card, the block is the
        // transcript's memory of it (invisible while pending, an answered
        // card once resolved) — so an answered question never just vanishes.
        const expiresAtMs =
          typeof ev.expires_at_ms === "number" && Number.isFinite(ev.expires_at_ms)
            ? ev.expires_at_ms
            : null;
        const liveQuestion: PendingQuestion = { requestId, questions, expiresAtMs };
        const pendingIndex = this.questions.findIndex((q) => q.requestId === requestId);
        if (pendingIndex === -1) this.questions.push(liveQuestion);
        else this.questions[pendingIndex] = liveQuestion;

        const blockIndex = this.questionIndex.get(requestId);
        const existing = blockIndex !== undefined ? this.blocks[blockIndex] : undefined;
        if (existing !== undefined && existing.kind === "question" && !existing.resolved) {
          existing.questions = questions;
        } else {
          this.settleTrailingThought(entry.ts);
          this.pendingThinkingStartMs = null;
          this.blocks.push(
            this.stamp({
              kind: "question",
              id: requestId,
              questions,
              answers: {},
              resolved: false,
            }),
          );
          this.questionIndex.set(requestId, this.blocks.length - 1);
        }
        break;
      }
      case "question_resolved": {
        const requestId = ev.request_id as string;
        this.questions = this.questions.filter((q) => q.requestId !== requestId);
        const idx = this.questionIndex.get(requestId);
        const block = idx !== undefined ? this.blocks[idx] : undefined;
        if (block !== undefined && block.kind === "question") {
          block.resolved = true;
          block.answers = (ev.answers as Record<string, string[]>) ?? {};
        }
        break;
      }
      case "permission_resolved": {
        const req = this.pending.find((p) => p.requestId === ev.request_id);
        this.pending = this.pending.filter((p) => p.requestId !== ev.request_id);
        const option = ev.option_id as string;
        // Allow vs deny reads the resolved option's ACP KIND, never the raw id:
        // claude allows are `allow_*` but codex allows are `accept*`, so the old
        // id-prefix check silently marked every ALLOWED codex command "denied"
        // (→ the group counted it "1 command failed"). `cancelled`/`expired` are
        // synthetic ids with no option entry — fall back to the id check, which
        // keeps their prior "not allowed" (denied) treatment unchanged.
        const kind = req?.options.find((o) => o.id === option)?.kind ?? null;
        const allowed = kind !== null ? kind.startsWith("allow") : option.startsWith("allow");
        const lapsed = kind === null && (option === "cancelled" || option === "expired");
        const label =
          req?.options.find((o) => o.id === option)?.label ?? (lapsed ? "no longer active" : option);
        const row = req?.toolCallId != null ? this.toolBlock(req.toolCallId) : null;
        if (row !== null) {
          // The call's own row is the record of the decision — "what did I
          // allow?" survives a reload there, and a run of approved calls
          // stays one run instead of a line per answer. A prompt that went
          // away unanswered was never refused: its row is not a denial (and
          // not a failure in the run's badge).
          if (allowed) row.allowed = true;
          else if (!lapsed) row.denied = true;
          row.decision = lapsed ? "lapsed" : !allowed ? "denied" : kind === "allow_always" ? "always" : "allowed";
          row.decisionLabel = label;
        }
        // A plan approval answers the plan, not a command: it keeps its own
        // line whether or not ExitPlanMode drew a row. So does a request
        // with no row to carry the decision (a hidden call).
        if (req !== undefined && (row === null || req.plan !== null)) {
          this.notice(decisionLine(req.title, label), "info");
        }
        break;
      }
      case "mode_changed":
        this.currentMode = ev.mode_id as string;
        break;
      case "effort_state":
        this.effort = (ev.effort as string) ?? null;
        this.ultracode = ev.ultracode === true;
        break;
      case "auto_compact":
        this.autoCompact = ev.enabled === true;
        this.autoCompactDisabledBy = typeof ev.disabled_by === "string" ? ev.disabled_by : null;
        break;
      case "context_usage": {
        this.contextPct = ev.percentage as number;
        this.contextTokens = {
          total: (ev.total_tokens as number) ?? 0,
          max: (ev.max_tokens as number) ?? 0,
        };
        this.contextCompactAt =
          typeof ev.auto_compact_at === "number" && ev.auto_compact_at > 0 ? ev.auto_compact_at : null;
        break;
      }
      case "context_compaction": {
        const phase = ev.phase as string;
        if (phase === "started") {
          this.compacting = true;
          // A compaction runs as its own message-less turn (codex /compact):
          // the agent did not wake on its own, so retract the marker its
          // turn_started just placed.
          if (this.blocks.at(-1)?.kind === "wake") {
            this.blocks.pop();
            this.touchTranscript();
          }
        } else {
          this.compacting = false;
          if (phase === "completed") {
            this.lastCompactionSeq = entry.seq;
            this.notice(compactionNotice(ev.pre_tokens, ev.trigger), "info");
          }
          // The agent's normal turn output owns failure details. The lifecycle
          // event only settles progress, avoiding a duplicate Claude message.
        }
        break;
      }
      case "usage_report":
        this.blocks.push(
          this.stamp({ kind: "usage", windows: (ev.windows as UsageWindow[]) ?? [] }),
        );
        break;
      case "rate_limit":
        this.rateLimit = {
          utilization: ev.utilization as number,
          label: (ev.label as string) ?? null,
          resetsAt: (ev.resets_at as string) ?? null,
          limitReached: ev.limit_reached === true,
          windows: usageRows(ev.windows as Parameters<typeof usageRows>[0]),
        };
        break;
      case "model_switched": {
        // The serving model changed under us (safety reroute, Fable credit
        // fallback): the chip follows the truth, and a retracting switch
        // withdraws the current turn's trailing prose before the retry.
        if (!isRealModel(ev.to)) break;
        this.model = ev.to;
        if (ev.reason == null || this.pendingModel === ev.to) this.pendingModel = null;
        if (ev.retract_current_turn === true) {
          this.dropTrailingProse();
          this.touchTranscript();
        }
        break;
      }
      case "messages_superseded":
        this.dropTrailingProse();
        break;
      case "thought_retracted":
        this.retractThought(ev.turn_id as string, Number(ev.utf16_len) || 0);
        break;
      case "rewind_result":
        this.rewind = {
          userMessageId: ev.user_message_id as string,
          canRewind: ev.can_rewind === true,
          filesChanged: (ev.files_changed as string[]) ?? [],
          applied: ev.applied === true,
          error: (ev.error as string) ?? null,
        };
        break;
      case "mcp_servers":
        this.mcpServers = ((ev.servers as Record<string, unknown>[]) ?? []).map((s) => ({
          name: s.name as string,
          status: (s.status as string) ?? "unknown",
          tools: (s.tools as number) ?? 0,
          error: (s.error as string) ?? null,
        }));
        break;
      case "notice":
        this.notice(ev.text as string, "info");
        break;
      case "turn_completed": {
        this.settleTrailingThought(entry.ts);
        this.pendingThinkingStartMs = null;
        this.running = false;
        this.compacting = false;
        this.activity = null;
        this.activityLine = null;
        // Close any tool row this turn left dangling (a dropped result frame)
        // BEFORE the turn_end block lands, so the scan stops at the previous
        // boundary and the end-of-turn artifact scan sees their final state.
        this.reconcileOpenTools(true);
        // Codex's native thread/fork boundary is a COMPLETED turn id. Only
        // the final assistant block in the turn can claim that exact point;
        // earlier prose segments separated by tools still use the portable
        // normalized handoff.
        for (let i = this.blocks.length - 1; i >= 0; i--) {
          const block = this.blocks[i];
          if (block.kind === "message" && block.turnId === (ev.turn_id as string)) {
            block.forkSeq = entry.seq;
            block.nativeTurnComplete = true;
            break;
          }
        }
        const usage = ev.usage as {
          cost_usd?: number;
          output_tokens?: number;
          duration_ms?: number;
        };
        // A turn that waited has its footer: only its numbers were missing.
        const waited = this.waitingEnd === null ? undefined : this.blocks.findLast((b) => b.uid === this.waitingEnd);
        this.waitingEnd = null;
        if (waited?.kind === "turn_end") {
          waited.costUsd = usage.cost_usd ?? null;
          waited.outputTokens = usage.output_tokens ?? 0;
          waited.durationMs = usage.duration_ms ?? 0;
          this.turnStartedAt = null;
          this.closeOpenTurn(entry.seq);
          break;
        }
        this.blocks.push(
          this.stamp({
            kind: "turn_end",
            costUsd: usage.cost_usd ?? null,
            outputTokens: usage.output_tokens ?? 0,
            durationMs: usage.duration_ms ?? 0,
            ...this.collectTurnArtifacts(),
            startedAtMs: this.turnStartedAt,
            endedAtMs: entry.ts,
            aborted: false,
          }),
        );
        this.turnStartedAt = null;
        this.closeOpenTurn(entry.seq);
        break;
      }
      case "turn_aborted": {
        this.settleTrailingThought(entry.ts);
        this.pendingThinkingStartMs = null;
        this.running = false;
        this.compacting = false;
        this.activity = null;
        this.activityLine = null;
        this.reconcileOpenTools(true);
        // A stopped turn keeps what it made: its gallery lands before the
        // notice, closing the turn like a completed one would. Only when it
        // has something to show, so a plain stop reads as before.
        // One that waited showed it already.
        const made = this.waitingEnd === null ? this.collectTurnArtifacts() : { artifacts: [], mentioned: [], covered: [] };
        this.waitingEnd = null;
        if (made.artifacts.length > 0 || made.mentioned.length > 0) {
          this.blocks.push(
            this.stamp({
              kind: "turn_end",
              costUsd: null,
              outputTokens: 0,
              durationMs: 0,
              ...made,
              startedAtMs: this.turnStartedAt,
              endedAtMs: entry.ts,
              aborted: true,
            }),
          );
        }
        this.turnStartedAt = null;
        this.closeOpenTurn(entry.seq);
        // A deliberate stop (Esc / stop chip) is not an error state: the
        // wire's `interrupted` flag is the drivers' structural signal
        // (claude's free-text result string never reliably said so); the
        // reason regex survives only for pre-flag journal replays. Render a
        // calm stop mark, keep --err for real failures. Both drivers'
        // fallback reason is literally "turn failed", so don't prefix it
        // into "turn failed: turn failed".
        const reason = ev.reason as string;
        if (ev.interrupted === true || /interrupt/i.test(reason)) {
          this.blocks.push(this.stamp({ kind: "notice", text: "Stopped", tone: "info", stop: true }));
        } else {
          const said = typeof reason !== "string" || reason === "turn failed" ? "" : reason;
          this.blocks.push(
            this.stamp({ kind: "notice", text: said === "" ? "turn failed" : `turn failed: ${said}`, tone: "error", reason: said }),
          );
        }
        break;
      }
      case "truncated":
        this.openBaselineKnown = false;
        this.notice("earlier history was trimmed (the agent's own transcript keeps it)", "info");
        break;
      case "mode_switch":
        if (ev.sign_in === true) {
          // The daemon started the process again for a new sign-in: what the
          // old one said about its account (the plan windows, a limit
          // reached) is not this login's. The new one reports its own.
          this.rateLimit = null;
          this.notice("continued on the new sign-in", "info");
        } else {
          this.notice(ev.to === "term" ? "continued in terminal" : "continued in chat", "info");
        }
        // The process death right before this marker was the toggle's
        // mechanism, not a conversation ending.
        this.exited = null;
        this.degraded = false;
        break;
      case "forked": {
        const native = ev.native === true;
        // The copied prefix is transcript history, not live work owned by the
        // new process. Close transient rows before its Init/first turn arrives.
        this.running = false;
        this.activity = null;
        this.reconcileOpenTools();
        this.expirePendingAsks();
        this.pendingSends = [];
        this.editing.clear();
        this.backgroundTasks = [];
        // The source agent's open items are its own notes, not the branch's.
        this.openItems = [];
        this.openTurn = null;
        // A portable target received the old conversation as one hidden
        // primer. Its copied source UUIDs/turn ids do NOT exist in the fresh
        // native session, so they must remain display-only. The server applies
        // the same provenance floor independently.
        if (!native) {
          for (const block of this.blocks) {
            if (block.kind === "user") block.checkpoint = null;
            if (block.kind === "message") block.nativeTurnComplete = false;
          }
          // Everything above was replayed from a DIFFERENT process (and may
          // be a different vendor). Keep transcript blocks, but never let its
          // model catalog, limits, context meter, controls, or error state
          // masquerade as destination telemetry while the target initializes.
          this.initialized = false;
          this.startupDetail = null;
          this.model = null;
          this.capabilities = null;
          this.modes = [];
          this.currentMode = null;
          this.slashCommands = [];
          this.models = [];
          this.modelCatalogReceived = false;
          this.effort = null;
          this.ultracode = false;
          this.autoCompact = null;
          this.autoCompactDisabledBy = null;
          this.contextPct = null;
          this.contextTokens = null;
          this.contextCompactAt = null;
          this.rateLimit = null;
          this.rewind = null;
          this.mcpServers = null;
          this.promptSuggestion = null;
          this.clearFatal();
          this.plan = [];
          this.planTouched = false;
          this.exited = null;
          this.degraded = false;
        }
        const source = typeof ev.source_agent === "string" ? agentProductName(ev.source_agent) : "agent";
        this.notice(
          `continued from ${source}${native ? "" : " · conversation copied"}`,
          "info",
        );
        break;
      }
      case "error":
        if (ev.fatal) this.startupDetail = null;
        this.pendingModel = null;
        this.notice(ev.message as string, "error", ev.sign_in === true);
        if (ev.fatal === true) {
          this.fatalError = ev.message as string;
          this.fatalSource = "journal";
          // A dead driver is not running — don't strand the stop button and
          // the "starting…" row waiting on a turn end that can't come.
          this.running = false;
          this.compacting = false;
          this.activity = null;
          // A fatal error is a terminal path like the others — a tool left
          // in_progress must not spin forever when no `exited` follows (a kept-
          // visible ProtocolError session emits no exit). Background tasks
          // died with the process too.
          this.reconcileOpenTools();
          this.backgroundTasks = [];
          this.closeOpenTurn(entry.seq);
        }
        break;
      case "exited":
        this.processEnded(entry.seq);
        // Held for a process that never came (a failed wake): not delivered.
        if (this.sleepSends.some((s) => !s.dropped)) {
          this.sleepSends = this.sleepSends.map((s) => (s.dropped ? s : { ...s, dropped: true }));
        }
        this.exited = { status: (ev.status as number | null) ?? null };
        this.setAsleep(false);
        break;
      // The process is gone and the chat is not: everything the process
      // owned ends as on `exited`, but nothing says the chat ended (a
      // replayed exit before it, the old daemon's, no longer holds).
      case "asleep":
        this.processEnded(entry.seq);
        this.exited = null;
        this.setAsleep(true);
        break;
      // Journaled for other consumers, nothing for the transcript: the fork
      // handoff marker (driver-internal), the post-turn status line (folded
      // into the session row by the daemon; the rail reads it there) and the
      // conversation title (the pool/rail reads it from the roster). Listed
      // so the wire-fixture consumer test can tell "ignored on purpose" from
      // "a vocabulary the reducer never learned".
      case "fork_context_consumed":
      case "session_status":
      case "session_title":
        break;
      default:
        this.noteUnhandled(ev.type);
        break;
    }
    this.trimBlocks();
    if (TRANSCRIPT_EVENTS.has(ev.type)) this.touchTranscript();
  }

  /**
   * Event types the reducer had no case for, bounded (the daemon's event
   * vocabulary is finite; an agent cannot mint types). Read by the wire-
   * fixture consumer test, which feeds every daemon-produced event through
   * `apply` and expects this to stay empty; at runtime a non-empty set means
   * the daemon is newer than this client, which is allowed (additive wire).
   */
  readonly unhandledEventTypes = new Set<string>();

  private noteUnhandled(type: string): void {
    if (this.unhandledEventTypes.size >= 64) return;
    this.unhandledEventTypes.add(type);
  }

  /** Client-side reducer cap. The daemon journal compacts its own history;
   *  this in-memory `blocks` array needs its own bound even though ChatView now
   *  mounts only a paged DOM window. Beyond a generous cap we drop the oldest
   *  blocks behind one "earlier history trimmed" notice, mirroring server
   *  compaction. The cap is far above the live tail, so the streaming message
   *  and its tool cards are never touched. */
  private static readonly BLOCK_CAP = 2000;
  /** Trim hysteresis: let the array run this far past the cap, then splice one
   *  batch back to it, so the O(n) front-splice + index rebuild runs once per
   *  batch instead of on EVERY event at cap. The slack is never rendered whole
   *  (the DOM window is far smaller); the semantic cap stays ~BLOCK_CAP. */
  private static readonly TRIM_SLACK = 64;
  private trimBlocks(): void {
    const cap = ChatStore.BLOCK_CAP;
    if (this.blocks.length <= cap + ChatStore.TRIM_SLACK) return;
    // Drop the oldest overflow plus one more, and land a single leading notice
    // in their place (an earlier trim's notice is among the dropped, so it
    // never stacks). Result length settles at exactly the cap.
    const drop = this.blocks.length - cap + 1;
    this.blocks.splice(0, drop, this.stamp({ kind: "notice", text: TRIM_NOTICE, tone: "info" }));
    // Advance by the NET front shift (`drop` removed, one notice inserted) so
    // every surviving block keeps its virtual index — see `trimmedCount`.
    this.trimmedCount += drop - 1;
    // The front-splice invalidated every id→index position — rebuild them all.
    this.rebuildIndexes();
    // Rows the trim dropped can never resolve again — release their live-set
    // entries and cap bookkeeping (the cap sits far above the live tail, so
    // this is a correctness backstop, not a hot path).
    if (this.activeAgents.length > 0) {
      this.activeAgents = this.activeAgents.filter((a) => this.toolIndex.has(a.id));
    }
    for (const id of [...this.outputClip.keys()]) {
      if (!this.toolIndex.has(id)) this.outputClip.delete(id);
    }
  }

  private appendText(
    kind: "message" | "thought",
    ev: AgentEvent,
    seq: number,
    timestampMs: number,
  ): void {
    const text = ev.text as string;
    const turnId = ev.turn_id as string;
    const last = this.blocks[this.blocks.length - 1];
    const nativeMessageId = this.nativeMessage?.turnId === turnId ? this.nativeMessage.id : undefined;
    if (last !== undefined && last.kind === kind && last.turnId === turnId && (last.kind !== "message" || last.nativeMessageId === nativeMessageId)) {
      last.text += text;
      if (last.kind === "message") last.forkSeq = seq;
      else if (timestampMs > 0) last.endedAtMs = Math.max(last.endedAtMs ?? 0, timestampMs);
      return;
    }
    // A driver-inserted block-boundary separator can arrive at the START of
    // what becomes a NEW transcript block (a thought or tool card split the
    // same-kind stream). Leading newlines carry nothing at a block start —
    // markdown ignores them, but full-message copy would keep them and a
    // whitespace-only chunk would mint a phantom empty bubble — so normalize
    // them away. Pure, so replay (old journals included) converges.
    const clean = text.replace(/^\n+/, "");
    if (clean.length === 0) return;
    if (kind === "message") {
      this.blocks.push(
        this.stamp({
          kind,
          text: clean,
          turnId,
          ...(nativeMessageId !== undefined ? { nativeMessageId, nativeFirstOfReply: !this.nativeMessage!.hasProse } : {}),
          sentAtMs: timestampMs,
          forkSeq: seq,
          nativeTurnComplete: false,
        }),
      );
      if (nativeMessageId !== undefined) this.nativeMessage!.hasProse = true;
    } else {
      const start = this.pendingThinkingStartMs ?? (timestampMs > 0 ? timestampMs : undefined);
      this.pendingThinkingStartMs = null;
      this.blocks.push(
        this.stamp({
          kind,
          text: clean,
          turnId,
          ...(start !== undefined ? { startedAtMs: start } : {}),
          ...(timestampMs > 0 ? { endedAtMs: timestampMs } : {}),
        }),
      );
    }
  }

  /** Close an open trailing thought row's end time when the next phase
   *  begins (tool call, prose, turn end), so single-chunk thoughts carry
   *  their full span. */
  private settleTrailingThought(timestampMs: number): void {
    if (timestampMs <= 0) return;
    const last = this.blocks[this.blocks.length - 1];
    if (last?.kind === "thought") {
      last.endedAtMs = Math.max(last.endedAtMs ?? 0, timestampMs);
    }
  }

  /** Other agents' messages delivered as a send: one block, a card per
   *  header-framed message (the raw text when none parsed). Registered by
   *  its delivery key so a checkpoint for it never lands elsewhere. */
  private pushAgentSend(text: string, id: string | null, midTurn: boolean, mastermind: boolean): void {
    const { caption, messages } = parseAgentText(text);
    this.blocks.push(
      this.stamp({
        kind: "agent_message",
        via: "send",
        messages,
        caption,
        text,
        mastermind,
        id,
        ...(midTurn ? { midTurn: true as const } : {}),
      }),
    );
    if (id !== null) this.userIndex.set(id, this.blocks.length - 1);
  }

  /** A turn that opens with no user message since the previous turn ended
   *  was started by the agent itself. Say so — unless a finished row since
   *  that turn end already shows the cause (a background task reported). A
   *  first turn, or one after a user message, is ordinary. Pure over
   *  `blocks` + the live set, so replay rebuilds the same markers. */
  private markWake(): void {
    let sawTurnEnd = false;
    for (let i = this.blocks.length - 1; i >= 0; i--) {
      const kind = this.blocks[i].kind;
      // A message since the last turn end is the visible cause.
      if (kind === "user" || kind === "agent_message") return;
      if (kind === "finished" || kind === "wake") return;
      if (kind === "turn_end") {
        sawTurnEnd = true;
        break;
      }
    }
    if (!sawTurnEnd) return;
    const live = this.backgroundTasks.filter((t) => !t.ambient);
    const monitors = live.filter((t) => t.monitor);
    this.blocks.push(
      this.stamp({
        kind: "wake",
        cause: monitors.length > 0 ? "monitor" : live.length > 0 ? "background" : "self",
        label: monitors.length === 1 ? monitors[0].description : null,
      }),
    );
    this.touchTranscript();
  }

  /** Append live tool output, BOUNDED — in UTF-8 BYTES, like the server.
   *  Within the head+tail budget this is a plain append (bytes counted
   *  incrementally, one encode per delta); past it the retained text keeps
   *  the fixed head and a rolling tail behind the server's own "[N bytes
   *  omitted]" marker (chimaera-agent `cap_output`), so a runaway stream
   *  can't grow client memory with the turn. Slices land on code-point
   *  boundaries (surrogate pairs never split) and a marker already present
   *  in re-capped text is absorbed, never nested. The bookkeeping lives in
   *  `outputClip`, not parsed back out of rendered text. Pure per event, so
   *  replay rebuilds the identical capped text. The authoritative result
   *  replaces all of this. */
  private appendToolOutput(block: Extract<ChatBlock, { kind: "tool" }>, text: string): void {
    const existing = this.outputClip.get(block.id);
    if (existing !== undefined && existing.capped) {
      // Roll the tail in exact bytes; re-slice once per SLACK of overflow.
      existing.tail += text;
      existing.tailBytes += utf8Len(text);
      if (existing.tailBytes > TOOL_OUTPUT_TAIL + TOOL_OUTPUT_SLACK) {
        const { index, bytes } = byteTailIndex(existing.tail, TOOL_OUTPUT_TAIL);
        existing.omittedBytes += existing.tailBytes - bytes;
        existing.tail = existing.tail.slice(index);
        existing.tailBytes = bytes;
      }
      block.content = { kind: "output", text: clipText(existing), truncated: true };
      return;
    }
    const prior =
      block.content !== null && block.content.kind === "output" ? (block.content.text ?? "") : "";
    // Incremental byte accounting: encode each delta once (prior only when
    // this stream has no entry yet — a straggler enriching a settled row).
    const bytes = (existing?.bytes ?? utf8Len(prior)) + utf8Len(text);
    const full = prior + text;
    if (bytes <= TOOL_OUTPUT_HEAD + TOOL_OUTPUT_TAIL + TOOL_OUTPUT_SLACK) {
      this.outputClip.set(block.id, { capped: false, bytes });
      if (block.content !== null && block.content.kind === "output") block.content.text = full;
      else block.content = { kind: "output", text: full };
      return;
    }
    // Entering capped mode: absorb any elision marker already present (see
    // ELISION_MARKER) so markers never nest, then split head/tail by bytes.
    let omittedBase = 0;
    let body = full;
    const marker = ELISION_MARKER.exec(full);
    if (marker !== null) {
      omittedBase = Number(marker[1]);
      body = full.slice(0, marker.index) + "\n" + full.slice(marker.index + marker[0].length);
    }
    const headEnd = byteFloorIndex(body, TOOL_OUTPUT_HEAD);
    const { index: tailStart, bytes: tailBytes } = byteTailIndex(body, TOOL_OUTPUT_TAIL);
    if (tailStart <= headEnd) {
      // Head and tail overlap (pathological short-but-heavy text): keep it
      // whole rather than fabricate an elision.
      this.outputClip.set(block.id, { capped: false, bytes });
      if (block.content !== null && block.content.kind === "output") block.content.text = full;
      else block.content = { kind: "output", text: full };
      return;
    }
    const fresh: OutputClip = {
      capped: true,
      head: body.slice(0, headEnd),
      tail: body.slice(tailStart),
      tailBytes,
      omittedBytes: omittedBase + utf8Len(body.slice(headEnd, tailStart)),
    };
    this.outputClip.set(block.id, fresh);
    block.content = { kind: "output", text: clipText(fresh), truncated: true };
  }

  /** Keep {@link activeAgents} consistent with one agent tool row's status.
   *  Idempotent; entries stay in event (= transcript) order. */
  private syncAgentRow(block: Extract<ChatBlock, { kind: "tool" }>): void {
    // A re-emit can change a row's kind: one that stopped being an agent
    // leaves the live set too.
    const live = block.tool === "agent" && (block.status === "pending" || block.status === "in_progress");
    const i = this.activeAgents.findIndex((a) => a.id === block.id);
    if (live && i === -1) this.activeAgents.push(block);
    else if (!live && i !== -1) this.activeAgents.splice(i, 1);
  }

  /** The transcript row of a tool call, or null (never drawn, or trimmed). */
  toolBlock(id: string): Extract<ChatBlock, { kind: "tool" }> | null {
    const idx = this.toolIndex.get(id);
    const block = idx !== undefined ? this.blocks[idx] : undefined;
    return block !== undefined && block.kind === "tool" ? block : null;
  }

  /** Questions as `openItemTag` writes them (whitespace folded), so a sent
   *  line matches; past the cap the oldest go. */
  private noteOpenQuestions(items: readonly { question: string }[]): void {
    for (const item of items) {
      const question = item.question.replace(/\s+/g, " ").trim();
      this.openQuestions.delete(question);
      this.openQuestions.add(question);
      if (this.openQuestions.size > 256) this.openQuestions.delete(this.openQuestions.values().next().value!);
    }
  }

  /** The driver process ended (`exited`, or stopped for a sleep): settle
   *  everything it owned. */
  private processEnded(seq: number): void {
    this.startupDetail = null;
    this.pendingModel = null;
    this.running = false;
    this.compacting = false;
    this.activity = null;
    this.activityLine = null;
    this.reconcileOpenTools();
    this.closeOpenTurn(seq);
    // Background tasks are the CLI's children — they died with it (the
    // CLI SIGTERMs its tracked shells on exit). So did its Remote Control
    // bridge (the driver journals the Off first; this covers old journals).
    this.backgroundTasks = [];
    this.remoteControl = null;
    // Nothing resumes a dead process on its own.
    this.wakeup = null;
    this.jobs = [];
    // Open items are KEPT across an exit: the daemon carries a resumed
    // chat's list (seeded back on resume, nothing journaled), and the
    // view hides the card while the chat is exited.
    // The reply route for any pending ask died with the process. The
    // driver drains resolutions before Exited, so this is usually a
    // no-op — it covers old journals recorded before that fix.
    this.expirePendingAsks();
  }

  /** Close the running turn's open-items record: one block of what the turn
   *  did to them (`openTurnSummary`), none when it did nothing. Every kind
   *  of close calls this (completed, aborted, a fatal error, exit). */
  private closeOpenTurn(seq: number): void {
    const turn = this.openTurn;
    this.openTurn = null;
    if (turn === null) return;
    const summary = openTurnSummary(turn.start, this.openItems, turn.closed, turn.startedMs, turn.known);
    if (summary === null) return;
    this.blocks.push(this.stamp({ kind: "open_turn", seq, ...summary }));
    this.openMarkerVersion += 1;
    this.touchTranscript();
  }

  /** Also the client's own channel for local notices (usage summaries,
   *  intercepted commands) — they are NOT journaled, deliberately. */
  notice(text: string, tone: "info" | "error", signIn = false): void {
    // `signIn`: the daemon classified this error as a missing login
    // (`sign_in` on the event) — the view shows the agent's sign-in instead.
    this.blocks.push(this.stamp(signIn ? { kind: "notice", text, tone, signIn: true } : { kind: "notice", text, tone }));
    // Local notices do not pass through `apply`, whose epilogue normally
    // enforces the transcript cap. Repeated disconnected-action feedback must
    // not become an unbounded side channel around that cap.
    this.trimBlocks();
    this.touchTranscript();
  }

  private touchTranscript(): void {
    this.transcriptVersion += 1;
  }

  /** Withdraw every pending ask whose reply route is gone (driver exit or a
   *  fresh handshake): the cards leave the overlay, and their history blocks
   *  fold to a quiet "no longer active" so the user sees WHY they vanished.
   *  Deterministic from journaled events (init/exited), so replay agrees. */
  private expirePendingAsks(): void {
    for (const q of this.questions) {
      const idx = this.questionIndex.get(q.requestId);
      const block = idx !== undefined ? this.blocks[idx] : undefined;
      if (block !== undefined && block.kind === "question") block.resolved = true;
    }
    this.questions = [];
    this.elicitations = [];
    for (const p of this.pending) {
      const row = p.toolCallId != null ? this.toolBlock(p.toolCallId) : null;
      if (row !== null && p.plan === null) {
        row.decision = "lapsed";
        row.decisionLabel = "no longer active";
      } else {
        this.notice(decisionLine(p.title, "no longer active"), "info");
      }
    }
    this.pending = [];
  }

  /** A turn (or the session) has ended, so reconcile any ordinary tool row
   *  still `in_progress`/`pending` to a terminal state. Cross-turn rows are
   *  preserved at TURN boundaries: Codex delegated threads may outlive the
   *  parent answer and keep streaming progress. Session/process boundaries
   *  still close them. An ordinary dangling row most often means
   *  the result frame was too large to parse and was dropped BELOW the event
   *  layer (a big image `Read` blows the transport's per-line byte cap, so its
   *  `tool_result` never reaches the driver), and nothing else ever closes it.
   *  Left alone it spins "running…" forever and keeps its ToolGroup from
   *  collapsing — the phantom the user sees after the turn is plainly over.
   *  Scans back only over the just-ended turn (stopping at the previous
   *  `turn_end`), and is a pure reducer over `blocks`, so replay rebuilds the
   *  identical transcript. Marks `completed`, not `failed`: the tool most
   *  likely DID finish (we simply never captured its output), and inventing a
   *  red failure would be the louder lie. */
  private reconcileOpenTools(preserveCrossTurn = false): void {
    for (let i = this.blocks.length - 1; i >= 0; i--) {
      const b = this.blocks[i];
      if (b.kind === "turn_end") {
        // Turn reconciliation is local. Process reconciliation crosses old
        // turn markers to find any surviving cross-turn agent rows.
        if (preserveCrossTurn) break;
        continue;
      }
      if (
        b.kind === "tool" &&
        (!preserveCrossTurn || !b.crossTurn) &&
        (b.status === "in_progress" || b.status === "pending")
      ) {
        b.status = "completed";
        b.streaming = false;
        this.outputClip.delete(b.id);
      }
    }
    // Rows the loop just settled (and any closed outside its scan range)
    // leave the live-subagents set in one sweep over the SMALL set.
    if (this.activeAgents.length > 0) {
      this.activeAgents = this.activeAgents.filter(
        (a) => a.status === "pending" || a.status === "in_progress",
      );
    }
  }

  /** What THIS turn wrote, for the end-of-turn gallery — minus what its
   *  prose already showed. Scans back to the turn's opening user block:
   *  - `artifacts`: artifact-kind files an edit tool wrote, plus any image a
   *    tool touched — absolute paths from the tools themselves, so a chip
   *    always opens whatever the prose called it. A CSV the agent merely
   *    READ is not an artifact.
   *  - `mentioned`: artifact-shaped paths the turn's commands and outputs
   *    name (newest first) — a plot a script saved, a report a shell command
   *    rendered. The gallery confirms each against the daemon and the
   *    turn's time window before showing it (artifacts.ts).
   *  Neither lists a file that lives where machinery keeps its own (a
   *  plugin's output folder, the agent CLI's tool results:
   *  `keptByMachinery`), whatever touched it.
   *  The prose is the reader's first view of the turn: a file it embeds
   *  (`![](figs/plot.png)`) or names (a path link, which previews on a rest
   *  like the gallery's chip would) is not listed again — a name claims the
   *  shallowest match, so `notes.md` covers the one at the base, not
   *  `docs/notes.md`. `covered` lists what the prose showed, so the gallery
   *  knows it is the remainder. */
  private collectTurnArtifacts(): { artifacts: string[]; mentioned: string[]; covered: string[] } {
    const out: string[] = [];
    const seen = new Set<string>();
    const prose: string[] = [];
    const shell: string[] = [];
    for (let i = this.blocks.length - 1; i >= 0; i--) {
      const b = this.blocks[i];
      // Every user block here is delivered (queued sends live in pendingSends),
      // so a user block is this turn's opening boundary — stop the scan —
      // unless the agent read it mid-turn: the turn it joined began earlier.
      if (
        ((b.kind === "user" || b.kind === "agent_message") && b.midTurn !== true) ||
        b.kind === "turn_end"
      )
        break;
      if (b.kind === "message") {
        prose.push(b.text);
        continue;
      }
      if (b.kind !== "tool" || b.denied) continue;
      if (b.tool === "execute" || b.tool === "other") {
        if (b.content?.text !== undefined) shell.push(b.content.text);
        // The whole command when the wire carries it; the title otherwise.
        shell.push(b.command ?? b.title);
      }
      if (b.status !== "completed") continue;
      for (const loc of b.locations) {
        if (seen.has(loc)) continue;
        // A picture a plugin rendered for the agent to look at, or the
        // CLI's own copy of a tool's result, is not the turn's work.
        if (keptByMachinery(loc)) continue;
        if ((b.tool === "edit" && isArtifactPath(loc)) || isImagePath(loc)) {
          seen.add(loc);
          out.push(loc);
        }
      }
    }
    out.reverse(); // chronological
    const embedded = proseEmbedTargets(prose);
    // A reply is short and cheap to scan whole, and a name it uses must
    // cover its file whatever its position — only resolve candidates
    // (shell names) keep the small cap.
    const named = artifactMentions(prose, PROSE_NAMES_MAX);
    const covered = new Set<string>();
    /** The remainder of `candidates` once the prose's embeds and names have
     *  claimed theirs. */
    const remainder = (candidates: string[]): string[] => {
      const byEmbed = proseCovered(candidates, embedded);
      const byName = proseCovered(candidates, named);
      const kept: string[] = [];
      for (const c of candidates) {
        if (byEmbed.has(c) || byName.has(c)) covered.add(c);
        else kept.push(c);
      }
      return kept;
    };
    const artifacts = remainder(out).slice(0, ARTIFACTS_MAX);
    const mentioned = remainder(artifactMentions(shell).filter((m) => !seen.has(m) && !keptByMachinery(m)));
    return { artifacts, mentioned, covered: [...covered] };
  }

  /** `thread_suggestion`: an upsert by `id`. The first event places the card;
   *  a later one merges, never blanking a field it leaves empty (the started
   *  and closed markers may carry an empty title and prompt). Found by a scan from the
   *  tail rather than an index map: rare, and the cap bounds the walk. */
  private upsertThreadSuggestion(ev: AgentEvent): void {
    const text = (value: unknown, cap: number): string =>
      typeof value === "string" ? value.trim().slice(0, cap) : "";
    const id = text(ev.id, 256);
    if (id === "") return;
    const title = text(ev.title, 120);
    const prompt = text(ev.prompt, 8000);
    const why = text(ev.why, 240);
    const agent = text(ev.agent, 64);
    const model = text(ev.model, 256);
    const started = text(ev.started, 256);
    const closed = ev.closed === "dismissed" || ev.closed === "here" ? ev.closed : null;
    for (let i = this.blocks.length - 1; i >= 0; i--) {
      const b = this.blocks[i];
      if (b.kind !== "thread_suggestion" || b.id !== id) continue;
      if (title !== "") b.title = title;
      if (prompt !== "") b.prompt = prompt;
      if (why !== "") b.why = why;
      if (agent !== "") b.agent = agent;
      if (model !== "") b.model = model;
      if (started !== "") b.started = started;
      if (closed !== null) b.closed = closed;
      if (ev.standalone === true) b.standalone = true;
      return;
    }
    // A started/closed marker for a card that is not loaded (an older page,
    // or a trimmed transcript) carries no proposal: drawn, it is an empty card.
    if (title === "") return;
    this.blocks.push(
      this.stamp({
        kind: "thread_suggestion",
        id,
        title,
        prompt,
        why: why === "" ? null : why,
        agent: agent === "" ? null : agent,
        model: model === "" ? null : model,
        started: started === "" ? null : started,
        closed,
        standalone: ev.standalone === true,
      }),
    );
  }

  /** Rebuild every id→index map from `blocks` after a non-tail splice
   *  invalidated positions. */
  private rebuildIndexes(): void {
    this.toolIndex.clear();
    this.userIndex.clear();
    this.questionIndex.clear();
    this.blocks.forEach((b, i) => {
      if (b.kind === "tool") this.toolIndex.set(b.id, i);
      if ((b.kind === "user" || b.kind === "agent_message") && b.id !== null) this.userIndex.set(b.id, i);
      if (b.kind === "question") this.questionIndex.set(b.id, i);
    });
  }

  /** Withdraw the current turn's trailing agent prose (refusal retries and
   *  superseding messages REPLACE it). Tool cards and user messages stay. Only
   *  delivered user messages live in `blocks` now (queued sends are in the
   *  pending stack), so the trailing prose run is always at the very tail — a
   *  plain tail splice. A queued send the agent read mid-turn (resolved `sent`
   *  at a step boundary) is a real boundary and correctly stops the scan. A non-tail splice → rebuild. */
  /** The driver learned that the last `len` UTF-16 units of `turnId`'s
   *  thought stream were prose (Claude narration that streamed as thought
   *  before its signature said so); the same text follows as message
   *  chunks. Cut it off the turn's newest thought row, and drop that row
   *  when only whitespace is left and it is still the tail (a pure tail cut
   *  moves no indexed row). Pure over the journal, so replay renders the
   *  same transcript. */
  private retractThought(turnId: string, len: number): void {
    if (len <= 0) return;
    for (let i = this.blocks.length - 1; i >= 0; i--) {
      const block = this.blocks[i];
      if (block.kind !== "thought") {
        // Prose or a user row after it: the thought is not this turn's
        // latest stream, so there is nothing of it to retract.
        if (block.kind === "message" || block.kind === "user") return;
        continue;
      }
      if (block.turnId !== turnId) return;
      const kept = block.text.slice(0, Math.max(0, block.text.length - len)).trimEnd();
      if (kept.length > 0) {
        block.text = kept;
      } else {
        // Nothing of the thought remains: the row leaves, wherever it sits
        // (an empty thought row would draw as a blank line between a fold
        // and the prose that follows). A non-tail splice rebuilds the keyed
        // list, which is rare and cheap next to a phantom line.
        this.blocks.splice(i, 1);
        this.structuralVersion += 1;
      }
      return;
    }
  }

  private dropTrailingProse(): void {
    const end = this.blocks.length;
    let start = end;
    while (start > 0) {
      const kind = this.blocks[start - 1].kind;
      if (kind !== "message" && kind !== "thought") break;
      start--;
    }
    if (start < end) {
      this.blocks.splice(start, end - start);
      this.structuralVersion += 1;
      // No index rebuild: only message/thought rows were dropped — kinds the
      // id→index maps never hold — and a pure tail cut moves no earlier row.
    }
  }
}
