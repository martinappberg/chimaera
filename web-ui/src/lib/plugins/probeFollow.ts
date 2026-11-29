/**
 * Following the daemon's agent probes as they answer (agent-plugins,
 * connections, skills; `crates/chimaera-server/src/agent_probe/answers.rs`).
 *
 * The client asks with `partial=true`; the daemon answers at once with what
 * it has (any age) and marks each agent `pending` (no answer yet) or
 * `refreshing` (a newer answer coming), with a `seq` per answer. While
 * anything is pending or refreshing the client asks again, naming what it
 * shows (`have=agent:seq,…`): the daemon holds that ask until something it
 * names changed (or ~25 s), so the chain is a long poll, not a timer. An
 * older daemon ignores `partial` and answers everything at once with no
 * marks: the chain is then that one read.
 */

/** What the daemon adds to an agent's section (absent from an older one). */
export interface ProbeMarks {
  seq?: number;
  pending?: boolean;
  refreshing?: boolean;
}

export type Marked = { agent: string } & ProbeMarks;

/** Each ask in a chain is one read; a chain never runs away. */
export const FOLLOW_MAX_ASKS = 40;

/** The marks as the wire carried them, checked: anything else is absent. */
export function probeMarks(raw: unknown): ProbeMarks {
  const r = (raw ?? {}) as Record<string, unknown>;
  const marks: ProbeMarks = {};
  if (typeof r.seq === "number" && Number.isFinite(r.seq)) marks.seq = r.seq;
  if (r.pending === true) marks.pending = true;
  if (r.refreshing === true) marks.refreshing = true;
  return marks;
}

/** Whether a newer answer is coming for any agent. */
export function stillComing(agents: readonly Marked[]): boolean {
  return agents.some((a) => a.pending === true || a.refreshing === true);
}

/** `have` for the next ask: every agent shown with an answer. */
export function haveParam(agents: readonly Marked[]): string {
  return agents
    .filter((a) => a.pending !== true && typeof a.seq === "number")
    .map((a) => `${a.agent}:${a.seq}`)
    .join(",");
}

/** The query of one ask in a chain; `have` undefined is a whole read, not
 *  a partial one (`?refresh=true` or nothing, as an older UI asks). */
export function probeQuery(refresh: boolean, have: string | null | undefined): string {
  if (have === undefined) return refresh ? "?refresh=true" : "";
  const parts = ["partial=true"];
  if (refresh) parts.push("refresh=true");
  if (have !== null && have !== "") parts.push(`have=${encodeURIComponent(have)}`);
  return `?${parts.join("&")}`;
}

/** The skills report's agents (a map) as marked sections. */
export function markedAgents(agents: Record<string, ProbeMarks>): Marked[] {
  return Object.entries(agents).map(([agent, a]) => ({ agent, ...probeMarks(a) }));
}

export interface Follow<T> {
  /** One read: `have` null on the first ask, which alone carries `refresh`. */
  ask: (have: string | null, first: boolean) => Promise<T>;
  agents: (answer: T) => readonly Marked[];
  /** Each answer, in order, as it lands (while the read is current). */
  onAnswer: (answer: T) => void;
  /** False once a newer read (or another workspace) replaced this one:
   *  its answers are dropped. */
  current: () => boolean;
  /** False while the pane or the document is hidden: the answer in hand is
   *  shown, but no next ask starts (the view's return asks afresh). */
  shown: () => boolean;
}

/** How a chain ended: `settled` (nothing more coming), `hidden` (the reader
 *  stopped showing: no next ask; its return asks afresh), `capped` (it hit
 *  `FOLLOW_MAX_ASKS` with answers still coming) or `dropped` (superseded or
 *  torn down: its answers are no one's). */
export type FollowEnd = "settled" | "hidden" | "capped" | "dropped";

/** Ask, then keep asking while anything is coming and the reader is shown.
 *  A failed read rejects: the caller keeps what it shows and says so. */
export async function followProbe<T>(f: Follow<T>): Promise<FollowEnd> {
  let answer = await f.ask(null, true);
  for (let asks = 1; ; asks++) {
    if (!f.current()) return "dropped";
    f.onAnswer(answer);
    const agents = f.agents(answer);
    if (!stillComing(agents)) return "settled";
    if (asks >= FOLLOW_MAX_ASKS) return "capped";
    if (!f.shown()) return "hidden";
    answer = await f.ask(haveParam(agents), false);
  }
}

/** How long a primary action waits for the agents' newer answer before it
 *  gives the button back (a slow host can keep a chain asking for minutes). */
export const ACT_WAIT_MS = 60_000;

/** Wait for `work` at most `ms` (or until `signal` aborts): true when it
 *  ended in time, rejected or not. The timer is always cleared; `work` runs
 *  on by itself. */
export async function settleWithin(work: Promise<unknown>, ms: number, signal?: AbortSignal): Promise<boolean> {
  if (signal?.aborted) return false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let onAbort: (() => void) | undefined;
  const late = new Promise<false>((resolve) => {
    timer = setTimeout(() => resolve(false), ms);
    onAbort = () => resolve(false);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
  try {
    return await Promise.race([work.then(() => true, () => true), late]);
  } finally {
    clearTimeout(timer);
    if (onAbort) signal?.removeEventListener("abort", onAbort);
  }
}

/** Whether a primary action may act on the report it shows once its wait
 *  is over: never while an agent is still marked pending or refreshing
 *  (the wait was capped, failed or ran out — that report may be stale). No
 *  report, or an older daemon that never marks: act as before. */
export function readyToAct(agents: readonly Marked[] | null): boolean {
  return agents === null || !stillComing(agents);
}

/** What the primary action says when it gave the button back unacted. */
export const STILL_CHECKING = "Still checking your agents — try again in a moment.";

/** What a view shows once its chain ended, or null when the chain was
 *  dropped (nothing to change). Hidden: still loading — the chain resumes
 *  on return, so the refresh icon keeps turning (paused while hidden).
 *  Capped: done waiting — `stalled`, the agents still answering are said
 *  not to have answered (`settlePending`) and the refresh icon is idle. */
export function followOutcome(end: FollowEnd): { loading: boolean; stalled: boolean } | null {
  switch (end) {
    case "settled":
      return { loading: false, stalled: false };
    case "hidden":
      return { loading: true, stalled: false };
    case "capped":
      return { loading: false, stalled: true };
    case "dropped":
      return null;
  }
}

/** An agent that still hasn't answered when a chain gave up waiting. */
export const NO_ANSWER = "It hasn't answered yet.";

/** A capped chain's last answer, with every agent still pending or
 *  refreshing settled: `onPending` says a pending one didn't answer (each
 *  report has its own error field); a refreshing one keeps what it had. */
export function settlePending<A extends ProbeMarks>(agents: readonly A[], onPending: (a: A) => A): A[] {
  return agents.map((a) => {
    if (a.pending !== true && a.refreshing !== true) return a;
    const settled = { ...a, pending: undefined, refreshing: undefined };
    return a.pending === true ? onPending(settled) : settled;
  });
}
