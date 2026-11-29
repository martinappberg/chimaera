/**
 * Pure derivations for the dashboard's Recent section: the newest Timeline
 * groups (`groupTimeline`, the Timeline's own grouping), each as one line —
 * the words the Timeline row uses, shortened to a headline. Agent text in
 * a headline is untrusted: the caller renders it through inlineMarkdown.
 * Unit-tested in recent.test.ts.
 */
import type { TimelineEntry } from "../workspace/timeline.svelte";
import { commandLabel, formatDuration, groupTimeline, jobFailed, type BadStatus, type TimelineGroup } from "../workspace/timelineModel";

/** Rows shown. */
export const RECENT_MAX = 4;

export function recentGroups(entries: readonly TimelineEntry[], badStatus?: BadStatus, max = RECENT_MAX): TimelineGroup[] {
  return groupTimeline(entries, badStatus).slice(0, max);
}

/** One line for a group. `nameOf` gives a session's current name. */
export function groupHeadline(g: TimelineGroup, nameOf: (sid: string) => string | undefined): string {
  const e = g.first;
  const name = (e.sid !== undefined ? nameOf(e.sid) : undefined) ?? e.name ?? "";
  switch (e.kind) {
    case "episode": {
      const title = e.title?.trim() ?? "";
      const head = title !== "" ? title : `${name || "an agent"} was active`;
      return g.last.end === "errored" ? `${head} · errored` : head;
    }
    case "command": {
      const c = e.command;
      const label = commandLabel(c?.text ?? "");
      if (c?.exit !== undefined && c.exit !== 0) return `${label} failed · exit ${c.exit}`;
      return `${label} ran ${formatDuration(c?.ms ?? 0)}`;
    }
    case "job": {
      const j = e.job;
      const jobName = j?.name || `job ${j?.id ?? ""}`.trim();
      if (j === undefined) return jobName;
      if (j.state === "COMPLETED") return `${jobName} completed`;
      if (jobFailed(j.state)) return `${jobName} ${j.state.toLowerCase().replace(/_/g, " ")}`;
      return `${jobName} ended`;
    }
    case "knowledge": {
      const k = e.knowledge;
      if (k === undefined) return "recorded";
      return k.change === "new" ? `${k.id} recorded · ${k.claim}` : `${k.id} is now ${k.to} · ${k.claim}`;
    }
    case "session":
      return `${name || "a session"} ${e.end === "errored" ? "crashed" : "exited unexpectedly"}`;
    case "note": {
      const n = e.note;
      return `${n?.from_name ?? name}: ${n?.text ?? ""}`;
    }
    default:
      return e.title ?? e.kind;
  }
}

/** "now", "4m", "3h", "2d" — the age column. */
export function shortAge(ts: number, nowMs: number): string {
  const s = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (s < 60) return "now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  const d = Math.floor(h / 24);
  return d < 60 ? `${d}d` : `${Math.floor(d / 30)}mo`;
}
