/**
 * The choices a new thread starts with (`ThreadOptions.svelte`): which agent,
 * which of its models, whether it gets a worktree, and whether it starts
 * with where this conversation stands. Shared by an agent's
 * suggestion card and the composer's "New thread" popover. Pure, so the
 * fallbacks are tested.
 */
import type { AgentInfo } from "../workspace/launcher";

export interface ThreadAgent {
  id: string;
  name: string;
  models: { id: string; label: string }[];
}

export interface ThreadChoice {
  agent: string;
  /** null: send no model (the same agent keeps the conversation's own, any
   *  other agent starts on its default). */
  model: string | null;
  worktree: boolean;
  /** Start it as a session of its own, beside this chat, instead of a
   *  thread under it. Absent where that is not on offer (the composer's
   *  "New thread"). */
  own?: boolean;
  /** Start it with where this conversation stands (the daemon writes that
   *  into its first message). Absent where that is not on offer (an agent's
   *  suggestion stands on its own). Never with `own`: a session of its own
   *  has no parent to take it from. */
  context?: boolean;
}

/** The agents a thread can run as: installed, current, and able to chat. */
export function threadAgents(catalog: readonly AgentInfo[]): ThreadAgent[] {
  return catalog
    .filter((a) => a.installed && !a.outdated && a.chatCapable)
    .map((a) => ({ id: a.id, name: a.name, models: a.models }));
}

/** The suggested agent when it can run here, else the chat's own. Before the
 *  catalog loads the suggestion is taken at its word. */
export function pickThreadAgent(suggested: string | null, chatAgent: string, agents: readonly ThreadAgent[]): string {
  if (suggested === null || suggested === "") return chatAgent;
  if (agents.length === 0) return suggested;
  return agents.some((a) => a.id === suggested) ? suggested : chatAgent;
}

/** The suggested model when the agent lists it, else none (its default).
 *  An agent whose list has not loaded keeps the suggestion. */
export function pickThreadModel(suggested: string | null, agent: ThreadAgent | undefined): string | null {
  if (suggested === null || suggested === "") return null;
  if (agent === undefined || agent.models.length === 0) return suggested;
  return agent.models.some((m) => m.id === suggested) ? suggested : null;
}

/** The model a choice keeps when the user switches to `agent`: the current
 *  one only when that agent lists it, else none (its default). Stricter than
 *  `pickThreadModel`: an unloaded or empty list never carries another
 *  agent's model across. */
export function carryThreadModel(model: string | null, agent: ThreadAgent): string | null {
  return model !== null && agent.models.some((m) => m.id === model) ? model : null;
}

/** The model row's value: the model's own label (never relabelled), or what
 *  sending none means for this agent. */
export function threadModelLabel(model: string | null, agent: ThreadAgent | undefined, chatAgent: string): string {
  if (model === null) return agent === undefined || agent.id === chatAgent ? "Same as this chat" : "Default";
  return agent?.models.find((m) => m.id === model)?.label ?? model;
}

/** What `onStartThread` is handed. */
export interface ThreadStart {
  agent: string | null;
  model?: string;
  prompt?: string;
  suggestion?: string;
  worktree?: boolean;
  /** What the thread is called until it titles itself (a suggestion's). */
  title?: string;
  /** A session of its own, not nested under this chat. */
  own?: boolean;
  /** Start with where the parent conversation stands. */
  context?: boolean;
}

/** What a choice holds beyond a plain start, for a folded Options line
 *  ("Codex · worktree · context"); empty when nothing was changed. */
export function threadChoiceSummary(choice: ThreadChoice, chatAgent: string, agents: readonly ThreadAgent[]): string {
  const parts: string[] = [];
  const agent = agents.find((a) => a.id === choice.agent);
  if (choice.agent !== chatAgent) parts.push(agent?.name ?? choice.agent);
  if (choice.model !== null) parts.push(threadModelLabel(choice.model, agent, chatAgent));
  if (choice.worktree) parts.push("worktree");
  if (choice.context === true && choice.own !== true) parts.push("context");
  return parts.join(" · ");
}

/** A choice in full, for the "New thread" card's folded line: what the
 *  thread runs on and whether it starts with context, said even when
 *  nothing was changed ("no context"). The agent's name leads the line and
 *  is not repeated here. `chatModel` is the parent's current model as it
 *  labels it, where that is known: a thread on the same agent starts on it. */
export function threadChoiceLine(
  choice: ThreadChoice,
  chatAgent: string,
  agents: readonly ThreadAgent[],
  chatModel: string | null = null,
): string[] {
  const agent = agents.find((a) => a.id === choice.agent);
  const model =
    choice.model !== null
      ? threadModelLabel(choice.model, agent, chatAgent)
      : choice.agent === chatAgent
        ? (chatModel ?? "same model")
        : "default model";
  const parts = [model];
  if (choice.worktree) parts.push("worktree");
  if (choice.context !== undefined) parts.push(choice.context ? "with context" : "no context");
  return parts;
}

/** The start request for a choice; the chat's own agent goes as null. */
export function threadStart(choice: ThreadChoice, chatAgent: string, prompt: string, suggestion?: string): ThreadStart {
  const first: ThreadStart = { agent: choice.agent === chatAgent ? null : choice.agent };
  if (choice.model !== null) first.model = choice.model;
  const text = prompt.trim();
  if (text !== "") first.prompt = text;
  if (suggestion !== undefined) first.suggestion = suggestion;
  if (choice.worktree) first.worktree = true;
  if (choice.own === true) first.own = true;
  else if (choice.context === true) first.context = true;
  return first;
}
