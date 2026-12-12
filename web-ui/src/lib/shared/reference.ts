/**
 * The context bridge's reference composer: selection knows its source.
 *
 * Pure functions build the exact text typed into an agent or shell input
 * (path relativization, shell escaping, selection truncation) — nothing
 * typed into a PTY ever carries a newline/carriage return, so a composed
 * reference can NEVER auto-submit (the chat quote keeps its lines: it only
 * ever lands in a chat composer's textarea). The two small stores coordinate
 * the UI halves: views publish the current selection (file views, terminals
 * and chat transcripts), the app publishes the
 * resolved target agent, and the floating affordances + the chord both funnel
 * through one registered handler (parity principle).
 *
 * Dev-only console.assert self-checks at the bottom, same policy as layout.ts.
 */

import { writable } from "svelte/store";
import { isWindowsHost, relativeTo, trimSlash } from "./paths";
import type { ShellFlavor } from "./shell";

// --- selection + target coordination -----------------------------------------

export interface FileSelection {
  kind: "file";
  /** Absolute path on the daemon's filesystem. */
  path: string;
  /** 1-based line range; null when the view has no line mapping. */
  startLine: number | null;
  endLine: number | null;
  /** The selected text (copy provenance matches on it; the default quote). */
  text: string;
  /** A viewer locator without its `#` (`page=3&xywh=72,90,200,120`,
   *  `row=5-9`, `t=12.5,20`, `cell=7`; `shared/locator.ts`). Replaces the
   *  `#L` range when set. */
  fragment?: string;
  /** The quote to send instead of an excerpt of `text` (a table block as
   *  one-line TSV). Already capped by its producer; "" sends no quote. */
  quote?: string;
  /** Where the selection sits, typed in parentheses after the locator: the
   *  enclosing heading of a markdown selection (`§ Results`). */
  context?: string;
  /** The pointed-at pixels (an image or PDF region) as a PNG: attached in
   *  chat, uploaded to the session's landing pad for a terminal agent. */
  crop?: Blob;
  /** A visual selection lives in its originating preview, which may remain
   * mounted while a different tab or pane is in focus. */
  preview?: HTMLElement | null;
  /** A rendered visual can provide its own pixels on explicit reference. */
  capture?: () => Promise<Blob | null>;
  /** Words for what is pointed at ("p. 3 region", "rows 5–9", "0:12"):
   *  affordance tooltips and the attachment's label, never typed. */
  label?: string;
}

export interface TerminalSelection {
  kind: "terminal";
  sessionId: string;
  text: string;
}

/** Text selected in a chat transcript. It is referenced in the same chat
 *  (quoted into its own reply), never in another agent. */
export interface ChatSelection {
  kind: "chat";
  sessionId: string;
  text: string;
  /** The transcript view it was made in (an opaque token): one chat can be
   *  mounted twice (the Mastermind dock and a pane), and the quote belongs
   *  in the composer under the selection. */
  view?: object;
}

/** A commit, referenced like a file: the agent gets its short sha and
 *  subject (enough for `git show`), and the repository when it isn't the
 *  workspace's own. */
export interface CommitSelection {
  kind: "commit";
  sha: string;
  subject: string;
  /** The repository's top level; null = the workspace's own. */
  repo: string | null;
}

export type SelectionSource = FileSelection | TerminalSelection | ChatSelection;

type CommitReferenceHandler = (sel: CommitSelection) => void;
let commitHandler: CommitReferenceHandler | null = null;

/** App-level wiring for commit references (a commit is not a text
 *  selection: it is referenced whole, from a button or a drop). */
export function setCommitReferenceHandler(fn: CommitReferenceHandler | null): void {
  commitHandler = fn;
}

/** Reference a commit in the agent references land in right now. */
export function referenceCommit(sel: CommitSelection): void {
  commitHandler?.(sel);
}

/**
 * The one live selection eligible for referencing (last writer wins across
 * views; a view only clears what it owns, so another view's fresher selection
 * is never wiped by a stale blur).
 */
export const activeSelection = writable<SelectionSource | null>(null);

/**
 * The agent session references would land in right now (focused agent, else
 * the workspace's most recently active agent), resolved by the app. Null
 * means no agent session exists — affordances render disabled.
 */
export const referenceTarget = writable<{ id: string; name: string } | null>(null);

let selectionOwner: unknown = null;

/** Publish `sel` as the active selection, owned by `owner`. */
export function setSelection(owner: unknown, sel: SelectionSource): void {
  selectionOwner = owner;
  activeSelection.set(sel);
}

/** Clear the active selection, but only if `owner` still owns it. */
export function clearSelection(owner: unknown): void {
  if (selectionOwner === owner) {
    selectionOwner = null;
    activeSelection.set(null);
  }
}

type ReferenceHandler = () => void;
let handler: ReferenceHandler | null = null;

/** App-level wiring: the one function that composes + types the reference. */
export function setReferenceHandler(fn: ReferenceHandler | null): void {
  handler = fn;
}

/** Whether this window has the workspace assistant (chi) to take a
 *  selection: every reference affordance draws a χ beside itself while it
 *  does. The app keeps it and registers what the χ does. */
export const chiAvailable = writable(false);
/** Where the χ that was pressed is: chi opens by it. */
export interface ChiAt {
  x: number;
  y: number;
}
/** `held`: the selection exists only for this call (a one-click spot), so
 *  the handler must take it now rather than read it again later. */
type ChiHandler = (at?: ChiAt, held?: boolean) => void;
let chiHandler: ChiHandler | null = null;
export function setChiHandler(fn: ChiHandler | null): void {
  chiHandler = fn;
}
/** The χ beside a reference affordance: take the active selection to chi. */
export function requestChi(from?: Element | null): void {
  const box = from?.getBoundingClientRect();
  chiHandler?.(box !== undefined ? { x: box.left, y: box.bottom + 8 } : undefined);
}

/** The χ beside a one-click affordance (a notebook cell, a slide): publish
 *  `sel`, hand it to chi, and drop it again, as `referenceNow` does. */
export function chiNow(owner: unknown, sel: SelectionSource, from?: Element | null): void {
  const box = from?.getBoundingClientRect();
  setSelection(owner, sel);
  chiHandler?.(box !== undefined ? { x: box.left, y: box.bottom + 8 } : undefined, true);
  clearSelection(owner);
}

/** Invoked by every affordance (buttons and the chord alike). */
export function requestReference(): void {
  handler?.();
}

/**
 * A one-click affordance (a notebook cell's or a slide's `@`, "reference
 * this moment"): publish `sel`, reference it through the same handler as
 * the chord, then drop it again, so a later chord never re-sends a spot the
 * user has moved on from. The handler reads the selection synchronously.
 */
export function referenceNow(owner: unknown, sel: SelectionSource): void {
  setSelection(owner, sel);
  requestReference();
  clearSelection(owner);
}

// --- pure composers -----------------------------------------------------------

/**
 * A commit reference for an agent: `commit 3f2a1c9 ("fix: rounding")`, with
 * ` in <repo>` (workspace-relative) when the commit belongs to a repository
 * other than the workspace's own. Quotes in the subject are softened so the
 * reference reads as one unit; a trailing space lets typing continue.
 */
export function composeCommitReference(
  sel: CommitSelection,
  root: string | null,
): string {
  const short = sel.sha.slice(0, 7);
  const subject = sel.subject.replace(/"/g, "'").trim();
  const title = subject.length > 72 ? `${subject.slice(0, 71)}…` : subject;
  let where = "";
  if (sel.repo !== null) {
    const rel = root !== null && root !== "/" ? (relativeTo(sel.repo, root) ?? sel.repo) : sel.repo;
    if (rel !== "" && sel.repo !== root) where = ` in ${rel}`;
  }
  return title !== "" ? `commit ${short} ("${title}")${where} ` : `commit ${short}${where} `;
}

/** Selection excerpt budget (~200 chars, per the bridge spec). */
export const SELECTION_MAX = 200;

/** `text`'s first `max` UTF-16 units, never ending in half a surrogate pair:
 *  a lone surrogate would be JSON-escaped on send and refused by the
 *  daemon's parser. */
export function cutAt(text: string, max: number): string {
  const code = text.charCodeAt(max - 1);
  return text.slice(0, code >= 0xd800 && code <= 0xdbff ? max - 1 : max);
}

/**
 * One-line excerpt of a selection: control characters (including newlines —
 * a typed "\n" would submit) collapse into spaces, runs of whitespace fold,
 * and anything past `max` chars is cut with an ellipsis.
 */
export function truncateSelection(text: string, max = SELECTION_MAX): string {
  // eslint-disable-next-line no-control-regex
  const flat = text.replace(/[\u0000-\u001f\u007f]/g, " ").replace(/\s+/g, " ").trim();
  if (flat.length <= max) return flat;
  return `${cutAt(flat, max).trimEnd()}…`;
}

/**
 * `path` relative to the workspace `root` when under it, else the absolute
 * path unchanged (agents can resolve either).
 */
export function workspaceRelative(path: string, root: string): string {
  const r = trimSlash(root);
  if (r === "/") return path.startsWith("/") ? path.slice(1) : path;
  // A drive or UNC root (Windows): `relativeTo` matches names regardless of
  // case, as the host does.
  if (isWindowsHost(r)) return relativeTo(path, r) ?? path;
  if (path === r) return ".";
  return path.startsWith(`${r}/`) ? path.slice(r.length + 1) : path;
}

/**
 * `path` relative to a shell's current working directory when under it, else
 * absolute. No ".." climbing — outside the cwd, absolute is unambiguous.
 */
export function relativeToCwd(path: string, cwd: string): string {
  return workspaceRelative(path, cwd);
}

/** Characters safe to hand a POSIX shell without quoting. */
const SHELL_SAFE = /^[A-Za-z0-9_./-]+$/;

/**
 * Single-quote shell escaping (POSIX): safe paths pass through bare, anything
 * else is wrapped in single quotes with embedded quotes as `'\''` — handles
 * spaces, brackets, globs, `$`, backticks, the lot.
 */
export function shellEscapePath(path: string): string {
  if (path.length > 0 && SHELL_SAFE.test(path)) return path;
  return `'${path.replace(/'/g, "'\\''")}'`;
}

/** Characters safe to hand PowerShell without quoting (a native path). */
const POWERSHELL_SAFE = /^[A-Za-z0-9_.\\:-]+$/;

/**
 * A wire path (`C:/a b/x.txt`) as PowerShell takes it: native backslashes,
 * bare when safe, else single-quoted with an embedded `'` doubled
 * (`'C:\a b\it''s.txt'`) — PowerShell's verbatim string, nothing expands.
 * PowerShell also reads the typographic quotes U+2018–U+201B (`’` in
 * `Martin’s notes.md`) as single quotes, so each is doubled too: left alone
 * one would end the string, and a crafted file name could run its own
 * commands on Enter.
 */
export function powershellEscapePath(path: string): string {
  const native = path.replace(/\//g, "\\");
  if (native.length > 0 && POWERSHELL_SAFE.test(native)) return native;
  return `'${native.replace(/['\u2018-\u201B]/g, "$&$&")}'`;
}

/**
 * An agent's `@mention` of `path` (with an optional `#` locator). Claude
 * reads a bare `@path` up to whitespace and then back to an ASCII word
 * boundary (`@([^\s]+)\b`), so anything that would not survive that is
 * written in its quoted form `@"…"` — what claude's own completion writes
 * for a spaced path; the locator parses inside the quotes. A trailing `/`
 * stays bare (claude resolves the folder either way). Its grammar has no
 * escape, so a path holding `"` stays bare.
 */
export function agentMention(path: string, locator = ""): string {
  const target = locator === "" ? path : `${path}#${locator}`;
  const bare = !/\s/.test(target) && /[A-Za-z0-9_/]$/.test(target);
  return bare || target.includes('"') ? `@${target}` : `@"${target}"`;
}

/**
 * A file-selection reference for a claude agent:
 * `@<rel-path>#L<start>-L<end> "<excerpt>" ` — trailing space, no newline
 * (NEVER submits). The `#L` range is omitted when the view has no line
 * mapping (markdown preview).
 */
export function composeFileReference(
  relPath: string,
  startLine: number | null,
  endLine: number | null,
  selection: string,
): string {
  const lines = startLine !== null && endLine !== null ? `L${startLine}-L${endLine}` : "";
  return `${agentMention(relPath, lines)} "${truncateSelection(selection)}" `;
}

/**
 * A terminal-scrollback reference for a claude agent:
 * `<session display name> output: "<excerpt>" `.
 */
export function composeTerminalReference(displayName: string, selection: string): string {
  return `${displayName} output: "${truncateSelection(selection)}" `;
}

/** The most a producer-built quote may carry (the table TSV budget, 8 KB). */
export const QUOTE_MAX = 8 * 1024;

/** A producer-built quote kept as built (its spacing is data), except that
 *  a control character can never reach the input and the length is capped. */
function oneLine(text: string, max: number): string {
  // eslint-disable-next-line no-control-regex
  const flat = text.replace(/[\u0000-\u001f\u007f]/g, " ").trim();
  return flat.length <= max ? flat : `${cutAt(flat, max).trimEnd()}…`;
}

/** The locator of a file selection without its `#`: the view's fragment,
 *  else its line range, else "" (a whole-file mention). */
export function selectionLocator(sel: FileSelection): string {
  if (sel.fragment !== undefined && sel.fragment !== "") return sel.fragment;
  return sel.startLine !== null && sel.endLine !== null ? `L${sel.startLine}-L${sel.endLine}` : "";
}

/** Where a reference is delivered: a chat composer or a terminal agent's input. */
export type ReferenceTargetKind = "chat" | "terminal";

/**
 * A file-selection reference, for any agent:
 * `@<rel-path>#<locator> (<context>) "<quote>" (region image: <path>) ` —
 * trailing space, never a newline (NEVER submits). Every part but the path
 * is optional. The region-image path is typed for a terminal agent only (a
 * chat target gets the crop as an attachment instead), and only once the
 * crop reached the session's landing pad (`cropPath`).
 */
export function composeSelectionReference(
  relPath: string,
  sel: FileSelection,
  target: ReferenceTargetKind,
  cropPath: string | null = null,
): string {
  const loc = selectionLocator(sel);
  let out = agentMention(relPath, loc);
  const context = sel.context !== undefined ? truncateSelection(sel.context, 80) : "";
  if (context !== "") out += ` (${context})`;
  const quote = sel.quote !== undefined ? oneLine(sel.quote, QUOTE_MAX) : truncateSelection(sel.text);
  if (quote !== "") out += ` "${quote}"`;
  if (target === "terminal" && cropPath !== null) {
    out += ` (region image: ${truncateSelection(cropPath, 1024)})`;
  }
  return `${out} `;
}

/**
 * A chat-transcript selection quoted into the same chat's reply: a Markdown
 * blockquote of the selected text, then a blank line to write the reply
 * under. Unlike the one-line references, line structure is kept (a table's
 * rows, a list), because a chat composer is a textarea that never submits on
 * an inserted newline; it is never typed into a PTY. Control characters
 * other than tab and newline become spaces, blank-line runs fold to one, and
 * the body is capped at `max` chars. "" when nothing but whitespace was
 * selected.
 */
export function composeChatQuote(text: string, max = QUOTE_MAX): string {
  const lines = text
    .replace(/\r\n?/g, "\n")
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, " ")
    .split("\n")
    .map((line) => line.trimEnd());
  const kept: string[] = [];
  for (const line of lines) {
    if (line === "" && (kept.length === 0 || kept[kept.length - 1] === "")) continue;
    kept.push(line);
  }
  while (kept.length > 0 && kept[kept.length - 1] === "") kept.pop();
  let body = kept.join("\n");
  if (body.trim() === "") return "";
  if (body.length > max) body = `${cutAt(body, max).trimEnd()}…`;
  return `${body
    .split("\n")
    .map((line) => (line === "" ? ">" : `> ${line}`))
    .join("\n")}\n\n`;
}

/** A run of `text`'s lines: quoted (each led by a Markdown `>`, as
 *  `composeChatQuote` writes them) or not. */
export interface QuoteRun {
  quote: boolean;
  text: string;
}

/**
 * `text` cut into runs of whole lines, quoted or not, losslessly (the runs
 * concatenate back to `text`; a line's newline stays with it). A sent
 * message shows its quoted passage apart from the words around it.
 */
export function quoteRuns(text: string): QuoteRun[] {
  const runs: QuoteRun[] = [];
  const lines = text.split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = i < lines.length - 1 ? `${lines[i]}\n` : lines[i];
    if (line === "" && runs.length > 0) break;
    const quote = /^ {0,3}>/.test(line);
    const last = runs[runs.length - 1];
    if (last !== undefined && last.quote === quote) last.text += line;
    else runs.push({ quote, text: line });
  }
  return runs;
}

/** Whether delivering `sel` to `target` first uploads its crop (a terminal
 *  agent reads pixels from a file; chat attaches them). */
export function needsCropUpload(sel: SelectionSource, target: ReferenceTargetKind): boolean {
  return sel.kind === "file" && sel.crop !== undefined && target === "terminal";
}

/**
 * A path mention for an agent (drag-to-reference, an uploaded file):
 * `@<rel-path> `, quoted when a bare mention would not read the whole path
 * (`agentMention`). Uploads land under space-free names; the quoting covers
 * a spaced directory above them, a non-ASCII name ending, and workspace
 * files.
 */
export function composeAgentPathReference(relPath: string): string {
  return `${agentMention(relPath)} `;
}

/**
 * The provenance suffix typed after a matching paste into an agent composer:
 * ` [from @<rel-path>#L3-L9] ` for file snippets, ` [from <name> output] `
 * for terminal snippets, ` [from <name> reply] ` for a chat's. Additive and
 * visible — the pasted text itself is never touched (plain paste stays
 * plain), and there is never a newline.
 */
export function composeProvenanceSuffix(
  source: SelectionSource,
  relPath: string | null,
  sessionName: string | null,
): string {
  if (source.kind === "file") {
    const path = relPath ?? source.path;
    const loc = selectionLocator(source);
    return ` [from ${agentMention(path, loc)}] `;
  }
  if (source.kind === "chat") return ` [from ${sessionName ?? "agent"} reply] `;
  return ` [from ${sessionName ?? "terminal"} output] `;
}

/**
 * fish's single quotes take `\'` and `\\` as escapes (and nothing else), so
 * both are escaped there; POSIX `'\''` would also work for the quote, but a
 * name holding `\\` would lose a backslash.
 */
export function fishEscapePath(path: string): string {
  if (path.length > 0 && SHELL_SAFE.test(path)) return path;
  return `'${path.replace(/[\\']/g, "\\$&")}'`;
}

/** What cmd.exe expands or reads specially even inside double quotes: `"`
 *  ends the quote, `%` expands a variable, `!` does under delayed expansion.
 *  Control characters can't be typed into it as part of a name. */
// eslint-disable-next-line no-control-regex
const CMD_UNQUOTABLE = /["%!\u0000-\u001f\u007f]/;

/**
 * A wire path as cmd.exe takes it: native backslashes, bare when safe, else
 * double-quoted (inside which `&|<>^()` are plain characters). cmd.exe has
 * no quoting for `"`, `%` or `!`, so a path holding one is refused: null.
 * Single quotes are not quotes to cmd.exe, so the PowerShell form would let
 * `x&calc&.txt` run `calc` on Enter.
 */
export function cmdEscapePath(path: string): string | null {
  const native = path.replace(/\//g, "\\");
  if (CMD_UNQUOTABLE.test(native)) return null;
  if (native.length > 0 && POWERSHELL_SAFE.test(native)) return native;
  return `"${native}"`;
}

/** A path typed into a terminal, or why it was not. */
export type ShellPathReference = { ok: true; text: string } | { ok: false; reason: string };

/**
 * A shell-ready path for a plain terminal (drag-to-reference, an upload):
 * relative to the session's current cwd when under it, else absolute, then
 * quoted for the shell the terminal runs (`shared/shell.ts`): PowerShell's
 * verbatim string in native form, cmd.exe's double quotes (refused for a
 * path it cannot quote), fish's quotes, or POSIX single quotes for the rest
 * (Git Bash included, which takes the wire form's forward slashes). With no
 * known shell, a POSIX host still gets POSIX single quotes (every shell there
 * takes them); a Windows host's path is typed as it is, quoted for nobody: a
 * guess could let a crafted name run its own commands on Enter. Control
 * characters are dropped either way. Trailing space, never a newline.
 */
export function composeShellPathReference(path: string, cwd: string, flavor: ShellFlavor | null): ShellPathReference {
  const rel = relativeToCwd(path, cwd);
  let text: string;
  switch (flavor) {
    case "powershell":
      text = powershellEscapePath(rel);
      break;
    case "cmd": {
      const quoted = cmdEscapePath(rel);
      if (quoted === null) {
        return { ok: false, reason: 'cmd.exe cannot quote a path holding ", % or !, so it was not typed' };
      }
      text = quoted;
      break;
    }
    case "fish":
      text = fishEscapePath(rel);
      break;
    case "bash":
    case "zsh":
    case "sh":
      text = shellEscapePath(rel);
      break;
    case null: {
      // A control character (a newline would press Enter) never goes in.
      // eslint-disable-next-line no-control-regex
      const plain = rel.replace(/[\u0000-\u001f\u007f]/g, "");
      // A POSIX host's shells (tcsh, nu, xonsh, elvish: none has a flavor)
      // all take single quotes, as every terminal there got before flavors
      // existed. Only a Windows host's unknown shell is a real guess
      // between quoting rules that disagree, so only there is it left bare.
      text = isWindowsHost(cwd) || isWindowsHost(path) ? plain : shellEscapePath(plain);
      break;
    }
  }
  return { ok: true, text: `${text} ` };
}

// --- dev-only self-checks ---------------------------------------------------
//
// Unit-style assertions matching layout.ts: they run once on the dev server
// (dead code in production builds) and fail loudly in the console.
if (import.meta.env.DEV) {
  const ok = (cond: boolean, msg: string) =>
    console.assert(cond, `reference.ts self-check: ${msg}`);

  // path relativization
  ok(workspaceRelative("/w/src/a.ts", "/w") === "src/a.ts", "relativizes under the root");
  ok(workspaceRelative("/w/src/a.ts", "/w/") === "src/a.ts", "tolerates a trailing-slash root");
  ok(workspaceRelative("/other/a.ts", "/w") === "/other/a.ts", "outside the root stays absolute");
  ok(workspaceRelative("/wx/a.ts", "/w") === "/wx/a.ts", "prefix match respects path boundaries");
  ok(workspaceRelative("/w", "/w") === ".", "the root itself is '.'");
  ok(workspaceRelative("/a b/c d.txt", "/a b") === "c d.txt", "spaces in the root are fine");
  ok(relativeToCwd("/w/data/x.tsv", "/w/data") === "x.tsv", "cwd relativization");
  ok(relativeToCwd("/w/data/x.tsv", "/w/other") === "/w/data/x.tsv", "outside cwd is absolute");

  // shell escaping
  ok(shellEscapePath("results/qc.tsv") === "results/qc.tsv", "safe paths pass bare");
  ok(shellEscapePath("my file.tsv") === "'my file.tsv'", "spaces are single-quoted");
  ok(shellEscapePath("a[1].bed") === "'a[1].bed'", "brackets are quoted");
  ok(shellEscapePath("it's.txt") === "'it'\\''s.txt'", "embedded single quotes escape");
  ok(shellEscapePath("$HOME/x") === "'$HOME/x'", "dollar signs never expand");
  ok(shellEscapePath("") === "''", "empty path still quotes");

  // truncation
  ok(truncateSelection("a\nb\tc") === "a b c", "newlines/tabs flatten to spaces");
  ok(truncateSelection("  padded  ") === "padded", "outer whitespace trims");
  const long = "x".repeat(500);
  ok(truncateSelection(long).length === SELECTION_MAX + 1, "long selections cut at the budget");
  ok(truncateSelection(long).endsWith("…"), "cut selections end in an ellipsis");
  ok(truncateSelection("\u0007bell\u0000nul") === "bell nul", "control chars sanitize");

  // composers: trailing space, never a newline
  ok(
    composeFileReference("src/a.ts", 3, 7, "let x = 1;") === '@src/a.ts#L3-L7 "let x = 1;" ',
    "file reference format",
  );
  ok(
    composeFileReference("README.md", null, null, "intro") === '@README.md "intro" ',
    "line-less reference omits the #L range",
  );
  ok(
    composeTerminalReference("snakemake", "Error in rule qc") ===
      'snakemake output: "Error in rule qc" ',
    "terminal reference format",
  );
  ok(composeAgentPathReference("src/a.ts") === "@src/a.ts ", "agent path mention");
  ok(composeAgentPathReference("my dir/a.ts") === '@"my dir/a.ts" ', "a spaced path mention quotes");
  ok(
    composeProvenanceSuffix(
      { kind: "file", path: "/w/src/a.ts", startLine: 3, endLine: 9, text: "" },
      "src/a.ts",
      null,
    ) === " [from @src/a.ts#L3-L9] ",
    "file provenance suffix",
  );
  ok(
    composeProvenanceSuffix(
      { kind: "terminal", sessionId: "s-1", text: "" },
      null,
      "snakemake",
    ) === " [from snakemake output] ",
    "terminal provenance suffix",
  );
  ok(
    !/[\r\n]/.test(
      composeProvenanceSuffix({ kind: "terminal", sessionId: "s", text: "x\n" }, null, "n"),
    ),
    "provenance suffix never contains newlines",
  );
  const shellText = (path: string, cwd: string, flavor: ShellFlavor | null) => {
    const r = composeShellPathReference(path, cwd, flavor);
    return r.ok ? r.text : "";
  };
  ok(shellText("/w/my file.tsv", "/w", "zsh") === "'my file.tsv' ", "shell drop: relative + escaped");
  ok(shellText("/elsewhere/f.txt", "/w", "bash") === "/elsewhere/f.txt ", "shell drop: absolute outside cwd");
  for (const composed of [
    composeFileReference("a", 1, 2, "s\nx"),
    composeTerminalReference("n", "s\r\n"),
    composeAgentPathReference("a"),
    shellText("/w/a\nb", "/w", null),
  ]) {
    ok(!/[\r\n]/.test(composed), "composed references never contain newlines (never submit)");
  }
}

/** The passage a box hands to kai after the page's own selection is gone
 *  (the chat's reply box has the keyboard by then): kai marks this range
 *  instead of reading the selection. Taken once. */
let handed: Range | null = null;
export function handRange(range: Range | null): void {
  handed = range;
}
export function takeHandedRange(): Range | null {
  const r = handed;
  handed = null;
  return r;
}
