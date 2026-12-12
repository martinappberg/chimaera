import { describe, expect, it } from "vitest";
import { focusRefresher, GAP_MS } from "./catalogFocus";

function rig(opts: { visible?: boolean; fail?: boolean } = {}) {
  const target = new EventTarget();
  let clock = 100_000;
  let last = -Infinity;
  let visible = opts.visible ?? true;
  const calls: number[] = [];
  const r = focusRefresher({
    target,
    visible: () => visible,
    refresh: () => {
      last = clock;
      calls.push(clock);
      return opts.fail ? Promise.reject(new Error("offline")) : Promise.resolve([]);
    },
    lastRefreshAt: () => last,
    now: () => clock,
  });
  return {
    r,
    calls,
    focus: () => target.dispatchEvent(new Event("focus")),
    advance: (ms: number) => { clock += ms; },
    setVisible: (v: boolean) => { visible = v; },
    refreshedElsewhere: () => { last = clock; },
  };
}

describe("focusRefresher", () => {
  it("does nothing until a surface watches", () => {
    const t = rig();
    t.focus();
    expect(t.calls).toHaveLength(0);
  });

  it("re-reads on focus while watched, and stops once the last watcher leaves", () => {
    const t = rig();
    const a = t.r.watch();
    const b = t.r.watch();
    t.focus();
    expect(t.calls).toHaveLength(1);
    a();
    a(); // idempotent: must not take b's count with it
    t.advance(GAP_MS);
    t.focus();
    expect(t.calls).toHaveLength(2);
    b();
    t.advance(GAP_MS);
    t.focus();
    expect(t.calls).toHaveLength(2);
  });

  it("asks at most once per gap, counting refreshes started elsewhere", () => {
    const t = rig();
    t.r.watch();
    t.focus();
    t.advance(GAP_MS - 1);
    t.focus();
    expect(t.calls).toHaveLength(1);
    t.advance(1);
    t.focus();
    expect(t.calls).toHaveLength(2);
    // Settings' own load on show just asked: a focus right after doesn't.
    t.advance(GAP_MS);
    t.refreshedElsewhere();
    t.advance(1_000);
    t.focus();
    expect(t.calls).toHaveLength(2);
  });

  it("ignores focus while the document is hidden", () => {
    const t = rig({ visible: false });
    t.r.watch();
    t.focus();
    expect(t.calls).toHaveLength(0);
    t.setVisible(true);
    t.focus();
    expect(t.calls).toHaveLength(1);
  });

  it("swallows a failed read", async () => {
    const t = rig({ fail: true });
    t.r.watch();
    t.focus();
    await Promise.resolve();
    expect(t.calls).toHaveLength(1);
  });
});
