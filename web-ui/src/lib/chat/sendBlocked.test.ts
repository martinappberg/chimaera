import { describe, expect, it } from "vitest";
import { chatSendBlocked } from "./sendBlocked";

const live = { exited: null, degraded: false, fatalError: null, initialized: true };

describe("chatSendBlocked", () => {
  it("lets a live chat, and one still starting, take a message", () => {
    expect(chatSendBlocked(live)).toBe(false);
    expect(chatSendBlocked({ ...live, initialized: false })).toBe(false);
  });

  it("blocks read-only, ended, degraded, failed, and signed-out-while-starting chats", () => {
    expect(chatSendBlocked(live, { readOnly: true })).toBe(true);
    expect(chatSendBlocked({ ...live, exited: { status: 0 } })).toBe(true);
    expect(chatSendBlocked({ ...live, degraded: true })).toBe(true);
    expect(chatSendBlocked({ ...live, fatalError: "boom" })).toBe(true);
    expect(chatSendBlocked({ ...live, initialized: false }, { signInNeeded: true })).toBe(true);
    // Signed out per the catalog but already running: the verdict may be stale.
    expect(chatSendBlocked(live, { signInNeeded: true })).toBe(false);
  });
});
