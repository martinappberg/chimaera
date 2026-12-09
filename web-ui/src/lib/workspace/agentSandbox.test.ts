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
  it("says nothing without a Windows row or when the row couldn't be read", () => {
    expect(modeSandboxNote("claude", null).footer).toBeNull();
    expect(modeSandboxNote("claude", null).unsandboxed.size).toBe(0);
    expect(modeSandboxNote("codex", row({ id: "codex", state: "unknown" })).footer).toBeNull();
  });

  it("marks Claude's unasked modes on Windows", () => {
    const note = modeSandboxNote("claude", row({ id: "claude", state: "not_offered" }));
    expect([...note.unsandboxed].sort()).toEqual(["auto", "bypassPermissions", "dontAsk"]);
    expect(note.unsandboxed.has("default")).toBe(false);
    expect(note.footer).toMatch(/without a sandbox/);
    expect(note.offerSetup).toBe(false);
  });

  it("adds Auto review to Codex's unsandboxed modes until the sandbox is set up", () => {
    const setup = { mode: "elevated", admin: true, running: false, error: null, finishedAtMs: null };
    const missing = modeSandboxNote("codex", row({ id: "codex", state: "not_set_up", setup }));
    expect([...missing.unsandboxed].sort()).toEqual(["auto-review", "full-access"]);
    expect(missing.offerSetup).toBe(true);
    expect(missing.footer).toMatch(/isn't set up/);

    const on = modeSandboxNote("codex", row({ id: "codex", state: "on", backend: "elevated" }));
    expect([...on.unsandboxed]).toEqual(["full-access"]);
    expect(on.footer).toBeNull();

    const unelevated = modeSandboxNote("codex", row({ id: "codex", state: "on", backend: "unelevated", warning: "w", setup }));
    expect(unelevated.footer).toMatch(/non-admin/);
    expect(unelevated.offerSetup).toBe(true);
  });

  it("says agy has no sandbox only where Windows lacks it", () => {
    expect(modeSandboxNote("agy", row({ id: "agy", state: "unavailable" })).footer).toMatch(/this Windows version/);
    expect(modeSandboxNote("agy", row({ id: "agy", state: "on" })).footer).toBeNull();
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
