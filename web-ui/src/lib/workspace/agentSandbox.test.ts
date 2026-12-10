import { describe, expect, it } from "vitest";
import { codexChatNotice, modeSandboxNote, parseSandboxReport, sandboxFor, setupRunning, type AgentSandbox } from "./agentSandbox";

// What a Windows daemon answered on Windows Server 2025 (PROTOCOL.md Pass 82).
const WINDOWS = {
  os: "windows",
  os_name: "Windows Server 2025 Datacenter",
  os_build: "26100.7462",
  agents: [
    { id: "claude", state: "not_offered", text: "Claude Code runs commands without a sandbox on native Windows." },
    {
      id: "codex",
      state: "not_set_up",
      text: "Not set up.",
      setup: { mode: "elevated", admin: true, running: false, error: null, finished_at_ms: null },
    },
    { id: "agy", state: "unavailable", text: "Needs Windows 11." },
    { id: "cursor", state: "not_offered", text: "No sandbox." },
  ],
};

function row(over: Partial<AgentSandbox> & { id: string }): AgentSandbox {
  return { state: "on", text: "", backend: null, warning: null, setup: null, ...over };
}

describe("parseSandboxReport", () => {
  it("reads a Windows report", () => {
    const r = parseSandboxReport(WINDOWS);
    expect(r.os).toBe("windows");
    expect(r.osName).toBe("Windows Server 2025 Datacenter");
    expect(r.agents.map((a) => a.id)).toEqual(["claude", "codex", "agy", "cursor"]);
    const codex = sandboxFor(r, "codex")!;
    expect(codex.state).toBe("not_set_up");
    expect(codex.setup).toEqual({ mode: "elevated", admin: true, running: false, error: null, finishedAtMs: null });
    expect(sandboxFor(r, "claude")!.setup).toBeNull();
    expect(setupRunning(r)).toBe(false);
  });

  it("keeps a non-Windows report empty and tolerates new fields and states", () => {
    expect(parseSandboxReport({ os: "macos", agents: [] }).agents).toEqual([]);
    const r = parseSandboxReport({ os: "windows", extra: 1, agents: [{ id: "codex", state: "brand_new", text: "x", more: true }, { state: "on" }] });
    expect(r.agents).toHaveLength(1);
    expect(r.agents[0].state).toBe("unknown");
    expect(parseSandboxReport(null).agents).toEqual([]);
  });
});

describe("modeSandboxNote", () => {
  /** Every mode id any agent offers, no-prompt ones included. */
  const MODES = [
    "default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions",
    "read-only", "auto-review", "full-access", "bypass-permissions", "always-approve", "ask",
  ];
  const marked = (n: ReturnType<typeof modeSandboxNote>) => MODES.filter((m) => n.unsandboxed(m)).sort();

  it("says nothing off a Windows daemon, whatever the row", () => {
    for (const agent of ["claude", "codex", "cursor", "agy", "grok"]) {
      const n = modeSandboxNote(agent, null, false);
      expect(n.footer).toBeNull();
      expect(marked(n)).toEqual([]);
    }
    expect(marked(modeSandboxNote("codex", row({ id: "codex", state: "not_set_up" }), false))).toEqual([]);
  });

  it("marks only no-prompt modes, with no footer, where the row couldn't be read", () => {
    const n = modeSandboxNote("codex", row({ id: "codex", state: "unknown" }), true);
    expect(n.footer).toBeNull();
    expect(marked(n)).toEqual(["always-approve", "bypass-permissions", "bypassPermissions", "full-access"]);
  });

  it("marks Claude's unasked modes on Windows", () => {
    const note = modeSandboxNote("claude", row({ id: "claude", state: "not_offered" }), true);
    expect(note.unsandboxed("auto")).toBe(true);
    expect(note.unsandboxed("dontAsk")).toBe(true);
    expect(note.unsandboxed("bypassPermissions")).toBe(true);
    expect(note.unsandboxed("default")).toBe(false);
    expect(note.unsandboxed("plan")).toBe(false);
    expect(note.footer).toMatch(/without a sandbox/);
    expect(note.offerSetup).toBe(false);
  });

  it("adds Auto review to Codex's unsandboxed modes until the sandbox is set up", () => {
    const setup = { mode: "elevated", admin: true, running: false, error: null, finishedAtMs: null };
    const missing = modeSandboxNote("codex", row({ id: "codex", state: "not_set_up", setup }), true);
    expect(missing.unsandboxed("auto-review")).toBe(true);
    expect(missing.unsandboxed("full-access")).toBe(true);
    expect(missing.unsandboxed("read-only")).toBe(false);
    expect(missing.offerSetup).toBe(true);
    expect(missing.footer).toMatch(/isn't set up/);

    const on = modeSandboxNote("codex", row({ id: "codex", state: "on", backend: "elevated" }), true);
    expect(marked(on)).toEqual(["full-access"]);
    expect(on.footer).toBeNull();

    const unelevated = modeSandboxNote("codex", row({ id: "codex", state: "on", backend: "unelevated", warning: "w", setup }), true);
    expect(unelevated.footer).toMatch(/non-admin/);
    expect(unelevated.offerSetup).toBe(true);
  });

  it("marks Cursor's Full access, which runs commands unasked and unsandboxed", () => {
    const n = modeSandboxNote("cursor", row({ id: "cursor", state: "not_offered" }), true);
    expect(n.unsandboxed("bypass-permissions")).toBe(true);
    expect(n.unsandboxed("default")).toBe(false);
    expect(n.footer).toMatch(/Cursor runs commands without a sandbox/);
  });

  it("marks agy's Full access only where Windows lacks its sandbox", () => {
    const off = modeSandboxNote("agy", row({ id: "agy", state: "unavailable" }), true);
    expect(off.footer).toMatch(/this Windows version/);
    expect(off.unsandboxed("bypass-permissions")).toBe(true);
    expect(off.unsandboxed("default")).toBe(false);
    const on = modeSandboxNote("agy", row({ id: "agy", state: "on" }), true);
    expect(on.footer).toBeNull();
    expect(marked(on)).toEqual([]);
  });

  it("marks Grok's Always approve though the daemon has no row for it", () => {
    const n = modeSandboxNote("grok", null, true);
    expect(n.unsandboxed("always-approve")).toBe(true);
    expect(n.unsandboxed("default")).toBe(false);
    expect(n.footer).toBeNull();
  });
});

describe("codexChatNotice", () => {
  const setup = { mode: "elevated", admin: true, running: false, error: null, finishedAtMs: null };
  it("speaks only where Codex has a setup to offer", () => {
    expect(codexChatNotice(null)).toBeNull();
    expect(codexChatNotice(row({ id: "codex", state: "on", backend: "elevated" }))).toBeNull();
    expect(codexChatNotice(row({ id: "codex", state: "not_set_up", setup }))).toMatch(/without a sandbox/);
    expect(codexChatNotice(row({ id: "codex", state: "not_set_up", setup: { ...setup, running: true } }))).toMatch(/Setting up/);
    expect(codexChatNotice(row({ id: "codex", state: "on", warning: "w", setup }))).toMatch(/non-admin/);
  });
});
