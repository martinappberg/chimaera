/**
 * What is left to set a plugin up on this host and in this workspace: the
 * card's "Set up <Name>" panel (at first install, and from "…" → Set up…)
 * and the one line a folded card shows while setup is unfinished. Built on
 * `requirementsModel` — its rows, `agentsForSetup`, `hooksAwaitingTrust` —
 * never re-deriving agent state. Pure; `nextSteps.test.ts`.
 *
 * The steps, in order, only those that apply: the program tools it can
 * download here · the agent plugin per kind (`requires`: needed,
 * `recommends`: optional), a row per agent installed on this host · codex
 * hooks waiting for trust · this workspace's own setup. A step stays in the
 * open panel once shown (`seen`) and ticks off when done.
 *
 * The folded line counts what is genuinely unfinished: a needed agent
 * plugin no agent here has, hooks to review, the workspace setup of a plugin
 * that is on here — and, until the first-install panel was closed, every
 * open step. Optional things alone never make a line once it was closed;
 * the details keep their actions. Tools are optional: the route can't tell
 * whether the program is already on this host's PATH.
 */
import { agentsForSetup, hooksAwaitingTrust, type RequirementRow, type RequirementsModel, type RowKind } from "./requirementsModel";

export type StepKind = "tools" | "agents" | "hooks" | "workspace";

export interface SetupStep {
  kind: StepKind;
  /** Unique per panel: `tools`, `agents:requires`, `agents:recommends`, … */
  key: string;
  /** Leaving it undone means the plugin (or this agent side) won't work. */
  required: boolean;
  done: boolean;
  /** The agents step's rows: one per agent installed here. */
  rows: RequirementRow[];
  /** The agents step's kind (needed / optional). */
  of: RowKind | null;
}

export interface SetupInput {
  model: RequirementsModel;
  /** Its program tools on this host (null while not read). */
  tools: readonly { installed: boolean }[] | null;
  /** It has a workspace setup, and it is detected here. */
  setup: boolean;
  detected: boolean;
  /** Switched on in this workspace. */
  on: boolean;
  /** The first-install panel: never shown (installed before it existed),
   *  shown and not closed yet, or closed. */
  panel: "never" | "open" | "closed";
  /** Step keys this panel already showed (they stay, ticked, when done). */
  seen: readonly string[];
}

export interface SetupPlan {
  steps: SetupStep[];
  /** Steps the folded card's line counts ("2 setup steps left"). */
  left: number;
  /** `warn`: a needed agent plugin is missing for every agent here. */
  tone: "warn" | "quiet";
  /** Something required is still open: the panel closes with "Later". */
  requiredLeft: boolean;
}

export function setupPlan(i: SetupInput): SetupPlan {
  const steps: SetupStep[] = [];
  const was = (key: string) => i.seen.includes(key);
  const step = (kind: StepKind, key: string, required: boolean, done: boolean, rows: RequirementRow[] = [], of: RowKind | null = null) =>
    steps.push({ kind, key, required, done, rows, of });

  if (i.tools !== null && i.tools.length > 0) {
    step("tools", "tools", false, i.tools.every((t) => t.installed));
  } else if (was("tools")) {
    step("tools", "tools", false, true);
  }

  if (i.model.phase === "ready") {
    const agents = [...new Set(i.model.rows.map((r) => r.agent))];
    for (const of of ["requires", "recommends"] as const) {
      const rows = i.model.rows.filter((r) => r.kind === of);
      if (rows.length === 0) continue;
      const done =
        of === "requires" ? agentsForSetup(i.model, agents).length > 0 : !rows.some((r) => r.action === "install");
      step("agents", `agents:${of}`, of === "requires", done, rows, of);
    }
  }

  const hooks = i.model.phase === "ready" ? hooksAwaitingTrust(i.model).length : 0;
  if (hooks > 0) step("hooks", "hooks", true, false);
  else if (was("hooks")) step("hooks", "hooks", true, true);

  if (i.setup && (!i.detected || was("workspace"))) step("workspace", "workspace", true, i.detected);

  const open = steps.filter((s) => !s.done);
  const counted =
    i.panel === "open"
      ? open
      : open.filter((s) => (s.kind === "agents" && s.required) || s.kind === "hooks" || (s.kind === "workspace" && i.on));
  return {
    steps,
    left: counted.length,
    tone: open.some((s) => s.kind === "agents" && s.required) ? "warn" : "quiet",
    requiredLeft: open.some((s) => s.required),
  };
}

/** The author's sentence, first sentence only (the panel's one line). */
export function firstSentence(text: string): string {
  const t = text.trim();
  const m = /^(.+?[.!?])(\s|$)/s.exec(t);
  return m !== null ? m[1] : t;
}
