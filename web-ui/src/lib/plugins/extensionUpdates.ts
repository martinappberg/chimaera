/**
 * The rail's quiet update mark: how many updates the user could take in
 * the active workspace's host right now. Pure (`extensionUpdates.test.ts`).
 *
 * Counted: an installed plugin whose `update` it can take (not held by a
 * block or the host policy, not the version the user skipped), and an agent
 * plugin row `requirementsModel` offers an Update for (an agent installed
 * here, its copy behind the version the installed plugin names) while the
 * daemon would act on it (`agentSideActionable`). The agent half is
 * best-effort: it reads only a report the daemon already had — the last
 * time something asked the agents — and with none, or an agent still
 * pending, it counts nothing; never a guess. Never counted: an
 * available plugin, an agent plugin not added, setup steps, faults.
 */
import { requirementsModel, type RequirementRow } from "./requirementsModel";
import type { AgentPlugins, WorkspacePlugin } from "./store";

/** Whether the daemon acts on this plugin's agent-side installs here: it
 *  refuses (409) any hold — untrusted too — and a catalog fault, which the
 *  daemon names (`fault_kind`); a runtime fault (the plugin failing in this
 *  workspace, on or since switched off) doesn't stop an install. An older
 *  daemon without `fault_kind`: a fault on a plugin that is off reads as a
 *  catalog fault (a runtime fault usually clears when it is switched off).
 *  The card's agent-side actions and the rail's count both read this. */
export function agentSideActionable(p: WorkspacePlugin): boolean {
  if (!p.installed || p.hold !== null) return false;
  if (p.fault === null) return true;
  if (p.fault_kind) return p.fault_kind === "runtime";
  return p.on;
}

/** The plugin's own update is one the user can take here. */
export function takesUpdate(p: WorkspacePlugin): boolean {
  if (!p.installed || p.update === null) return false;
  if (p.hold !== null && p.hold.kind !== "untrusted") return false;
  return p.skipped_version !== p.update.version;
}

/** The plugin's agent-side rows that offer an Update (installed plugins
 *  only; `requirementsModel` lists only agents installed here). */
export function agentUpdateRows(p: WorkspacePlugin, report: AgentPlugins | null): RequirementRow[] {
  if (!agentSideActionable(p) || report === null) return [];
  return requirementsModel({
    requires: p.requires,
    recommends: p.recommends,
    knowledge: p.provides.knowledge,
    report,
    state: "ok",
  }).rows.filter((r) => r.action === "update");
}

export function extensionUpdates(plugins: readonly WorkspacePlugin[] | null | undefined, report: AgentPlugins | null): number {
  let n = 0;
  for (const p of plugins ?? []) {
    if (takesUpdate(p)) n += 1;
    n += agentUpdateRows(p, report).length;
  }
  return n;
}

/** The rail row's tooltip and accessible name: the count only in words. */
export function updatesTitle(base: string, n: number): string {
  return n === 0 ? base : `${base} — ${n} update${n === 1 ? "" : "s"} available`;
}
