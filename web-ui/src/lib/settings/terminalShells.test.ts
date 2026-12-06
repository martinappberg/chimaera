import { describe, expect, it, vi } from "vitest";

vi.mock("../net/api", () => ({ api: vi.fn(), ApiError: class extends Error {} }));

import { CUSTOM, parseShellsReport, selectedEntry } from "./terminalShells";

const pwsh = { path: "C:/Windows/System32/WindowsPowerShell/v1.0/powershell.exe", name: "Windows PowerShell", integrated: true };
const gitBash = { path: "C:/Program Files/Git/bin/bash.exe", name: "Git Bash", integrated: true };
const cmd = { path: "C:/Windows/system32/cmd.exe", name: "Command Prompt", integrated: false };

describe("parseShellsReport", () => {
  it("reads the daemon's report, ignoring added fields", () => {
    const report = parseShellsReport({
      automatic: { ...pwsh, extra: 1 },
      shells: [pwsh, gitBash, cmd, pwsh],
      configured: { value: "C:/nope/fish.exe", shell: null },
      future: true,
    });
    expect(report).toEqual({
      automatic: pwsh,
      shells: [pwsh, gitBash, cmd],
      configured: { value: "C:/nope/fish.exe", shell: null },
    });
  });

  it("treats a missing integration flag as none and a missing name as the path", () => {
    const report = parseShellsReport({ automatic: { path: "/bin/zsh" }, shells: [{ path: "/bin/sh" }, {}] });
    expect(report?.automatic).toEqual({ path: "/bin/zsh", name: "/bin/zsh", integrated: false });
    expect(report?.shells).toHaveLength(1);
    expect(report?.configured).toBeNull();
  });

  it("refuses an answer with no automatic shell", () => {
    expect(parseShellsReport({ shells: [pwsh] })).toBeNull();
    expect(parseShellsReport(null)).toBeNull();
  });
});

describe("selectedEntry", () => {
  const shells = [pwsh, gitBash, cmd];

  it("is Automatic for an empty value", () => {
    expect(selectedEntry("", shells)).toBe("");
    expect(selectedEntry("  ", shells)).toBe("");
  });

  it("matches a Windows path without case or slash direction", () => {
    expect(selectedEntry("c:\\program files\\git\\bin\\BASH.EXE", shells)).toBe(gitBash.path);
  });

  it("keeps Unix paths case-sensitive", () => {
    const zsh = { path: "/bin/zsh", name: "zsh", integrated: true };
    expect(selectedEntry("/bin/zsh", [zsh])).toBe("/bin/zsh");
    expect(selectedEntry("/bin/ZSH", [zsh])).toBe(CUSTOM);
  });

  it("is the custom entry for anything else", () => {
    expect(selectedEntry("nu", shells)).toBe(CUSTOM);
  });
});
