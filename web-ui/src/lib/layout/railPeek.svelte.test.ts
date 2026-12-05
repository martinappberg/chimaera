import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PEEK_CLOSE_MS, PEEK_OPEN_MS, RailPeek } from "./railPeek.svelte";

interface Rig {
  peek: RailPeek;
  state: { available: boolean; hovered: boolean; held: boolean; closes: number };
}

function rig(): Rig {
  const state = { available: true, hovered: false, held: false, closes: 0 };
  const peek = new RailPeek({
    available: () => state.available,
    hovered: () => state.hovered,
    held: () => state.held,
    onClose: () => {
      state.closes += 1;
    },
  });
  return { peek, state };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("RailPeek", () => {
  it("opens after the hover delay, not before", () => {
    const { peek } = rig();
    peek.triggerEnter("mouse");
    vi.advanceTimersByTime(PEEK_OPEN_MS - 1);
    expect(peek.open).toBe(false);
    vi.advanceTimersByTime(1);
    expect(peek.open).toBe(true);
    expect(peek.used).toBe(true);
  });

  it("opens nothing for a pointer that only crosses the name", () => {
    const { peek } = rig();
    peek.triggerEnter("mouse");
    vi.advanceTimersByTime(PEEK_OPEN_MS - 20);
    peek.triggerLeave("mouse");
    vi.advanceTimersByTime(PEEK_OPEN_MS + PEEK_CLOSE_MS);
    expect(peek.open).toBe(false);
    expect(peek.used).toBe(false);
  });

  it("does not open on a touch hover, but a press shows it", () => {
    const { peek } = rig();
    peek.triggerEnter("touch");
    vi.advanceTimersByTime(PEEK_OPEN_MS * 2);
    expect(peek.open).toBe(false);
    peek.show();
    expect(peek.open).toBe(true);
  });

  it("stays open while the pointer crosses from the name to the rail", () => {
    const { peek } = rig();
    peek.show();
    peek.triggerLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS - 10);
    peek.railEnter();
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 2);
    expect(peek.open).toBe(true);
  });

  it("stays when the rail's enter lands before the name's leave", () => {
    const { peek } = rig();
    peek.triggerEnter("mouse");
    vi.advanceTimersByTime(PEEK_OPEN_MS);
    peek.railEnter();
    peek.triggerLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 2);
    expect(peek.open).toBe(true);
  });

  it("closes once the pointer has left the rail for the grace", () => {
    const { peek } = rig();
    peek.show();
    peek.railEnter();
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS - 1);
    expect(peek.open).toBe(true);
    vi.advanceTimersByTime(1);
    expect(peek.open).toBe(false);
  });

  it("waits out a hold, then closes when it ends", () => {
    const { peek, state } = rig();
    peek.show();
    peek.railEnter();
    state.held = true;
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 3);
    expect(peek.open).toBe(true);
    state.held = false;
    peek.settle();
    vi.advanceTimersByTime(PEEK_CLOSE_MS);
    expect(peek.open).toBe(false);
  });

  it("finds a hold that ended without saying so (a dialog closing)", () => {
    const { peek, state } = rig();
    peek.show();
    peek.railEnter();
    state.held = true;
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 4);
    expect(peek.open).toBe(true);
    state.held = false;
    vi.advanceTimersByTime(PEEK_CLOSE_MS);
    expect(peek.open).toBe(false);
    // Nothing left ticking once it is closed.
    expect(vi.getTimerCount()).toBe(0);
  });

  it("stays when a hold ends with the pointer still over the rail", () => {
    const { peek, state } = rig();
    peek.show();
    peek.railEnter();
    state.held = true;
    // The pointer moved onto a menu drawn over the rail: a leave, by events.
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS);
    state.held = false;
    state.hovered = true;
    peek.settle();
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 2);
    expect(peek.open).toBe(true);
  });

  it("ignores settle while the pointer is inside", () => {
    const { peek } = rig();
    peek.show();
    peek.railEnter();
    peek.settle();
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 2);
    expect(peek.open).toBe(true);
  });

  it("closes at once on close(), and a pending hover does not reopen it", () => {
    const { peek } = rig();
    peek.show();
    peek.close();
    expect(peek.open).toBe(false);
    peek.triggerEnter("mouse");
    peek.close();
    vi.advanceTimersByTime(PEEK_OPEN_MS * 2);
    expect(peek.open).toBe(false);
  });

  it("never opens where there is no rail to peek", () => {
    const { peek, state } = rig();
    state.available = false;
    peek.triggerEnter("mouse");
    vi.advanceTimersByTime(PEEK_OPEN_MS * 2);
    peek.show();
    expect(peek.open).toBe(false);
  });

  it("a touch lifting inside the peek does not close it", () => {
    const { peek } = rig();
    peek.show();
    peek.triggerLeave("touch");
    peek.railEnter();
    peek.railLeave("touch");
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 3);
    expect(peek.open).toBe(true);
  });

  it("forgets it was used on reset", () => {
    const { peek } = rig();
    peek.show();
    peek.reset();
    expect(peek.open).toBe(false);
    expect(peek.used).toBe(false);
  });

  it("announces every close once, by call or by the leave timer, and never a dock", () => {
    const { peek, state } = rig();
    peek.close();
    expect(state.closes).toBe(0);
    peek.show();
    peek.close();
    peek.close();
    expect(state.closes).toBe(1);
    peek.show();
    peek.railEnter();
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS);
    expect(state.closes).toBe(2);
    peek.show();
    peek.reset();
    expect(state.closes).toBe(2);
  });

  it("a rail enter does not open a closed peek", () => {
    const { peek } = rig();
    peek.railEnter();
    peek.railLeave("mouse");
    vi.advanceTimersByTime(PEEK_CLOSE_MS * 2);
    expect(peek.open).toBe(false);
  });
});
