import { afterEach, describe, expect, it, vi } from "vitest";
import { REVEAL_WAIT_MS, registerChatReveal, requestChatReveal, retryChatReveal, type ChatRevealTarget } from "./chatReveal";

const target: ChatRevealTarget = { openItem: "batch-correction", which: "first" };

afterEach(() => vi.useRealTimers());

describe("chatReveal", () => {
  it("hands a request to a mounted, shown view at once", () => {
    const seen: ChatRevealTarget[] = [];
    const off = registerChatReveal("s-a", (t) => (seen.push(t), true));
    requestChatReveal("s-a", target);
    expect(seen).toEqual([target]);
    off();
  });

  it("holds a request until a view mounts, newest request winning", () => {
    requestChatReveal("s-b", { openItem: "x", which: "latest" });
    requestChatReveal("s-b", target);
    const seen: ChatRevealTarget[] = [];
    const off = registerChatReveal("s-b", (t) => (seen.push(t), true));
    expect(seen).toEqual([target]);
    // Taken once: a later view does not get it again.
    const again: ChatRevealTarget[] = [];
    const off2 = registerChatReveal("s-b", (t) => (again.push(t), true));
    expect(again).toEqual([]);
    off();
    off2();
  });

  it("waits while the view is parked, then goes when it is shown", () => {
    let shown = false;
    const seen: ChatRevealTarget[] = [];
    const off = registerChatReveal("s-c", (t) => (shown ? (seen.push(t), true) : false));
    requestChatReveal("s-c", target);
    expect(seen).toEqual([]);
    shown = true;
    retryChatReveal("s-c");
    expect(seen).toEqual([target]);
    off();
  });

  it("drops a request no view took in time", () => {
    vi.useFakeTimers();
    requestChatReveal("s-d", target);
    vi.advanceTimersByTime(REVEAL_WAIT_MS + 1);
    const seen: ChatRevealTarget[] = [];
    const off = registerChatReveal("s-d", (t) => (seen.push(t), true));
    expect(seen).toEqual([]);
    off();
  });
});
