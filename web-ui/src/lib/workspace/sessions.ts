import { untilLabel } from "../chat/ahead";
import { writable } from "svelte/store";

import { api, ApiError } from "../net/api";
import { sessionsPollDelayMs, startVisibilityPoll } from "../net/poll";
import { basename, isUnder, relativeTo } from "../shared/paths";
import { getSetting, resolvedTheme } from "../settings/store.svelte";

export interface Workspace {
  id: string;
  root: string;
  name: string;
  /** Unix seconds of the last open/activity; 0/absent on old daemons. */
  last_opened_at?: number;
  /**
   * The workspace's Mastermind binding: the privileged chat session's id +
   * the ask/auto gating mode its act tools were spawned with. Absent when
   * none is configured (and on old daemons). Exactly one per workspace.
   */
  mastermind?: { session_id: string; mode: "ask" | "auto"; agent?: string };
  /** The remembered "new agents start in their own worktree" choice; absent
   *  (old daemons) = off. */
  new_in_worktree?: boolean;
}

export type SessionKind = "shell" | "agent";

/** Machine-readable attention state of an agent session (null for shells). */
export type AgentState =
  | "running"
  | "needs_permission"
  | "idle_prompt"
  | "finished"
  | "errored"
  | "rate_limited"
  | "unknown";

export interface Session {
  id: string;
  name: string;
  cwd: string;
  cols: number;
  rows: number;
  created_at: number;
  alive: boolean;
  exit_status: number | null;
  title: string | null;
  workspace_id: string;
  kind: SessionKind;
  /**
   * Which agent CLI a kind-"agent" session runs ("claude", "codex",
   * "gemini"); drives the glyph choice everywhere sessions appear. Null for
   * shells; optional (treated as "claude") until the daemon half lands.
   */
  agent_kind?: string | null;
  agent_state: AgentState | null;
  /** Claude's own name for the conversation; overrides `name` for display. */
  agent_title: string | null;
  /**
   * Server-resolved display name (naming rule zero: the most specific thing
   * known about what the session is DOING). Optional until the daemon half
   * lands; the client falls back to agent_title/name.
   */
  display_name?: string | null;
  /**
   * The session's LIVE working directory (naming-v2 cwd poll), used by
   * drag-to-reference to relativize dropped paths. Optional until the daemon
   * half lands; the client falls back to the spawn cwd.
   */
  cwd_current?: string | null;
  /**
   * Files this agent wrote/edited (PostToolUse hooks, Write/Edit-class
   * tools): absolute paths, oldest first, deduped, capped server-side.
   * Null for shells; optional until the daemon half lands.
   */
  files_touched?: string[] | null;
  /**
   * Shell phase from OSC 133 marks: at the prompt ("ready"), running a
   * command ("running"), or no integration seen ("unknown"). Shells only.
   */
  phase?: "unknown" | "ready" | "running";
  /** Stage of an in-flight agent exec against this terminal, else null. */
  exec_stage?: "queued" | "executing" | null;
  /**
   * Output-recency activity, the busy signal for hook-less agent TUIs
   * (codex/gemini/agy): true while the PTY produced output within the
   * daemon's quiet window (a working TUI streams and animates its spinner
   * continuously), false once it has gone quiet. Null/absent whenever a
   * better signal exists (claude's hooks, chat protocol state) or on old
   * daemons.
   */
  output_active?: boolean | null;
  /**
   * The inverse liveness check for the hooks tier (claude TUIs): true when
   * the record claims "running" but the PTY has been silent past the
   * daemon's stall window (180s) — the state claim is likely stale. Boolean
   * only while the claim is checkable (a live claude TUI in state
   * "running"); null elsewhere, absent on old daemons.
   */
  stalled?: boolean | null;
  /**
   * Live claude-TUI subagents from the SubagentStart/Stop hooks: the
   * agent's own id + label (canonical, never relabeled) and the daemon's
   * epoch-ms start stamp. Null (never []) when none, for chat rows (the
   * chat client derives richer rows from its journal), and for hook-less
   * TUIs; absent on old daemons.
   */
  subagents?: { id: string; label: string; started_at: number }[] | null;
  /**
   * One-line latest-hook summary of what a claude TUI just did ("ran Bash",
   * "editing foo.rs"); replaced per hook, cleared on exit. Null for chat
   * rows and hook-less TUIs; absent on old daemons.
   */
  now_line?: string | null;
  /**
   * The claude-TUI statusline heartbeat: model name, context-window use
   * (whole percent), session cost (dollars, quantized to whole cents). Null
   * for chat rows and hook-less TUIs; absent on old daemons.
   */
  usage?: { model: string | null; context_pct: number | null; cost_usd: number | null } | null;
  /**
   * True when this session is a workspace's Mastermind — the observer, not
   * the observed: the UI keeps flagged rows out of the rail, the dashboard
   * roster/lane, and every recents-like surface (the dashboard dock is its
   * one home). Null on ordinary rows; absent on old daemons.
   */
  mastermind?: boolean | null;
  /**
   * Which surface the session's process runs behind: "chat" (structured
   * stream-json driver) or "term" (a PTY). Server truth — the pane renders
   * whichever the daemon says. Optional on old daemons (= "term").
   */
  ui?: "chat" | "term";
  /**
   * A chat whose idle agent process the daemon stopped; the chat stays open
   * (`alive` stays true) and starts again on its next message. Absent when
   * false and on old daemons.
   */
  asleep?: boolean;
  /**
   * The agent's own post-turn status line (claude post_turn_summary,
   * latest-wins): a one-line "where things stand" shown as the rail row's
   * second line. Chat sessions only; null/absent elsewhere or on old
   * daemons.
   */
  status_detail?: string | null;
  /** Machine-readable category behind status_detail ("review_ready", …). */
  status_category?: string | null;
  /** The latest status flagged "waiting on the user"; the daemon already
   *  folds it into agent_state ("idle_prompt"), carried raw for future
   *  surfaces. Cleared when a new turn starts. */
  status_needs_action?: boolean;
  /**
   * The session's Remote Control page (claude `session_url`) while its
   * bridge is connecting/connected — the rail's "take it with you" badge.
   * Null when off; absent on old daemons and PTY rows.
   */
  remote_control_url?: string | null;
  /**
   * How many process-owned jobs are working outside the current turn:
   * backgrounded Bash/workflows plus cross-turn delegated agents.
   * Chat sessions only; null on PTY rows (a TUI's Ctrl-B raises no hook, so
   * null means "unknown", not "none") and absent on old daemons.
   *
   * A count, not the set: it rides every session-list snapshot, and the
   * surfaces reading it only need "is work still going". A view wanting the
   * rows themselves reads its own ChatStore, which has the full set.
   */
  background_running?: number | null;
  /**
   * When the agent next resumes itself (a chat's pending `/loop` wakeup or
   * interval job) and what it said it will do; absent/null when nothing is
   * scheduled. Wire truth like `background_running`, so the rail never
   * calls a looping chat finished.
   */
  next_wake?: { at_ms: number | null; from_ms?: number | null; label: string; count: number } | null;
  /** The chat's goal (objective + the agent's own status word). */
  goal?: { objective: string; status: string } | null;
  /**
   * The chat's own task list at a glance (its `update_plan` / TodoWrite):
   * steps done, steps in all, the step in progress and the next step to
   * do in the agent's words. Chat rows only; absent without a plan and on
   * old daemons (`next` also on daemons before it was added).
   */
  plan?: {
    done: number;
    total: number;
    current?: string;
    next?: string;
    /** The whole list in order (the first 16, each text capped); absent on
     *  older daemons. Read through `dashboard/running.ts` `planStepRows`. */
    steps?: unknown;
  } | null;
  /**
   * The agent's open items (the `open_items` tool), raw from the wire:
   * absent when empty. Untrusted agent text — read them through
   * `parseOpenItems` (`chat/openItems.ts`), never directly.
   */
  open_items?: unknown;
  /** A permission request is pending on this chat (the daemon also folds
   *  it into `agent_state: "needs_permission"`). */
  pending_permission?: boolean;
  /** Whether this agent can run as a chat session (drives the toggle). */
  chat_capable?: boolean;
  view_switchable?: boolean;
  /**
   * The repository checkout this session is in, from its current folder (a
   * shell's cwd, an agent's hook-reported cwd, else its spawn folder). Null
   * outside a repository; absent on old daemons.
   */
  git?: SessionGit | null;
  /**
   * The id this agent's conversation first ran under. A Recents reopen
   * mints a new session id and keeps this, so it is what a thread's
   * `parent` names. The session's own id until then; null for shells and
   * absent on old daemons (read it through `threads.ts` `originOf`).
   */
  origin?: string | null;
  /**
   * The `origin` of the conversation this agent is a thread of (started
   * from it with "New thread", or forked from it), else null. That
   * conversation may be live, ended or gone: `threads.ts` resolves it.
   */
  parent?: string | null;
  /**
   * The row's place in the rail once the user has moved rows there (lower is
   * higher up); null or absent until then, and such rows follow the placed
   * ones in the order they were started (`threads.ts` `railOrder`).
   */
  rank?: number | null;
  /**
   * The Chimaera-managed worktree folder this session was started in (under
   * ~/.chimaera/worktrees), else null; absent on old daemons.
   */
  managed_worktree?: string | null;
  /**
   * The shell a terminal runs, as the daemon started it (`ShellFlavor`); null
   * when it runs no shell the daemon knows (agents, a program, WSL, tcsh),
   * absent on chat rows and old daemons. Read it through `shared/shell.ts`
   * `shellFlavorOf`.
   */
  shell_flavor?: string | null;
}

/** Where a session stands in git (the daemon's session tracker). */
export interface SessionGit {
  /** The repository (its main checkout), the same for every worktree. */
  repo: string;
  /** The checkout (main or linked worktree) the session is in. */
  worktree: string;
  /** The branch there; null when detached or unborn. */
  branch: string | null;
  detached: boolean;
  /** Short sha when detached, else null. */
  head: string | null;
}

/** A branch as people read it: the name, "Commit 3f2a1c9" for a
 *  detached HEAD, or "No commits yet" on an unborn branch — plain words, no
 *  git jargon. */
export function branchLabel(git: {
  branch: string | null;
  detached: boolean;
  head: string | null;
}): string {
  if (git.branch) return git.branch;
  return git.detached ? (git.head ? `Commit ${git.head}` : "Detached checkout") : "No commits yet";
}

/** The last path component; a root names itself (`/`, `C:/`). */
export function baseName(path: string): string {
  return basename(path) || path;
}

/** The one display name for a session, used identically everywhere. */
export function displayName(s: Session): string {
  return s.display_name ?? s.agent_title ?? s.name;
}

/**
 * A session's label on the workbench chrome (tabs, drop bands, ghost hints,
 * link chips): the user's pin, else the daemon's name, else a short id. One
 * home for the precedence so every surface names a session the same way.
 * `names` is the pinned display-name map, `sessions` the roster by id.
 */
export function sessionLabel(
  names: ReadonlyMap<string, string>,
  sessions: ReadonlyMap<string, Session>,
  id: string,
): string {
  return names.get(id) ?? sessions.get(id)?.name ?? id.slice(0, 8);
}

/**
 * The workspace Mastermind is the observer, not the observed: every roster
 * surface (rail, dashboard roster/lane, home rollups, quick-open) filters
 * flagged rows through THIS predicate — one point of change, so a new
 * surface can't forget the rule and a richer flag never needs a hunt.
 */
export function isMastermind(s: Session): boolean {
  return s.mastermind === true;
}

/**
 * True when the agent is BLOCKED on the user's decision — a tool permission,
 * a plan approval, or a structured question. The one state every NUMBER
 * counts (rail pill, window title, focus strip, Home rollup, the native Dock
 * badge): a count means "something is waiting for your OK", never "there is
 * news" — finished and waiting-for-input sessions wear the unread mark.
 */
export function needsApproval(s: Session): boolean {
  return s.agent_state === "needs_permission";
}

/**
 * The broader "needs you" set — blocked on approval, waiting for input, or
 * errored: what the dashboard's attention LANE shows as cards. Never a count
 * (counts are {@link needsApproval}).
 */
export function needsAttention(s: Session): boolean {
  return (
    s.agent_state === "needs_permission" ||
    s.agent_state === "idle_prompt" ||
    s.agent_state === "errored"
  );
}

/** The agent CLI behind a session ("claude" until the server says otherwise). */
export function agentKind(s: Session): string {
  return s.kind === "agent" ? (s.agent_kind ?? "claude") : "shell";
}

/** True for agents with no hook integration yet (state is honestly unknown).
 *  Chat sessions always have protocol-derived state, whatever the agent. */
function unintegrated(s: Session): boolean {
  return s.kind === "agent" && agentKind(s) !== "claude" && s.ui !== "chat";
}

/**
 * True when a session is doing ACTIVE work right now: a shell running a
 * foreground command (OSC 133) or hosting an agent exec, an agent mid-turn, or
 * an agent whose turn ended while backgrounded work keeps running. An idle
 * shell (at the prompt) or a genuinely finished agent is NOT busy — the daemon
 * can restart around it, and the status dot should say so.
 *
 * Background work counts because it does NOT restore across a restart: the
 * tasks/threads are the CLI's children and die with the process. "Mid-turn" alone
 * would call such a session idle and let both callers act on it silently —
 * the × would skip its confirm, and the pre-update warning would undercount.
 */
export function isBusy(s: Session): boolean {
  if (!s.alive) return false;
  if (s.kind !== "agent") {
    return s.phase === "running" || s.exec_stage === "executing";
  }
  // Hook/protocol state is primary wherever it exists; hook-less agent TUIs
  // never reach agent_state "running", so the daemon's output-recency flag
  // is their busy signal — additive, so a future real state for these
  // agents wins the moment it exists (and absent on old daemons).
  return (
    s.agent_state === "running" ||
    s.exec_stage === "executing" ||
    backgrounded(s) ||
    scheduledWake(s) !== null ||
    (unintegrated(s) && s.output_active === true)
  );
}

/**
 * Dot modifier class for a session (shared by the rail, pane tabs, and the
 * session strip; see the SessionGlyph state styles).
 */
export function dotState(s: Session): string {
  if (s.kind !== "agent") {
    if (!s.alive) return "";
    // A terminal is "active" (accent) ONLY while a foreground command runs —
    // an OSC 133 "running" phase, or an agent exec against this shell. At the
    // prompt (or with no shell integration) it is idle: a quiet dot, never a
    // perpetual green.
    return s.phase === "running" || s.exec_stage === "executing" ? "alive" : "idle";
  }
  switch (s.agent_state) {
    case "running":
      // The hooks tier's inverse liveness check: a claude TUI that claims
      // "running" but has been silent past the daemon's stall window is
      // likely stale (a working TUI repaints constantly), so the dot goes
      // honestly-unknown instead of a confident live accent. The record's
      // claim itself is untouched — isBusy/needsAttention still read it.
      return s.stalled === true ? "unk" : "alive";
    case "needs_permission":
    case "idle_prompt":
      return "attn";
    case "finished":
      // A loop between ticks is waiting, not done.
      return scheduledWake(s) !== null ? "idle" : "done";
    case "errored":
      return "err";
    case "rate_limited":
      return "rate";
    default:
      if (!s.alive) return "";
      // Hook-less agents (codex, gemini) never learn a hook state, but the
      // daemon derives busy/quiet from PTY output recency: working gets the
      // live accent, quiet the calm idle dot (likely at its prompt). Only an
      // old daemon without the signal keeps the muted "honestly unknown"
      // dot. Claude's pre-hook moment stays the hollow provisional ring.
      if (unintegrated(s)) {
        if (s.output_active === true) return "alive";
        if (s.output_active === false) return "idle";
        return "unk";
      }
      return "starting";
  }
}

/**
 * The turn is idle but background work (backgrounded Bash/workflows or a
 * delegated Codex thread) is still running — "working off-screen", not
 * finished. Every surface that cues
 * it reads THIS predicate (the rail glyph's muted breathing, the focus-strip
 * chip, the dashboard card's pulsing dot) so they can never disagree.
 *
 * Wire truth, so it holds for a session no window has ever opened — the whole
 * reason the daemon folds the count onto the row instead of leaving it to
 * whichever client happens to be attached.
 */
export function backgrounded(s: Session): boolean {
  return s.alive && s.agent_state !== "running" && (s.background_running ?? 0) > 0;
}

/**
 * Between turns, but scheduled to resume on its own (a `/loop` wakeup or
 * interval job): not finished. Every surface that would otherwise say
 * "done" reads this — the rail glyph and its ring, the dashboard, the kill
 * confirm (killing the chat ends its loop).
 */
export function scheduledWake(s: Session): NonNullable<Session["next_wake"]> | null {
  if (!s.alive || s.agent_state === "running" || s.next_wake == null) return null;
  return s.next_wake;
}



/**
 * Hover tooltip naming the state behind a session dot.
 *
 * Off-turn work is appended rather than folded into the state words: the
 * mark breathes for it, and a pulsing mark whose tooltip reads "finished"
 * looks like a rendering bug. The turn state stays the headline — the two
 * facts are independent ("finished · 2 running in the background").
 */
export function dotTitle(s: Session): string {
  const wake = scheduledWake(s);
  const base =
    wake !== null
      ? `next ${wake.at_ms !== null ? untilLabel(wake.at_ms, Date.now()) : "run scheduled"}${wake.label !== "" ? ` · ${wake.label}` : ""}`
      : turnDotTitle(s);
  const running = s.background_running ?? 0;
  if (!s.alive || running === 0) return base;
  return `${base} · ${running} running in the background`;
}

/** The turn/phase half of {@link dotTitle}. */
function turnDotTitle(s: Session): string {
  if (s.kind !== "agent") {
    if (!s.alive) return "exited";
    if (s.phase === "running") return "running a command";
    if (s.exec_stage === "executing") return "agent is running a command here";
    return "at the prompt"; // idle: alive but not doing work
  }
  switch (s.agent_state) {
    case "running":
      return s.stalled === true ? "agent says working — no output for a while" : "agent working";
    case "needs_permission":
      return "needs permission";
    case "idle_prompt":
      return "waiting for your input";
    case "finished":
      return "finished";
    case "errored":
      return "agent error";
    case "rate_limited":
      return "rate limited";
    default:
      if (!s.alive) return "exited";
      if (unintegrated(s)) {
        if (s.output_active === true) return "agent working (terminal activity)";
        if (s.output_active === false) return "quiet — no recent output";
        return "terminal open";
      }
      // Claude TUIs may not emit SessionStart on resume. An absent hook
      // cannot mean startup is still in progress indefinitely.
      return s.ui === "chat" ? "connecting to agent…" : "terminal open";
  }
}

async function json<T>(res: Response): Promise<T> {
  if (!res.ok) {
    let message = `request failed with status ${res.status}`;
    try {
      const body = (await res.json()) as { error?: string };
      if (body.error) message = body.error;
    } catch {
      // non-JSON error body; keep the generic message
    }
    throw new ApiError(res.status, message);
  }
  if (res.status === 204) {
    return undefined as T;
  }
  return (await res.json()) as T;
}

export interface DirEntry {
  name: string;
  path: string;
}

export interface DirListing {
  path: string;
  parent: string | null;
  dirs: DirEntry[];
  /** The daemon capped a very large directory; some entries are omitted. */
  truncated?: boolean;
}

/** The daemon user's home directory. */
export async function fsHome(): Promise<string> {
  const body = await json<{ path: string }>(await api("/fs/home"));
  return body.path;
}

/**
 * List the subdirectories of `path`. The daemon expands a leading "~",
 * canonicalizes, and returns directories only; 400 with a message if the
 * path does not exist or is not a directory.
 */
export async function fsDirs(path: string, hidden = false): Promise<DirListing> {
  const q = new URLSearchParams({ path });
  if (hidden) q.set("hidden", "true");
  return json(await api(`/fs/dirs?${q.toString()}`));
}

/**
 * Create `path` (and any missing parents) on the daemon and return its
 * canonical path. The daemon expands a leading "~"; 400 with a message if the
 * directory cannot be created. Idempotent for an existing directory.
 */
export async function fsMkdir(path: string): Promise<string> {
  const body = await json<{ path: string }>(
    await api("/fs/mkdir", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path }),
    }),
  );
  return body.path;
}

export async function listWorkspaces(): Promise<Workspace[]> {
  return json(await api("/workspaces"));
}

export async function createWorkspace(root: string): Promise<Workspace> {
  return json(
    await api("/workspaces", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ root }),
    }),
  );
}

/** Stamp a workspace as freshly opened (home-screen recency). */
export async function touchWorkspace(id: string): Promise<Workspace> {
  return json(await api(`/workspaces/${id}/open`, { method: "POST" }));
}

/** Remember whether new agents in this workspace start in their own
 *  worktree. Returns the updated row (404 for an unknown workspace). */
export async function setNewInWorktree(id: string, on: boolean): Promise<Workspace> {
  return json(
    await api(`/workspaces/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ new_in_worktree: on }),
    }),
  );
}

/** Unregister a workspace from the daemon (the folder itself is untouched). */
export async function deleteWorkspace(id: string): Promise<void> {
  await json<void>(await api(`/workspaces/${id}`, { method: "DELETE" }));
}

/**
 * Appoint the workspace's Mastermind: the daemon creates the privileged chat
 * session AND binds it in one step, retiring any previous one — a mode change
 * is a re-PUT (a running agent never re-reads its generated settings).
 * Returns the new session row. Errors carry UI-showable messages: 400 (bad
 * mode, agent without a chat driver), 409 (agent binary unavailable), 404
 * (unknown workspace).
 */
export async function putMastermind(
  workspaceId: string,
  body: { agent: string; mode: "ask" | "auto"; model?: string; theme?: "light" | "dark" },
): Promise<Session> {
  return json(
    await api(`/workspaces/${workspaceId}/mastermind`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
  );
}

/** Retire the workspace's Mastermind: unbind + end its session (204). */
export async function deleteMastermind(workspaceId: string): Promise<void> {
  await json<void>(await api(`/workspaces/${workspaceId}/mastermind`, { method: "DELETE" }));
}

export async function listSessions(signal?: AbortSignal): Promise<Session[]> {
  return json(await api("/sessions", signal !== undefined ? { signal } : {}));
}

/** Launcher extras for kind-"agent" spawns (POST /sessions passthrough). */
export interface AgentSpawn {
  /** Which agent CLI ("claude" when omitted). */
  agent?: string;
  /** Native conversation handle (Claude session id / Codex thread id). */
  resume?: string;
  /** A title to seed a resumed conversation with (a recents row's title),
   *  carried across the fresh id an "open recent" mints. Seeds the soft
   *  ai_title server-side — not a hard rename. */
  titleHint?: string;
  /** Explicit surface choice (the launcher's "open" vs its terminal button).
   *  Omitted = the agents.defaultView setting decides. */
  ui?: "chat" | "term";
  /** Start in this folder instead of the workspace root: one of the
   *  workspace's worktrees (a branch's own checkout). The session stays in
   *  its workspace; only where it works changes. */
  cwd?: string;
  /** Start in a fresh Chimaera-managed worktree (a new branch off the
   *  repository's HEAD). Agents only; never with `resume` or `cwd`. */
  worktree?: boolean;
  /** Start as a thread of this LIVE agent session (its id): the daemon
   *  nests it under that session and, with no folder of its own, starts it
   *  where the parent works. */
  parent?: string;
  /** Start on this model (the agent's own id for it). Omitted: a thread of
   *  the same agent takes its parent's, anything else the agent's default. */
  model?: string;
  /** The first message, sent as the user's once the chat is up. Chats only. */
  prompt?: string;
  /** With `prompt`: the id of the thread suggestion this start answers (in
   *  the chat of `parent`, else of `suggestedBy`), so its card shows the
   *  new session instead of Start. */
  suggestion?: string;
  /** With `suggestion` and no `parent`: the chat whose card this answers,
   *  when the user starts it as a session of its own. */
  suggestedBy?: string;
  /** With `parent` (a chat thread only): the daemon writes where the parent's
   *  conversation stands into the thread's first message, ahead of `prompt`. */
  context?: boolean;
}

/**
 * Whether a spawn should ask for its own worktree: a NEW agent (no resume,
 * no explicit folder) in a git workspace whose remembered choice is on.
 * Reopens, resumes, "+ New branch" (which carries its cwd) and threads (which
 * work where their parent does) never do.
 */
export function wantsWorktree(
  kind: SessionKind,
  spawn: AgentSpawn,
  workspace: Pick<Workspace, "new_in_worktree"> | null,
  isRepo: boolean,
): boolean {
  return (
    kind === "agent" &&
    isRepo &&
    workspace?.new_in_worktree === true &&
    spawn.resume === undefined &&
    spawn.parent === undefined &&
    (spawn.cwd === undefined || spawn.cwd === "")
  );
}

/** True when a session other than `exceptId` still works in the managed
 *  worktree at `path` (its spawn folder, current folder, or checkout). */
export function worktreeInUse(
  sessions: readonly Session[],
  path: string,
  exceptId: string | null = null,
): boolean {
  // `isUnder` matches a Windows path regardless of case, as the host does:
  // a shell's reported cwd keeps the case the user typed.
  const inside = (p: string | null | undefined): boolean => typeof p === "string" && isUnder(p, path);
  return sessions.some(
    (s) =>
      s.id !== exceptId &&
      s.alive &&
      ((typeof s.managed_worktree === "string" && relativeTo(s.managed_worktree, path) === ".") ||
        inside(s.cwd) ||
        inside(s.cwd_current) ||
        inside(s.git?.worktree)),
  );
}

/** Saved/explicit surfaces are authoritative. Only fresh, implicit launches
 * use the global default and readiness fallback. The server reports an
 * unavailable saved chat rather than silently opening a different surface. */
export function sessionSurface(spawn: AgentSpawn, defaultChat: boolean, chatCapable?: boolean): "chat" | "term" {
  if (spawn.ui !== undefined) return spawn.ui;
  if (spawn.resume !== undefined) return "term";
  return defaultChat && chatCapable !== false ? "chat" : "term";
}

export async function createSession(
  workspaceId: string,
  kind: SessionKind = "shell",
  name: string | null = null,
  size: { cols: number; rows: number } | null = null,
  spawn: AgentSpawn = {},
  /**
   * Whether this agent can run as a structured chat session (AgentInfo.
   * chatCapable, version-gated by the daemon). `false` routes a would-be chat
   * spawn straight to the terminal; `undefined` (catalog not loaded) trusts the
   * default view, as before.
   */
  chatCapable?: boolean,
): Promise<Session> {
  // Spawn at the destination pane's fitted size so TUIs never boot at a
  // wrong 80x24 and repaint on the first resize (server clamps identically).
  const dims =
    size === null
      ? {}
      : {
          cols: Math.min(Math.max(Math.round(size.cols), 20), 500),
          rows: Math.min(Math.max(Math.round(size.rows), 5), 200),
        };
  const extras: Record<string, string | boolean> = {};
  if (kind === "agent") {
    if (spawn.agent !== undefined && spawn.agent !== "claude") extras.agent = spawn.agent;
    if (spawn.resume !== undefined) extras.resume = spawn.resume;
    if (spawn.titleHint !== undefined && spawn.titleHint !== "") extras.title_hint = spawn.titleHint;
    if (spawn.parent !== undefined) extras.parent = spawn.parent;
    if (spawn.model !== undefined && spawn.model !== "") extras.model = spawn.model;
    if (spawn.prompt !== undefined && spawn.prompt !== "") extras.prompt = spawn.prompt;
    if (spawn.suggestion !== undefined) extras.suggestion = spawn.suggestion;
    if (spawn.suggestedBy !== undefined && spawn.parent === undefined) extras.suggested_by = spawn.suggestedBy;
    if (spawn.context === true && spawn.parent !== undefined) extras.context = true;
    if (spawn.worktree === true && spawn.resume === undefined && (spawn.cwd ?? "") === "") {
      extras.worktree = true;
    }
    // New agent sessions open in the structured chat view by default (the
    // agents.defaultView setting); an explicit launcher choice (its terminal
    // button vs "open") overrides the setting for that one spawn. The
    // terminal is one pane-bar toggle away either way. A startup failure
    // never changes surfaces automatically. An agent the catalog knows is
    // NOT chat-capable (outdated CLI) skips chat for an implicit launch.
    extras.ui = sessionSurface(spawn, getSetting("agents.defaultView") === "chat", chatCapable);
  }
  if (spawn.cwd !== undefined && spawn.cwd !== "") extras.cwd = spawn.cwd;
  // Every spawn (shell AND agent) carries the UI's current scheme: the
  // daemon's shims inject it so TUIs boot themed to match. The SETTINGS
  // store resolves it (appearance.theme system|light|dark → mode), so an
  // explicit user choice beats the OS scheme; read at call time — either
  // may have flipped since module load.
  extras.theme = resolvedTheme();
  return json(
    await api("/sessions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ workspace_id: workspaceId, kind, name, ...dims, ...extras }),
    }),
  );
}

export async function deleteSession(id: string): Promise<void> {
  await json<void>(await api(`/sessions/${id}`, { method: "DELETE" }));
}

/**
 * A 409 from POST /sessions/{id}/view. `busy` splits the two conflicts apart:
 * `true` = the agent is mid-task (the caller confirms and retries with force);
 * `false` = a switch for this session is already in flight (a duplicate the
 * caller drops quietly — no toast, no confirm).
 */
export class ViewSwitchConflict extends ApiError {
  readonly busy: boolean;
  constructor(message: string, busy: boolean) {
    super(409, message);
    this.name = "ViewSwitchConflict";
    this.busy = busy;
  }
}

/** Session ids with a chat⇄terminal view-switch POST (or its mid-task
 *  question) in flight. The pane bar's toggle reads as pending for these and
 *  App's switchView, which owns the set, drops a second click — a concurrent
 *  switch the server would only 409. */
export const switchingViews = writable<ReadonlySet<string>>(new Set());

/**
 * Switch a session between the chat and terminal surfaces. The daemon stops
 * the current process and resumes the same conversation in the other mode
 * (same session id). A 409 is raised as a ViewSwitchConflict whose `busy` tells
 * mid-task (confirm + force) apart from an already-in-flight switch (drop it).
 */
export async function switchSessionView(
  id: string,
  ui: "chat" | "term",
  force = false,
): Promise<void> {
  const res = await api(`/sessions/${id}/view`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    // Carry the UI's scheme so the server respawns the process themed to match
    // (same source createSession uses); harmless on servers that ignore it.
    body: JSON.stringify({ ui, force, theme: resolvedTheme() }),
  });
  if (res.status === 409) {
    let busy = false;
    let message = "view switch conflict";
    try {
      const body = (await res.json()) as { error?: string; busy?: boolean };
      if (typeof body.error === "string") message = body.error;
      busy = body.busy === true;
    } catch {
      // non-JSON body; keep the defaults
    }
    throw new ViewSwitchConflict(message, busy);
  }
  await json<void>(res);
}

/** Fork the conversation at a checkpoint (claude chat sessions): the files
 *  were already restored through the chat socket; this respawns the driver
 *  with the transcript truncated at `resumeAt`. */
export async function rewindSession(id: string, resumeAt: string): Promise<void> {
  await json<void>(
    await api(`/sessions/${id}/rewind`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ resume_at: resumeAt }),
    }),
  );
}

/** Branch into a fresh session: agent rows cut after the response; user rows
 * pass their preceding boundary and id so the caller can restore the prompt as
 * an unsent draft. Exact same-agent points use the native fork protocol. */
export async function forkSession(
  id: string,
  throughSeq: number,
  agent: string,
  nativeAt: string | null,
  beforeUserId: string | null,
): Promise<Session> {
  return json(
    await api(`/sessions/${id}/fork`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        through_seq: throughSeq,
        agent,
        native_at: nativeAt,
        before_user_id: beforeUserId,
        theme: resolvedTheme(),
      }),
    }),
  );
}

/** Settle a thread suggestion of the chat `id` without starting it: the user
 *  dismissed its card, or asked the agent to do the work in the conversation
 *  itself (`here`). The card then shows that instead of its actions. */
export async function closeThreadSuggestion(
  id: string,
  suggestion: string,
  state: "dismissed" | "here",
): Promise<void> {
  await json<void>(
    await api(`/sessions/${id}/thread-suggestions/${encodeURIComponent(suggestion)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ state }),
    }),
  );
}

/** Stop chat `id`'s agent process and keep the chat (the rail's "Put to
 *  sleep"). Rejects with the daemon's finished sentence when it must stay
 *  awake. */
export async function sleepSession(id: string): Promise<void> {
  await json<void>(await api(`/sessions/${id}/sleep`, { method: "POST" }));
}

/** Hand `text` (a reply of the thread `id`) to the agent it is a thread of,
 *  as a message from it. Rejects with the daemon's reason when that agent is
 *  not running or cannot be reached. */
export async function sendToParent(id: string, text: string): Promise<void> {
  await json<void>(
    await api(`/sessions/${id}/to-parent`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ text }),
    }),
  );
}

/** Place an agent's rail row: under the session `parent` (null: a row of its
 *  own; absent: the parent it has, so the field is left out of the body),
 *  just above the session `before` among the workspace's agents (null:
 *  after the last). The daemon numbers every row again (`rank`). */
export async function moveSession(
  id: string,
  move: { parent?: string | null; before: string | null },
): Promise<void> {
  const body = move.parent === undefined ? { before: move.before } : { parent: move.parent, before: move.before };
  await json<void>(
    await api(`/sessions/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ move: body }),
    }),
  );
}

/** Pin a user-chosen display name on a session (any kind — the app owns
 *  renaming; only claude has an in-TUI /rename, and it shouldn't be the
 *  only way). The pin outranks every derived name on every surface. */
export async function renameSession(id: string, name: string): Promise<void> {
  await json<void>(
    await api(`/sessions/${id}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ name }),
    }),
  );
}

/** The last poll-driven /sessions fetch (module-wide): App re-arms this
 *  poller on every events-socket transition, and each arm fires an
 *  immediate tick — without a damper a crash-looping daemon (a flap per
 *  second) turns that into a fetch per second. Flap-adjacent fetches are
 *  redundant anyway: the socket snapshot just delivered the same data. */
let lastSessionsFetchAt = 0;
const SESSIONS_POLL_DAMP_MS = 3_000;

/**
 * Poll GET /api/v1/sessions to refresh names/titles/alive. Fires
 * immediately, then at `delayMs(hidden)` with a catch-up fetch on
 * visibility return (see net/poll.ts). Only armed while /ws/events is down
 * (App gates it), so the default cadence is the recovery-probe tiering:
 * fast while visible, slow while hidden. Returns a stop function.
 */
export function pollSessions(
  onResult: (sessions: Session[]) => void,
  onError: (e: unknown) => void,
  delayMs: (hidden: boolean) => number = sessionsPollDelayMs,
): () => void {
  let stopped = false;
  const handle = startVisibilityPoll(async () => {
    const now = Date.now();
    if (now - lastSessionsFetchAt < SESSIONS_POLL_DAMP_MS) return;
    lastSessionsFetchAt = now;
    try {
      // 4s abort: the chain arms the next tick only after this settles — a
      // hanging TCP connect must not stretch the recovery cadence.
      const list = await listSessions(AbortSignal.timeout(4000));
      if (!stopped) onResult(list);
    } catch (e) {
      if (!stopped) onError(e);
    }
  }, delayMs);
  return () => {
    stopped = true;
    handle.stop();
  };
}
