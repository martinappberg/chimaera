/**
 * Client half of `GET /api/v1/terminal/shells`: the shells the daemon's own
 * host offers for Settings → Terminal → Shell (`terminal.shell`), what
 * Automatic starts there, and whether the saved choice still resolves. A
 * remote workspace's daemon answers for its host. The daemon owns the value's
 * meaning (`crates/chimaera-server/src/terminal_shell.rs`); this file only
 * decodes and arranges it.
 */

import { api, ApiError } from "../net/api";
import { isWindowsHost } from "../shared/paths";

export interface ShellChoice {
  /** The program in wire form; the value `terminal.shell` saves. */
  path: string;
  /** "Git Bash", "Windows PowerShell", "zsh". */
  name: string;
  /** Whether terminals running it get command marks and cwd reports. */
  integrated: boolean;
}

export interface ShellsReport {
  automatic: ShellChoice;
  shells: ShellChoice[];
  /** The saved choice; `shell` is null when nothing on the host matches. */
  configured: { value: string; shell: ShellChoice | null } | null;
}

function parseChoice(raw: unknown): ShellChoice | null {
  if (typeof raw !== "object" || raw === null) return null;
  const r = raw as Record<string, unknown>;
  if (typeof r.path !== "string" || r.path === "") return null;
  return {
    path: r.path,
    name: typeof r.name === "string" && r.name !== "" ? r.name : r.path,
    integrated: r.integrated === true,
  };
}

/** Decode the report; tolerant of added fields, null on a shape it can't use. */
export function parseShellsReport(raw: unknown): ShellsReport | null {
  if (typeof raw !== "object" || raw === null) return null;
  const r = raw as Record<string, unknown>;
  const automatic = parseChoice(r.automatic);
  if (automatic === null) return null;
  const shells: ShellChoice[] = [];
  const seen = new Set<string>();
  for (const item of Array.isArray(r.shells) ? r.shells : []) {
    const choice = parseChoice(item);
    if (choice !== null && !seen.has(choice.path)) {
      seen.add(choice.path);
      shells.push(choice);
    }
  }
  let configured: ShellsReport["configured"] = null;
  if (typeof r.configured === "object" && r.configured !== null) {
    const c = r.configured as Record<string, unknown>;
    if (typeof c.value === "string") configured = { value: c.value, shell: parseChoice(c.shell) };
  }
  return { automatic, shells, configured };
}

export async function getTerminalShells(): Promise<ShellsReport> {
  const res = await api("/terminal/shells");
  if (!res.ok) throw new ApiError(res.status, `request failed with status ${res.status}`);
  const report = parseShellsReport(await res.json());
  if (report === null) throw new ApiError(500, "unexpected answer from the daemon");
  return report;
}

/** The picker's value for a custom path not among the detected shells: `<`
 *  and `>` can't be in a Windows path, and no real Unix shell lives there. */
export const CUSTOM = "<custom>";

/**
 * Which menu entry a saved value selects: "" for Automatic, a detected
 * shell's path, or {@link CUSTOM} for anything else. Paths compare without
 * case or slash direction on a Windows host, as Windows does.
 */
export function selectedEntry(value: string, shells: readonly ShellChoice[]): string {
  const v = value.trim();
  if (v === "") return "";
  const key = (p: string) => {
    const wire = p.replace(/\\/g, "/");
    return isWindowsHost(wire) ? wire.toLowerCase() : p;
  };
  return shells.find((s) => key(s.path) === key(v))?.path ?? CUSTOM;
}
