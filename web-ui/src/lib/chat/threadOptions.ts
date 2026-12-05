/**
 * The choices a new thread starts with (`ThreadOptions.svelte`): which agent,
 * which of its models, and whether it gets a worktree. Shared by an agent's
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
  return first;
}
