import { beforeEach, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ api: vi.fn() }));
vi.mock("../net/api", () => ({ api: mocks.api, ApiError: class extends Error {
  constructor(public status: number, message: string) { super(message); }
} }));
import {
  arrangeConnections, cleanVersion, connectionAuthAction, fetchConnections, fetchErrorText, loginConnection,
  shared, sourceLabel, statusShown, statusTitle, statusTone, type Connection,
} from "./connections";

beforeEach(() => { mocks.api.mockReset(); });

it("sends JSON for sign-in and callbacks, as the daemon's extractor requires", async () => {
  mocks.api.mockImplementation(async (_path: string, init: RequestInit) => {
    if (new Headers(init.headers).get("Content-Type") !== "application/json") {
      return new Response("Expected application/json", { status: 415 });
    }
    const body = JSON.parse(String(init.body));
    return body.url ? new Response(null, { status: 204 }) : Response.json({ id: "auth-one", state: "starting" });
  });
  expect((await loginConnection("ws-one", "claude", "claude.ai Docs")).id).toBe("auth-one");
  await expect(connectionAuthAction("ws-one", "auth-one", "callback", "http://localhost:1234/cb?code=one")).resolves.toBeUndefined();
});

it("keeps daemon refusals actionable", async () => {
  mocks.api.mockResolvedValue(Response.json({ error: "This connection is already being signed in." }, { status: 409 }));
  await expect(loginConnection("ws-one", "codex", "docs")).rejects.toMatchObject({ status: 409, message: "This connection is already being signed in." });
});


it("keeps future agent identities without giving them another agent's controls", async () => {
  mocks.api.mockResolvedValue(Response.json({ host: "test", agents: [
    {agent: "extension.pi", available: true, connections: [{name:"docs", kind:"mcp", status:"configured"}], errors:[]},
    {agent: "grok", available:true, actions:["manage_connections"], connections:[], errors:[]},
  ] }));
  const report = await fetchConnections("workspace", false);
  expect(report.agents[0].agent).toBe("extension.pi");
  expect(report.agents[0].actions).toBeUndefined();
  expect(report.agents[1].actions).toEqual(["manage_connections"]);
});

it("tones a status for its dot and spells out only what needs attention", () => {
  expect(["connected", "authenticated", "needs_auth", "needs_approval", "failed", "configured", "disabled", "available", "weird"].map(statusTone))
    .toEqual(["ok", "ok", "warn", "warn", "error", "quiet", "quiet", "quiet", "quiet"]);
  expect(["needs_auth", "failed", "needs_approval", "disabled", "unavailable"].every(statusShown)).toBe(true);
  expect(["connected", "configured", "available", "weird"].some(statusShown)).toBe(false);
  expect(statusTitle("configured")).toBe("Configured: listed, not confirmed live");
  expect(statusTitle("needs_auth", "claude.ai")).toBe("Setup needed in Claude");
});

it("names a source only when it adds something", () => {
  const c = (source: string): Connection => ({ name: "x", kind: "mcp", status: "connected", source, login: false });
  expect(sourceLabel(c("MCP server"))).toBeNull();
  expect(sourceLabel(c(" "))).toBeNull();
  expect(sourceLabel(c("claude.ai"))).toBe("claude.ai");
  expect(sourceLabel(c("ChatGPT"))).toBe("ChatGPT");
  expect(sourceLabel({ ...c("claude.ai"), name: "claude.ai PubMed" })).toBeNull();
});

it("orders attention, then connected, then the rest, and tails the merely available", () => {
  const c = (name: string, status: string): Connection => ({ name, kind: status === "available" ? "app" : "mcp", status, source: "", login: false });
  const { rows, tail } = arrangeConnections([
    c("a", "configured"), c("gmail", "available"), c("b", "connected"), c("c", "needs_auth"),
    c("d", "disabled"), c("e", "failed"), c("f", "connected"), c("pets", "available"),
  ]);
  expect(rows.map((r) => r.name)).toEqual(["c", "e", "b", "f", "a", "d"]);
  expect(arrangeConnections([c("off", "disabled"), c("listed", "configured")]).rows.map((r) => r.name)).toEqual(["listed", "off"]);
  expect(tail.map((r) => r.name)).toEqual(["gmail", "pets"]);
  expect(shared(tail, (r) => r.kind)).toBe("app");
  expect(shared(rows, (r) => r.kind)).toBe("mcp");
  expect(shared([...rows, ...tail], (r) => r.kind)).toBeNull();
  expect(shared([], (r: Connection) => r.kind)).toBeNull();
});

it("cleans versions and words a timeout", () => {
  expect(cleanVersion("2.1.332 (Claude Code)")).toBe("2.1.332");
  expect(cleanVersion("codex-cli 0.164.0")).toBe("0.164.0");
  expect(cleanVersion("cursor-agent 2026.11.04-7ae6800")).toBe("2026.11.04-7ae6800");
  expect(cleanVersion("nightly")).toBe("nightly");
  expect(fetchErrorText(new DOMException("signal timed out", "TimeoutError"))).toBe("The agents didn't answer in time.");
  expect(fetchErrorText(new Error("boom"))).toBe("boom");
});
