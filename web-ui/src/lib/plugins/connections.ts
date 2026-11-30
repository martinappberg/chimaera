import { api, ApiError } from "../net/api";
import type { AgentId } from "./store";
import { probeMarks, probeQuery, type ProbeMarks } from "./probeFollow";

export interface Connection {
  name: string;
  kind: "mcp" | "app";
  status: string;
  source: string;
  login: boolean;
  /** The CLI signs this server in only from its own terminal flow (Cursor's
   *  `mcp login <name>` opens a browser itself): offered as a terminal. */
  login_terminal?: boolean;
}

export interface AgentConnections extends ProbeMarks {
  agent: AgentId;
  available: boolean;
  version?: string;
  connections: Connection[];
  errors: string[];
  notice?: string;
  actions?: string[];
}

export interface ConnectionsReport { host: string; agents: AgentConnections[] }

export const CLAUDE_CONNECTIONS_URL = "https://claude.ai/customize/connectors/yours";

export function connectionStatus(status: string, source?: string): string {
  switch (status) {
    case "connected": return "Connected";
    case "authenticated": return "Signed in";
    case "configured": return "Configured";
    case "available": return "Available to Codex";
    case "needs_auth": return source === "claude.ai" ? "Setup needed in Claude" : "Sign-in needed";
    case "needs_approval": return "Approval needed in the agent";
    case "disabled": return "Disabled";
    case "failed": return "Couldn't connect";
    case "unavailable": return "Unavailable to Codex";
    default: return "Status not confirmed";
  }
}

export function managementUrl(connection: Connection): string | null {
  if (connection.kind === "app") return "https://chatgpt.com/apps";
  if (connection.source === "claude.ai") return CLAUDE_CONNECTIONS_URL;
  return null;
}

/** The status dot's colour: `ok` works, `warn` waits on the user, `error`
 *  failed, `quiet` is listed but not confirmed live (configured, disabled,
 *  merely available, unknown). */
export type StatusTone = "ok" | "warn" | "error" | "quiet";

export function statusTone(status: string): StatusTone {
  switch (status) {
    case "connected":
    case "authenticated":
      return "ok";
    case "needs_auth":
    case "needs_approval":
      return "warn";
    case "failed":
      return "error";
    default:
      return "quiet";
  }
}

/** Whether the row spells its status out; every other status lives in the
 *  dot's tooltip. */
export function statusShown(status: string): boolean {
  return ["needs_auth", "needs_approval", "failed", "disabled", "unavailable"].includes(status);
}

/** The dot's tooltip: the status word, and what a merely listed one means. */
export function statusTitle(status: string, source?: string): string {
  const words = connectionStatus(status, source);
  return status === "configured" ? `${words}: listed, not confirmed live` : words;
}

/** The source beside the name, only when it says something: every MCP
 *  server would otherwise read "MCP server", and "claude.ai Docs" already
 *  names claude.ai. */
export function sourceLabel(connection: Connection): string | null {
  const s = connection.source.trim();
  if (s === "" || s === "MCP server") return null;
  return connection.name.toLowerCase().startsWith(s.toLowerCase()) ? null : s;
}

/** An agent's rows in reading order — waiting on the user first, then
 *  working, then listed, then switched off (stable within each) — with the merely
 *  `available` ones (Codex's ChatGPT apps) split off as a closed tail. */
export function arrangeConnections<C extends Connection>(connections: readonly C[]): { rows: C[]; tail: C[] } {
  const rank = (c: Connection): number => {
    const tone = statusTone(c.status);
    if (tone === "warn" || tone === "error") return 0;
    if (tone === "ok") return 1;
    return c.status === "disabled" || c.status === "unavailable" ? 3 : 2;
  };
  const rows = connections.filter((c) => c.status !== "available");
  const tail = connections.filter((c) => c.status === "available");
  return {
    rows: rows.map((c, i) => [c, i] as const).sort(([a, i], [b, j]) => rank(a) - rank(b) || i - j).map(([c]) => c),
    tail,
  };
}

/** One value every row shares, or null: the tail's disclosure carries a
 *  shared source or management link once instead of on every row. */
export function shared<T>(items: readonly T[], pick: (item: T) => string | null): string | null {
  if (items.length === 0) return null;
  const first = pick(items[0]);
  return items.every((item) => pick(item) === first) ? first : null;
}

/** "2.1.332 (Claude Code)" / "codex-cli 0.164.0" → the bare version; a
 *  string with no x.y.z in it is shown as the agent gave it. Shared by
 *  Connections and Agent plugins. */
export function cleanVersion(version: string): string {
  return version.match(/\d+\.\d+\.\d+[\w.+-]*/)?.[0] ?? version.trim();
}

/** A failed read in words: an abort timeout reads as the agents not
 *  answering, not as a DOMException's message. */
export function fetchErrorText(e: unknown): string {
  if (e instanceof DOMException && (e.name === "TimeoutError" || e.name === "AbortError")) {
    return "The agents didn't answer in time.";
  }
  return e instanceof Error ? e.message : String(e);
}

async function read<T>(response: Response): Promise<T> {
  const body = await response.json().catch(() => ({}));
  if (!response.ok) throw new ApiError(response.status, body.error || `Request failed (${response.status})`);
  return body as T;
}

/** With `have`, one read of a partial chain (`probeFollow.ts`). */
export async function fetchConnections(workspace: string, refresh: boolean, have?: string | null): Promise<ConnectionsReport> {
  const body = await read<ConnectionsReport>(await api(`/workspaces/${encodeURIComponent(workspace)}/connections${probeQuery(refresh, have)}`, { signal: AbortSignal.timeout(65000) }));
  return {
    host: typeof body.host === "string" ? body.host : "",
    agents: (Array.isArray(body.agents) ? body.agents : []).filter(a => typeof a.agent === "string" && /^[a-z][a-z0-9_.:-]{0,127}$/.test(a.agent)).map(a => ({
      ...a,
      pending: undefined,
      refreshing: undefined,
      seq: undefined,
      ...probeMarks(a),
      available: a.available === true,
      connections: (Array.isArray(a.connections) ? a.connections : []).filter(c => typeof c.name === "string" && (c.kind === "mcp" || c.kind === "app")),
      errors: (Array.isArray(a.errors) ? a.errors : []).filter(e => typeof e === "string"),
    })),
  };
}

export interface ConnectionAuth {
  id: string;
  agent: AgentId;
  name: string;
  state: "starting" | "awaiting_browser" | "awaiting_callback" | "verifying" | "succeeded" | "failed" | "cancelled";
  authorization_url: string | null;
  message: string | null;
}

function authPath(workspace: string, id?: string): string {
  return `/workspaces/${encodeURIComponent(workspace)}/connections/login${id ? `/${encodeURIComponent(id)}` : ""}`;
}

export async function loginConnection(workspace: string, agent: AgentId, name: string): Promise<ConnectionAuth> {
  return read<ConnectionAuth>(await api(authPath(workspace), {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ agent, name }),
    signal: AbortSignal.timeout(10000),
  }));
}

export async function connectionAuthStatus(workspace: string, id: string): Promise<ConnectionAuth> {
  return read<ConnectionAuth>(await api(authPath(workspace, id), { signal: AbortSignal.timeout(10000) }));
}

export async function connectionAuthAction(workspace: string, id: string, action: "cancel" | "check" | "callback", url?: string): Promise<void> {
  const response = await api(authPath(workspace, id) + (action === "cancel" ? "" : `/${action}`), {
    method: action === "cancel" ? "DELETE" : "POST",
    headers: { "Content-Type": "application/json" },
    body: action === "callback" ? JSON.stringify({ url }) : undefined,
    signal: AbortSignal.timeout(10000),
  });
  if (!response.ok) await read(response);
}
