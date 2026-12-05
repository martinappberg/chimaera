/**
 * What a session is linked to, as the chips its pane shows: on an agent, the
 * terminals it may run commands in and the browser panes shared with it; on
 * a linked terminal, the way back to its agent. One derivation, drawn by
 * `LinkChips.svelte` in the pane's tab bar (a terminal view) or in the
 * chat's own bar (a chat view) — never both.
 */
import { agentHue, type LinkCtrl } from "./agentLinks";
import { sessionLabel, type Session } from "./sessions";

/** What the linked thing is doing; drawn as the chip's dot. */
export type LinkChipState = "ready" | "busy" | "quiet" | "queued" | "exec";

export interface LinkChip {
  /** Unique among one session's chips. */
  key: string;
  kind: "terminal" | "browser" | "agent";
  label: string;
  /** Null for the back-reference to an agent, which wears a mark, not a dot. */
  state: LinkChipState | null;
  /** Hue of the agent that holds the link. */
  hue: number;
  title: string;
  closeTitle: string;
  closeLabel: string;
  open: () => void;
  close: () => void;
}

export interface LinkChipContext {
  sessions: Map<string, Session>;
  names: Map<string, string>;
  /** terminal session id -> agent session id. */
  links: Map<string, string>;
  /** browser tab id -> agent session id. */
  browserLinks: ReadonlyMap<string, string>;
  /** Live page titles by browser tab id. */
  browserTitles: ReadonlyMap<string, string>;
  /** What each shared browser pane's agent is doing with it. */
  browserDrive: ReadonlyMap<string, { driving?: boolean; paused?: boolean }>;
  linkCtrl: LinkCtrl;
  /** The pane the chips sit in: a revealed terminal opens beside it. */
  paneId: string;
}

function terminalState(s: Session | undefined): LinkChipState {
  if (s === undefined || !s.alive) return "quiet";
  if (s.exec_stage === "executing") return "exec";
  if (s.exec_stage === "queued") return "queued";
  if (s.phase === "running") return "busy";
  return "ready";
}

const TERMINAL_DOING: Record<LinkChipState, string> = {
  quiet: "exited",
  exec: "agent is running a command here",
  queued: "agent exec queued for the prompt",
  busy: "a command is running",
  ready: "at the prompt",
};

/** The chips for `session`; empty for a session that holds and is held by nothing. */
export function sessionLinkChips(session: Session | null, ctx: LinkChipContext): LinkChip[] {
  if (session === null) return [];
  const { sessions, names, links, linkCtrl, paneId } = ctx;
  const chips: LinkChip[] = [];

  if (session.kind === "agent") {
    const hue = agentHue(session.id);
    for (const [terminal, agent] of links) {
      if (agent !== session.id) continue;
      const label = sessionLabel(names, sessions, terminal);
      const state = terminalState(sessions.get(terminal));
      chips.push({
        key: `t:${terminal}`,
        kind: "terminal",
        label,
        state,
        hue,
        title: `linked terminal · ${TERMINAL_DOING[state]} — click to focus`,
        closeTitle: "unlink",
        closeLabel: `unlink ${label}`,
        open: () => linkCtrl.reveal(terminal, paneId),
        close: () => linkCtrl.unlink(terminal),
      });
    }
    for (const [tab, agent] of ctx.browserLinks) {
      if (agent !== session.id) continue;
      // Held by another window: nothing here to reveal, so no chip.
      const fallback = linkCtrl.browserLabel(tab);
      if (fallback === null) continue;
      const label = ctx.browserTitles.get(tab) ?? fallback;
      const drive = ctx.browserDrive.get(tab);
      const paused = drive?.paused === true;
      const driving = drive?.driving === true;
      chips.push({
        key: `b:${tab}`,
        kind: "browser",
        label,
        state: paused ? "queued" : driving ? "exec" : "ready",
        hue,
        title: `browser pane · ${paused ? "paused, you took over" : driving ? "the agent is driving it" : "shared"} — click to show`,
        closeTitle: "stop sharing",
        closeLabel: `stop sharing ${label}`,
        open: () => linkCtrl.revealBrowser(tab),
        close: () => linkCtrl.unlinkBrowser(tab),
      });
    }
    return chips;
  }

  if (session.kind === "shell") {
    const agent = links.get(session.id);
    if (agent === undefined) return chips;
    chips.push({
      key: `a:${agent}`,
      kind: "agent",
      label: sessionLabel(names, sessions, agent),
      state: null,
      hue: agentHue(agent),
      title: "linked to this agent — click to jump",
      closeTitle: "unlink",
      closeLabel: "unlink from agent",
      open: () => linkCtrl.reveal(agent, paneId),
      close: () => linkCtrl.unlink(session.id),
    });
  }
  return chips;
}

/** "3 files", "1 file": the changed-files chip's words. */
export function changedFilesLabel(count: number): string {
  return `${count} file${count === 1 ? "" : "s"}`;
}
