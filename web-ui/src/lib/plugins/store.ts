/**
 * Client for the daemon's plugin seam (design §6) and the small reactive
 * store the workbench needs from it:
 *   GET  /workspaces/{id}/plugins                per-workspace status (on / detected / active)
 *   PUT  /workspaces/{id}/plugins/{pid}          {on}
 *   GET  /workspaces/{id}/agent-plugins          what each agent CLI reports (installed, hooks)
 *   GET  /workspaces/{id}/skills                 every skill each agent can use here
 *   POST /workspaces/{id}/plugins/{pid}/install  {agent, agent_plugin_id, update?, background: true} → {job}
 *                                                (an older daemon: a visible terminal session, {session_id})
 *   POST /agent-plugin-installs/{agent}/{job}/ack  a finished background install, seen
 *   POST /workspaces/{id}/plugins/{pid}/setup    {agent} → a chat session with the setup prompt
 *   POST /workspaces/{id}/plugins/{pid}/trust-hooks {hooks:[{key,hash}]}
 *   POST /plugins/install {github, version?}      install a plugin from its GitHub release
 *   POST /plugins/{pid}/install                    install a first-party plugin at the version chimaera pins
 *   POST /plugins/{pid}/update | rollback | check   Update · Use previous · Check for updates
 *   DELETE /plugins/{pid}                          Remove (the installed copy, every version)
 *   GET  /plugins/{pid}/details                    everything a card shows, before install too
 *   POST /plugins/preview {github}                 a repository's plugin, described, nothing written
 *   POST /plugins/{pid}/trust {caps} | {allow_block}  trust what it can do · run a soft-blocked build anyway
 *   DELETE /plugins/{pid}/trust                    withdraw every trust answer (it goes off everywhere)
 *   POST /plugins/{pid}/skip {version}             Skip this version (an update that asks for more)
 *   GET  /plugins/{pid}/activity                   the activity log, newest first
 *
 * Trust (docs/design/plugin-platform-plan.md §2): a plugin the maintainers haven't
 * verified, or an update that asks for more, is refused with 409 and what it
 * can do (`TrustNeeded.ask`); the caller shows the trust prompt and sends
 * the same request again with the capability digest the user saw.
 *
 * The user-facing surface is called Extensions; the wire, the routes and this
 * module keep the name "plugins".
 *
 * Only the active workspace's plugin status is held reactively (the rail's
 * knowledge row and the dashboard's attach line read it); agent-plugins and
 * skills are fetched on demand by the views that show them — the daemon
 * asks the agents' own CLIs, which is bounded but not free.
 */
import { derived, get, writable, type Readable } from "svelte/store";

import { api, ApiError } from "../net/api";
import { refreshKnowledge } from "../workspace/knowledge";
import { normalizePlatform, type PlatformTables } from "./platform";
import { probeMarks, probeQuery, type ProbeMarks } from "./probeFollow";
import { agentProductName } from "../shared/agentNames";

/** Stable provider identity; extension surfaces never default unknown IDs to Codex. */
export type AgentId = string;
export function agentName(id: AgentId): string {
  return agentProductName(id);
}

export interface PluginRequirement {
  source?: string;
  installable?: boolean;
  agent: string;
  id: string;
  marketplace: string;
  /** The agent-side version this release was written for (null: none, or
   *  an older daemon). */
  version: string | null;
}

/** Defensive: an older daemon sends no `version`. */
function requirements(v: unknown): PluginRequirement[] {
  return arr<PluginRequirement>(v).map((r) => ({ ...r, version: typeof r.version === "string" ? r.version : null }));
}

/** An installed copy on this host, or a first-party plugin chimaera pins
 *  (its `plugins.lock` entry) with nothing installed yet. */
export type PluginSource = "installed" | "available";

/** A newer, compatible release a check found (the card's Update chip). */
export interface PluginUpdate {
  version: string;
  /** The release's page. */
  url: string;
  checked_ms: number;
}

/** One line of a card's "Can" list, in the daemon's words. */
export interface CanLine {
  text: string;
  /** Only a plugin that runs programs has this line. */
  privileged: boolean;
}

/** How a build stands: verified by the maintainers (the lock), trusted by
 *  the user, or waiting for the user's trust. */
export type Standing = "verified" | "trusted" | "untrusted";

/** Why an installed plugin can't run on this host (null when it can). */
export type PluginHold =
  | { kind: "blocked"; level: "hard" | "soft"; reason: string }
  | { kind: "policy"; reason: string }
  | { kind: "untrusted" };

/** What a trust prompt shows (a 409's `trust`): who asks, from where, what
 *  it can do, what it would do beyond the version that runs, and the digest
 *  the answer confirms. */
export interface TrustAsk {
  id: string;
  name: string;
  version: string;
  /** In words: "github.com/owner/repo", "a local build in /dir". */
  source: string;
  tier: "sandboxed" | "privileged";
  caps: string;
  can: CanLine[];
  /** An update: what it would do beyond `from_version` (null otherwise). */
  grown: CanLine[] | null;
  from_version: string | null;
  /** For a plugin that runs programs, the name the user types to confirm
   *  (null for a curated one: a click confirms it). */
  confirm: string | null;
  /** The id is in Chimaera's curated list and this release comes from its
   *  repository: a version other than the one the maintainers checked.
   *  False from a daemon that doesn't say. */
  curated: boolean;
  /** The version the maintainers checked (the pin), when curated. */
  checked_version: string | null;
}

/** This host's plugin policy: the Unverified Plugins setting and an
 *  admin's machine-wide file (`managed`; `error` when it didn't parse and
 *  the policy failed closed). */
export interface PluginPolicy {
  allow_unverified: boolean;
  allow_privileged: "all" | "verified" | "none";
  managed: boolean;
  error: string | null;
}

/** A refusal that asks the user: the daemon's words, and the prompt. */
export class TrustNeeded extends ApiError {
  readonly ask: TrustAsk;

  constructor(message: string, ask: TrustAsk) {
    super(409, message);
    this.name = "TrustNeeded";
    this.ask = ask;
  }
}

/** One catalog entry with its status in the active workspace. */
export interface WorkspacePlugin {
  id: string;
  name: string;
  summary: string;
  /** A few plain sentences from the plugin's author (null when it has none,
   *  and for an available entry, which has no manifest yet). */
  description: string | null;
  /** The plugin's own page (the card's name links to it); an http(s) URL
   *  or null. */
  homepage: string | null;
  /** The Extensions page's group for it (`categories.ts`): an id, or null
   *  for none. Absent from a daemon that predates categories. */
  category?: string | null;
  adds: { ui: string[]; agents: string[] };
  provides: { knowledge?: string | null; mcp_tools: string[]; views: string[] };
  setup: { prompt: string } | null;
  detect: string[];
  on: boolean;
  detected: boolean;
  active: boolean;
  /** Agent plugins it can't work without, per agent. */
  requires: PluginRequirement[];
  /** Agent plugins that make it more useful for the agents that run them —
   *  never needed for it to work. */
  recommends: PluginRequirement[];
  /** The author's one sentence about what the required / recommended
   *  agent-side plugin is for (the card's "Agent-side plugin" box). */
  requires_summary: string | null;
  recommends_summary: string | null;
  /** The installed copy's version; for an available entry, the version
   *  chimaera pins (`""` from daemons that predate versions). */
  version: string;
  /** The plugin API (WIT) version it targets (`""` for an available entry). */
  api: string;
  source: PluginSource;
  /** A copy is installed on this host (only installed copies can be on). */
  installed: boolean;
  /** Listed in chimaera's `plugins.lock` and updating from the repository
   *  it names there. */
  first_party: boolean;
  /** Its files match its release's SHA256SUMS (and, at the pinned version
   *  of a first-party plugin, the checksums chimaera pins). */
  verified: boolean;
  /** The loaded copy's `plugin.wasm` sha256 (installed copies only). */
  sha256_wasm: string | null;
  /** The GitHub `owner/repo` it installs and updates from, when it names one. */
  repo: string | null;
  /** First-party only: the version chimaera pins in its `plugins.lock`. */
  pinned_version: string | null;
  /** A local install: the directory it was copied from. */
  local_path: string | null;
  /** The installed copy's version directory. */
  path: string | null;
  /** The installed copy's previous version (Use previous). */
  previous: string | null;
  update: PluginUpdate | null;
  /** Why it can't run on this daemon, or isn't answering here. */
  fault: string | null;
  /** `privileged`: it runs or downloads programs. */
  tier: "sandboxed" | "privileged";
  /** Its capability digest (what a trust answer confirms). */
  caps: string;
  /** What it can do, in the daemon's words (empty for an available entry
   *  until its details are fetched). */
  can: CanLine[];
  standing: Standing;
  hold: PluginHold | null;
  /** An update the user skipped (it asked for more). */
  skipped_version: string | null;
  /** Its screens, file kinds, file menu items and settings (plugin API
   *  0.2; empty for a 0.1 plugin and an available entry). */
  platform: PlatformTables;
}

/** A plugin as its release describes it before install (`/details` of an
 *  available entry, `/preview`) — or, for an installed one, its entry. */
export interface PluginDetails extends WorkspacePlugin {
  /** The release's page (null for an installed entry). */
  release_url: string | null;
  /** What Install downloads, when the releases API said. */
  download: { wasm_bytes: number } | null;
}

/** What an install, update, Use previous or Remove did. */
export interface PluginChange {
  id: string;
  version?: string;
  previous?: string | null;
  /** The checksums the daemon verified the download against. */
  sha256?: { "plugin.wasm"?: string; "plugin.toml"?: string };
  /** The plugin's catalog entry now (after a Remove: the available entry
   *  for a first-party id, else null — nothing is left under that id). */
  plugin?: unknown;
}

export interface WorkspacePlugins {
  schema: number;
  workspace_id: string;
  root: string;
  plugins: WorkspacePlugin[];
  /** null from a daemon that predates trust. */
  policy: PluginPolicy | null;
}

export interface AgentPlugin {
  id: string;
  version?: string;
  scope?: string;
  enabled: boolean | null;
  origin?: string;
  actions?: string[];
  has_hooks?: boolean;
  skills_n?: number;
  hooks_n?: number;
  always_on_tokens?: number;
}

export type HookTrust = "untrusted" | "trusted" | "modified" | "managed";

export interface AgentHook {
  key: string;
  event: string;
  /** Absent = the hook fires always (codex reports no matcher). */
  matcher?: string | null;
  command?: string | null;
  plugin_id?: string | null;
  trust: HookTrust;
  hash: string;
}

/** Each agent's section also carries the daemon's `ProbeMarks` (`seq`,
 *  `pending`, `refreshing`) when it answered a partial read. */
export interface AgentPluginsEntry extends ProbeMarks {
  agent: AgentId | string;
  available: boolean;
  version?: string;
  error?: string;
  notice?: string;
  actions?: string[];
  plugins: AgentPlugin[];
  /** Codex only: its hook registry with trust state. */
  hooks?: AgentHook[];
}

/** A background agent-plugin install or update (`plugins/agent_install.rs`):
 *  listed in the agent-plugins report while it runs and, once finished,
 *  until acknowledged, replaced or half an hour old. `output` is a failed
 *  run's captured tail, plain text. */
export interface AgentInstallJob {
  id: string;
  agent: string;
  plugin: string;
  workspace_id: string;
  agent_plugin_id: string;
  mode: "install" | "update";
  phase: "running" | "done" | "failed" | "cancelled";
  message: string;
  output: string | null;
  truncated: boolean;
  exit_status: number | null;
  started_ms: number;
  ended_ms: number | null;
}

export interface AgentPlugins {
  schema: number;
  host: string;
  agents: AgentPluginsEntry[];
  /** Background installs (an older daemon: none). */
  installs?: AgentInstallJob[];
}

/** `account`: synced to this host from the user's claude.ai account. */
export type SkillSource = "project" | "plugin" | "user" | "account" | "builtin" | "system";
export type SkillState = "available" | "off" | "absent";

export interface SkillAgentState {
  state: SkillState;
  reason?: string;
  invoke?: string | null;
}

export interface Skill {
  id?: string;
  name: string;
  description: string;
  source: SkillSource | string;
  plugin?: string;
  paths: Record<string, string | undefined>;
  agents: Record<string, SkillAgentState>;
}

export interface SkillsReport {
  schema: number;
  host: string;
  agents: Record<string, { available: boolean; version?: string; live?: boolean } & ProbeMarks>;
  skills: Skill[];
  errors: { agent: string; path?: string; message: string }[];
}

/** The message of a refusal that carried no `{error}` body. */
const generic = (status: number): string => `request failed with status ${status}`;

async function json<T>(res: Response): Promise<T> {
  if (!res.ok) {
    let message = generic(res.status);
    let trust: unknown = null;
    try {
      const body = (await res.json()) as { error?: string; trust?: unknown };
      if (body.error) message = body.error;
      trust = body.trust ?? null;
    } catch {
      // non-JSON error body; keep the generic message
    }
    const ask = res.status === 409 ? normalizeTrustAsk(trust) : null;
    throw ask !== null ? new TrustNeeded(message, ask) : new ApiError(res.status, message);
  }
  return (await res.json()) as T;
}

function canLines(v: unknown): CanLine[] {
  return arr<{ text?: unknown; privileged?: unknown }>(v)
    .filter((l) => typeof l?.text === "string")
    .map((l) => ({ text: l.text as string, privileged: l.privileged === true }));
}

/** A 409's `trust`, checked: null when it isn't a trust prompt. */
export function normalizeTrustAsk(raw: unknown): TrustAsk | null {
  if (raw === null || typeof raw !== "object") return null;
  const t = raw as Record<string, unknown>;
  if (typeof t.caps !== "string" || typeof t.id !== "string") return null;
  return {
    id: t.id,
    name: typeof t.name === "string" ? t.name : t.id,
    version: typeof t.version === "string" ? t.version : "",
    source: typeof t.source === "string" ? t.source : "",
    tier: t.tier === "privileged" ? "privileged" : "sandboxed",
    caps: t.caps,
    can: canLines(t.can),
    grown: t.grown === null || t.grown === undefined ? null : canLines(t.grown),
    from_version: str(t.from_version),
    confirm: str(t.confirm),
    curated: t.curated === true,
    checked_version: t.curated === true ? str(t.checked_version) : null,
  };
}

function normalizeHold(raw: unknown): PluginHold | null {
  if (raw === null || typeof raw !== "object") return null;
  const h = raw as Record<string, unknown>;
  const reason = typeof h.reason === "string" ? h.reason : "";
  if (h.kind === "blocked") return { kind: "blocked", level: h.level === "soft" ? "soft" : "hard", reason };
  if (h.kind === "policy") return { kind: "policy", reason };
  if (h.kind === "untrusted") return { kind: "untrusted" };
  return null;
}

function normalizePolicy(raw: unknown): PluginPolicy | null {
  if (raw === null || typeof raw !== "object") return null;
  const p = raw as Record<string, unknown>;
  const privileged = p.allow_privileged === "verified" || p.allow_privileged === "none" ? p.allow_privileged : "all";
  return {
    allow_unverified: p.allow_unverified !== false,
    allow_privileged: privileged,
    managed: p.managed === true,
    error: str(p.error),
  };
}

const ws = (id: string): string => `/workspaces/${encodeURIComponent(id)}`;

function arr<T>(v: unknown): T[] {
  return Array.isArray(v) ? (v as T[]) : [];
}

function str(v: unknown): string | null {
  return typeof v === "string" && v !== "" ? v : null;
}

/** Defensive: an older daemon omits the newer fields (and says `"embedded"`
 *  for what is now simply installed), and an available entry sends
 *  `api: null`. */
function normalizePlugin(raw: WorkspacePlugin): WorkspacePlugin {
  const adds = (raw.adds ?? {}) as Partial<WorkspacePlugin["adds"]>;
  const update = raw.update as Partial<PluginUpdate> | null | undefined;
  const provides = (raw.provides ?? {}) as Partial<WorkspacePlugin["provides"]>;
  const source: PluginSource = raw.source === "available" ? "available" : "installed";
  return {
    ...raw,
    adds: { ui: arr<string>(adds.ui), agents: arr<string>(adds.agents) },
    provides: {
      knowledge: provides.knowledge ?? null,
      mcp_tools: arr<string>(provides.mcp_tools),
      views: arr<string>(provides.views),
    },
    detect: arr<string>(raw.detect),
    requires: requirements(raw.requires),
    recommends: requirements(raw.recommends),
    description: str(raw.description),
    homepage: str(raw.homepage),
    requires_summary: str(raw.requires_summary),
    recommends_summary: str(raw.recommends_summary),
    on: raw.on === true,
    detected: raw.detected === true,
    active: raw.active === true,
    setup: raw.setup ?? null,
    version: typeof raw.version === "string" ? raw.version : "",
    api: typeof raw.api === "string" ? raw.api : "",
    source,
    installed: typeof raw.installed === "boolean" ? raw.installed : source !== "available",
    first_party: raw.first_party === true,
    verified: raw.verified === true,
    sha256_wasm: str(raw.sha256_wasm),
    repo: str(raw.repo),
    pinned_version: str(raw.pinned_version),
    local_path: str(raw.local_path),
    path: str(raw.path),
    previous: str(raw.previous),
    update:
      update && typeof update.version === "string"
        ? { version: update.version, url: str(update.url) ?? "", checked_ms: Number(update.checked_ms ?? 0) }
        : null,
    fault: str(raw.fault),
    tier: raw.tier === "privileged" ? "privileged" : "sandboxed",
    caps: typeof raw.caps === "string" ? raw.caps : "",
    can: canLines(raw.can),
    // An older daemon has no trust: what it runs, it runs.
    standing: raw.standing === "untrusted" || raw.standing === "trusted" ? raw.standing : "verified",
    hold: normalizeHold(raw.hold),
    skipped_version: str(raw.skipped_version),
    platform: normalizePlatform((raw as { platform?: unknown }).platform),
  };
}

function normalizeDetails(raw: PluginDetails): PluginDetails {
  const d = raw.download as Partial<{ wasm_bytes: number }> | null | undefined;
  const bytes = d !== null && d !== undefined ? Number(d.wasm_bytes) : NaN;
  return {
    ...normalizePlugin(raw),
    release_url: str(raw.release_url),
    download: Number.isFinite(bytes) && bytes > 0 ? { wasm_bytes: bytes } : null,
  };
}

export async function fetchWorkspacePlugins(workspaceId: string): Promise<WorkspacePlugins> {
  const body = await json<WorkspacePlugins>(await api(`${ws(workspaceId)}/plugins`));
  return {
    ...body,
    plugins: arr<WorkspacePlugin>(body.plugins).map(normalizePlugin),
    policy: normalizePolicy((body as { policy?: unknown }).policy),
  };
}

export async function putWorkspacePlugin(
  workspaceId: string,
  pluginId: string,
  on: boolean,
): Promise<{ workspace_id: string; plugins_on: string[] }> {
  return json(
    await api(`${ws(workspaceId)}/plugins/${encodeURIComponent(pluginId)}`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ on }),
    }),
  );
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

/** A route this daemon doesn't have — a bare 404 with no `{error}` body —
 *  as opposed to a refusal the daemon explains ("unknown plugin"). */
export function isMissingRoute(e: unknown): boolean {
  return e instanceof ApiError && e.status === 404 && e.message === generic(404);
}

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

// ---- reactive store (active workspace only) ---------------------------------

const agentPluginsRevisionStore = writable(0);
/** Invalidates mounted reports, including after a socket reconnect. Only a
 *  visible view fetches; a hidden one catches up when shown. */
export const agentPluginsRevision: Readable<number> = agentPluginsRevisionStore;
export function onAgentPluginsChanged(): void {
  agentPluginsRevisionStore.update((revision) => revision + 1);
}

const pluginsStore = writable<WorkspacePlugins | null>(null);
/** The active workspace's plugin status (`null` = not loaded / unavailable). */
export const workspacePlugins: Readable<WorkspacePlugins | null> = pluginsStore;

const availableStore = writable<boolean | null>(null);
/** false = the daemon has no plugin routes (predates the feature). */
export const pluginsAvailable: Readable<boolean | null> = availableStore;

/** A knowledge provider is active here (a plugin with `provides.knowledge`,
 *  on and detected): the rail's Knowledge row, the quick-open entry and the
 *  Knowledge tab itself key on this. */
export const knowledgeProviderActive: Readable<boolean> = derived(pluginsStore, (p) =>
  p !== null && p.plugins.some((x) => x.active && typeof x.provides.knowledge === "string"),
);

/** This host's plugin policy (null until loaded, or from an older daemon). */
export const pluginPolicy: Readable<PluginPolicy | null> = derived(pluginsStore, (p) => p?.policy ?? null);

/** The knowledge provider here, for the attach affordances: the installed
 *  plugin with `provides.knowledge` (the active one first). Core never picks
 *  a provider by its id. */
export const knowledgePlugin: Readable<WorkspacePlugin | null> = derived(pluginsStore, (p) => {
  const providers = p?.plugins.filter((x) => typeof x.provides.knowledge === "string") ?? [];
  return providers.find((x) => x.active) ?? providers[0] ?? null;
});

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

let currentWs: string | null = null;
let refreshSeq = 0;

/** Point the store at a workspace (or `null`) and fetch its plugin status. */
export async function activatePluginsWorkspace(wsId: string | null): Promise<void> {
  if (wsId === currentWs) return;
  currentWs = wsId;
  pluginsStore.set(null);
  availableStore.set(null);
  if (wsId !== null) await refresh(wsId);
}

async function refresh(wsId: string): Promise<void> {
  const seq = ++refreshSeq;
  try {
    const p = await fetchWorkspacePlugins(wsId);
    if (currentWs !== wsId || seq !== refreshSeq) return;
    pluginsStore.set(p);
    availableStore.set(true);
  } catch (e) {
    if (currentWs !== wsId || seq !== refreshSeq) return;
    if (e instanceof ApiError && e.status === 404) availableStore.set(false);
  }
}

/** Re-pull the active workspace's status (after a PUT, a setup, the sheet
 *  closing, a view regaining focus — footprints appear without a push). */
export function refreshWorkspacePlugins(): void {
  if (currentWs !== null) void refresh(currentWs);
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
    if (currentWs !== null) await refresh(currentWs);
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
    if (currentWs !== null) await refresh(currentWs);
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
    if (currentWs !== null) await refresh(currentWs);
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
    if (currentWs !== null) await refresh(currentWs);
    refreshKnowledge();
  }
}

/** Switch a plugin on/off in the active workspace and re-sync. */
export async function setWorkspacePluginOn(pluginId: string, on: boolean): Promise<void> {
  if (currentWs === null) return;
  await putWorkspacePlugin(currentWs, pluginId, on);
  await refresh(currentWs);
  // A knowledge provider switched on/off changes what Knowledge (and the
  // dashboard's Where things stand) holds — don't wait for a Timeline nudge.
  refreshKnowledge();
}

/** After an Install from a workspace's Extensions tab: switch the plugin on
 *  here through the switch's own path — unless switching it on needs the
 *  user first (its setup, their trust, a hold or a fault), when it stays
 *  off as installed. Never opens a prompt: a trust question leaves it off.
 *  Any other refusal is thrown (the install itself still stands). */
export async function switchOnAfterInstall(pluginId: string): Promise<void> {
  const x = get(pluginsStore)?.plugins.find((q) => q.id === pluginId);
  if (currentWs === null || x === undefined || !x.installed || x.on) return;
  if (x.hold !== null || x.fault !== null || (x.setup !== null && !x.detected)) return;
  try {
    await setWorkspacePluginOn(pluginId, true);
  } catch (e) {
    if (!(e instanceof TrustNeeded)) throw e;
  }
}

// ---- the attach sheet request ------------------------------------------------

/** Non-null while the "Use <plugin> for Knowledge" sheet should be open; App
 *  hosts the one modal instance so every surface (Knowledge's empty card,
 *  the dashboard line, the plugin card, the dock) opens the same sheet. */
export const attachRequest = writable<{ pluginId: string } | null>(null);

export function openAttachSheet(pluginId: string): void {
  attachRequest.set({ pluginId });
}

export function closeAttachSheet(): void {
  attachRequest.set(null);
}

/** Explicit native management, in a retained terminal owned by the user. */
export async function agentExtensionAction(workspaceId: string, agent: AgentId, action: string, target?: string): Promise<string> {
  const result = await json<{session_id: string}>(await api(`${ws(workspaceId)}/agent-extensions/action`, {
    method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify({agent, action, target}),
  }));
  return result.session_id;
}
