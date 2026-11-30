import { describe, expect, it } from "vitest";
import { firstSentence, setupPlan, type SetupInput } from "./nextSteps";
import { requirementsModel, type RequirementRow, type RequirementsModel } from "./requirementsModel";
import type { AgentPlugins } from "./store";

function row(over: Partial<RequirementRow>): RequirementRow {
  return {
    kind: "recommends",
    agent: "claude",
    id: "decks@chimaera-plugin-pptx",
    marketplace: "martinappberg/chimaera-plugin-pptx",
    name: "decks",
    status: "installed",
    version: "0.3.0",
    scope: "user",
    wanted: null,
    state: "installed 0.3.0",
    tone: "good",
    action: null,
    offerInstall: false,
    untrustedHooks: [],
    ...over,
  };
}

const ready = (rows: RequirementRow[]): RequirementsModel => ({ phase: "ready", notice: null, rows });
const missing = (over: Partial<RequirementRow> = {}) =>
  row({ status: "missing", version: null, state: "not installed", tone: "neutral", action: "install", offerInstall: true, ...over });
const hook = { key: "k", event: "Stop", plugin_id: "mycelium@mycelium", trust: "untrusted" as const, hash: "h" };
const none: RequirementsModel = { phase: "none", notice: null, rows: [] };

const plan = (over: Partial<SetupInput>) =>
  setupPlan({ model: none, tools: [], setup: false, detected: false, on: true, panel: "closed", seen: [], ...over });
const shape = (p: ReturnType<typeof setupPlan>) => p.steps.map((s) => [s.key, s.required, s.done]);

describe("setupPlan", () => {
  it("a plugin with nothing to set up has no steps and no line", () => {
    const p = plan({ panel: "open" });
    expect(p.steps).toEqual([]);
    expect(p.left).toBe(0);
  });

  it("an optional agent plugin: in the panel, but no line once the panel was closed (or never shown)", () => {
    const model = ready([row({}), missing({ agent: "codex" })]);
    for (const panel of ["closed", "never"] as const) {
      const p = plan({ model, panel });
      expect(shape(p)).toEqual([["agents:recommends", false, false]]);
      expect(p.left).toBe(0);
      expect(p.requiredLeft).toBe(false);
    }
    expect(plan({ model, panel: "open" }).left).toBe(1);
  });

  it("a needed agent plugin no agent here has: a warn line, and the panel closes with Later", () => {
    const p = plan({ model: ready([missing({ kind: "requires" }), missing({ kind: "requires", agent: "codex" })]) });
    expect(shape(p)).toEqual([["agents:requires", true, false]]);
    expect(p).toMatchObject({ left: 1, tone: "warn", requiredLeft: true });
  });

  it("a needed agent plugin one agent has is done", () => {
    const p = plan({ model: ready([row({ kind: "requires" }), missing({ kind: "requires", agent: "codex" })]) });
    expect(shape(p)).toEqual([["agents:requires", true, true]]);
    expect(p.left).toBe(0);
  });

  it("the steps keep their order: tools, agents, hooks, this workspace", () => {
    const model = ready([row({ agent: "codex", id: "mycelium@mycelium", action: "review", untrustedHooks: [hook] })]);
    const p = plan({ model, tools: [{ installed: false }], setup: true, detected: false, on: true });
    expect(shape(p)).toEqual([
      ["tools", false, false],
      ["agents:recommends", false, true],
      ["hooks", true, false],
      ["workspace", true, false],
    ]);
    expect(p.left).toBe(2); // hooks + this workspace; the tool is optional once closed
    expect(p.tone).toBe("quiet");
  });

  it("the first-install panel never closed counts every open step, a tool too", () => {
    const p = plan({ tools: [{ installed: false }], panel: "open" });
    expect(p.left).toBe(1);
    expect(plan({ tools: [{ installed: true }], panel: "open" }).left).toBe(0);
  });

  it("this workspace's setup counts on the folded card only while the plugin is on here", () => {
    expect(plan({ setup: true, on: false }).left).toBe(0);
    expect(plan({ setup: true, on: true }).left).toBe(1);
    expect(plan({ setup: true, detected: true }).steps).toEqual([]);
  });

  it("a step the panel showed stays, ticked, once done", () => {
    const p = plan({ setup: true, detected: true, tools: [], seen: ["workspace", "tools", "hooks"] });
    expect(shape(p)).toEqual([
      ["tools", false, true],
      ["hooks", true, true],
      ["workspace", true, true],
    ]);
    expect(p.requiredLeft).toBe(false);
  });

  it("updates are not setup", () => {
    const p = plan({ model: ready([row({ action: "update", wanted: "0.4.0" })]), panel: "open" });
    expect(shape(p)).toEqual([["agents:recommends", false, true]]);
    expect(p.left).toBe(0);
  });

  it("nothing for the agents while they are asked, for an agent not installed here, or from an unclear identity", () => {
    const checking = requirementsModel({
      requires: [],
      recommends: [{ agent: "codex", id: "decks@x", marketplace: "a/b", version: null }],
      knowledge: null,
      report: null,
      state: "loading",
    });
    expect(plan({ model: checking, panel: "open" }).steps).toEqual([]);
    const report: AgentPlugins = {
      schema: 1,
      host: "h",
      agents: [
        { agent: "claude", available: true, plugins: [{ id: "decks", enabled: true }] },
        { agent: "codex", available: false, plugins: [] },
      ],
    };
    const model = requirementsModel({
      requires: [],
      recommends: [
        { agent: "claude", id: "decks@x", marketplace: "a/b", version: null },
        { agent: "claude", id: "decks@y", marketplace: "c/d", version: null },
        { agent: "codex", id: "decks@x", marketplace: "a/b", version: null },
      ],
      knowledge: null,
      report,
      state: "ok",
    });
    const p = plan({ model, panel: "open" });
    expect(p.steps.flatMap((s) => s.rows.map((r) => [r.agent, r.action]))).toEqual([
      ["claude", null],
      ["claude", null],
    ]);
    expect(p.left).toBe(0);
  });

  it("the agents step's heading is the author's first sentence", () => {
    expect(firstSentence("The decks skill gives claude and codex the same themes. Optional: more.")).toBe(
      "The decks skill gives claude and codex the same themes.",
    );
    expect(firstSentence("No full stop here")).toBe("No full stop here");
    expect(firstSentence("Version 0.2.4 works. Next.")).toBe("Version 0.2.4 works.");
  });
});
