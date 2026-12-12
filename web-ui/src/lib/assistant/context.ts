/**
 * The workspace context a question to the assistant carries.
 *
 * The daemon knows the sessions; only the window knows what the user is
 * looking at. So every question the floating assistant sends starts with a
 * short block naming the focused view, what is open, the selection and the
 * agents as this window shows them, then the user's words:
 *
 * ```
 * [workspace context: what the user's window shows right now]
 * focused: file src/align.py
 * …
 * [end of context]
 *
 * the question
 * ```
 *
 * The assistant's role prompt (`launcher::MASTERMIND_SYSTEM_PROMPT`) names
 * the block; a transcript shows only the words after it
 * (`parseAssistantMessage`). Pure: the app gathers the facts.
 */

const HEAD = "[workspace context";
const END = "[end of context]";
/** Characters of a selection the block quotes. */
export const SELECTION_MAX = 2000;

/** What chi is asked when the user spins the conversation off: its answer
 *  is the brief a new session starts from. Sent as written (it reads as a
 *  request in the transcript), and recognized by these exact words. */
export const SPIN_OFF_ASK =
  "Spin this off into its own session. Write a short brief for a fresh agent that has not seen this conversation: " +
  "what I am trying to do, where things stand, what to do next, and the files that matter. " +
  "Reply with only the brief, no preamble.";

/** The latest exchange in a chat's blocks: the last thing the user sent
 *  (without its context block) and the prose that came after it. */
export function latestExchange(
  blocks: readonly { kind: string; text?: string }[],
  /** Leave out exchanges that asked exactly this (a finished hand-off). */
  skip?: string,
): { question: string; answer: string } | null {
  const body = (k: number) => parseAssistantMessage(blocks[k].text ?? "")?.body ?? blocks[k].text ?? "";
  let end = blocks.length;
  let i = end - 1;
  for (;;) {
    while (i >= 0 && blocks[i].kind !== "user") i -= 1;
    if (i < 0) return null;
    if (skip === undefined || body(i) !== skip) break;
    end = i;
    i -= 1;
  }
  const question = body(i);
  const parts: string[] = [];
  for (let j = i + 1; j < end; j += 1) {
    const b = blocks[j];
    if (b.kind === "message" && (b.text ?? "").trim() !== "") parts.push(b.text ?? "");
  }
  return { question, answer: parts.join("\n\n") };
}
/** Open views and agents the block lists before it says "and N more". */
const LIST_MAX = 12;

export interface AssistantAgent {
  id: string;
  name: string;
  /** How the window words its state ("working", "waiting on you", "idle"). */
  state: string;
}

export interface AssistantContext {
  /** A short roster summary even when the named rows below are capped. */
  workspace?: string;
  /** Closed conversations, distinct from finished turns in live chats. */
  recent?: string[];
  /** The focused view, in words ("file src/align.py", "agent QC figures (s-1a2b3c4d)"). */
  focused: string | null;
  /** The other open views, in words. */
  open: string[];
  /** Where the selection is ("paper.pdf, p. 3 region"), and its text ("" for a region). */
  selection: { where: string; text: string; image: boolean } | null;
  agents: AssistantAgent[];
  /** How much the card can show: the answer is asked to fit it. Absent
   *  where there is room for any answer. */
  room?: "small" | "medium" | "large";
}

function listed(items: string[]): string {
  if (items.length <= LIST_MAX) return items.join(" · ");
  return `${items.slice(0, LIST_MAX).join(" · ")} · and ${items.length - LIST_MAX} more`;
}

/** One line of the block: never a line break inside a fact. */
const line = (s: string): string => s.replace(/\s+/g, " ").trim();

/** The block's lines for `ctx` ("" when the window knows nothing worth saying). */
export function composeContext(ctx: AssistantContext): string {
  const out: string[] = [];
  if (ctx.workspace) out.push(`workspace: ${line(ctx.workspace)}`);
  if (ctx.focused !== null) out.push(`focused: ${line(ctx.focused)}`);
  if (ctx.open.length > 0) out.push(`also open: ${listed(ctx.open.map(line))}`);
  if (ctx.agents.length > 0) {
    out.push(`agents: ${listed(ctx.agents.map((a) => `${line(a.name)} (${a.id}, ${a.state})`))}`);
  }
  if (ctx.recent?.length) out.push(`recently closed: ${listed(ctx.recent.map(line))}`);
  if (ctx.selection !== null) {
    const sel = ctx.selection;
    out.push(`selected in ${line(sel.where)}${sel.image ? " (the selected region is attached as an image)" : ""}:`);
    const text = sel.text.trim();
    if (text !== "") {
      const cut = text.length > SELECTION_MAX ? `${text.slice(0, SELECTION_MAX)}…` : text;
      for (const l of cut.split("\n")) out.push(`> ${l}`);
    }
  }
  if (ctx.room !== undefined) out.push("answer shape: open with one short sentence that is the whole answer in brief, then the rest");
  if (ctx.room === "small") out.push("answer space: a small card, so answer in two or three plain sentences");
  else if (ctx.room === "medium") out.push("answer space: a medium card, so answer in a short paragraph or a few bullets");
  if (out.length === 0) return "";
  return `${HEAD}: what the user's window shows right now]\n${out.join("\n")}\n${END}`;
}

/** The whole message: the block, a blank line, the user's words. */
export function composeAssistantMessage(ctx: AssistantContext, words: string): string {
  const block = composeContext(ctx);
  return block === "" ? words : `${block}\n\n${words}`;
}

/** The user's own words of a message `composeAssistantMessage` built, and
 *  the block's lines; null for any other text (shown as it came). */
export function parseAssistantMessage(text: string): { body: string; lines: string[] } | null {
  if (!text.startsWith(HEAD)) return null;
  const end = text.indexOf(`\n${END}\n\n`);
  if (end < 0) return null;
  const head = text.indexOf("\n");
  return {
    body: text.slice(end + END.length + 3),
    lines: head < end ? text.slice(head + 1, end).split("\n") : [],
  };
}
