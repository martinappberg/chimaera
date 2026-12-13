import { keepsPaneViewAlive, tabKey, trimLive, type PaneNode, type Tab } from "./layout";
import type { DropSpot } from "./dnd";
import type { LinkChip } from "../workspace/linkChips";

/** The parts of a pane a live tab takes from its current home. */
export interface PaneHost {
  content: HTMLElement;
  linkChips: LinkChip[];
  folderDrop: Extract<DropSpot, { kind: "uploadDir" | "fileOp" }> | null;
}

interface Layer {
  key: string;
  pane: PaneNode;
  tab: Tab;
  active: boolean;
  mounted: boolean;
}

const LIVE_CAP = 8;

/**
 * Keep one layer per open tab, including empty slots for unvisited and
 * evicted views. A move changes the host of the same layer. Carry recency
 * across panes but charge each view to its destination's budget. Never bring
 * an evicted view back just because another tab closed.
 */
export function viewLayers(
  panes: readonly PaneNode[],
  zoomed: string | null,
  previous: readonly string[],
  sessions: ReadonlyMap<string, { ui?: "term" | "chat" }>,
  dirty: ReadonlySet<string>,
) {
  const layers: Layer[] = [];
  const byKey = new Map<string, Layer>();
  const budgets = new Map<string, string[]>();
  const recent: string[] = [];

  for (const pane of panes) {
    const keys: string[] = [];
    budgets.set(pane.id, keys);
    for (const [index, tab] of pane.tabs.entries()) {
      const active = index === pane.active && (zoomed === null || zoomed === pane.id);
      const key = tabKey(tab);
      const layer = { key, pane, tab, active, mounted: active };
      layers.push(layer);
      // A PTY parks its xterm in termPool when it goes off screen.
      if (!keepsPaneViewAlive(tab, tab.surface === "terminal" ? sessions.get(tab.sessionId)?.ui : undefined)) continue;
      byKey.set(key, layer);
      if (active) {
        keys.push(key);
        recent.push(key);
      }
    }
  }

  for (const key of previous) {
    const layer = byKey.get(key);
    if (!layer || layer.active) continue;
    budgets.get(layer.pane.id)!.push(key);
    recent.push(key);
  }
  for (const keys of budgets.values()) {
    for (const key of trimLive(keys, dirty, LIVE_CAP)) byKey.get(key)!.mounted = true;
  }
  return { layers, recent: recent.filter((key) => byKey.get(key)!.mounted) };
}
