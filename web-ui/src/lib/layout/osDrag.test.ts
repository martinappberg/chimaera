import { describe, expect, it } from "vitest";
import { createOsDragTracker, OS_DRAG_STALE_MS, type OsDragTimers } from "./osDrag";

/** A manual clock: `advance` fires due timers in order. */
function fakeTimers(): OsDragTimers & { advance(ms: number): void; pending(): number } {
  let now = 0;
  let seq = 0;
  const due = new Map<number, { at: number; fn: () => void }>();
  return {
    now: () => now,
    set(fn, ms) {
      seq += 1;
      due.set(seq, { at: now + ms, fn });
      return seq;
    },
    clear(h) {
      due.delete(h as number);
    },
    advance(ms) {
      const until = now + ms;
      for (;;) {
        const next = [...due.entries()].sort((a, b) => a[1].at - b[1].at)[0];
        if (next === undefined || next[1].at > until) break;
        due.delete(next[0]);
        now = next[1].at;
        next[1].fn();
      }
      now = until;
    },
    pending: () => due.size,
  };
}

function setup() {
  const t = fakeTimers();
  let ends = 0;
  const drag = createOsDragTracker(() => (ends += 1), t);
  return { t, drag, ends: () => ends };
}

describe("OS file drag lifetime", () => {
  it("ends on the balanced leave, not on child enter/leave churn", () => {
    const { t, drag, ends } = setup();
    drag.enter(); // window
    drag.over();
    drag.enter(); // child: enter(new) fires before leave(old)
    drag.leave();
    drag.over();
    expect(ends()).toBe(0);
    drag.leave(); // pointer left the window
    expect(ends()).toBe(1);
    expect(drag.active).toBe(false);
    expect(t.pending()).toBe(0);
  });

  it("ends a drag the browser never closes (no leave, no drop)", () => {
    const { t, drag, ends } = setup();
    drag.enter();
    drag.over();
    t.advance(OS_DRAG_STALE_MS - 1);
    expect(ends()).toBe(0);
    t.advance(1);
    expect(ends()).toBe(1);
    expect(t.pending()).toBe(0);
  });

  it("keeps a live drag up while dragover keeps arriving", () => {
    const { t, drag, ends } = setup();
    drag.enter();
    for (let i = 0; i < 20; i++) {
      drag.over();
      t.advance(550); // the spec's longest still-pointer gap
    }
    expect(ends()).toBe(0);
    expect(drag.active).toBe(true);
    t.advance(OS_DRAG_STALE_MS);
    expect(ends()).toBe(1);
  });

  it("heals a depth left high by an entered node removed mid-drag", () => {
    const { t, drag, ends } = setup();
    drag.enter(); // body
    drag.enter(); // a node that is then removed: its leave never comes
    drag.over();
    drag.leave(); // the real leave out of the window
    expect(ends()).toBe(0);
    t.advance(OS_DRAG_STALE_MS);
    expect(ends()).toBe(1);
    // The next drag starts clean and its own leave ends it at once.
    drag.enter();
    drag.over();
    drag.leave();
    expect(ends()).toBe(2);
  });

  it("re-seats the depth when dragover outlives a watchdog reset", () => {
    const { t, drag, ends } = setup();
    drag.enter();
    drag.over();
    t.advance(OS_DRAG_STALE_MS); // an engine that paused dragover
    expect(ends()).toBe(1);
    drag.over(); // the drag was alive after all
    drag.enter(); // crossing children: enter(new), leave(old)
    drag.leave();
    expect(ends()).toBe(1);
    drag.leave();
    expect(ends()).toBe(2);
  });

  it("end() resets at once and fires once; stray leaves are ignored", () => {
    const { t, drag, ends } = setup();
    drag.enter();
    drag.over();
    drag.end();
    drag.end();
    drag.leave();
    expect(ends()).toBe(1);
    expect(t.pending()).toBe(0);
  });
});
