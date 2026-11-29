import { describe, expect, it } from "vitest";
import { agentSideActionable, agentUpdateRows, extensionUpdates, takesUpdate, updatesTitle } from "./extensionUpdates";
import type { AgentPlugin, AgentPlugins, PluginHold, WorkspacePlugin } from "./store";

const decks = { agent: "claude", id: "decks@chimaera", marketplace: "owner/decks", version: "0.3.1" };

function plugin(over: Partial<WorkspacePlugin> = {}): WorkspacePlugin {
  return {
    id: "pptx",
    name: "PowerPoint",
    summary: "",
    description: null,
    homepage: null,
    adds: { ui: [], agents: [] },
    provides: { mcp_tools: [], views: [] },
    setup: null,
    detect: [],
    on: true,
    detected: true,
    active: true,
    requires: [],
    recommends: [],
    requires_summary: null,
    recommends_summary: null,
    version: "0.2.4",
    api: "0.6",
    source: "installed",
    installed: true,
    first_party: true,
    verified: true,
    sha256_wasm: null,
    repo: null,
    pinned_version: "0.3.0",
    local_path: null,
    path: null,
    previous: null,
    update: null,
    fault: null,
    tier: "sandboxed",
    caps: "",
    can: [],
    standing: "verified",
    hold: null,
    skipped_version: null,
    platform: { views: [], files: [], actions: [], settings: [], programs: [], tools: [] },
    ...over,
  } as WorkspacePlugin;
}

const offer = { version: "0.3.0", url: "", checked_ms: 1 };

function report(entries: { agent: string; available?: boolean; pending?: boolean; plugins?: AgentPlugin[] }[]): AgentPlugins {
  return {
    schema: 1,
    host: "laptop",
    agents: entries.map((e) => ({ agent: e.agent, available: e.available ?? true, pending: e.pending, plugins: e.plugins ?? [] })),
  };
}

const copy = (version: string, enabled = true): AgentPlugin => ({ id: "decks@chimaera", version, scope: "user", enabled });

describe("the plugin's own update", () => {
  it("counts an installed plugin's offer", () => {
    expect(takesUpdate(plugin({ update: offer }))).toBe(true);
    expect(extensionUpdates([plugin({ update: offer })], null)).toBe(1);
  });

  it("never counts an available plugin, nor one with nothing offered", () => {
    expect(extensionUpdates([plugin({ installed: false, source: "available", update: offer }), plugin()], null)).toBe(0);
  });

  it("never counts the version the user skipped", () => {
    expect(takesUpdate(plugin({ update: offer, skipped_version: "0.3.0" }))).toBe(false);
    expect(takesUpdate(plugin({ update: offer, skipped_version: "0.2.9" }))).toBe(true);
  });

  it("never counts one held by a block or the policy", () => {
    const held = (hold: PluginHold) => takesUpdate(plugin({ update: offer, hold }));
    expect(held({ kind: "blocked", level: "hard", reason: "x" } as PluginHold)).toBe(false);
    expect(held({ kind: "policy", reason: "x" } as PluginHold)).toBe(false);
  });

  it("a fault alone is not an update", () => {
    expect(extensionUpdates([plugin({ fault: "it failed" })], null)).toBe(0);
  });
});

describe("the agent-side plugin's update", () => {
  const p = plugin({ recommends: [decks] });

  it("counts a row behind the version the plugin names", () => {
    const r = report([{ agent: "claude", plugins: [copy("0.2.0")] }]);
    expect(agentUpdateRows(p, r).map((x) => x.agent)).toEqual(["claude"]);
    expect(extensionUpdates([p], r)).toBe(1);
    expect(extensionUpdates([plugin({ recommends: [decks], update: offer })], r)).toBe(2);
  });

  it("counts nothing current, disabled, or not added", () => {
    expect(extensionUpdates([p], report([{ agent: "claude", plugins: [copy("0.3.1")] }]))).toBe(0);
    expect(extensionUpdates([p], report([{ agent: "claude", plugins: [copy("0.2.0", false)] }]))).toBe(0);
    expect(extensionUpdates([p], report([{ agent: "claude" }]))).toBe(0);
  });

  it("counts nothing for an agent not installed here, or still pending", () => {
    expect(extensionUpdates([p], report([{ agent: "claude", available: false, plugins: [copy("0.2.0")] }]))).toBe(0);
    expect(extensionUpdates([p], report([{ agent: "claude", pending: true }]))).toBe(0);
  });

  it("counts nothing for a plugin the daemon won't act on: any hold, or a catalog fault", () => {
    const r = report([{ agent: "claude", plugins: [copy("0.2.0")] }]);
    const held = (hold: PluginHold) => plugin({ recommends: [decks], hold, on: false });
    for (const p of [
      held({ kind: "blocked", level: "hard", reason: "x" }),
      held({ kind: "policy", reason: "x" }),
      // The install route answers 409 for every hold, untrusted too.
      held({ kind: "untrusted" }),
      plugin({ recommends: [decks], fault: "needs chimaera ≥ 9", on: false }),
    ]) {
      expect(agentSideActionable(p)).toBe(false);
      expect(extensionUpdates([p], r)).toBe(0);
    }
    // A fault while on is the plugin failing here: installs still run.
    const failing = plugin({ recommends: [decks], fault: "isn't answering", on: true });
    expect(agentSideActionable(failing)).toBe(true);
    expect(extensionUpdates([failing], r)).toBe(1);
  });

  it("reads the daemon's fault kind, whatever the switch says", () => {
    const r = report([{ agent: "claude", plugins: [copy("0.2.0")] }]);
    // Switched off after it failed: a runtime fault, installs still run.
    const offFailed = plugin({ recommends: [decks], fault: "isn't answering", fault_kind: "runtime", on: false });
    expect(agentSideActionable(offFailed)).toBe(true);
    expect(extensionUpdates([offFailed], r)).toBe(1);
    // A catalog fault refuses, on or off.
    for (const on of [true, false]) {
      const catalog = plugin({ recommends: [decks], fault: "needs chimaera ≥ 9", fault_kind: "catalog", on });
      expect(agentSideActionable(catalog)).toBe(false);
      expect(extensionUpdates([catalog], r)).toBe(0);
    }
    // A hold still wins over a runtime fault.
    expect(agentSideActionable(plugin({ fault: "x", fault_kind: "runtime", hold: { kind: "untrusted" } }))).toBe(false);
  });

  it("counts nothing without a report, or for a plugin not installed", () => {
    expect(extensionUpdates([p], null)).toBe(0);
    const r = report([{ agent: "claude", plugins: [copy("0.2.0")] }]);
    expect(extensionUpdates([plugin({ recommends: [decks], installed: false, source: "available" })], r)).toBe(0);
  });
});

describe("the words", () => {
  it("say the count only in the title", () => {
    expect(updatesTitle("extensions", 0)).toBe("extensions");
    expect(updatesTitle("extensions", 1)).toBe("extensions — 1 update available");
    expect(updatesTitle("extensions", 2)).toBe("extensions — 2 updates available");
  });
});
