import { describe, expect, it } from "vitest";
import { PLUGIN_ICONS, pluginIcon, UNKNOWN_ICON } from "./icons";

describe("the icons a plugin can name", () => {
  it("draws a chip and a rack for cpu and server", () => {
    expect(pluginIcon("cpu")).toBe(PLUGIN_ICONS.cpu);
    expect(pluginIcon("server")).toBe(PLUGIN_ICONS.server);
    expect(pluginIcon("cpu")?.length).toBe(10);
    expect(pluginIcon("server")?.length).toBe(4);
  });

  it("keeps every earlier name (names are added, never renamed)", () => {
    for (const name of [
      "check", "x", "alert", "info", "clock", "file", "folder", "play", "stop", "refresh", "download",
      "external", "grid", "list", "book", "bolt", "settings", "search", "plus", "slides",
    ]) {
      expect(pluginIcon(name), name).not.toBeNull();
    }
  });

  it("knows no name outside the set, nor an inherited one", () => {
    expect(pluginIcon("rocket")).toBeNull();
    expect(pluginIcon("toString")).toBeNull();
    expect(pluginIcon(3)).toBeNull();
    expect(UNKNOWN_ICON.length).toBe(1);
  });

  it("is plain path data on the 24-unit box", () => {
    for (const [name, paths] of Object.entries(PLUGIN_ICONS)) {
      for (const d of paths) expect(d, name).toMatch(/^M[0-9 .\-a-zA-Z]+$/);
    }
  });
});
