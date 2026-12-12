/**
 * Which shell a terminal runs, as the daemon started it: the terminal row's
 * additive `shell_flavor` (`chimaera-server` `session_view::shell_flavor`).
 * What a shell reads (quoting, line editing, which fences it runs) follows
 * from this, never from the cwd's path form: a Windows host's terminal can
 * run PowerShell, cmd.exe or Git Bash in the same `C:/` folder.
 */

/** The shells the daemon names. Git Bash is `bash`. */
export type ShellFlavor = "powershell" | "cmd" | "bash" | "zsh" | "fish" | "sh";

const SHELL_FLAVORS: ReadonlySet<string> = new Set(["powershell", "cmd", "bash", "zsh", "fish", "sh"]);

/** A row's shell, or null when unknown: an absent, null or unrecognized
 *  name is unknown, never guessed. */
export function shellFlavorOf(row: { shell_flavor?: string | null } | null | undefined): ShellFlavor | null {
  const f = row?.shell_flavor;
  return typeof f === "string" && SHELL_FLAVORS.has(f) ? (f as ShellFlavor) : null;
}
