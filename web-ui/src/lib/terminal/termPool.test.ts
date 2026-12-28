import { beforeEach, describe, expect, it, vi } from "vitest";

const calls: string[] = [];
vi.mock("./termPoolRuntime", () => ({
  initPool: () => {},
  setDragging: () => {},
  show: (id: string, host: { name: string }) => calls.push(`show ${id} ${host.name}`),
  release: (id: string, host: { name: string }) => calls.push(`release ${id} ${host.name}`),
  focusTerminal: (id: string) => calls.push(`focus ${id}`),
}));

const host = (name: string) => ({ name }) as unknown as HTMLElement;

describe("terminal pool facade", () => {
  let pool: typeof import("./termPool");

  beforeEach(async () => {
    vi.resetModules();
    calls.length = 0;
    pool = await import("./termPool");
    pool.initPool({} as import("./termPool").PoolHandlers);
  });

  it("parks and re-attaches before it focuses, so the focus survives", async () => {
    const pane = host("pane");
    await pool.preloadTerminalRuntime();
    pool.show("s1", pane);
    calls.length = 0;

    pool.release("s1", pane);
    pool.show("s1", pane);
    pool.focusTerminal("s1");
    await Promise.resolve();

    expect(calls).toEqual(["release s1 pane", "show s1 pane", "focus s1"]);
  });

  it("focuses a terminal shown while the runtime loads, once it is attached", async () => {
    pool.show("s1", host("pane"));
    pool.focusTerminal("s1");
    expect(calls).toEqual([]);
    await vi.waitFor(() => expect(calls).toEqual(["show s1 pane", "focus s1"]));
  });

  it("keeps a view that was released and shown again while the runtime loads", async () => {
    const pane = host("pane");
    pool.show("s1", pane);
    pool.release("s1", pane);
    pool.show("s1", pane);
    await vi.waitFor(() => expect(calls).toContain("show s1 pane"));
    expect(calls).not.toContain("release s1 pane");
  });
});
