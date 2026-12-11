import { describe, expect, it } from "vitest";
import { PANEL_DEFAULT, STAGE_MIN, panelOverlays } from "./mastermindPanelState.svelte";

describe("panelOverlays", () => {
  it("docks the panel while the panes keep their minimum beside it", () => {
    expect(panelOverlays(STAGE_MIN + PANEL_DEFAULT, PANEL_DEFAULT)).toBe(false);
    expect(panelOverlays(1920, 640)).toBe(false);
  });

  it("overlays it in a window too narrow for both", () => {
    expect(panelOverlays(STAGE_MIN + PANEL_DEFAULT - 1, PANEL_DEFAULT)).toBe(true);
    expect(panelOverlays(838, PANEL_DEFAULT)).toBe(true);
  });

  it("docks it before the window has been measured", () => {
    expect(panelOverlays(0, PANEL_DEFAULT)).toBe(false);
  });
});
