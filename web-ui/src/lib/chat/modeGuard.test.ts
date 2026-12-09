import { describe, expect, it, beforeEach } from "vitest";
import {
  ACP_BYPASS_MODE,
  hasConfirmedNoPrompt,
  isLaunchBypassMode,
  isNoPromptMode,
  markConfirmedNoPrompt,
  nextCycledMode,
  noPromptWarning,
  resetConfirmedNoPromptForTest,
} from "./modeGuard";

describe("modeGuard", () => {
  beforeEach(() => {
    resetConfirmedNoPromptForTest();
  });

  it("recognizes every agent's no-prompt mode id", () => {
    for (const id of ["full-access", "bypassPermissions", "always-approve", ACP_BYPASS_MODE]) {
      expect(isNoPromptMode(id)).toBe(true);
    }
    for (const id of ["default", "acceptEdits", "accept-edits", "auto", "plan", "ask", "agent", null, undefined]) {
      expect(isNoPromptMode(id)).toBe(false);
    }
    expect(isLaunchBypassMode(ACP_BYPASS_MODE)).toBe(true);
    expect(isLaunchBypassMode("bypassPermissions")).toBe(false);
  });

  it("Shift+Tab cycling skips Full access and exits out of it cleanly", () => {
    const modes = [
      { id: "default" },
      { id: "accept-edits" },
      { id: "auto" },
      { id: "plan" },
      { id: ACP_BYPASS_MODE },
    ];
    expect(nextCycledMode(modes, "default")).toBe("accept-edits");
    expect(nextCycledMode(modes, "plan")).toBe("default");
    expect(nextCycledMode(modes, ACP_BYPASS_MODE)).toBe("default");
    expect(nextCycledMode([{ id: ACP_BYPASS_MODE }], ACP_BYPASS_MODE)).toBeNull();
  });

  it("remembers first-pick confirmation per agent kind", () => {
    expect(hasConfirmedNoPrompt("agy")).toBe(false);
    markConfirmedNoPrompt("agy");
    expect(hasConfirmedNoPrompt("agy")).toBe(true);
    expect(hasConfirmedNoPrompt("claude")).toBe(false);
  });

  it("describes relaunch behavior only for launch-gated ACP bypass", () => {
    const agyIdle = noPromptWarning("Antigravity", ACP_BYPASS_MODE, false);
    expect(agyIdle.body).toContain("relaunch in place");
    expect(agyIdle.body).toContain("never saved as the default");

    const agyBusy = noPromptWarning("Antigravity", ACP_BYPASS_MODE, true);
    expect(agyBusy.body).toContain("once the current turn ends");

    const claude = noPromptWarning("Claude Code", "bypassPermissions", false);
    expect(claude.body).not.toContain("relaunch");
    expect(claude.body).toContain("without asking for permission");
  });
});
