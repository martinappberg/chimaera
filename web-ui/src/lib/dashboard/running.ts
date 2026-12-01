/**
 * Pure derivations for the dashboard's Running section: who is listed, in
 * what order (whoever worked most recently first: `byActivity`), cards or
 * rows, the task list a row unfolds to, and the one honest phrase a card or
 * row carries when it has something to say — the rail's vocabulary
 * (`scheduledWake`, `isBusy`, the agent states), never a state of our own.
 * Unit-tested in running.test.ts.
 */
import { shortDuration, untilLabel } from "../chat/ahead";
import { branchLabel, isBusy, isMastermind, scheduledWake, type Session } from "../workspace/sessions";
import type { ComputeJob } from "../workspace/compute";
import { parseSlurmTimeLeft } from "../workspace/compute";

/** Rows shown before "N more": a normal busy workspace shows everyone. */
export const ROWS_MAX = 10;

/** Live agent sessions of `wsId`, in the order they were created (the
 *  tie-break under `byActivity`). Never the Mastermind. */
export function runningAgents(sessions: Iterable<Session>, wsId: string | null): Session[] {
  return [...sessions]
    .filter((s) => s.workspace_id === wsId && s.kind === "agent" && s.alive && !isMastermind(s))
    .sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
}

/**
 * Which rows Running shows, in creation order: every agent with something
 * to say (`hasPhrase`: working, waiting on you, errored, stalled, rate
 * limited, a scheduled wake) always; idle ones fill the places left up to
 * `max`; only idle agents fold, and never a single one behind a fold row.
 * All of them when `expanded`. `hidden` is the number of idle agents folded.
 */
export function foldRunning<T>(
  agents: readonly T[],
  hasPhrase: (a: T) => boolean,
  expanded: boolean,
  max = ROWS_MAX,
): { shown: T[]; hidden: number } {
  if (expanded) return { shown: [...agents], hidden: 0 };
  const busy = agents.filter(hasPhrase).length;
  const idle = agents.length - busy;
  let places = Math.max(0, max - busy);
  if (idle - places === 1) places = idle;
  if (places >= idle) return { shown: [...agents], hidden: 0 };
  let left = places;
  const shown = agents.filter((a) => {
    if (hasPhrase(a)) return true;
    if (left > 0) {
      left -= 1;
      return true;
    }
    return false;
  });
  return { shown, hidden: idle - places };
}

/** The fold row's words. */
export function foldLabel(hidden: number): string {
  return `${hidden} more idle`;
}

/** Cards only when `dashboard.cardDensity` asks for them ("comfortable");
 *  otherwise one row each, which unfolds to its task list. */
export function useCards(density: string): boolean {
  return density === "comfortable";
}

/** How long an agent that stopped still counts as working for the order:
 *  a hook-less terminal agent's busy signal is its output, which flickers
 *  between bursts, and a row must not jump under the pointer. */
export const WORKING_GRACE_MS = 20_000;

/**
 * When this page saw each agent start or stop working (`isBusy` flipping),
 * in epoch ms. The roster carries no activity stamp, and a turn's Timeline
 * episode lands a moment after it ends, so the page notes the transitions
 * it watches. A memo, not reactive state: `observe` runs inside the
 * section's derivation, and a reload forgets it (the Timeline then speaks).
 */
export class ActivityClock {
  private busy = new Map<string, boolean>();
  private at = new Map<string, number>();
  private stopped = new Map<string, number>();

  observe(agents: readonly Session[], busy: (s: Session) => boolean, nowMs: number): void {
    const ids = new Set<string>();
    for (const s of agents) {
      ids.add(s.id);
      const now = busy(s);
      const before = this.busy.get(s.id);
      if (before !== undefined && before !== now) {
        this.at.set(s.id, nowMs);
        if (now) this.stopped.delete(s.id);
        else this.stopped.set(s.id, nowMs);
      }
      this.busy.set(s.id, now);
    }
    for (const id of [...this.busy.keys()]) {
      if (!ids.has(id)) {
        this.busy.delete(id);
        this.at.delete(id);
        this.stopped.delete(id);
      }
    }
  }

  /** The last start or stop this page saw; undefined before one. */
  seen(id: string): number | undefined {
    return this.at.get(id);
  }

  /** Working for the order: busy, or stopped within `WORKING_GRACE_MS`. */
  working(s: Session, busy: (s: Session) => boolean, nowMs: number): boolean {
    if (busy(s)) return true;
    const stop = this.stopped.get(s.id);
    return stop !== undefined && nowMs - stop < WORKING_GRACE_MS;
  }

  /** The first moment after `sinceMs` a stop's grace ends (the order an
   *  ordering taken at `sinceMs` goes stale), or null when none is pending.
   *  The order reads the time once, so the page re-derives it then. */
  graceEndAfter(sinceMs: number): number | null {
    let first: number | null = null;
    for (const stop of this.stopped.values()) {
      const end = stop + WORKING_GRACE_MS;
      if (end > sinceMs && (first === null || end < first)) first = end;
    }
    return first;
  }
}

/** Per session, the newest Timeline stamp it left (a turn's end, a
 *  message, a highlight), epoch ms. */
export function lastTimelineActivity(entries: readonly { sid?: string; ts: number }[]): Map<string, number> {
  const out = new Map<string, number>();
  for (const e of entries) {
    if (typeof e.sid !== "string") continue;
    if (e.ts > (out.get(e.sid) ?? -1)) out.set(e.sid, e.ts);
  }
  return out;
}

/**
 * Whoever did something latest first: agents working now lead (each is
 * doing something this moment), in the order they started, so a working
 * row keeps its place while it works; then the rest, each by the newest of
 * what the page saw (`seen`), its newest Timeline entry (`timeline`) and
 * the session's start, creation order breaking ties. `agents` comes in
 * creation order (`runningAgents`).
 */
export function byActivity(
  agents: readonly Session[],
  working: (s: Session) => boolean,
  seen: (id: string) => number | undefined,
  timeline: ReadonlyMap<string, number>,
): Session[] {
  const stamp = (s: Session): number => Math.max(seen(s.id) ?? 0, timeline.get(s.id) ?? 0, s.created_at * 1000);
  const keyed = agents.map((s, i) => ({ s, i, working: working(s), at: stamp(s) }));
  keyed.sort((a, b) => Number(b.working) - Number(a.working) || (a.working ? 0 : b.at - a.at) || a.i - b.i);
  return keyed.map((k) => k.s);
}

export type StepStatus = "done" | "in_progress" | "todo";

export interface StepRow {
  text: string;
  status: StepStatus;
}

/** A row's whole task list from the wire (`plan.steps`), tolerantly:
 *  `{text, status}` with string text; an unknown status reads as to-do.
 *  Empty on an older daemon (the caller falls back to `cardSteps`). */
export function planStepRows(plan: Session["plan"]): StepRow[] {
  const raw = plan?.steps;
  if (!Array.isArray(raw)) return [];
  const out: StepRow[] = [];
  for (const x of raw) {
    if (x === null || typeof x !== "object") continue;
    const { text, status } = x as { text?: unknown; status?: unknown };
    if (typeof text !== "string" || text === "") continue;
    out.push({ text, status: status === "done" || status === "in_progress" ? status : "todo" });
  }
  return out;
}

/** Steps past the listed ones ("N more"), when the wire capped the list. */
export function stepsBeyond(plan: Session["plan"], listed: number): number {
  return plan != null && plan.total > listed ? plan.total - listed : 0;
}

/** "3/7" from the wire plan; null without one (or an empty one). */
export function planLabel(plan: Session["plan"]): string | null {
  if (plan == null || !(plan.total > 0)) return null;
  return `${Math.min(plan.done, plan.total)}/${plan.total}`;
}

export type PhraseTone = "muted" | "warn" | "err";

export interface Phrase {
  text: string;
  tone: PhraseTone;
  /** Agent text (goes through inlineMarkdown). */
  markdown: boolean;
}

/**
 * What the session is doing, when that says something the dot does not:
 * the step in progress (or the latest hook / status line) while it works,
 * waiting on you, a scheduled wake, a stalled claim, an error, a rate
 * limit. Null for a chat that is simply idle or finished — the hollow dot
 * already says so — and for a working one with nothing more to say. The
 * rail's vocabulary throughout, never a state of our own.
 */
export function runningPhrase(s: Session, nowMs: number): Phrase | null {
  if (!s.alive) return null;
  switch (s.agent_state) {
    case "needs_permission":
      return { text: "needs permission", tone: "warn", markdown: false };
    case "idle_prompt":
      return { text: "waiting on you", tone: "warn", markdown: false };
    case "errored":
      return { text: "agent error", tone: "err", markdown: false };
    case "rate_limited":
      return { text: "rate limited", tone: "warn", markdown: false };
  }
  const wake = scheduledWake(s);
  if (wake !== null) {
    const when = wake.at_ms !== null ? `wakes ${untilLabel(wake.at_ms, nowMs)}` : "scheduled";
    return { text: wake.label !== "" ? `${when} · ${wake.label}` : when, tone: "muted", markdown: wake.label !== "" };
  }
  if (s.agent_state === "running" && s.stalled === true) {
    return { text: "no output for a while", tone: "warn", markdown: false };
  }
  if (!isBusy(s)) return null;
  const current = s.plan?.current;
  if (typeof current === "string" && current !== "") return { text: current, tone: "muted", markdown: true };
  const said = s.now_line ?? s.status_detail;
  if (said != null && said !== "") return { text: said, tone: "muted", markdown: true };
  return null;
}

/**
 * A card's mini task list, drawn with the Tasks card's marks: how many are
 * done, the step in progress (with what the agent is doing right now beside
 * it, when that says more than the step), the next step, and how many
 * remain past those. Without a step in progress the phrase stands on its
 * own line (`aside`). Everything null/0 → the card is one line.
 */
export interface CardSteps {
  done: number;
  current: string | null;
  /** Beside the step in progress. */
  doing: Phrase | null;
  next: string | null;
  more: number;
  /** The phrase on its own line, when there is no step in progress. */
  aside: Phrase | null;
}

export function cardSteps(s: Session, phrase: Phrase | null): CardSteps {
  const plan = s.plan != null && s.plan.total > 0 ? s.plan : null;
  const current = plan !== null && typeof plan.current === "string" && plan.current !== "" ? plan.current : null;
  const next = plan !== null && typeof plan.next === "string" && plan.next !== "" ? plan.next : null;
  const done = plan !== null ? Math.max(0, Math.min(plan.done, plan.total)) : 0;
  const more = plan !== null ? Math.max(0, plan.total - done - (current !== null ? 1 : 0) - (next !== null ? 1 : 0)) : 0;
  const differs = phrase !== null && phrase.text !== current;
  return {
    done,
    current,
    doing: current !== null && differs ? phrase : null,
    next,
    more,
    aside: current === null ? phrase : null,
  };
}

/** The card's footer, when it has something true to say: "3 files changed ·
 *  fix/normalization" from the row's written files and its branch. The
 *  branch alone is news only when it is not the workspace's own checkout
 *  (`wsBranch`) — a chat in a worktree; every card saying "main" is not. */
export function cardFooter(s: Session, wsBranch: string | null = null): string | null {
  const n = s.files_touched?.length ?? 0;
  const branch = s.git != null ? branchLabel(s.git) : null;
  const parts: string[] = [];
  if (n > 0) parts.push(`${n} file${n === 1 ? "" : "s"} changed`);
  if (branch !== null && (n > 0 || branch !== wsBranch)) parts.push(branch);
  return parts.length > 0 ? parts.join(" · ") : null;
}

/** Running Slurm jobs, as the store has them. */
export function runningJobs(jobs: readonly ComputeJob[]): ComputeJob[] {
  return jobs.filter((j) => j.state === "RUNNING");
}

/** "2h 14m left" from Slurm's time_left; Slurm's own word otherwise. */
export function jobTimeLeft(timeLeft: string): string {
  const secs = parseSlurmTimeLeft(timeLeft);
  if (secs === null) return timeLeft === "INVALID" || timeLeft === "NOT_SET" ? "" : timeLeft;
  return secs === 0 ? "expiring" : `${shortDuration(secs)} left`;
}

/** "2 terminals · 1 running a command"; null without terminals. */
export function terminalsLine(sessions: Iterable<Session>, wsId: string | null): string | null {
  const shells = [...sessions].filter((s) => s.workspace_id === wsId && s.kind !== "agent" && s.alive && !isMastermind(s));
  if (shells.length === 0) return null;
  const busy = shells.filter(isBusy).length;
  const head = `${shells.length} terminal${shells.length === 1 ? "" : "s"}`;
  return busy > 0 ? `${head} · ${busy} running a command` : head;
}
