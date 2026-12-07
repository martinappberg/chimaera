/**
 * Run a chat's shell block in a terminal: a Run button beside Copy on every
 * settled fence a shell reads (```bash, ```console, ```sbatch …), which types
 * the block into the chat's terminal, Enter included. The host (`ChatView`,
 * through the `runCommandKey` context) decides which terminal; this module
 * owns which blocks qualify and what text goes in.
 *
 * Trust: agent output is untrusted, and a click is the only thing that sends
 * it anywhere. Only a button this module made runs anything (`isRunButton`):
 * sanitized agent HTML can carry a `<button class="md-run">` of its own, in a
 * quote or under any `pre`, and that one does nothing. The payload is read
 * from the live DOM at click time (`copyPayload`: what is rendered, nothing
 * hidden). Before anything reaches the PTY, control characters are dropped
 * (an ESC could drive the line editor), tabs become spaces (a tab would
 * complete), invisible zero-width characters go, and a block with bidi
 * controls is refused outright: what it shows is not what it would run.
 */

import { copyPayload } from "../shared/copyDecor";
import { rootOf } from "../shared/paths";

/** The context key under which a chat hands its Markdown the run action. */
export const runCommandKey = Symbol("chimaera.runCommand");

export type RunCommand = (command: string) => void;

/** The family of shell a chat's Run types into: a POSIX shell, or on a
 *  Windows host its default terminal, PowerShell (cmd.exe without one). */
export type RunShell = "posix" | "windows";

/** What a chat hands its Markdown under `runCommandKey`: the action, and
 *  which shell family it types into (read when a block settles). */
export interface RunTarget {
  run: RunCommand;
  shell: () => RunShell;
}

/** The shell family a Run types into for a session in `cwd`: a drive or
 *  UNC root is a Windows host (`shared/paths.ts`). */
export function runShellAt(cwd: string): RunShell {
  const root = rootOf(cwd);
  return root === "/" || root === "" ? "posix" : "windows";
}

/** Fence names a shell reads: the block is commands, not a script to save. */
const SHELL_FENCES = new Set(["bash", "sh", "shell", "zsh", "ksh", "fish", "sbatch", "slurm"]);

/** Fences a Windows terminal reads, offered only where Run types into one:
 *  a POSIX shell would choke on them. POSIX fences stay runnable there,
 *  since agents on Windows write simple commands as `bash` blocks. */
const WINDOWS_FENCES = new Set(["powershell", "pwsh", "ps1", "ps", "posh", "cmd", "bat", "batch"]);

/** Fence names for a terminal transcript: only the `$ ` lines are commands,
 *  so a block of these with no prompt is output and runs nothing. */
const TRANSCRIPT_FENCES = new Set(["console", "shell-session", "shellsession", "terminal"]);

/** The fence language of a rendered `pre`, from marked's `language-…` class. */
export function fenceLanguage(pre: Element): string {
  const code = pre.querySelector(":scope > code");
  for (const c of code?.classList ?? []) if (c.startsWith("language-")) return c.slice(9).toLowerCase();
  return "";
}

export function isShellFence(lang: string, shell: RunShell = "posix"): boolean {
  const l = lang.toLowerCase();
  return SHELL_FENCES.has(l) || TRANSCRIPT_FENCES.has(l) || (shell === "windows" && WINDOWS_FENCES.has(l));
}

/**
 * What empties a reused prompt's line before a run, so the command never
 * runs glued to something half-typed. POSIX shells take Ctrl-U (bash, zsh
 * and fish, emacs and vi insert modes alike). PSReadLine's default Windows
 * edit mode binds no Ctrl-U (it inserts it, and `abc` + a run ran as
 * `abcecho …`), so a Windows shell gets End then Ctrl+Home: to the end of
 * the line, then delete back to its start (PSReadLine's BackwardDeleteLine;
 * cmd.exe reads Ctrl+Home the same way).
 */
export function lineClear(shell: RunShell): string {
  return shell === "windows" ? "\x1b[F\x1b[1;5H" : "\x15";
}

const PROMPT = /^\s*\$ /;
/** A continuation prompt a pasted transcript keeps: bash's `> `, zsh's `heredoc> `, `dquote> `. */
const PS2 = /^(?:heredoc|quote|dquote|bquote|cmdsubst|pipe)?> ?/;
/** A heredoc's start, `<<EOF` / `<<-'END'` after a space: never `x<<y` arithmetic or `<<<`. */
const HEREDOC = /(?:^|\s)<<-?\s*(['"]?)([A-Za-z_]\w*)\1/;
// eslint-disable-next-line no-control-regex
const CONTROL = /[\x00-\x09\x0b-\x1f\x7f-\x9f]/g;
const ZERO_WIDTH = /[​-‍⁠﻿]/g;
const BIDI = /[؜‎‏‪-‮⁦-⁩]/;

/**
 * The commands in a block as a person would type them, or "" when there is
 * nothing to run. A transcript-style block (any line starts with `$ `, and
 * always for a `console`-family fence) keeps only its prompted lines, prompt
 * removed, with their `\` continuations and heredoc bodies, each without the
 * `> ` continuation prompt a terminal shows; the rest is output.
 */
export function commandText(block: string, lang = ""): string {
  if (BIDI.test(block)) return "";
  const clean = block
    .replace(/\r\n?/g, "\n")
    .replace(/\t/g, "  ")
    .replace(CONTROL, "")
    .replace(ZERO_WIDTH, "");
  let lines = clean.split("\n");
  const transcript = TRANSCRIPT_FENCES.has(lang.toLowerCase());
  if (transcript || lines.some((l) => PROMPT.test(l))) {
    const kept: string[] = [];
    let continuing = false;
    let heredoc: string | null = null;
    for (const raw of lines) {
      if (heredoc !== null) {
        const body = raw.replace(PS2, "");
        kept.push(body);
        if (body.trim() === heredoc) heredoc = null;
        continue;
      }
      let line: string;
      if (continuing) line = raw.replace(PS2, "");
      else if (PROMPT.test(raw)) line = raw.replace(PROMPT, "");
      else continue;
      kept.push(line);
      continuing = line.trimEnd().endsWith("\\");
      heredoc = HEREDOC.exec(line)?.[2] ?? null;
    }
    lines = kept;
  }
  return lines.join("\n").trim();
}

/** What a click types into the PTY: each line as if typed, Enter after each. */
export function terminalInput(command: string): string {
  return command === "" ? "" : `${command.split("\n").join("\r")}\r`;
}

const RUN_SVG =
  '<svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">' +
  '<path d="M5 3.5v9l7-4.5z" fill="currentColor"/>' +
  "</svg>";

/** The buttons `decorateRunTargets` made; nothing else runs. */
const ownButtons = new WeakSet<Element>();

export function isRunButton(el: Element): boolean {
  return ownButtons.has(el);
}

/** Add a Run button to every shell fence under `root` that lacks one and
 *  has something to run. APPEND-only inside the pre, like the copy button
 *  (`copyDecor.ts`). */
export function decorateRunTargets(root: HTMLElement, shell: RunShell = "posix"): void {
  for (const pre of root.querySelectorAll("pre")) {
    if (pre.closest(".embed-card") !== null) continue;
    if ([...pre.querySelectorAll(":scope > button.md-run")].some(isRunButton)) continue;
    const lang = fenceLanguage(pre);
    if (!isShellFence(lang, shell)) continue;
    if (commandText(pre.querySelector(":scope > code")?.textContent ?? "", lang) === "") continue;
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "md-run";
    btn.setAttribute("aria-label", "run in terminal");
    btn.title = "run in terminal";
    btn.innerHTML = RUN_SVG;
    ownButtons.add(btn);
    pre.appendChild(btn);
  }
}

/** The command one of our Run buttons runs, from its own block as rendered;
 *  "" for any other button. */
export function runPayload(btn: Element): string {
  const pre = btn.closest("pre");
  if (!isRunButton(btn) || pre === null) return "";
  return commandText(copyPayload(btn), fenceLanguage(pre));
}
