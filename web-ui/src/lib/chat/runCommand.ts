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
import type { ShellFlavor } from "../shared/shell";
import { runFit } from "./runFit";

/** The context key under which a chat hands its Markdown the run action. */
export const runCommandKey = Symbol("chimaera.runCommand");

/** Run `command`, a block whose fence language is `lang`: the language
 *  travels with it so the destination terminal's shell is checked against
 *  it before anything is typed (`runFit.ts`). */
export type RunCommand = (command: string, lang: string) => void;

/** The shell a chat's Run types into, as the daemon names it on the
 *  terminal's row (`shared/shell.ts`); null when not known. */
export type RunShell = ShellFlavor | null;

/** What a chat hands its Markdown under `runCommandKey`: the action, and
 *  which shell it is expected to type into (read when a block settles). */
export interface RunTarget {
  run: RunCommand;
  shell: () => RunShell;
}

/** Fence names for a terminal transcript: only the `$ ` lines are commands,
 *  so a block of these with no prompt is output and runs nothing. */
const TRANSCRIPT_FENCES = new Set(["console", "shell-session", "shellsession", "terminal"]);

/** The fence language of a rendered `pre`, from marked's `language-…` class. */
export function fenceLanguage(pre: Element): string {
  const code = pre.querySelector(":scope > code");
  for (const c of code?.classList ?? []) if (c.startsWith("language-")) return c.slice(9).toLowerCase();
  return "";
}

/** Whether a `lang` block gets a Run button where Run is expected to type
 *  into `shell`: the same rule the destination is checked by (`runFit`). */
export function isShellFence(lang: string, shell: RunShell = null): boolean {
  return runFit(lang, shell).ok;
}

/**
 * Type a queued run into the terminal that receives it, or refuse it. `shell`
 * is that terminal's flavor, read immediately before typing; an incompatible
 * pair sends nothing at all and `refuse` gets one plain message. A reused
 * prompt's line is cleared first (`lineClear`). True when text was sent.
 */
export function deliverRun(run: {
  lang: string;
  input: string;
  shell: RunShell;
  windows: boolean;
  reuse: boolean;
  send: (text: string) => void;
  refuse: (message: string) => void;
}): boolean {
  if (run.input === "") return false;
  const fit = runFit(run.lang, run.shell, run.windows);
  if (!fit.ok) {
    run.refuse(fit.message);
    return false;
  }
  run.send(run.reuse ? `${lineClear(run.shell)}${run.input}` : run.input);
  return true;
}

/**
 * What empties a reused prompt's line before a run, so the command never
 * runs glued to something half-typed. POSIX shells take Ctrl-U (bash, Git
 * Bash's included, zsh and fish, emacs and vi insert modes alike), and so do
 * the other readline-style editors an unknown shell is likely to have.
 * PSReadLine's default Windows edit mode binds no Ctrl-U (it inserts it, and
 * `abc` + a run ran as `abcecho …`), so PowerShell gets End then Ctrl+Home:
 * to the end of the line, then delete back to its start (PSReadLine's
 * BackwardDeleteLine; cmd.exe reads Ctrl+Home the same way). Readline binds
 * no Ctrl+Home, so bash would type its tail (`;5H`) instead.
 */
export function lineClear(shell: RunShell): string {
  return shell === "powershell" || shell === "cmd" ? "\x1b[F\x1b[1;5H" : "\x15";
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
 *  has something to run in `shell`, and take back a button of ours from a
 *  fence that shell does not read (the chat's terminal changed since: a
 *  `powershell` block must not offer to run in `cmd`). The block's own
 *  nodes are never touched: a button is appended inside the pre, like the
 *  copy button (`copyDecor.ts`), and only our own is removed. */
export function decorateRunTargets(root: HTMLElement, shell: RunShell = null): void {
  for (const pre of root.querySelectorAll("pre")) {
    if (pre.closest(".embed-card") !== null) continue;
    const own = [...pre.querySelectorAll(":scope > button.md-run")].filter(isRunButton);
    const lang = fenceLanguage(pre);
    const runs =
      isShellFence(lang, shell) && commandText(pre.querySelector(":scope > code")?.textContent ?? "", lang) !== "";
    if (!runs) {
      for (const btn of own) btn.remove();
      continue;
    }
    if (own.length > 0) continue;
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
