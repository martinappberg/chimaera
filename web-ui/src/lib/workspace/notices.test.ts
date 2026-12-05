import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Importing the real store applies the theme to `document` at load; every
// notification setting defaults on, which is all these cases need.
vi.mock("../settings/store.svelte", () => ({ getSetting: () => true }));

import { deliverBrowserNotices, type Notice, type NoticeContext } from "./notices";

const posted: string[] = [];
const silent: boolean[] = [];

class FakeNotification {
  static permission = "granted";
  onclick: (() => void) | null = null;
  onclose: (() => void) | null = null;
  constructor(title: string, options?: NotificationOptions) {
    posted.push(title);
    silent.push(options?.silent ?? false);
  }
  close(): void {}
}

function notice(id: number, session: string, workspace: string | null): Notice {
  return {
    id,
    kind: "done",
    blocking: false,
    session_id: session,
    workspace_id: workspace,
    workspace: null,
    agent: null,
    name: session,
    title: `${session} finished`,
    subtitle: "",
    body: "",
    quiet: false,
    at_ms: 0,
    age_ms: 0,
  };
}

function tab(over: Partial<NoticeContext>): NoticeContext {
  return { visible: [], workspaceId: null, onClick: () => {}, ...over };
}

/** Deliver one notice and let the sibling-claim wait elapse. */
async function deliver(n: Notice, ctx: NoticeContext): Promise<string[]> {
  posted.length = 0;
  silent.length = 0;
  deliverBrowserNotices([n], ctx);
  await vi.advanceTimersByTimeAsync(1000);
  return [...posted];
}

type LockCallback = (lock: { name: string } | null) => Promise<unknown>;

/** Web Locks as tabs of one origin share them: one holder per name, a
 *  queue behind it, and `ifAvailable` answering null while it is held. */
class FakeLocks {
  private held = new Set<string>();
  private tails = new Map<string, Promise<unknown>>();
  request(name: string, a: object | LockCallback, b?: LockCallback): Promise<unknown> {
    const cb = (typeof a === "function" ? a : b) as LockCallback;
    const opts = (typeof a === "function" ? {} : a) as { ifAvailable?: boolean };
    if (opts.ifAvailable && this.held.has(name)) return Promise.resolve().then(() => cb(null));
    this.held.add(name);
    const run = (this.tails.get(name) ?? Promise.resolve()).then(async () => {
      try {
        return await cb({ name });
      } finally {
        this.held.delete(name);
      }
    });
    this.tails.set(
      name,
      run.catch(() => {}),
    );
    return run;
  }
}

/** A Web Audio stand-in that plays: records each sound started. */
const played: string[] = [];
class FakeAudioContext {
  state = "suspended";
  destination = {};
  async resume(): Promise<void> {
    this.state = "running";
  }
  async decodeAudioData(bytes: ArrayBuffer): Promise<object> {
    return { bytes };
  }
  createBufferSource() {
    return {
      buffer: null as unknown,
      onended: null as (() => void) | null,
      connect: () => {},
      start: () => played.push("sound"),
    };
  }
  async close(): Promise<void> {}
}

describe("deliverBrowserNotices", () => {
  let focused = true;

  beforeEach(() => {
    vi.useFakeTimers();
    focused = true;
    vi.stubGlobal("Notification", FakeNotification);
    vi.stubGlobal("window", { isSecureContext: true });
    vi.stubGlobal("document", {
      visibilityState: "visible",
      hasFocus: () => focused,
    });
    vi.stubGlobal("location", { host: "127.0.0.1:1", href: "http://127.0.0.1:1/" });
    // No Web Locks and no Web Audio unless a case adds them.
    vi.stubGlobal("navigator", {});
    played.length = 0;
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("stays quiet about any session of the focused workspace tab, on screen or not", async () => {
    const ctx = tab({ workspaceId: "ws1", visible: ["shown"] });
    expect(await deliver(notice(1, "shown", "ws1"), ctx)).toEqual([]);
    expect(await deliver(notice(2, "in-another-tab", "ws1"), ctx)).toEqual([]);
  });

  it("alerts about another workspace while this tab is focused", async () => {
    const ctx = tab({ workspaceId: "ws1", visible: ["shown"] });
    expect(await deliver(notice(3, "elsewhere", "ws2"), ctx)).toEqual(["elsewhere finished"]);
  });

  it("alerts when the tab is not focused, whatever it shows", async () => {
    focused = false;
    const ctx = tab({ workspaceId: "ws1", visible: ["shown"] });
    expect(await deliver(notice(4, "shown", "ws1"), ctx)).toEqual(["shown finished"]);
    expect(await deliver(notice(5, "in-another-tab", "ws1"), ctx)).toEqual(["in-another-tab finished"]);
  });

  it("covers only what a torn-off pane shows", async () => {
    const ctx = tab({ workspaceId: null, visible: ["pane"] });
    expect(await deliver(notice(6, "pane", "ws1"), ctx)).toEqual([]);
    expect(await deliver(notice(7, "in-the-main-window", "ws1"), ctx)).toEqual([
      "in-the-main-window finished",
    ]);
  });

  it("posts an interim turn end silently, and a real one with sound", async () => {
    focused = false;
    const ctx = tab({ workspaceId: "ws1" });
    expect(await deliver({ ...notice(8, "bg", "ws1"), quiet: true }, ctx)).toEqual(["bg finished"]);
    expect(silent).toEqual([true]);
    // No Web Audio here: the system's notification sound plays instead.
    expect(await deliver(notice(9, "bg", "ws1"), ctx)).toEqual(["bg finished"]);
    expect(silent).toEqual([false]);
  });

  it("plays its own sound and posts silently when it holds the notice's lock", async () => {
    focused = false;
    vi.stubGlobal("navigator", { locks: new FakeLocks(), userActivation: { hasBeenActive: true } });
    vi.stubGlobal("AudioContext", FakeAudioContext);
    vi.stubGlobal("fetch", async () => ({ ok: true, arrayBuffer: async () => new ArrayBuffer(8) }));
    expect(await deliver(notice(10, "s", "ws1"), tab({ workspaceId: "ws1" }))).toEqual(["s finished"]);
    expect(played).toEqual(["sound"]);
    expect(silent).toEqual([true]);
  });

  it("posts with the system sound when it holds the lock but may not play audio", async () => {
    focused = false;
    vi.stubGlobal("navigator", { locks: new FakeLocks(), userActivation: { hasBeenActive: false } });
    vi.stubGlobal("AudioContext", FakeAudioContext);
    expect(await deliver(notice(11, "s", "ws1"), tab({ workspaceId: "ws1" }))).toEqual(["s finished"]);
    expect(played).toEqual([]);
    expect(silent).toEqual([false]);
  });

  it("waits for the sibling that sounds a notice, then posts silently", async () => {
    focused = false;
    const locks = new FakeLocks();
    vi.stubGlobal("navigator", { locks, userActivation: { hasBeenActive: true } });
    vi.stubGlobal("AudioContext", FakeAudioContext);
    // A sibling tab is sounding notice 12.
    let release = () => {};
    void locks.request("chimaera-notice-sound:127.0.0.1:1:12", () => new Promise<void>((r) => (release = r)));
    expect(await deliver(notice(12, "s", "ws1"), tab({ workspaceId: "ws1" }))).toEqual([]);
    release();
    await vi.advanceTimersByTimeAsync(0);
    expect(posted).toEqual(["s finished"]);
    expect(silent).toEqual([true]);
    expect(played).toEqual([]);
  });
});
