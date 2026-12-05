import { describe, expect, it } from "vitest";
import { settingRowHidden } from "./gates";
import { defaultValue, settingDef } from "./schema";

describe("settingRowHidden", () => {
  it("hides the Mastermind shortcut row only while the Mastermind is off", () => {
    expect(settingRowHidden("keys.mastermind", false)).toBe(true);
    expect(settingRowHidden("keys.mastermind", true)).toBe(false);
  });

  it("never hides the switch that turns the Mastermind back on", () => {
    expect(settingRowHidden("mastermind.enabled", false)).toBe(false);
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
  });

  it("drops the retired dashboard roster mode", () => {
    expect(settingDef("dashboard.roster")).toBeUndefined();
  });
});
