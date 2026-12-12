import { describe, expect, it } from "vitest";
import { settingRowHidden } from "./gates";
import { defaultValue, settingDef } from "./schema";

describe("settingRowHidden", () => {
  it("hides the assistant's shortcut row while the assistant is off, never its switch", () => {
    expect(settingRowHidden("keys.mastermind", false)).toBe(true);
    expect(settingRowHidden("mastermind.enabled", false)).toBe(false);
  });

  it("keeps both rows where the assistant is on", () => {
    expect(settingRowHidden("keys.mastermind", true)).toBe(false);
    expect(settingRowHidden("mastermind.enabled", true)).toBe(false);
  });

  it("hides nothing else", () => {
    expect(settingRowHidden("agents.communication.enabled", false)).toBe(false);
  });
});

describe("feature switches", () => {
  it("enables managed updates on the host by default", () => {
    expect(defaultValue("agents.autoUpdate")).toBe(true);
    expect(settingDef("agents.autoUpdate")).toMatchObject({ category: "Agents", scope: "daemon" });
  });

  it("ship the assistant, open items and threads on, all read by the daemon", () => {
    expect(defaultValue("mastermind.enabled")).toBe(true);
    expect(settingDef("mastermind.enabled")?.scope).toBe("daemon");
    expect(defaultValue("agents.openItems.enabled")).toBe(true);
    expect(settingDef("agents.openItems.enabled")?.scope).toBe("daemon");
    expect(defaultValue("agents.threads.enabled")).toBe(true);
    expect(settingDef("agents.threads.enabled")?.scope).toBe("daemon");
    // A suggested thread's report starts its parent unless the user says no.
    expect(defaultValue("agents.threads.reportsWake")).toBe(true);
    expect(settingDef("agents.threads.reportsWake")?.scope).toBe("daemon");
  });

  it("drops the retired dashboard roster mode", () => {
    expect(settingDef("dashboard.roster")).toBeUndefined();
  });
});
