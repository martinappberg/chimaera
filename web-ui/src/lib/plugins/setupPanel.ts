/**
 * The card's first-install "Set up <Name>" panel, remembered per host (the
 * agents' host, else the workspace) and plugin: shown and not closed yet
 * ("open"), or closed ("closed") — never reopened by itself after that.
 * localStorage, every access in try/catch (blocked storage: the answer lasts
 * this page, `memory`). Plus the installs that just happened on this page
 * (`freshInstalls`), so a card that mounts for a plugin installed from the
 * repository preview opens its panel too.
 */
import { writable, type Readable } from "svelte/store";

const KEY = "chimaera.plugins.setupPanel";

export type PanelMemory = "never" | "open" | "closed";

const memory = new Map<string, PanelMemory>();
const id = (scope: string, pid: string) => `${scope}\u0000${pid}`;

export function panelMemory(scope: string, pid: string): PanelMemory {
  const k = id(scope, pid);
  try {
    const v = (JSON.parse(localStorage.getItem(KEY) ?? "{}") as Record<string, unknown>)[k];
    if (v === "open" || v === "closed") return v;
  } catch {
    // Blocked storage: what this page remembers.
  }
  return memory.get(k) ?? "never";
}

export function rememberPanel(scope: string, pid: string, state: "open" | "closed"): void {
  const k = id(scope, pid);
  memory.set(k, state);
  try {
    const all = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Record<string, unknown>;
    all[k] = state;
    localStorage.setItem(KEY, JSON.stringify(all));
  } catch {
    // Private windows and blocked storage: the answer lasts this page.
  }
}

const freshStore = writable<ReadonlySet<string>>(new Set());
/** Plugin ids installed on this page whose card hasn't opened its panel yet. */
export const freshInstalls: Readable<ReadonlySet<string>> = freshStore;

export function markFreshInstall(pid: string): void {
  freshStore.update((s) => new Set([...s, pid]));
}

export function takeFreshInstall(pid: string): void {
  freshStore.update((s) => {
    if (!s.has(pid)) return s;
    const next = new Set(s);
    next.delete(pid);
    return next;
  });
}
