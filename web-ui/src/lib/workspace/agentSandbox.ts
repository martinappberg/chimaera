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
import { isNoPromptMode } from "../chat/modeGuard";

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
  /** Whether approved or unasked commands run with no sandbox in mode `id`. */
  unsandboxed: (id: string) => boolean;
  /** One line under the modes, or null for nothing to say. */
  footer: string | null;
  /** The app can run the agent's setup from here. */
  offerSetup: boolean;
}

const NOTHING: ModeSandboxNote = { unsandboxed: () => false, footer: null, offerSetup: false };

/**
 * A note marking `ids`, plus, while `noPrompt`, every mode that runs
 * commands without asking (`chat/modeGuard.ts` `isNoPromptMode`: Claude's
 * `bypassPermissions`, Codex's `full-access`, Cursor's and agy's
 * `bypass-permissions`, Grok's `always-approve`, and the next agent's), so a
 * new no-prompt mode is marked without an edit here.
 */
function note(ids: string[], noPrompt: boolean, footer: string | null, offerSetup = false): ModeSandboxNote {
  const set = new Set(ids);
  return { unsandboxed: (id) => set.has(id) || (noPrompt && isNoPromptMode(id)), footer, offerSetup };
}

/**
 * Which of an agent's modes run commands without a sandbox on this host,
 * and the line the picker shows. Only a Windows daemon's report counts
 * (`windowsHost`): elsewhere the agents' own sandboxes are built in and
 * nothing is said. There, a mode that runs commands without asking is marked
 * whenever the agent's row is not `on`; that includes an agent the daemon
 * has no row for (Grok: its CLI documents no Windows sandbox and the daemon
 * has nothing to read, so no footer claims either way, but a mode that
 * runs commands unasked never silently means unsandboxed) and a row that
 * couldn't be read. An `on` row keeps no-prompt modes unmarked except where
 * the agent says the mode itself leaves the sandbox (Codex's Full access).
 * The other mode ids are the agents' own (`claude.rs` `claude_modes`,
 * `codex.rs` `codex_modes`).
 */
export function modeSandboxNote(agent: string, row: AgentSandbox | null, windowsHost: boolean): ModeSandboxNote {
  if (!windowsHost) return NOTHING;
  if (row === null || row.state === "unknown") return note([], true, null);
  const noPrompt = row.state !== "on";
  switch (agent) {
    case "claude":
      // Auto and Don't ask run what they allow without asking; on native
      // Windows nothing confines it.
      return note(["auto", "dontAsk"], noPrompt, "On Windows, Claude Code runs commands without a sandbox.");
    case "cursor":
      return note([], noPrompt, "On Windows, Cursor runs commands without a sandbox.");
    case "agy":
      // Whether agy still isolates commands under its skip-permissions
      // flag is unverified, so an `on` row says nothing either way.
      return row.state === "on"
        ? NOTHING
        : note([], noPrompt, "No sandbox on this Windows version: commands you allow run unconfined.");
    case "codex": {
      // Full access is unsandboxed by design, on every system; here it is
      // said beside the others.
      if (row.state === "on" && row.warning === null) return note(["full-access"], noPrompt, null);
      if (row.state === "on") {
        return note(["full-access"], noPrompt, "Codex's non-admin sandbox refuses commands in Auto modes.", row.setup !== null);
      }
      // Without a sandbox, what Auto review approves runs unconfined.
      return note(
        ["full-access", "auto-review"],
        noPrompt,
        "Codex's Windows sandbox isn't set up: approved commands run without one.",
        row.setup !== null,
      );
    }
    default:
      return note([], noPrompt, null);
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
