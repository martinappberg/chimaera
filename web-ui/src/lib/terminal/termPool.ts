/**
 * Lightweight facade for the xterm pool. App needs terminal coordination on
 * every route, but the xterm/WebGL runtime belongs only to mounted terminal
 * panes. Synchronous reads/fallbacks stay synchronous; mutations queue behind
 * the one cached dynamic import without making the home screen download it.
 * Attach, park and focus keep the order they were called in.
 */

import type { LinkContext, PathKind } from "./links";
import type { Reveal } from "../shared/reveal";
import type { UrlTarget } from "./urlLinks";
import { baseFontSize, estimateSize } from "./terminalMetrics";

export { baseFontSize, estimateSize };

export interface PoolHandlers {
  onTitle(id: string, title: string): void;
  onExited(id: string, status: number | null): void;
  onSocketError(id: string, message: string): void;
  onSelection(id: string, text: string): void;
  onPaste(id: string, text: string): void;
  linkContext(id: string): LinkContext;
  /** A confirmed path link was activated: `split` = Cmd/Ctrl held; `reveal`
   *  = the line the reference named. */
  onOpenPath(id: string, path: string, kind: PathKind, opts: { split: boolean; reveal?: Reveal }): void;
  /** A proxyable URL link was activated: open it in a browser pane. */
  onOpenUrl(id: string, target: UrlTarget, newSplit: boolean): void;
  /** Right-click on a URL link: the shared Chimaera/Browser/Copy menu. */
  onUrlMenu(event: MouseEvent, url: string): void;
  /**
   * Whether predictive local echo should ghost keystrokes for this session
   * right now (localEcho.ts): remote window, measured link RTT above the
   * threshold, and the shell at its OSC 133 prompt. Read per keystroke.
   */
  echoArmed?(id: string): boolean;
  /**
   * No path or URL links at all: a terminal on another machine than the
   * daemon (the login-node terminal) prints paths and addresses that mean
   * nothing here, so nothing underlines.
   */
  plainText?: boolean;
}

type Runtime = typeof import("./termPoolRuntime");

let runtime: Runtime | null = null;
let request: Promise<Runtime> | null = null;
let handlers: PoolHandlers | null = null;
let initialized = false;
let pendingFocusId: string | null = null;
let dragging = false;
const assignments = new Map<HTMLElement, string>();

/** From here the runtime owns focus: it holds a request until that terminal
 *  attaches, so one made before the load needs no second path. */
function init(loaded: Runtime, poolHandlers: PoolHandlers): void {
  loaded.initPool(poolHandlers);
  initialized = true;
  if (pendingFocusId !== null) loaded.focusTerminal(pendingFocusId);
  pendingFocusId = null;
}

function loadRuntime(): Promise<Runtime> {
  if (request === null) {
    request = import("./termPoolRuntime").then((loaded) => {
      runtime = loaded;
      if (handlers !== null) {
        init(loaded, handlers);
        loaded.setDragging(dragging);
      }
      return loaded;
    });
  }
  return request;
}

/** Start fetching xterm alongside the terminal component's own chunk. */
export async function preloadTerminalRuntime(): Promise<void> {
  await loadRuntime();
}

export function initPool(nextHandlers: PoolHandlers): void {
  handlers = nextHandlers;
  if (runtime !== null && !initialized) init(runtime, nextHandlers);
}

export function disposePool(): void {
  handlers = null;
  pendingFocusId = null;
  assignments.clear();
  if (runtime !== null && initialized) runtime.disposePool();
  initialized = false;
}

export function show(id: string, host: HTMLElement, fontSize?: number): void {
  assignments.set(host, id);
  // Once loaded, call straight through: `focusTerminal` does, and a queued
  // park or attach landing after it would drop the focus it just gave.
  if (runtime !== null && initialized) {
    runtime.show(id, host, fontSize);
    return;
  }
  void loadRuntime().then((loaded) => {
    if (!initialized || handlers === null || assignments.get(host) !== id) return;
    loaded.show(id, host, fontSize);
  });
}

export function release(id: string, host: HTMLElement): void {
  if (assignments.get(host) === id) assignments.delete(host);
  if (runtime !== null) {
    runtime.release(id, host);
    return;
  }
  if (request === null) return;
  void request.then((loaded) => {
    // Shown here again while the runtime loaded: that view keeps it.
    if (assignments.get(host) !== id) loaded.release(id, host);
  });
}

export function focusTerminal(id: string): void {
  if (runtime !== null && initialized) runtime.focusTerminal(id);
  else pendingFocusId = id;
}

export function sendText(id: string, text: string): boolean {
  return runtime !== null && initialized ? runtime.sendText(id, text) : false;
}

export function setDragging(value: boolean): void {
  dragging = value;
  if (request !== null) void request.then((loaded) => loaded.setDragging(value));
}

export function syncSessions(liveIds: readonly string[]): void {
  if (request !== null) void request.then((loaded) => loaded.syncSessions(liveIds));
}

export function disposeSession(id: string): void {
  if (request !== null) void request.then((loaded) => loaded.disposeSession(id));
}

export function getSize(id: string): { cols: number; rows: number } | null {
  return runtime !== null && initialized ? runtime.getSize(id) : null;
}

export function beginFind(id: string, results: (index: number, count: number) => void) {
  return runtime !== null && initialized ? runtime.beginFind(id, results) : null;
}
