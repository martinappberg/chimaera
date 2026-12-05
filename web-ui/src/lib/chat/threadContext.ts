/**
 * A thread started with context: the daemon writes the thread's first user
 * message itself (origin `thread`), the parent conversation's recent lines
 * quoted ahead of the user's own words:
 *
 * ```
 * [context from "NAME" (SID) — … read_agent SID shows more.]
 * > user: …
 * > assistant: …
 * [end of context]
 *
 * THE USER'S FIRST MESSAGE
 * ```
 *
 * or, with no first message, `[end of context: …an instruction…]` and
 * nothing after it. The transcript shows the block as a closed "Context from
 * NAME" disclosure and the user's words as the bubble. Pure, so the shape is
 * tested; anything else is not a context block (null) and shows as it came.
 */

export interface ThreadContext {
  /** The parent conversation's name, as the daemon wrote it. */
  name: string;
  /** The quoted lines, without their `> ` lead: plain text, never markup
   *  (other agents' and users' words). */
  lines: string[];
  /** The user's own first message; empty when the thread started without one. */
  body: string;
}

const HEAD = '[context from "';
const END = "[end of context";

export function parseThreadContext(text: string): ThreadContext | null {
  if (!text.startsWith(HEAD)) return null;
  const all = text.split("\n");
  const head = all[0];
  const close = head.indexOf('"', HEAD.length);
  if (close === -1 || !head.endsWith("]")) return null;
  const name = head.slice(HEAD.length, close);
  const lines: string[] = [];
  let at = 1;
  for (; at < all.length; at++) {
    const line = all[at];
    if (line.startsWith("> ")) lines.push(line.slice(2));
    else break;
  }
  const end = all[at];
  if (end === undefined || !end.startsWith(END) || !end.endsWith("]")) return null;
  const rest = all.slice(at + 1);
  if (end === `${END}]`) {
    // Nothing after, or a blank line and then the user's words.
    if (rest.length === 0 || rest.every((l) => l.trim() === "")) return { name, lines, body: "" };
    if (rest[0] !== "") return null;
    return { name, lines, body: rest.slice(1).join("\n").trim() };
  }
  if (!end.startsWith(`${END}:`)) return null;
  // The instruction form ends the message.
  return rest.every((l) => l.trim() === "") ? { name, lines, body: "" } : null;
}
