/**
 * Whether a chat's shell block may be typed into a given terminal: the fence
 * language against the terminal row's `shell_flavor` (`shared/shell.ts`).
 * Pure, so the rule is tested apart from the Run queue in `App.svelte`.
 *
 * The check runs twice. When a block settles, against the shell Run is
 * expected to use (which fences get a Run button). And again at the
 * destination, against the terminal that will actually receive the text,
 * immediately before typing: the expectation can be wrong (the default shell
 * changed since the newest terminal opened, or the chat's last terminal is
 * busy and a new one starts with another shell), and a block typed into the
 * wrong interpreter runs as something else.
 *
 * Refused only where the mismatch is certain:
 * - a PowerShell fence runs only in PowerShell, a cmd fence only in cmd.exe;
 *   an unknown shell is refused too, since nothing says it reads them;
 * - every other shell fence runs everywhere: one naming a POSIX shell
 *   (`bash`, `zsh`, `ksh`, `fish`, `sbatch`) and a generic one (`sh`,
 *   `shell`, a `console` transcript). Agents on Windows write simple
 *   commands (`npm install`, `git status`) as `bash` blocks whatever shell
 *   the person has, so refusing those in PowerShell would take Run off most
 *   of what an agent suggests there.
 * A fence with no language is not a shell block and never runs.
 */

import type { ShellFlavor } from "../shared/shell";

/** Fences that name a POSIX shell. */
const POSIX_FENCES = new Set(["bash", "zsh", "ksh", "fish", "sbatch", "slurm"]);

/** Fences that name no interpreter: plain commands, or a terminal transcript. */
const GENERIC_FENCES = new Set(["sh", "shell", "console", "shell-session", "shellsession", "terminal"]);

/** Fences only PowerShell reads. */
const POWERSHELL_FENCES = new Set(["powershell", "pwsh", "ps1", "ps", "posh"]);

/** Fences only cmd.exe reads (`%VAR%`, `set X=1`). */
const CMD_FENCES = new Set(["cmd", "bat", "batch"]);

export type FenceFamily = "powershell" | "cmd" | "posix" | "generic";

/** Which interpreter a fence language names; null for a block that is not
 *  shell commands (no language, `python`, `json` …). */
export function fenceFamily(lang: string): FenceFamily | null {
  const l = lang.toLowerCase();
  if (POSIX_FENCES.has(l)) return "posix";
  if (GENERIC_FENCES.has(l)) return "generic";
  if (POWERSHELL_FENCES.has(l)) return "powershell";
  if (CMD_FENCES.has(l)) return "cmd";
  return null;
}

export type RunFit = { ok: true } | { ok: false; message: string };

/** Whether a `lang` block may be typed into a terminal running `shell`
 *  (null: unknown). `windows` only names bash "Git Bash" in the message. */
export function runFit(lang: string, shell: ShellFlavor | null, windows = false): RunFit {
  const family = fenceFamily(lang);
  if (family === null) return { ok: false, message: "This block is not shell commands. Nothing was run." };
  const fits =
    family === "generic" || family === "posix" || family === shell;
  if (fits) return { ok: true };
  const what = `This is ${commandName(lang, family)}`;
  if (shell === null) return { ok: false, message: `${what} and the terminal's shell is not known. Nothing was run.` };
  return { ok: false, message: `${what} and the terminal runs ${shellName(shell, windows)}. Nothing was run.` };
}

function commandName(lang: string, family: FenceFamily): string {
  if (family === "powershell") return "a PowerShell command";
  if (family === "cmd") return "a cmd.exe command";
  const l = lang.toLowerCase();
  return l === "sbatch" || l === "slurm" ? "a Slurm batch command" : `a ${l} command`;
}

function shellName(shell: ShellFlavor, windows: boolean): string {
  switch (shell) {
    case "powershell":
      return "PowerShell";
    case "cmd":
      return "cmd.exe";
    case "bash":
      return windows ? "Git Bash" : "bash";
    default:
      return shell;
  }
}
