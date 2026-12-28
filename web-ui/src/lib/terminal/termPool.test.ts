import { beforeEach, describe, expect, it, vi } from "vitest";
import terminalView from "./Terminal.svelte?raw";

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
    // The runtime holds a focus request until the terminal attaches.
    await vi.waitFor(() => expect(calls).toEqual(["focus s1", "show s1 pane"]));
  });

  it("keeps a focus request made before the runtime was preloaded", async () => {
    pool.focusTerminal("s1");
    await pool.preloadTerminalRuntime();
    pool.show("s1", host("pane"));
    expect(calls).toEqual(["focus s1", "show s1 pane"]);
  });

  it("hands the request over once when the pool initializes after the load", async () => {
    pool.disposePool();
    await pool.preloadTerminalRuntime();
    pool.focusTerminal("s1");
    expect(calls).toEqual([]);
    pool.initPool({} as import("./termPool").PoolHandlers);
    pool.show("s1", host("pane"));
    expect(calls).toEqual(["focus s1", "show s1 pane"]);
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

it("the terminal view follows the session id, not the prop's source", () => {
  const code = terminalView.slice(terminalView.indexOf("const id = $derived(sessionId);"));
  expect(code.match(/\bsessionId\b/g)).toHaveLength(1);
});
