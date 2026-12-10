/**
 * Home's two lists split into what is live and what is resting — pure, so
 * the grouping rules are tested apart from the screen that draws them.
 * Both splits keep the incoming order within each group: the caller has
 * already sorted (workspaces: needs-you, running, recency; hosts: as saved).
 */
import type { HostState } from "../net/native";
import { isUnder, relativeTo } from "../shared/paths";

/** A workspace's live rollup: live sessions and how many await approval. */
export interface LiveCount {
  live: number;
  attn: number;
}

/** `active`: a workspace with a live session or one awaiting you; `idle`: the rest. */
export function splitWorkspaces<W extends { id: string }>(
  sorted: readonly W[],
  liveByWs: ReadonlyMap<string, LiveCount>,
): { active: W[]; idle: W[] } {
  const active: W[] = [];
  const idle: W[] = [];
  for (const w of sorted) {
    const l = liveByWs.get(w.id);
    (l !== undefined && (l.attn > 0 || l.live > 0) ? active : idle).push(w);
  }
  return { active, idle };
}

export type HostRowFacts = Pick<HostState, "alias" | "status" | "cluster">;

/** A host the shell knows as a cluster (this session's probe, or a hint). */
export function isClusterHost(h: HostRowFacts): boolean {
  return h.cluster !== null || h.status === "cluster";
}

/** A cluster whose workspaces run as scheduler jobs (nothing of ours on its
 *  login node): its row reads the cluster instead of a tunnel. */
export function isSchedulerRow(h: HostRowFacts): boolean {
  return isClusterHost(h) && h.cluster?.login_serve !== true;
}

/**
 * `up`: connected or connecting, a connect flow in flight, or a scheduler
 * cluster with a job running; `down`: every other host.
 */
export function splitHosts<H extends HostRowFacts>(
  hosts: readonly H[],
  inFlight: (alias: string) => boolean,
  clusterRunning: (alias: string) => boolean,
): { up: H[]; down: H[] } {
  const up: H[] = [];
  const down: H[] = [];
  for (const h of hosts) {
    const isUp =
      h.status === "connected" ||
      h.status === "connecting" ||
      inFlight(h.alias) ||
      (isSchedulerRow(h) && clusterRunning(h.alias));
    (isUp ? up : down).push(h);
  }
  return { up, down };
}

/** Windows profile folders under `Users` that belong to no one user. */
const SHARED_PROFILES = new Set(["public", "default", "default user", "all users"]);

/**
 * A workspace root shortened with `~` for scanability. With the daemon's home
 * known, only paths under it shorten. Without it (another host's rows), a
 * `/home/<name>`, `/Users/<name>` or `C:/Users/<name>` profile reads as a
 * home, except Windows' shared profiles, which are no one's `~`.
 */
export function tildify(path: string, home: string | null = null): string {
  if (home !== null && home !== "" && isUnder(path, home)) {
    const rel = relativeTo(path, home);
    return rel === "." ? "~" : `~/${rel}`;
  }
  if (home !== null && home !== "") return path;
  const m = path.match(/^(?:\/(?:home|Users)|([A-Za-z]:\/Users))\/([^/]+)(\/.*)?$/);
  if (m === null) return path;
  if (m[1] !== undefined && SHARED_PROFILES.has(m[2].toLowerCase())) return path;
  return `~${m[3] ?? ""}`;
}
