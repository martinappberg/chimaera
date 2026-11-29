/**
 * Shared types + pure helpers for the workspace dashboard surface.
 *
 * `DashCtx` is the one prop App threads through SplitNode → Pane into
 * DashboardView: the app-level data and actions the dashboard needs that the
 * pane tree doesn't already carry (recents, MRU, the new-session actions).
 * Everything session-shaped rides the existing `sessions` map prop instead.
 */

import type { RecentConvo } from "../workspace/launcher";

export interface DashCtx {
  /** Active workspace display name (the folder basename). */
  wsName: string;
  /** The first session snapshot arrived — render data, not the skeleton.
   *  (Mid ledger-restore a roster read would show "everything died".) */
  ready: boolean;
  /** Ended conversations for this workspace, newest first (the rail's set). */
  recents: RecentConvo[];
  /** Agent session ids this window focused, most recent first. */
  mru: string[];
  /** The workspace's Mastermind binding (the additive `GET /workspaces`
   *  field); null when none is configured. The dock renders from this. */
  mastermind: { session_id: string; mode: "ask" | "auto"; agent?: string } | null;
  /** Re-fetch the workspaces list — the Mastermind binding lives there, so
   *  the dock calls this after a PUT/DELETE. Resolves once applied. */
  refreshWorkspaces: () => Promise<void>;
  onOpenRecent: (r: RecentConvo) => void;
  onNewTerminal: () => void;
  onNewAgent: () => void;
  onOpenGit: () => void;
  /** Open/focus a session tab (rail-click semantics). */
  onOpenSession: (id: string) => void;
  /** Open/focus the workspace singletons the dashboard links into. */
  onOpenTimeline: () => void;
  onOpenKnowledge: () => void;
  onOpenExtensions: () => void;
  /** Open Settings at Activity. Unused since the 2026-11-29 rebuild dropped
   *  the activity line; kept so App's context stays valid until it drops it. */
  onOpenActivity?: () => void;
}

/** Workspace-relative display path (verbatim when outside the root). */
export function relPath(wsRoot: string | null, p: string): string {
  return wsRoot !== null && p.startsWith(`${wsRoot}/`) ? p.slice(wsRoot.length + 1) : p;
}
