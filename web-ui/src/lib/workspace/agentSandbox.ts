/**
 * Each agent's command sandbox on the host this window's daemon runs on
 * (`GET /api/v1/agents/sandbox`), and Codex's own administrator setup
 * (`POST /api/v1/agents/codex/sandbox/setup`). Only a Windows daemon reports
 * agents: elsewhere the sandboxes are built in and nothing is shown.
 *
 * Read by Settings → Agents (a line per card, the Set up button), the
 * chat's mode picker (which modes run commands without a sandbox) and a
 * Codex chat's one-line notice. One report per window, kept in a store; the
 * daemon caches Codex's answer for a minute.
 */
import { writable, get } from "svelte/store";
import { api } from "../net/api";

export type SandboxState = "on" | "not_set_up" | "unavailable" | "not_offered" | "unknown";

export interface SandboxSetup {
  /** Codex's setup mode (`elevated`). */
  mode: string;
  /** Windows asks for administrator permission. */
  admin: boolean;
  running: boolean;
  /** The last setup's failure, in Codex's words. */
  error: string | null;
  finishedAtMs: number | null;
}

export interface AgentSandbox {
  id: string;
  state: SandboxState;
  /** What it means for this agent, in a sentence or two. */
  text: string;
  /** Codex's backend word (`elevated`, `unelevated`, `mxc`) or agy's. */
  backend: string | null;
  /** On, but with a catch worth fixing (Codex's non-admin sandbox). */
  warning: string | null;
  /** Present where the app can run the agent's own setup. */
  setup: SandboxSetup | null;
}

export interface SandboxReport {
  os: string;
  osName: string | null;
  osBuild: string | null;
  agents: AgentSandbox[];
}

const STATES: ReadonlySet<string> = new Set(["on", "not_set_up", "unavailable", "not_offered", "unknown"]);

function str(v: unknown): string | null {
  return typeof v === "string" ? v : null;
}

/** The daemon's answer, tolerant of fields it may add later. */
export function parseSandboxReport(body: unknown): SandboxReport {
  const b = (body ?? {}) as Record<string, unknown>;
  const rows = Array.isArray(b.agents) ? b.agents : [];
  const agents: AgentSandbox[] = [];
  for (const raw of rows) {
    const r = (raw ?? {}) as Record<string, unknown>;
    const id = str(r.id);
    if (id === null) continue;
    const s = (r.setup ?? null) as Record<string, unknown> | null;
    agents.push({
      id,
      state: (STATES.has(String(r.state)) ? r.state : "unknown") as SandboxState,
      text: str(r.text) ?? "",
      backend: str(r.backend),
      warning: str(r.warning),
      setup:
        s && typeof s === "object"
          ? {
              mode: str(s.mode) ?? "elevated",
              admin: s.admin === true,
              running: s.running === true,
              error: str(s.error),
              finishedAtMs: typeof s.finished_at_ms === "number" ? s.finished_at_ms : null,
            }
          : null,
    });
  }
  return { os: str(b.os) ?? "", osName: str(b.os_name), osBuild: str(b.os_build), agents };
}

/** The last report this window read (null before the first). */
export const agentSandbox = writable<SandboxReport | null>(null);

let inflight: Promise<SandboxReport | null> | null = null;
let reads = 0;

/** Read the report (joined while one is in flight). A failure keeps the
 *  last report and answers null: no sandbox claim is better than a wrong one. */
export function loadAgentSandbox(refresh = false): Promise<SandboxReport | null> {
  if (inflight && !refresh) return inflight;
  const mine = ++reads;
  inflight = (async () => {
    try {
      const res = await api(`/agents/sandbox${refresh ? "?refresh=true" : ""}`, { signal: AbortSignal.timeout(30_000) });
      if (!res.ok) return null;
      const report = parseSandboxReport(await res.json());
      // An older read never replaces a newer one's answer.
      if (mine === reads) agentSandbox.set(report);
      return report;
    } catch {
      return null;
    } finally {
      if (mine === reads) inflight = null;
    }
  })();
  return inflight;
}

/** Start the agent's own setup; the answer is the report with it running. */
export async function startSandboxSetup(id: string): Promise<SandboxReport> {
  const res = await api(`/agents/${encodeURIComponent(id)}/sandbox/setup`, { method: "POST" });
  const body = (await res.json().catch(() => ({}))) as Record<string, unknown>;
  if (!res.ok) throw new Error(str(body.error) ?? `Couldn't start the setup (${res.status})`);
  const report = parseSandboxReport(body);
  // Newer than any read still in flight.
  reads++;
  inflight = null;
  agentSandbox.set(report);
  return report;
}

export function sandboxFor(report: SandboxReport | null, id: string): AgentSandbox | null {
  return report?.agents.find((a) => a.id === id) ?? null;
}

/** Whether a setup is running for any agent (a reason to read again soon). */
export function setupRunning(report: SandboxReport | null): boolean {
  return report?.agents.some((a) => a.setup?.running === true) ?? false;
}

/** The state in words, for Settings' line. */
export const SANDBOX_STATE_LABEL: Record<SandboxState, string> = {
  on: "On",
  not_set_up: "Not set up",
  unavailable: "Not available on this Windows version",
  not_offered: "Not offered by this agent",
  unknown: "Couldn't check",
};

/** What a chat's mode picker says about the sandbox, for one agent. */
export interface ModeSandboxNote {
  /** Mode ids in which approved or unasked commands run with no sandbox. */
  unsandboxed: ReadonlySet<string>;
  /** One line under the modes, or null for nothing to say. */
  footer: string | null;
  /** The app can run the agent's setup from here. */
  offerSetup: boolean;
}

const NOTHING: ModeSandboxNote = { unsandboxed: new Set(), footer: null, offerSetup: false };

/**
 * Which of an agent's modes run commands without a sandbox on this host,
 * and the line the picker shows. Null `row` (macOS, Linux, or not read
 * yet) says nothing: the agents' own sandboxes are built in there. The mode
 * ids are the agents' own (`claude.rs` `claude_modes`, `codex.rs`
 * `codex_modes`).
 */
export function modeSandboxNote(agent: string, row: AgentSandbox | null): ModeSandboxNote {
  if (row === null || row.state === "unknown") return NOTHING;
  switch (agent) {
    case "claude":
      // Auto and Don't ask run what they allow without asking; on native
      // Windows nothing confines it.
      return {
        unsandboxed: new Set(["auto", "dontAsk", "bypassPermissions"]),
        footer: "On Windows, Claude Code runs commands without a sandbox.",
        offerSetup: false,
      };
    case "cursor":
      return { unsandboxed: new Set(), footer: "On Windows, Cursor runs commands without a sandbox.", offerSetup: false };
    case "agy":
      return row.state === "on"
        ? NOTHING
        : {
            unsandboxed: new Set(),
            footer: "No sandbox on this Windows version: commands you allow run unconfined.",
            offerSetup: false,
          };
    case "codex": {
      // Full access is unsandboxed by design, on every system; here it is
      // said beside the others.
      if (row.state === "on" && row.warning === null) {
        return { unsandboxed: new Set(["full-access"]), footer: null, offerSetup: false };
      }
      if (row.state === "on") {
        return {
          unsandboxed: new Set(["full-access"]),
          footer: "Codex's non-admin sandbox refuses commands in Auto modes.",
          offerSetup: row.setup !== null,
        };
      }
      return {
        // Without a sandbox, what Auto review approves runs unconfined.
        unsandboxed: new Set(["full-access", "auto-review"]),
        footer: "Codex's Windows sandbox isn't set up: approved commands run without one.",
        offerSetup: row.setup !== null,
      };
    }
    default:
      return NOTHING;
  }
}

/** The Codex chat's one-line notice, or null when there is nothing to say. */
export function codexChatNotice(row: AgentSandbox | null): string | null {
  if (row === null || row.setup === null) return null;
  if (row.setup.running) return "Setting up Codex's sandbox…";
  if (row.state === "not_set_up") return "Commands run without a sandbox here: Codex's sandbox isn't set up.";
  if (row.warning !== null) return "Codex's non-admin sandbox refuses commands in Auto modes.";
  return null;
}

/** Read the report now if this window hasn't yet. */
export function ensureAgentSandbox(): void {
  if (get(agentSandbox) === null) void loadAgentSandbox();
}
