/**
 * The Extensions views' half of the plugin client (`store.ts` keeps what the
 * always-loaded workbench needs): the agent-plugins and skills reports, the
 * background agent installs, the install / update / rollback / trust /
 * remove / check routes and their re-syncs, and the cards' page-life state
 * (checked, opened, details). Only lazily loaded views import it, so it
 * stays out of the entry bundle; `store.ts` reaches the cached agent report
 * through a dynamic import.
 */
import { get, writable, type Readable } from "svelte/store";

import { api } from "../net/api";
import { refreshKnowledge } from "../workspace/knowledge";
import { probeMarks, probeQuery } from "./probeFollow";
import {
  TrustNeeded,
  arr,
  isMissingRoute,
  json,
  normalizePlugin,
  resyncActivePlugins,
  setWorkspacePluginOn,
  str,
  workspacePlugins,
  ws,
  type AgentHook,
  type AgentId,
  type AgentInstallJob,
  type AgentPlugin,
  type AgentPlugins,
  type AgentPluginsEntry,
  type PluginChange,
  type PluginDetails,
  type PluginUpdate,
  type Skill,
  type SkillsReport,
} from "./store";

function normalizeDetails(raw: PluginDetails): PluginDetails {
  const d = raw.download as Partial<{ wasm_bytes: number }> | null | undefined;
  const bytes = d !== null && d !== undefined ? Number(d.wasm_bytes) : NaN;
  return {
    ...normalizePlugin(raw),
    release_url: str(raw.release_url),
    download: Number.isFinite(bytes) && bytes > 0 ? { wasm_bytes: bytes } : null,
  };
}

/** The daemon asks the agents' own CLIs (bounded on its side); a read
 *  that hangs past this gives up, so a view never stays "loading". */
const AGENT_PROBE_TIMEOUT_MS = 65_000;

/** With `have` (null on a chain's first read), one read of a partial chain
 *  (`probeFollow.ts`) naming the answers already shown; without it, the
 *  whole report at once (the attach sheet's read). */
export async function fetchAgentPlugins(workspaceId: string, refresh = false, have?: string | null): Promise<AgentPlugins> {
  const body = await json<AgentPlugins>(
    await api(`${ws(workspaceId)}/agent-plugins${probeQuery(refresh, have)}`, { signal: AbortSignal.timeout(AGENT_PROBE_TIMEOUT_MS) }),
  );
  return agentReport(workspaceId, body);
}

/** A read of memory only: it never waits on an agent. */
const CACHED_READ_TIMEOUT_MS = 10_000;

/** The agent-plugins report from what the daemon already holds (any cached
 *  answer; an agent with none reads `pending`). It never asks an agent — no
 *  CLI runs for it — so the rail's update mark can read it on its own. */
export async function fetchCachedAgentPlugins(workspaceId: string): Promise<AgentPlugins> {
  const body = await json<AgentPlugins>(
    await api(`${ws(workspaceId)}/agent-plugins/cached`, { signal: AbortSignal.timeout(CACHED_READ_TIMEOUT_MS) }),
  );
  return agentReport(workspaceId, body);
}

function agentReport(workspaceId: string, body: AgentPlugins): AgentPlugins {
  const report = {
    schema: body.schema ?? 1,
    host: typeof body.host === "string" ? body.host : "",
    agents: arr<AgentPluginsEntry>(body.agents).map((a) => ({
      ...a,
      pending: undefined,
      refreshing: undefined,
      seq: undefined,
      ...probeMarks(a),
      available: a.available === true,
      plugins: arr<AgentPlugin>(a.plugins),
      hooks: a.hooks === undefined ? undefined : arr<AgentHook>(a.hooks),
    })),
    installs: arr<unknown>((body as { installs?: unknown }).installs)
      .map(normalizeInstallJob)
      .filter((j): j is AgentInstallJob => j !== null),
  };
  // The report is the truth for its daemon's jobs: whoever fetched it.
  noteInstallJobs(workspaceId, report.installs ?? []);
  return report;
}

const installJobsStore = writable<ReadonlyMap<string, readonly AgentInstallJob[]>>(new Map());
/** Each workspace's background installs as its daemon last reported them
 *  (the agent-plugins report, or an install's answer since). */
export const agentInstallJobs: Readable<ReadonlyMap<string, readonly AgentInstallJob[]>> = installJobsStore;

/** When this window started a job (its POST's answer), by job id. */
const seededAt = new Map<string, number>();
/** A report asked before a job started can arrive after its answer: a job
 *  this window started this recently, missing from a report, is kept. */
const SEED_GRACE_MS = 15_000;

export function mergeReportedJobs(
  known: readonly AgentInstallJob[],
  reported: readonly AgentInstallJob[],
  seeded: ReadonlyMap<string, number>,
  now: number,
): AgentInstallJob[] {
  const kept = known.filter(
    (j) => j.phase === "running" && now - (seeded.get(j.id) ?? -Infinity) < SEED_GRACE_MS && !reported.some((r) => r.agent === j.agent),
  );
  return [...reported, ...kept];
}

function noteInstallJobs(workspaceId: string, jobs: readonly AgentInstallJob[]): void {
  const now = Date.now();
  for (const [id, at] of seededAt) if (now - at >= SEED_GRACE_MS) seededAt.delete(id);
  installJobsStore.update((m) => new Map(m).set(workspaceId, mergeReportedJobs(m.get(workspaceId) ?? [], jobs, seededAt, now)));
}

/** An install's answer: its job replaces that agent's (one per agent). */
function noteInstallJob(workspaceId: string, job: AgentInstallJob): void {
  seededAt.set(job.id, Date.now());
  installJobsStore.update((m) => {
    const others = (m.get(workspaceId) ?? []).filter((j) => j.agent !== job.agent);
    return new Map(m).set(workspaceId, [...others, job]);
  });
}

const JOB_PHASES = ["running", "done", "failed", "cancelled"] as const;

/** A job from the wire, checked: null when it isn't one. */
export function normalizeInstallJob(raw: unknown): AgentInstallJob | null {
  if (raw === null || typeof raw !== "object") return null;
  const j = raw as Record<string, unknown>;
  const phase = JOB_PHASES.find((p) => p === j.phase);
  if (typeof j.id !== "string" || typeof j.agent !== "string" || typeof j.plugin !== "string" || typeof j.agent_plugin_id !== "string" || phase === undefined) {
    return null;
  }
  return {
    id: j.id,
    agent: j.agent,
    plugin: j.plugin,
    workspace_id: typeof j.workspace_id === "string" ? j.workspace_id : "",
    agent_plugin_id: j.agent_plugin_id,
    mode: j.mode === "update" ? "update" : "install",
    phase,
    message: typeof j.message === "string" ? j.message : "",
    output: typeof j.output === "string" ? j.output : null,
    truncated: j.truncated === true,
    exit_status: typeof j.exit_status === "number" ? j.exit_status : null,
    started_ms: typeof j.started_ms === "number" ? j.started_ms : 0,
    ended_ms: typeof j.ended_ms === "number" ? j.ended_ms : null,
  };
}

export async function fetchSkills(workspaceId: string, refresh = false, have?: string | null): Promise<SkillsReport> {
  const body = await json<SkillsReport>(
    await api(`${ws(workspaceId)}/skills${probeQuery(refresh, have)}`, { signal: AbortSignal.timeout(AGENT_PROBE_TIMEOUT_MS) }),
  );
  const raw = (body.agents ?? {}) as Partial<SkillsReport["agents"]>;
  const agents: Partial<SkillsReport["agents"]> = {};
  for (const [id, a] of Object.entries(raw)) {
    if (a === undefined) continue;
    agents[id] = { ...a, pending: undefined, refreshing: undefined, seq: undefined, ...probeMarks(a) };
  }
  return {
    schema: body.schema ?? 1,
    host: typeof body.host === "string" ? body.host : "",
    agents: {
      claude: { available: false, live: false, ...(agents.claude ?? {}) },
      codex: { available: false, ...(agents.codex ?? {}) },
      ...agents,
    } as SkillsReport["agents"],
    skills: arr<Skill>(body.skills).map((s) => ({
      ...s,
      paths: s.paths ?? {},
      agents: {
        claude: s.agents?.claude ?? { state: "absent" },
        codex: s.agents?.codex ?? { state: "absent" },
        ...s.agents,
      },
    })),
    errors: arr<SkillsReport["errors"][number]>(body.errors),
  };
}

/** The agent's own install of its plugin (or, with `update`, its update of
 *  the installed copy), asked for as a background job. A daemon that runs
 *  it so answers the job; an older one (and an agent whose installs are its
 *  own terminal actions) answers the visible terminal it opened instead. */
export async function installPlugin(
  workspaceId: string,
  pluginId: string,
  agent: AgentId,
  agentPluginId: string,
  update = false,
): Promise<{ job: AgentInstallJob | null; session_id: string | null }> {
  const result = await json<{ job?: unknown; session_id?: unknown }>(
    await api(`${ws(workspaceId)}/plugins/${encodeURIComponent(pluginId)}/install`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ agent, agent_plugin_id: agentPluginId, update, background: true }),
    }),
  );
  const job = normalizeInstallJob(result.job);
  if (job !== null) noteInstallJob(workspaceId, job);
  return { job, session_id: typeof result.session_id === "string" ? result.session_id : null };
}

/** The user has seen a finished background install: it leaves the report. */
/** Stop one running background install (`DELETE /agent-plugin-installs/
 *  {agent}/{job}`): only that job, never a newer one. Gone (404: finished,
 *  expired, or a daemon without the route) is nothing to do; its end
 *  arrives with the next agent-plugins report. */
export async function cancelInstall(agent: string, jobId: string): Promise<void> {
  const res = await api(`/agent-plugin-installs/${encodeURIComponent(agent)}/${encodeURIComponent(jobId)}`, { method: "DELETE" });
  if (!res.ok && res.status !== 404) await json(res);
}

export async function acknowledgeInstall(agent: string, jobId: string): Promise<void> {
  const res = await api(`/agent-plugin-installs/${encodeURIComponent(agent)}/${encodeURIComponent(jobId)}/ack`, { method: "POST" });
  if (!res.ok && res.status !== 404) await json(res);
}

export async function setupPlugin(
  workspaceId: string,
  pluginId: string,
  agent: AgentId,
): Promise<{ session_id: string }> {
  return json(
    await api(`${ws(workspaceId)}/plugins/${encodeURIComponent(pluginId)}/setup`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ agent }),
    }),
  );
}

export async function trustHooks(
  workspaceId: string,
  pluginId: string,
  hooks: { key: string; hash: string }[],
): Promise<{ trusted: string[]; skipped: { key: string; reason: string }[] }> {
  return json(
    await api(`${ws(workspaceId)}/plugins/${encodeURIComponent(pluginId)}/trust-hooks`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ hooks }),
    }),
  );
}

const plugin = (pid: string): string => `/plugins/${encodeURIComponent(pid)}`;

/** Install a first-party plugin at the version chimaera pins in its
 *  `plugins.lock` (downloaded from its release, checked against both the
 *  release's SHA256SUMS and the pinned checksums). */
export async function installPinnedRelease(pid: string): Promise<PluginChange> {
  return json(await api(`${plugin(pid)}/install`, { method: "POST" }));
}

/** A POST whose body is `{trust}` only when the user answered a prompt. */
function trustBody(trust: string | undefined): RequestInit {
  return trust === undefined
    ? { method: "POST" }
    : { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ trust }) };
}

/** Install a plugin from its GitHub release (`owner/repo`, the latest or
 *  `version`); `trust`: the digest a trust prompt confirmed. */
export async function installFromRelease(github: string, version?: string, trust?: string): Promise<PluginChange> {
  return json(
    await api("/plugins/install", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ github, version: version ?? null, ...(trust === undefined ? {} : { trust }) }),
    }),
  );
}

/** Update an installed plugin to its latest compatible release. */
export async function updateWorkbenchPlugin(pid: string, trust?: string): Promise<PluginChange> {
  return json(await api(`${plugin(pid)}/update`, trustBody(trust)));
}

/** Use previous: swap the installed copy back to its previous version. */
export async function rollbackWorkbenchPlugin(pid: string, trust?: string): Promise<PluginChange> {
  return json(await api(`${plugin(pid)}/rollback`, trustBody(trust)));
}

/** Trust what the installed build can do (`caps`: the digest shown). */
export async function trustPlugin(pid: string, caps: string): Promise<{ id: string }> {
  return json(
    await api(`${plugin(pid)}/trust`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ caps }),
    }),
  );
}

/** Run a build the kill switch turned off (a soft block) anyway. */
export async function allowBlockedPlugin(pid: string): Promise<{ id: string }> {
  return json(
    await api(`${plugin(pid)}/trust`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ allow_block: true }),
    }),
  );
}

/** Withdraw every trust answer: it goes off everywhere until trusted again. */
export async function untrustPlugin(pid: string): Promise<{ id: string }> {
  return json(await api(`${plugin(pid)}/trust`, { method: "DELETE" }));
}

/** Skip this version: an update that asks for more isn't offered again. */
export async function skipPluginVersion(pid: string, version: string): Promise<{ id: string }> {
  return json(
    await api(`${plugin(pid)}/skip`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ version }),
    }),
  );
}

/** One activity entry: `kind` and `ts` (ms), plus the kind's own fields. */
export type ActivityEntry = { kind: string; ts: number } & Record<string, unknown>;

/** The activity log, newest first (kept after a Remove). */
export async function fetchPluginActivity(pid: string): Promise<ActivityEntry[]> {
  const body = await json<{ entries?: unknown }>(await api(`${plugin(pid)}/activity`));
  return arr<ActivityEntry>(body.entries).filter((e) => typeof e?.kind === "string");
}

/** Remove the installed copy (every version of it). */
export async function removeWorkbenchPlugin(pid: string): Promise<PluginChange> {
  return json(await api(plugin(pid), { method: "DELETE" }));
}

/** Check for updates: ask the installed copy's release source for a newer version. */
export async function checkWorkbenchPlugin(pid: string): Promise<{ id: string; update: PluginUpdate | null }> {
  return json(await api(`${plugin(pid)}/check`, { method: "POST" }));
}

/** Everything a card shows about `pid` — for a plugin not installed yet,
 *  what its pinned release says (the daemon fetches it once and keeps it). */
export async function fetchPluginDetails(pid: string): Promise<PluginDetails> {
  return normalizeDetails(await json<PluginDetails>(await api(`${plugin(pid)}/details`)));
}

/** A repository's plugin as its latest release describes it (`owner/repo` or
 *  its github.com URL, passed through as typed); nothing is installed. */
export async function previewPlugin(github: string): Promise<PluginDetails> {
  return normalizeDetails(
    await json<PluginDetails>(
      await api("/plugins/preview", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ github }),
      }),
    ),
  );
}

const checkedStore = writable<ReadonlyMap<string, number>>(new Map());
/** When this page last asked each plugin's release source (Check for
 *  updates), by plugin id — the card's quiet "checked just now" line. Only
 *  the user's own checks: the daemon's daily check says nothing here. */
export const checkedAt: Readable<ReadonlyMap<string, number>> = checkedStore;

// ---- available cards opened in place (this page's session only) -------------

const expandedStore = writable<ReadonlySet<string>>(new Set());
/** The cards the user opened, by plugin id (available and installed alike,
 *  so one opened before its install stays open) — kept while this page
 *  lives (a tab switch or a re-render keeps them open), never persisted. */
export const expandedPlugins: Readable<ReadonlySet<string>> = expandedStore;

/** A card's fetched details: in flight, answered, or the daemon's refusal. */
export type DetailsState =
  | { state: "loading" }
  | { state: "ok"; plugin: PluginDetails }
  | { state: "error"; message: string; missingRoute: boolean };

const detailsStore = writable<ReadonlyMap<string, DetailsState>>(new Map());
/** Details by `detailsKey` (id + the version the card shows). */
export const pluginDetails: Readable<ReadonlyMap<string, DetailsState>> = detailsStore;

export const detailsKey = (pid: string, version: string): string => `${pid}@${version}`;

/** Open or close an available card; opening fetches its details once (an
 *  earlier refusal is asked again). */
export function toggleExpanded(pid: string, version: string, details = true): void {
  let opened = false;
  expandedStore.update((set) => {
    const next = new Set(set);
    opened = !next.delete(pid);
    if (opened) next.add(pid);
    return next;
  });
  // An installed card has its details already.
  if (opened && details) void loadPluginDetails(pid, version);
}

async function loadPluginDetails(pid: string, version: string): Promise<void> {
  const key = detailsKey(pid, version);
  const known = get(detailsStore).get(key);
  if (known !== undefined && known.state !== "error") return;
  const put = (s: DetailsState) => detailsStore.update((m) => new Map(m).set(key, s));
  put({ state: "loading" });
  try {
    put({ state: "ok", plugin: await fetchPluginDetails(pid) });
  } catch (e) {
    put({ state: "error", message: e instanceof Error ? e.message : String(e), missingRoute: isMissingRoute(e) });
  }
}

/** One installed-plugin change (Update, Use previous, Remove, Check for updates), then
 *  the active workspace's cards re-synced — a new version can add or drop a
 *  knowledge provider, so Knowledge refreshes too. */
export async function changeWorkbenchPlugin(
  kind: "update" | "rollback" | "remove" | "check",
  pid: string,
  trust?: string,
): Promise<PluginChange | { id: string; update: PluginUpdate | null }> {
  const call = {
    update: (id: string) => updateWorkbenchPlugin(id, trust),
    rollback: (id: string) => rollbackWorkbenchPlugin(id, trust),
    remove: removeWorkbenchPlugin,
    check: checkWorkbenchPlugin,
  }[kind];
  try {
    const res = await call(pid);
    if (kind === "check") checkedStore.update((m) => new Map(m).set(pid, Date.now()));
    return res;
  } finally {
    await resyncActivePlugins();
    if (kind !== "check") refreshKnowledge();
  }
}

/** Install a plugin from its repository's latest release (`owner/repo` or its
 *  github.com URL — the daemon normalizes both), then re-sync like any other
 *  change: a switch left on under that id comes back active, and a 409 for a
 *  version already installed (say, by the CLI) still brings its card up. */
export async function installWorkbenchPlugin(github: string, version?: string, trust?: string): Promise<PluginChange> {
  try {
    return await installFromRelease(github, version, trust);
  } finally {
    await resyncActivePlugins();
    refreshKnowledge();
  }
}

/** Install a first-party plugin at the version chimaera pins, then re-sync
 *  like an install from a repository (a switch left on under that id comes
 *  back active; Knowledge may gain a provider). */
export async function installFirstPartyPlugin(pid: string): Promise<PluginChange> {
  try {
    return await installPinnedRelease(pid);
  } finally {
    await resyncActivePlugins();
    refreshKnowledge();
  }
}

/** A trust answer, a soft block allowed, trust withdrawn or a version
 *  skipped — then the cards (and Knowledge: a provider may come or go). */
export async function trustChange(
  kind: "trust" | "allow-block" | "untrust" | "skip",
  pid: string,
  arg = "",
): Promise<void> {
  try {
    if (kind === "trust") await trustPlugin(pid, arg);
    else if (kind === "allow-block") await allowBlockedPlugin(pid);
    else if (kind === "untrust") await untrustPlugin(pid);
    else await skipPluginVersion(pid, arg);
  } finally {
    await resyncActivePlugins();
    refreshKnowledge();
  }
}

/** After an Install from a workspace's Extensions tab: switch the plugin on
 *  here through the switch's own path — unless switching it on needs the
 *  user first (its setup, their trust, a hold or a fault), when it stays
 *  off as installed. Never opens a prompt: a trust question leaves it off.
 *  Any other refusal is thrown (the install itself still stands). */
export async function switchOnAfterInstall(pluginId: string): Promise<void> {
  const x = get(workspacePlugins)?.plugins.find((q) => q.id === pluginId);
  if (x === undefined || !x.installed || x.on) return;
  if (x.hold !== null || x.fault !== null || (x.setup !== null && !x.detected)) return;
  try {
    await setWorkspacePluginOn(pluginId, true);
  } catch (e) {
    if (!(e instanceof TrustNeeded)) throw e;
  }
}

/** Explicit native management, in a retained terminal owned by the user. */
export async function agentExtensionAction(workspaceId: string, agent: AgentId, action: string, target?: string): Promise<string> {
  const result = await json<{session_id: string}>(await api(`${ws(workspaceId)}/agent-extensions/action`, {
    method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify({agent, action, target}),
  }));
  return result.session_id;
}
