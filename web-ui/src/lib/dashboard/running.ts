/**
 * Pure derivations for the dashboard's Running section: who is listed, in
 * what order, cards or rows, and the one honest phrase a card or row
 * carries when it has something to say — the rail's vocabulary
 * (`scheduledWake`, `isBusy`, the agent states), never a state of our own. Unit-tested in running.test.ts.
 */
import { shortDuration, untilLabel } from "../chat/ahead";
import { isBusy, isMastermind, scheduledWake, type Session } from "../workspace/sessions";
import type { ComputeJob } from "../workspace/compute";
import { parseSlurmTimeLeft } from "../workspace/compute";

/** Cards for this many agents or fewer (auto density). */
export const CARDS_MAX = 3;
/** Rows shown before "N more": a normal busy workspace shows everyone. */
export const ROWS_MAX = 10;

/** Live agent sessions of `wsId`, in the order they were created (stable:
 *  a turn ending never reshuffles the list). Never the Mastermind. */
export function runningAgents(sessions: Iterable<Session>, wsId: string | null): Session[] {
  return [...sessions]
    .filter((s) => s.workspace_id === wsId && s.kind === "agent" && s.alive && !isMastermind(s))
    .sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
}

/** Cards or one row each, by `dashboard.cardDensity`. */
export function useCards(count: number, density: string): boolean {
  if (density === "comfortable") return true;
  if (density === "compact") return false;
  return count <= CARDS_MAX;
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
