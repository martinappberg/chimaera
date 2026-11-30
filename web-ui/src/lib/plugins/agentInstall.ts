/**
 * Every agent-side install or update click — the card's setup panel, its
 * details rows and the attach sheet — goes through `runAgentInstall`, and
 * each row's state lives in one place (`agentInstalls`): idle, busy or
 * failed with the reason and, for a run that failed, its captured output.
 *
 * The transport is a background job on the daemon (`background: true`;
 * `plugins/agent_install.rs`): nothing opens. A row is busy from the click
 * until the agent-plugins report shows its job finished — seeded from the
 * install's answer, then followed in the report's `installs`
 * (`store.ts::agentInstallJobs`), so a reload or a second window mid-install
 * shows it busy too. A finished job leaves nothing behind but a failure; the
 * row then reads from the agent's own report ("installed x.y.z"). A daemon
 * that predates background installs answers the terminal it opened instead,
 * which goes to `onOpenSession` as before.
 */
import { derived, get, writable, type Readable } from "svelte/store";
import { isMissingRoute, type AgentId, type AgentInstallJob } from "./store";
import { acknowledgeInstall, agentInstallJobs, cancelInstall, installPlugin } from "./pluginActions";

export type AgentInstallState =
  | { state: "idle" }
  | {
      state: "busy";
      /** The daemon's job, which Stop cancels; null while this window's
       *  POST is still on its way (or from a daemon without jobs). */
      job: { agent: string; id: string } | null;
    }
  | {
      state: "failed";
      message: string;
      /** A failed run's captured output (plain text); null for a refusal. */
      output: string | null;
      /** The daemon's job, to acknowledge when dismissed; null for a refusal. */
      job: { agent: string; id: string } | null;
    };

const IDLE: AgentInstallState = { state: "idle" };

/** This window's own part: busy while its POST is in flight, or the
 *  refusal it got back. Keyed by `agentInstallKey`. */
type Local = { state: "busy" } | { state: "failed"; message: string };

const localStore = writable<ReadonlyMap<string, Local>>(new Map());
/** Jobs this window asked to stop: their Stop is spent until they end. */
const stoppingStore = writable<ReadonlySet<string>>(new Set());

/** The stop requests still meaningful: a job the report shows running. A
 *  job that finished, was cancelled or is gone from the report drops out. */
export function pruneStopping(
  stopping: ReadonlySet<string>,
  jobs: ReadonlyMap<string, readonly AgentInstallJob[]>,
): Set<string> {
  const running = new Set<string>();
  for (const list of jobs.values()) for (const j of list) if (j.phase === "running") running.add(j.id);
  return new Set([...stopping].filter((id) => running.has(id)));
}

/** Read pruned, so an ended job's id never lingers in what the rows see;
 *  the set itself is pruned on every Stop, so it never outgrows the jobs
 *  running at that moment. */
export const stoppingInstalls: Readable<ReadonlySet<string>> = derived(
  [stoppingStore, agentInstallJobs],
  ([stopping, jobs]) => pruneStopping(stopping, jobs),
);

/** Jobs dismissed here: hidden at once, before the acknowledgement lands. */
const dismissedStore = writable<ReadonlySet<string>>(new Set());

export const agentInstallKey = (wsId: string, pluginId: string, agent: string, agentPluginId: string): string =>
  `${wsId}\u0000${pluginId}\u0000${agent}\u0000${agentPluginId}`;

/** Each row's state from this window's clicks and the daemon's jobs. A job
 *  matches a row by plugin, agent and agent plugin id (an install is the
 *  agent's, whichever workspace asked). In order: a click in flight, a job
 *  running, a refusal, a failed run not yet dismissed. A stopped job
 *  (`cancelled`) and a finished one leave the row idle: it reads the
 *  agent's own report again, the plain Add / Update — a stop is not a
 *  failure. */
export function deriveInstallStates(
  local: ReadonlyMap<string, Local>,
  jobs: ReadonlyMap<string, readonly AgentInstallJob[]>,
  dismissed: ReadonlySet<string>,
): Map<string, AgentInstallState> {
  const out = new Map<string, AgentInstallState>();
  for (const [wsId, list] of jobs) {
    for (const j of list) {
      const key = agentInstallKey(wsId, j.plugin, j.agent, j.agent_plugin_id);
      if (j.phase === "running") out.set(key, { state: "busy", job: { agent: j.agent, id: j.id } });
      else if (j.phase === "failed" && !dismissed.has(j.id)) {
        out.set(key, { state: "failed", message: j.message, output: j.output, job: { agent: j.agent, id: j.id } });
      }
    }
  }
  for (const [key, l] of local) {
    const fromJob = out.get(key);
    if (l.state === "busy") out.set(key, fromJob?.state === "busy" ? fromJob : { state: "busy", job: null });
    else if (fromJob?.state !== "busy") out.set(key, { state: "failed", message: l.message, output: null, job: null });
  }
  return out;
}

/** Each row's state, by `agentInstallKey`. */
export const agentInstalls: Readable<ReadonlyMap<string, AgentInstallState>> = derived(
  [localStore, agentInstallJobs, dismissedStore],
  ([local, jobs, dismissed]) => deriveInstallStates(local, jobs, dismissed),
);

export function installState(
  installs: ReadonlyMap<string, AgentInstallState>,
  wsId: string | null,
  pluginId: string,
  agent: string,
  agentPluginId: string,
): AgentInstallState {
  if (wsId === null) return IDLE;
  return installs.get(agentInstallKey(wsId, pluginId, agent, agentPluginId)) ?? IDLE;
}

function setLocal(key: string, s: Local | null): void {
  localStore.update((m) => {
    const next = new Map(m);
    if (s === null) next.delete(key);
    else next.set(key, s);
    return next;
  });
}

/** What an install's answer means: the daemon's job, the terminal an older
 *  daemon (or an agent whose installs are its own terminal actions) opened
 *  instead, or neither. */
export function installAnswer(res: { job: AgentInstallJob | null; session_id: string | null }): "job" | "session" | "none" {
  if (res.job !== null) return "job";
  return res.session_id !== null ? "session" : "none";
}

/** The agent's own install (or update) of its plugin for `pluginId`, in the
 *  background. A refusal is the row's `failed` state (and the returned
 *  message); a run that fails later shows in the row from the report. */
export async function runAgentInstall(
  wsId: string,
  pluginId: string,
  agent: AgentId,
  agentPluginId: string,
  update: boolean,
  onOpenSession: (id: string) => void,
): Promise<string | null> {
  const key = agentInstallKey(wsId, pluginId, agent, agentPluginId);
  setLocal(key, { state: "busy" });
  try {
    const res = await installPlugin(wsId, pluginId, agent, agentPluginId, update);
    const kind = installAnswer(res);
    if (kind === "none") throw new Error("the daemon did not start the install");
    // The job (seeded into the jobs store by `installPlugin`) carries the
    // row from here.
    setLocal(key, null);
    if (kind === "session" && res.session_id !== null) onOpenSession(res.session_id);
    return null;
  } catch (e) {
    const what = update ? "updates" : "installs";
    const message = isMissingRoute(e)
      ? `this daemon can't run ${what} yet — use ${agent}'s own plugin manager`
      : e instanceof Error
        ? e.message
        : String(e);
    setLocal(key, { state: "failed", message });
    return message;
  }
}

/** Stop a row's running job. A refusal (a newer install started meanwhile,
 *  a lost reply) changes nothing here: the row keeps following the
 *  report, which is the truth for whether it still runs. */
export async function stopAgentInstall(state: AgentInstallState): Promise<void> {
  if (state.state !== "busy" || state.job === null) return;
  const { agent, id } = state.job;
  stoppingStore.update((s) => pruneStopping(s, get(agentInstallJobs)).add(id));
  try {
    await cancelInstall(agent, id);
  } catch {
    // Still running as far as anyone knows: Stop is offered again.
    stoppingStore.update((s) => {
      const next = new Set(s);
      next.delete(id);
      return next;
    });
  }
}

/** The user has seen a row's failure: it goes back to idle, and a failed
 *  run's job is acknowledged so other windows drop it too. */
export function dismissAgentInstall(wsId: string, pluginId: string, agent: string, agentPluginId: string, state: AgentInstallState): void {
  setLocal(agentInstallKey(wsId, pluginId, agent, agentPluginId), null);
  if (state.state !== "failed" || state.job === null) return;
  const { agent: jobAgent, id } = state.job;
  dismissedStore.update((s) => new Set(s).add(id));
  void acknowledgeInstall(jobAgent, id).catch(() => {
    // An older daemon or a lost reply: the job expires on its own.
  });
}

/** An Install / Update control's tooltip: what will run, where. */
export function installCommandTitle(agent: string, agentPluginId: string, update: boolean): string {
  const verb = agent === "codex" ? "add" : update ? "update" : "install";
  if (agent === "claude" || agent === "codex") return `Runs ${agent} plugin ${verb} ${agentPluginId} on this host`;
  return `Runs ${agent}'s own plugin ${update ? "update" : "install"} of ${agentPluginId} on this host`;
}
