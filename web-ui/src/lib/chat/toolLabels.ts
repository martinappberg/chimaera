/**
 * The one-line title of a collapsed tool group. The agent's own past-tense
 * batch labels come first (claude `tool_use_summary`: "Listed files in
 * directory"); calls not labelled yet — the newest batch, whose label lands a
 * model round late — or never labelled (codex, labels switched off) read as
 * plain counts: "Ran 2 commands, read a file". Still-running calls are said in
 * the present tense, so a live group never claims work it has not finished.
 */
import { agentName } from "./agentNameLookup";
import { formatElapsedSeconds } from "../shared/time";
import { changeSize } from "./lineDiff";

/** The fields of a tool row the title reads. */
export interface LabelledTool {
  tool: string;
  status: string;
  locations: string[];
  summary: string | null;
  /** The row's title ("Agent: Measure file sizes") — names a lone agent. */
  title?: string;
  /** The full shell command on execute rows, when carried separately. */
  command?: string | null;
  /** The call's arguments where the driver reports them (claude) — where a
   *  call that says what it did finds its object. */
  nativeInput?: unknown;
  /** The result, for calls whose arguments only show there (codex). */
  content?: { kind: string; text?: string | null } | null;
}

interface Phrase {
  one: string;
  many: (n: number) => string;
}

/** Past and present forms per tool kind, in the order they read best. */
const KINDS: { kind: string; done: Phrase; live: Phrase }[] = [
  {
    kind: "execute",
    done: { one: "ran a command", many: (n) => `ran ${n} commands` },
    live: { one: "running a command", many: (n) => `running ${n} commands` },
  },
  {
    kind: "edit",
    done: { one: "edited a file", many: (n) => `edited ${n} files` },
    live: { one: "editing a file", many: (n) => `editing ${n} files` },
  },
  {
    kind: "read",
    done: { one: "read a file", many: (n) => `read ${n} files` },
    live: { one: "reading a file", many: (n) => `reading ${n} files` },
  },
  {
    kind: "search",
    done: { one: "ran a search", many: (n) => `ran ${n} searches` },
    live: { one: "searching", many: (n) => `running ${n} searches` },
  },
  {
    kind: "fetch",
    done: { one: "fetched a page", many: (n) => `fetched ${n} pages` },
    live: { one: "fetching a page", many: (n) => `fetching ${n} pages` },
  },
  {
    kind: "agent",
    done: { one: "ran an agent", many: (n) => `ran ${n} agents` },
    live: { one: "running an agent", many: (n) => `running ${n} agents` },
  },
  {
    kind: "other",
    done: { one: "used a tool", many: (n) => `used ${n} tools` },
    live: { one: "using a tool", many: (n) => `using ${n} tools` },
  },
];

const KNOWN = new Set(KINDS.map((k) => k.kind).filter((k) => k !== "other"));

// --- agent communication (the chimaera MCP server) ---------------------------

/** The agent-communication tools every agent has (plan §3), in the order a
 *  group title says them. */
const COMMS_VERBS = ["message_agent", "read_agent", "read_messages", "workspace_agents"] as const;
export type CommsVerb = (typeof COMMS_VERBS)[number];

export interface CommsCall {
  verb: CommsVerb;
  /** Who: `message_agent`'s `to`, `read_agent`'s `agent`; null = not known. */
  target: string | null;
}

/** How the drivers title an MCP call — claude `message_agent (chimaera)`,
 *  codex `chimaera.message_agent` (an item) or `chimaera · message_agent` (an
 *  approval) — plus the raw `mcp__chimaera__message_agent` name. */
const COMMS_TITLE = [
  /^mcp__chimaera__([a-z_]+)(.*)$/,
  /^([a-z_]+) \(chimaera\)(.*)$/,
  /^chimaera(?:\.| · )([a-z_]+)(.*)$/,
];
/** An argument the title carries after the name: `→ loader refactor` (the
 *  claude teammate-message shape, a `: text` after it dropped) or `: s-1a2b`. */
const COMMS_TARGET = /^\s*(?:(?:→|->)\s*(.+?)(?::\s.*)?|:\s*(.+))$/;

function isCommsVerb(v: string): v is CommsVerb {
  return (COMMS_VERBS as readonly string[]).includes(v);
}

function cleanTarget(raw: string | undefined | null): string | null {
  const t = (raw ?? "").trim().replace(/^["'“]|["'”]$/g, "").trim();
  return t === "" ? null : t;
}

/** The agent-communication call a tool row is, from its title (and its
 *  input when the caller has it); null for every other tool. */
export function commsCall(title: string, input?: Record<string, unknown> | null): CommsCall | null {
  for (const re of COMMS_TITLE) {
    const m = re.exec(title.trim());
    if (m === null || !isCommsVerb(m[1])) continue;
    const verb = m[1];
    const arg = verb === "message_agent" ? input?.to : verb === "read_agent" ? input?.agent : undefined;
    const fromTitle = COMMS_TARGET.exec(m[2] ?? "");
    const target =
      typeof arg === "string"
        ? cleanTarget(arg)
        : verb === "message_agent" || verb === "read_agent"
          ? cleanTarget(fromTitle?.[1] ?? fromTitle?.[2])
          : null;
    return { verb, target };
  }
  return null;
}

// Session names come from `agentNameLookup.ts`: the app shell sets them, and
// importing that one small module keeps this file out of the always-loaded
// entry bundle (vite.config.ts holds it to a budget).
export { setAgentNames } from "./agentNameLookup";

/** A recipient as a sentence says it: the two reserved addresses in words,
 *  a session id by its name. */
function targetLabel(target: string): string {
  if (target === "mastermind") return "the Mastermind";
  if (target === "everyone") return "everyone";
  if (/^s-[0-9a-f]{6,}$/.test(target)) return agentName(target) ?? target;
  return target;
}

/** A comms call's card title: "Message to loader refactor", "Checked
 *  messages", "Listed agents", "Read loader refactor's work" — or, when the
 *  title named no one, "Sent a message", "Read another agent's work". */
export function commsTitle(call: CommsCall): string {
  switch (call.verb) {
    case "message_agent":
      // The drivers' MCP titles carry no arguments today; the recipient
      // shows once one does (`message_agent (chimaera) → fix CI`).
      return call.target !== null ? `Message to ${targetLabel(call.target)}` : "Sent a message";
    case "read_messages":
      return "Checked messages";
    case "workspace_agents":
      return "Listed agents";
    case "read_agent":
      return call.target !== null ? `Read ${targetLabel(call.target)}'s work` : "Read another agent's work";
  }
}

// --- showing a web app (the chimaera MCP `open_browser` tool) ----------------

/** An `open_browser` call: the address it showed (`localhost:8000`,
 *  `localhost:8888/lab` — the query and fragment left off the title, since a
 *  Jupyter `?token=` is a credential), and whether a pane was opened. */
export interface BrowserCall {
  address: string | null;
  opened: boolean;
}

/** Where a path stops reading as a label. */
const ADDRESS_PATH_MAX = 32;

function shortAddress(url: string): string | null {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return null;
  }
  if (u.protocol !== "http:") return null;
  const path = u.pathname === "/" ? "" : u.pathname;
  const shown = path.length > ADDRESS_PATH_MAX ? `${path.slice(0, ADDRESS_PATH_MAX - 1)}…` : path;
  return `${u.host}${shown}`;
}

/** The address in the daemon's own result sentence ("…a browser pane for
 *  http://…: a window…", "…Tell the user the URL (http://…) so…"). */
const RESULT_URL = /\bhttp:\/\/[^\s()]+?(?=:\s|\)|\s|$)/;

/** The `open_browser` call a tool row is; null for every other tool. The
 *  address comes from the call's input (claude), else from the daemon's own
 *  result sentence, which is all codex rows carry. A refusal fails the call;
 *  "no window is connected" succeeds but opened nothing — both read as not
 *  opened. */
export function browserCall(t: {
  tool: string;
  title?: string;
  status?: string;
  nativeInput?: unknown;
  content?: { kind: string; text?: string | null } | null;
}): BrowserCall | null {
  const title = t.title?.trim();
  if (t.tool !== "other" || title === undefined) return null;
  if (!COMMS_TITLE.some((re) => re.exec(title)?.[1] === "open_browser")) return null;
  const input = t.nativeInput;
  const fromInput =
    typeof input === "object" && input !== null && typeof (input as { url?: unknown }).url === "string"
      ? (input as { url: string }).url
      : null;
  const result = t.content?.kind === "output" ? (t.content.text ?? "") : "";
  const url = fromInput ?? RESULT_URL.exec(result)?.[0] ?? null;
  return {
    address: url !== null ? shortAddress(url.trim()) : null,
    opened: t.status !== "failed" && !result.startsWith("Not opened"),
  };
}

/** An `open_browser` card title: "Showed localhost:8000 in a browser pane",
 *  "Showing …" while it runs, "Didn't open …" when nothing opened. */
export function browserTitle(call: BrowserCall, live: boolean): string {
  const what = call.address ?? "a page";
  if (live) return `Showing ${what} in a browser pane`;
  return call.opened ? `Showed ${what} in a browser pane` : `Didn't open ${what} in a browser pane`;
}

// --- open items (the chimaera MCP `open_items` tool) --------------------------

/** An `open_items` call: the agent noting the decisions it made and the
 *  questions it left open. The daemon's drivers hide its row (the transcript
 *  shows "Left open · …" lines instead); this words it for a driver that
 *  does not. */
export function isOpenItemsCall(t: { tool: string; title?: string }): boolean {
  const title = t.title?.trim();
  if (t.tool !== "other" || title === undefined) return false;
  return COMMS_TITLE.some((re) => re.exec(title)?.[1] === "open_items");
}

/** An `open_items` card title: "Noted open items", "Noting …" while it runs. */
export function openItemsTitle(live: boolean): string {
  return live ? "Noting open items" : "Noted open items";
}

/** A row's title as its head draws it: the kind of call in the prose face
 *  (`name`), what it acted on after it (`detail`, in mono when it is a
 *  path, a pattern, a URL or a command). */
export interface ToolTitleParts {
  name: string | null;
  detail: string;
  mono: boolean;
}

/** Kinds whose detail is literal text rather than a sentence. */
const LITERAL_KINDS = new Set(["execute", "read", "edit", "search", "fetch", "delete", "move"]);

/** The shell tools a driver names in a command's title: Claude titles
 *  `Bash` / `PowerShell` calls "Bash: <command>". Codex and the ACP agents
 *  title a command with the command itself. */
const SHELL_TITLE_NAMES = new Set(["Bash", "PowerShell"]);

/**
 * Drivers title a call "Tool: detail" ("Read: calc.py", "Bash: git status").
 * The head draws the two halves apart, and a command without its tool's
 * name: the row's mark already says it ran in a shell, and the driver's
 * whole title stays on hover. Only a title that leads with the call's own
 * name, or with one capitalised word, splits: a command that merely
 * contains ": " ("echo a: b") is left whole. A command row splits only on
 * its own tool's name (or a known shell tool's), since a raw command may
 * itself start "Note: …".
 */
export function toolTitleParts(t: { tool: string; title: string; nativeName?: string }, shown: string): ToolTitleParts {
  // Reworded for reading (agent communication, the browser): one sentence.
  if (shown !== t.title) return { name: null, detail: shown, mono: false };
  const mono = LITERAL_KINDS.has(t.tool);
  const native = t.nativeName ?? "";
  let name: string | null = null;
  let detail = shown;
  if (native !== "" && shown.startsWith(`${native}: `) && shown.length > native.length + 2) {
    name = native;
    detail = shown.slice(native.length + 2);
  } else {
    const m = /^([A-Z][A-Za-z]{1,19}): (\S[\s\S]*)$/.exec(shown);
    if (m !== null && (t.tool !== "execute" || (native === "" && SHELL_TITLE_NAMES.has(m[1])))) [, name, detail] = m;
  }
  if (name === null) return { name: null, detail: shown, mono: t.tool === "execute" };
  return { name: t.tool === "execute" ? null : name, detail, mono };
}

/** A tool row's title as the card shows it: agent-communication and browser
 *  calls in words, every other tool as the driver titled it. */
export function readableToolTitle(t: {
  tool: string;
  title: string;
  status?: string;
  nativeInput?: unknown;
  content?: { kind: string; text?: string | null } | null;
}): string {
  if (t.tool !== "other") return t.title;
  const browser = browserCall(t);
  if (browser !== null) return browserTitle(browser, isLive({ status: t.status ?? "" }));
  if (isOpenItemsCall(t)) return openItemsTitle(isLive({ status: t.status ?? "" }));
  const call = commsCall(t.title);
  return call === null ? t.title : commsTitle(call);
}

interface CommsPhrase extends Phrase {
  /** A lone call whose target is known names it. */
  named?: (target: string) => string;
}

const COMMS_PHRASES: Record<CommsVerb, { done: CommsPhrase; live: CommsPhrase }> = {
  message_agent: {
    done: { one: "sent a message", many: (n) => `sent ${n} messages`, named: (t) => `messaged ${t}` },
    live: { one: "sending a message", many: (n) => `sending ${n} messages`, named: (t) => `messaging ${t}` },
  },
  read_agent: {
    done: { one: "read an agent's work", many: (n) => `read ${n} agents' work`, named: (t) => `read ${t}'s work` },
    live: {
      one: "reading an agent's work",
      many: (n) => `reading ${n} agents' work`,
      named: (t) => `reading ${t}'s work`,
    },
  },
  read_messages: {
    done: { one: "checked messages", many: (n) => `checked messages ${n} times` },
    live: { one: "checking messages", many: () => "checking messages" },
  },
  workspace_agents: {
    done: { one: "listed agents", many: (n) => `listed agents ${n} times` },
    live: { one: "listing agents", many: () => "listing agents" },
  },
};

/** The comms calls among `tools`, as phrases (all of one tense). */
function commsPhrases(tools: LabelledTool[], live: boolean): string[] {
  const calls = tools.flatMap((t) => {
    const c = t.tool === "other" && t.title !== undefined ? commsCall(t.title) : null;
    return c === null ? [] : [c];
  });
  const out: string[] = [];
  for (const verb of COMMS_VERBS) {
    const of = calls.filter((c) => c.verb === verb);
    if (of.length === 0) continue;
    const p = COMMS_PHRASES[verb][live ? "live" : "done"];
    const target = of.length === 1 ? of[0].target : null;
    out.push(target !== null && p.named !== undefined ? p.named(targetLabel(target)) : of.length === 1 ? p.one : p.many(of.length));
  }
  return out;
}

/** The `open_browser` calls among `tools`, as phrases (all of one tense): a
 *  lone call names its address. */
function browserPhrases(tools: LabelledTool[], live: boolean): string[] {
  const calls = tools.flatMap((t) => {
    const c = browserCall(t);
    return c === null ? [] : [c];
  });
  const phrase = (of: BrowserCall[], verb: string, plural: string): string[] => {
    if (of.length === 0) return [];
    if (of.length === 1) return [`${verb} ${of[0].address ?? "a page"} in a browser pane`];
    return [`${verb} ${of.length} ${plural}`];
  };
  if (live) return phrase(calls, "showing", "pages in browser panes");
  return [
    ...phrase(calls.filter((c) => c.opened), "showed", "pages in browser panes"),
    ...phrase(calls.filter((c) => !c.opened), "didn't open", "browser panes"),
  ];
}

/** The `open_items` calls among `tools` as one phrase: however many times
 *  the agent restated its list, it noted its open items. */
function openItemsPhrases(tools: LabelledTool[], live: boolean): string[] {
  if (!tools.some(isOpenItemsCall)) return [];
  return [live ? "noting open items" : "noted open items"];
}

/** Calls the count says in words rather than as "used a tool". */
function isCommsTool(t: LabelledTool): boolean {
  return (
    t.tool === "other" &&
    t.title !== undefined &&
    (commsCall(t.title) !== null || browserCall(t) !== null || isOpenItemsCall(t))
  );
}

/** Still running — said in the present tense, and a live dot on its line. */
export function isLive(t: { status: string }): boolean {
  return t.status === "pending" || t.status === "in_progress";
}

/** How many of `tools` a phrase counts: edits by distinct file (an edit
 *  without a path still counts once), everything else by call. */
function count(tools: LabelledTool[]): number {
  const files = new Set<string>();
  let pathless = 0;
  for (const t of tools) {
    if (t.tool === "edit" && t.locations.length > 0) for (const l of t.locations) files.add(l);
    else pathless++;
  }
  return files.size + pathless;
}

/** "ran 2 commands, reading a file" — lowercase, finished work first. */
export function countPhrase(tools: LabelledTool[]): string {
  const parts: string[] = [];
  for (const live of [false, true]) {
    for (const k of KINDS) {
      // Agent-communication calls say what they did, ahead of the
      // catch-all "used a tool".
      if (k.kind === "other") {
        const now = tools.filter((t) => isLive(t) === live);
        parts.push(...commsPhrases(now, live), ...browserPhrases(now, live), ...openItemsPhrases(now, live));
      }
      const of = tools.filter(
        (t) =>
          isLive(t) === live &&
          (k.kind === "other" ? !KNOWN.has(t.tool) && !isCommsTool(t) : t.tool === k.kind),
      );
      const n = count(of);
      if (n === 0) continue;
      const p = live ? k.live : k.done;
      // A lone agent is named: which delegation is running matters more
      // than that one is.
      const agentName =
        k.kind === "agent" && n === 1 ? of[0].title?.replace(/^(Agent|Task): /, "") : undefined;
      if (agentName !== undefined && agentName !== "") {
        parts.push(`${live ? "running" : "ran"} agent “${agentName}”`);
        continue;
      }
      parts.push(n === 1 ? p.one : p.many(n));
    }
  }
  return parts.join(", ");
}

export function capitalize(s: string): string {
  return s.length > 0 ? s[0].toUpperCase() + s.slice(1) : s;
}

/** The fields of a tool row its run's health reads. */
export interface HealthTool {
  tool: string;
  title: string;
  status: string;
  locations: string[];
  denied: boolean;
  /** The shell command the call ran; absent on execute-kind calls that run
   *  none (claude's BashOutput / KillShell) and on pre-field journals. */
  command?: string | null;
}

/** The rest of a run's turn: `tools[from..]` are the calls made after it.
 *  Thought rows split one turn's calls into several groups, and the retry
 *  that fixed a failure usually lands in a later one. */
export interface TurnTail {
  tools: readonly HealthTool[];
  from: number;
}

/** Whether `later` completing undoes `failed`. Commands have no target to
 *  match (the title is the command line, which a retry almost always
 *  rewrites), so any later successful command counts — one that ran a
 *  command, not a background-output read or a kill. Everything else must
 *  hit the same file, or failing that the same title. */
function recovers(failed: HealthTool, later: HealthTool): boolean {
  if (later.status !== "completed" || later.denied || later.tool !== failed.tool) return false;
  if (failed.tool === "execute" && typeof later.command === "string") return true;
  return failed.locations.length > 0
    ? later.locations.some((l) => failed.locations.includes(l))
    : later.title === failed.title;
}

/** A run's failure badge. A failure is RECOVERED when a later call in the
 *  same turn made up for it (the read-before-write dance, a retried or
 *  reworked command) — a net-success run shouldn't wear the hard red badge.
 *  Presentation only: the failed row inside still shows its own error.
 *  Denials never recover (the user said no); a failure with no matching
 *  later success stays hard. Later calls in the run itself count, and so do
 *  those in `tail`. */
export function toolRunHealth(tools: HealthTool[], tail?: TurnTail): "failed" | "recovered" | null {
  const failed = tools.some((t, i) => {
    if (t.denied) return true;
    if (t.status !== "failed") return false;
    if (tools.some((s, j) => j > i && recovers(t, s))) return false;
    if (tail === undefined) return true;
    for (let j = tail.from; j < tail.tools.length; j++) if (recovers(t, tail.tools[j])) return false;
    return true;
  });
  if (failed) return "failed";
  return tools.some((t) => t.status === "failed" || t.denied) ? "recovered" : null;
}

/** Where a description stops reading as a label. */
const DESCRIPTION_MAX = 160;

/** What a command says it is doing, in the agent's own plain words —
 *  claude's Bash `description` ("Sum the BAM sizes") — on one line; null when
 *  the wire gave none (codex commands, ACP rows, whose titles already are
 *  the readable label). Execute rows only: other tools' `description`
 *  arguments say something else (an Artifact's gallery caption, a
 *  CronCreate's or an MCP tool's own field), not what the call is doing. */
export function toolDescription(t: { tool: string; nativeInput?: unknown }): string | null {
  if (t.tool !== "execute") return null;
  const input = t.nativeInput;
  if (typeof input !== "object" || input === null) return null;
  // claude Bash says `description`; Antigravity's run_command, `toolSummary`.
  const said = input as { description?: unknown; toolSummary?: unknown };
  const raw = typeof said.description === "string" ? said.description : said.toolSummary;
  if (typeof raw !== "string") return null;
  const line = raw.replace(/\s+/g, " ").trim();
  if (line === "") return null;
  return line.length > DESCRIPTION_MAX ? `${line.slice(0, DESCRIPTION_MAX - 1)}…` : line;
}

/** The fields a run's elapsed reads. */
export interface TimedTool {
  status: string;
  startedAtMs?: number;
  endedAtMs?: number;
}

/** How long a run of calls has taken: from its first start to now while any
 *  call runs (`nowMs` on the journal's clock), else to its last recorded
 *  end. Null when the rows carry no times (old journals) or no end was ever
 *  seen (a row reconciled at turn end). */
export function toolSpanMs(tools: readonly TimedTool[], nowMs: number): number | null {
  let start = Infinity;
  let end = -Infinity;
  let live = false;
  for (const t of tools) {
    if (t.startedAtMs !== undefined) start = Math.min(start, t.startedAtMs);
    if (t.endedAtMs !== undefined) end = Math.max(end, t.endedAtMs);
    if (isLive(t)) live = true;
  }
  if (start === Infinity) return null;
  if (live) return Math.max(0, nowMs - start);
  return end === -Infinity ? null : Math.max(0, end - start);
}

/** A run's elapsed as its line shows it: nothing under a second (a quick
 *  read needs no clock), else the chat's one ladder ("7s", "1m 04s"). */
export function spanLabel(ms: number | null): string | null {
  if (ms === null || ms < 1000) return null;
  return formatElapsedSeconds(Math.floor(ms / 1000));
}

/** A timed activity unit (a thought or tool row). */
export interface TimedSpan {
  startedAtMs?: number;
  endedAtMs?: number;
  live?: boolean;
}

/** Total elapsed across a mixed run of thoughts and tool rows. While `runLive`
 *  or any item is live, measures from the earliest start to `nowMs`; once
 *  settled, to the latest recorded end. */
export function activitySpanMs(
  items: readonly TimedSpan[],
  nowMs: number,
  runLive = false,
): number | null {
  let start = Infinity;
  let end = -Infinity;
  let live = runLive;
  for (const item of items) {
    if (item.startedAtMs !== undefined && item.startedAtMs > 0) start = Math.min(start, item.startedAtMs);
    if (item.endedAtMs !== undefined && item.endedAtMs > 0) end = Math.max(end, item.endedAtMs);
    if (item.live) live = true;
  }
  if (start === Infinity) return null;
  if (live) return Math.max(0, nowMs - start);
  return end === -Infinity ? null : Math.max(0, end - start);
}

const STEP_TARGET_MAX = 64;

function clipTarget(s: string, max = STEP_TARGET_MAX): string {
  const flat = s.replace(/\s+/g, " ").trim();
  return flat.length > max ? `${flat.slice(0, max - 1)}…` : flat;
}

/** Basename of a file path (forward or back slash), keeping a trailing slash
 *  stripped so directories read cleanly too. */
function shortPath(path: string): string {
  const clean = path.trim().replace(/[\\/]+$/, "");
  if (clean === "") return path.trim();
  const slash = Math.max(clean.lastIndexOf("/"), clean.lastIndexOf("\\"));
  return slash >= 0 ? clean.slice(slash + 1) : clean;
}

/** Strip a driver's tool-name prefix (`Read: `, `Grep: `, `Bash: `, etc.)
 *  before inserting a target into a humanized verb phrase. */
function stripPrefix(raw: string, re: RegExp): string {
  return raw.replace(re, "").trim();
}

/** Strip a leading `cd "…" && ` shell wrapper so execute steps name the
 *  command being run rather than the session's working directory. */
function cleanCommand(raw: string): string {
  return raw
    .replace(/^(?:Bash|Shell|Run|Terminal|Command|run_command|execute)(?:\s*:\s*|$)/i, "")
    .replace(/^cd\s+(?:"[^"]*"|'[^']*'|\S+)\s*&&\s*/i, "")
    .replace(/\s+/g, " ")
    .trim();
}

/** One clean, provider-agnostic step phrase for a tool call — used by the
 *  compact live timeline so Codex and ACP agents read with the same clarity
 *  as Claude's described Bash calls. */
export function stepLabel(tool: LabelledTool, live = isLive(tool)): string {
  if (tool.tool === "other") {
    const browser = browserCall(tool);
    if (browser !== null) return browserTitle(browser, live);
    const comms = tool.title !== undefined ? commsCall(tool.title) : null;
    if (comms !== null) {
      const phrases = commsPhrases([tool], live);
      if (phrases.length > 0) return capitalize(phrases[0]);
    }
  }
  const desc = toolDescription(tool);
  if (desc !== null) return desc;
  if (!live && tool.summary !== null && tool.summary !== "") return tool.summary;

  const title = (tool.title ?? "").trim();
  const locs = tool.locations.filter((l) => l.trim() !== "");

  switch (tool.tool) {
    case "read": {
      if (locs.length > 0) {
        const more = locs.length > 1 ? ` +${locs.length - 1}` : "";
        return `${live ? "Reading" : "Read"} ${clipTarget(shortPath(locs[0]))}${more}`;
      }
      const target = stripPrefix(title, /^(?:Reading|Read|View|Open|read_file|view_file)(?:[:\s]\s*|$)/i);
      return target !== "" ? `${live ? "Reading" : "Read"} ${clipTarget(target)}` : live ? "Reading a file" : "Read a file";
    }
    case "edit": {
      if (locs.length > 0) {
        const more = locs.length > 1 ? ` +${locs.length - 1}` : "";
        return `${live ? "Editing" : "Edited"} ${clipTarget(shortPath(locs[0]))}${more}`;
      }
      const target = stripPrefix(
        title,
        /^(?:Editing|Edited|Edit|Write|Writing|Patch|Update|edit_file|write_file|apply_patch)(?:[:\s]\s*|$)/i,
      );
      return target !== "" ? `${live ? "Editing" : "Edited"} ${clipTarget(target)}` : live ? "Editing a file" : "Edited a file";
    }
    case "search": {
      const target = stripPrefix(
        title,
        /^(?:Searching|Searched|Search|Grep|Glob|Find|grep_search|find_by_name|list_dir)(?:[:\s]\s*|$)/i,
      );
      return target !== "" ? `${live ? "Searching" : "Searched"} ${clipTarget(target)}` : live ? "Searching" : "Ran a search";
    }
    case "execute": {
      const cmd = cleanCommand(title !== "" ? title : (tool.command ?? ""));
      return cmd !== "" ? `${live ? "Running" : "Ran"} ${clipTarget(cmd)}` : live ? "Running a command" : "Ran a command";
    }
    case "agent": {
      const name = stripPrefix(title, /^(?:Agent|Task)(?:\s*:\s*|$)/i);
      return name !== "" ? `${live ? "Running" : "Ran"} agent “${clipTarget(name, 48)}”` : live ? "Running an agent" : "Ran an agent";
    }
    case "fetch": {
      const target = stripPrefix(title, /^(?:Fetching|Fetched|WebFetch|WebSearch|Fetch)(?:[:\s]\s*|$)/i);
      return target !== "" ? `${live ? "Fetching" : "Fetched"} ${clipTarget(target)}` : live ? "Fetching a page" : "Fetched a page";
    }
    default: {
      if (title !== "") return clipTarget(readableToolTitle({ ...tool, title }), 72);
      return capitalize(countPhrase([tool]));
    }
  }
}

/** A group's line. While calls run it says what the newest described one is
 *  doing, in the agent's words ("Locating the notify code"); settled, the
 *  agent's own batch labels come first, then a lone described call's
 *  description, then readable counts. */
export function toolGroupTitle(tools: LabelledTool[]): string {
  for (let i = tools.length - 1; i >= 0; i--) {
    if (!isLive(tools[i])) continue;
    const doing = toolDescription(tools[i]);
    if (doing !== null) return doing;
  }
  if (tools.length === 1 && (tools[0].summary ?? "") === "") {
    const said = toolDescription(tools[0]);
    if (said !== null) return said;
  }
  const labels: string[] = [];
  let lastLabelled = -1;
  tools.forEach((t, i) => {
    if (t.summary === null || t.summary === "") return;
    if (!labels.includes(t.summary)) labels.push(t.summary);
    lastLabelled = i;
  });
  const rest = countPhrase(tools.slice(lastLabelled + 1));
  if (labels.length === 0) return capitalize(rest);
  return rest === "" ? labels.join(" · ") : `${labels.join(" · ")} · ${rest}`;
}

/** The content fields a change size reads (`ToolContent`'s diff shape). */
export interface DiffContent {
  kind: string;
  old_text?: string | null;
  new_text?: string;
  truncated?: boolean;
  diffs?: DiffContent[];
}

/** The fields of a tool row its change size reads. */
export interface ChangedTool {
  status: string;
  /** The user rejected it: an ACP agent may still report it `completed`. */
  denied?: boolean;
  content?: DiffContent | null;
}

/** One diff's size, cached on the content object: the reducer replaces a
 *  row's content whole (only streamed `output` text mutates in place), so a
 *  diff is computed once however often its group's line re-derives. */
const statCache = new WeakMap<object, { added: number; removed: number } | null>();

/** Null when the diff cannot say exactly what changed: its text was cut to
 *  fit (`truncated`), or it has no old text. A missing old text is not proof
 *  of a new file: Claude's `Write` replaces a file whole and sends only the
 *  new text, and Codex's update carries hunks in `new_text` alone. */
function diffSize(d: DiffContent): { added: number; removed: number } | null {
  let stat = statCache.get(d);
  if (stat === undefined) {
    // Linear, not the opened diff's LCS (`changeSize` says where they differ).
    stat = d.truncated === true || d.old_text == null ? null : changeSize(d.old_text, d.new_text ?? "");
    statCache.set(d, stat);
  }
  return stat;
}

/** "+54 −3": how much a run of calls changed, summed over its finished
 *  edits (a diff, or a batch of them). A call still waiting or running, one
 *  that failed or that the user denied, changed nothing; a diff whose size
 *  is not exact ({@link diffSize}) is left out rather than guessed. Null
 *  when nothing countable changed. */
export function toolChangeSize(tools: readonly ChangedTool[]): { added: number; removed: number } | null {
  let added = 0;
  let removed = 0;
  for (const t of tools) {
    if (t.status !== "completed" || t.denied === true || t.content == null) continue;
    const parts = t.content.kind === "diff" ? [t.content] : t.content.kind === "batch" ? (t.content.diffs ?? []) : [];
    for (const d of parts) {
      if (d.kind !== "diff") continue;
      const size = diffSize(d);
      if (size === null) continue;
      added += size.added;
      removed += size.removed;
    }
  }
  return added + removed > 0 ? { added, removed } : null;
}
