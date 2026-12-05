import { describe, expect, it } from "vitest";
import { settingRowHidden } from "./gates";
import { defaultValue, settingDef } from "./schema";

describe("settingRowHidden", () => {
  it("hides the Mastermind's switch and shortcut row while the Mastermind is off", () => {
    expect(settingRowHidden("keys.mastermind", false)).toBe(true);
    expect(settingRowHidden("mastermind.enabled", false)).toBe(true);
  });

  it("keeps both rows where the Mastermind is on, so it can be switched off", () => {
    expect(settingRowHidden("keys.mastermind", true)).toBe(false);
    expect(settingRowHidden("mastermind.enabled", true)).toBe(false);
  });

  it("hides nothing else", () => {
    expect(settingRowHidden("agents.communication.enabled", false)).toBe(false);
  });
});

describe("feature switches", () => {
  it("ship the Mastermind off and open items and threads on, all read by the daemon", () => {
    expect(defaultValue("mastermind.enabled")).toBe(false);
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
