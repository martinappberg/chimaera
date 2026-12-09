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
/** Open views and agents the block lists before it says "and N more". */
const LIST_MAX = 12;

export interface AssistantAgent {
  id: string;
  name: string;
  /** How the window words its state ("working", "waiting on you", "idle"). */
  state: string;
}

export interface AssistantContext {
  /** The focused view, in words ("file src/align.py", "agent QC figures (s-1a2b3c4d)"). */
  focused: string | null;
  /** The other open views, in words. */
  open: string[];
  /** Where the selection is ("paper.pdf, p. 3 region"), and its text ("" for a region). */
  selection: { where: string; text: string; image: boolean } | null;
  agents: AssistantAgent[];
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
  if (ctx.focused !== null) out.push(`focused: ${line(ctx.focused)}`);
  if (ctx.open.length > 0) out.push(`also open: ${listed(ctx.open.map(line))}`);
  if (ctx.agents.length > 0) {
    out.push(`agents: ${listed(ctx.agents.map((a) => `${line(a.name)} (${a.id}, ${a.state})`))}`);
  }
  if (ctx.selection !== null) {
    const sel = ctx.selection;
    out.push(`selected in ${line(sel.where)}${sel.image ? " (the selected region is attached as an image)" : ""}:`);
    const text = sel.text.trim();
    if (text !== "") {
      const cut = text.length > SELECTION_MAX ? `${text.slice(0, SELECTION_MAX)}…` : text;
      for (const l of cut.split("\n")) out.push(`> ${l}`);
    }
  }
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
