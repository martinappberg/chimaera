/**
 * Pointer-event drag & drop for the layout system (no HTML5 DnD — it cannot
 * hit 60fps and its ghosts are unstylable). Sources are pane tabs, the pane
 * bar's empty area (drags the active tab), rail rows, and file-tree entries;
 * targets are pane edge bands (split), pane centers (adopt as a tab), tab
 * bars (insertion index), and window edges (root split). A drag only becomes
 * active past a small movement threshold, so plain clicks keep working;
 * Escape cancels an active drag.
 */

import type { ShellFlavor } from "../shared/shell";
import type { DiffMode } from "../workspace/git";
import type { DiffTab, GitDetailTab, Side, SplitDir, Tab, Zone } from "./layout";
import type { TitleBarRole } from "./windowChrome";

export interface FolderTarget {
  paneId: string | null;
  dir: string;
  row: boolean;
  rowKey?: string;
}

export type DropSpot =
  | { kind: "zone"; paneId: string; zone: Zone }
  | { kind: "tab"; paneId: string; index: number }
  | { kind: "edge"; edge: Side }
  /** The "@ reference" band over a session pane's bottom (path-carrying
   *  drags — file previews and Finder/dir payloads; see DragPayload.refPath). */
  | { kind: "ref"; paneId: string }
  /** A whole session pane lit as the target of an OS-DESKTOP file drag
   *  (HTML5 dnd, not a pointer drag: there is no competing tile gesture, so
   *  the full pane is the drop zone). Produced by App's window drop handlers,
   *  never by spotAt. */
  | { kind: "upload"; paneId: string }
  /** A file-manager transfer, distinct from moving its preview tab. Blocked
   *  targets still consume the drop so they cannot fall through to a split. */
  | (FolderTarget & { kind: "fileOp"; operation: "move" | "copy"; blocked: string | null })
  /** An OS-DESKTOP file drag over a FOLDER target — a Finder pane/column or a
   *  FILES-tree dir. `dir` is the destination directory; `paneId` is the
   *  Finder pane to frame (null for the rail tree, highlighted separately).
   *  `row` marks a dir ROW inside a Finder column as the thing under the
   *  pointer, so the Finder lights that row alone — never also the column
   *  that may already show the same dir. Produced by App's window drop
   *  handlers, never by spotAt. */
  | {
      kind: "uploadDir";
      paneId: string | null;
      dir: string;
      row: boolean;
      /** The FILES-tree row's position key (its `data-drop-key`) when the
       *  target is a tree row: the same canonical path can appear under a
       *  symlink and its target, so the tree highlights by position. */
      rowKey?: string;
    }
  /** The "link to agent" band over an agent pane's input area — a plain
   *  shell-terminal TAB drag (not link-intent); see startDrag's linkTargets. */
  | { kind: "link"; paneId: string }
  /** A whole agent pane, lit end-to-end while a LINK-INTENT drag (from the
   *  link icon) hovers anywhere inside it. */
  | { kind: "linkpane"; paneId: string; sessionId: string }
  /** An agent's TAB, lit while a link-intent drag hovers it — links to that
   *  agent even when it isn't the pane's active view. */
  | { kind: "linktab"; paneId: string; index: number; sessionId: string }
  /** An agent's rail row, highlighted while a shell terminal is dragged over
   *  it — the always-present link target (the agent needn't be open in a
   *  pane). See startDrag's linkSessions. */
  | { kind: "linkrow"; sessionId: string }
  /** A place in the rail's agent list, while an agent is dragged over it:
   *  under the session `parent` (null: a row of its own; absent: the parent
   *  it has, a plain reorder — `workspace/threads.ts` `RailMove`), just above the
   *  session `before` among its new siblings (null: after the last). `mark`
   *  names what the rail lights (`workspace/threads.ts` `railSpotAt`):
   *  `into:<id>` a row, or `top:<id>` / `bottom:<id>` / `out:<id>` a line at
   *  that row's edge. Produced by DragOptions.railTargetAt, never by spotAt. */
  | { kind: "rail"; parent?: string | null; before: string | null; mark: string }
  /** The pointer left the WINDOW (past the viewport + a small hysteresis):
   *  releasing detaches the payload into its own window at the drop point.
   *  Client coords are the last in-window frame's; screen coords are the
   *  browser's best effort for placing the new window. Armed only by
   *  DragOptions.allowOut — link/reference drags never tear out. */
  | { kind: "out"; clientX: number; clientY: number; screenX: number; screenY: number };

export interface DragPayload {
  /** The surface being dragged (terminal session or file preview). Absent for
   *  a whole-PANE drag (the drop callback closes over the pane id instead) —
   *  nothing in dnd.ts reads it, so its absence is inert. */
  tab?: Tab;
  label: string;
  /**
   * What this payload can REFERENCE: an absolute path (file previews,
   * Finder/dir drags), a commit's sha (history rows, commit tabs), or an
   * agent's session id (its tab or rail row, over another agent). Its
   * presence is what arms the "@ reference" band — payloads opt in
   * explicitly instead of dnd hard-coding surfaces; dnd never reads it.
   */
  refPath?: string;
}

/** Layout mutations the pane tree invokes; implemented by App. */
export interface LayoutCtrl {
  /** The pane's part in the Windows app's title bar row (`windowChrome.ts`):
   *  its tab strip is in the row, and maybe under the window buttons. */
  titleBarRole(paneId: string): TitleBarRole;
  /** Stable pane numbers, shared by discovery and keyboard destinations. */
  paneTargets(): { id: string; number: number }[];
  newPaneAt(paneId: string): void;
  moveTabToPane(paneId: string, index: number, targetPaneId: string): void;
  navigateFileHistory(paneId: string, delta: -1 | 1): void;
  quickOpen(paneId: string): void;
  focusPane(paneId: string): void;
  activateTab(paneId: string, index: number): void;
  closeTab(paneId: string, index: number): void;
  setRatio(splitId: string, ratio: number): void;
  /** Begin a pointer drag of a tab (click-through handled by the drag). */
  dragTab(e: PointerEvent, paneId: string, index: number, tab: Tab): void;
  /** Begin a pointer drag of a whole PANE (the pane grip): moves all its tabs
   *  to another split position, reusing the tab-drag drop zones. A plain click
   *  focuses the pane. */
  dragPane(e: PointerEvent, paneId: string): void;
  /** Promote a preview (italic) file tab to a permanent tab (dbl-click / Keep
   *  Open). A no-op for non-preview tabs. */
  pinTab(paneId: string, index: number): void;
  /**
   * Begin a pointer drag of an arbitrary surface with a custom click action —
   * the link icon uses this to drag its own terminal onto an agent (drop =
   * link) while a plain click still opens the link menu.
   */
  dragSurface(e: PointerEvent, tab: Tab, onClick: () => void): void;
  dragFileEntry(e: PointerEvent, path: string, kind: "file" | "dir", onClick: () => void): void;
  /** Divider drag lifecycle — gates terminal refits. */
  dividerDrag(active: boolean): void;
  /** Split `paneId` (pane hover cluster; same as the mod+D chords). */
  splitPaneAt(paneId: string, dir: SplitDir): void;
  /** Toggle zoom on `paneId` (cluster button, zoom badge, tab dblclick). */
  zoomPane(paneId: string): void;
  /** Close the pane's active view; an empty pane collapses. */
  closeView(paneId: string): void;
  /**
   * Open a file surfaced FROM `paneId` (terminal/chat path link, Finder row,
   * session-changes row, touched-files popover): reuses an already-open tab
   * wherever it lives, else lands in the ACTIVE (focused) pane — the same
   * "opens where you are" rule the FILES tree and quick-open follow. `newSplit`
   * (Cmd/Ctrl) forces a fresh split to the right instead, to place it beside.
   * `pinned` keeps an explicit open as a normal tab, including an existing preview.
   */
  openFileFrom(paneId: string, path: string, newSplit: boolean, pinned?: boolean): void;
  /**
   * Open a VALIDATED path from `paneId` by kind: files land in the active pane
   * (openFileFrom), directories open in the Finder and reveal in the file tree
   * (chat prose links — the terminal-link semantics).
   */
  openPathFrom(paneId: string, path: string, kind: "file" | "dir", newSplit: boolean): void;
  /**
   * Reveal `path` in the rail's file tree (a file tab's context menu). A
   * no-op for paths outside the workspace root.
   */
  revealPathInTree(path: string): void;
  /**
   * Open (or focus) the session-scoped CHANGES review (the files that session
   * touched) FROM `paneId` — lands in the adjacent pane, or a fresh split when
   * the window has one pane / `newSplit` (Cmd/Ctrl) is set.
   */
  openChangesFrom(paneId: string, sessionId: string, newSplit: boolean): void;
  /** Open (or focus) one of a chat's subagents as a read-only view of its
   *  own: a tab beside the chat, or a split with `newSplit`. */
  openSubagentFrom(
    paneId: string,
    sessionId: string,
    agentId: string,
    title: string,
    newSplit: boolean,
  ): void;
  /**
   * Run `command` (a chat's shell block) for the chat `sessionId` shown in
   * `paneId`: in the terminal that chat last ran in while it lives, else a
   * new shell in the chat's folder, beside the chat. `lang`, the block's
   * fence language, is checked against that terminal's shell before typing.
   */
  runCommandFrom(paneId: string, sessionId: string, command: string, lang: string): void;
  /** The shell a Run from the chat `sessionId` is expected to type into,
   *  null when not known (which fences get a Run button follow from it). */
  runShellFor(sessionId: string): ShellFlavor | null;
  /** Persist a Finder instance's current directory (its navigation state). */
  navigateFinder(id: string, path: string): void;
  /** Persist a browser instance's current in-app path (navigation state). */
  navigateBrowser(id: string, path: string): void;
  /** Re-point a browser instance at a different host:port target (the
   *  address bar named one, or the blank tab got its first address).
   *  `found`: the pane's compute-node hunt located the same app elsewhere —
   *  not the user choosing a new target, so an agent's attribution stays. */
  retargetBrowser(id: string, host: string, port: number, path: string, found: boolean): void;
  /**
   * Open a side-by-side diff surfaced FROM `paneId` (a changes-panel row):
   * lands in the adjacent pane, or a fresh split when the window has one pane /
   * `newSplit` (Cmd/Ctrl) is set — so the panel stays visible BESIDE the diff it
   * opened (deliberately unlike `openFileFrom`, which opens in the active pane).
   */
  openDiffFrom(paneId: string, path: string, mode: DiffMode, newSplit: boolean, keep?: boolean): void;
  /**
   * Open a git view surfaced FROM `paneId` beside it (the openDiffFrom rule):
   * a revision diff, a commit, a history, or "Changes on this branch". It
   * opens as a preview tab (the next single click replaces it) unless the
   * tab carries `preview: false` (a double-click keeps it).
   */
  openGitFrom(paneId: string, tab: DiffTab | GitDetailTab, newSplit: boolean): void;
  /** Start dragging a commit (a history row, a commit tab): dropped on an
   *  agent's pane it is referenced there, like a file; `onClick` is the
   *  no-drag release. */
  beginGitDrag(e: PointerEvent, tab: GitDetailTab, onClick: () => void): void;
  /**
   * Focus a session that may live in ANOTHER workspace (a worktree branch):
   * switch to its workspace if needed, then open it. Used by the git panel's
   * Branches view and its spawn-into-a-new-branch flow.
   */
  revealWorktreeSession(sessionId: string, workspaceId: string): void;
  /**
   * Start a thread of the live agent `sessionId` (a conversation under it in
   * the rail): with another `agent` (null: its own), on `model`, with
   * `prompt` as its first message, answering the parent's thread suggestion
   * `suggestion`. A chat's suggestion card calls this.
   */
  startThreadFrom(
    sessionId: string,
    first: {
      agent?: string | null;
      model?: string;
      prompt?: string;
      suggestion?: string;
      /** Give it a worktree of its own instead of the parent's folder. */
      worktree?: boolean;
      /** Its name until it titles itself. */
      title?: string;
      /** A session of its own beside `sessionId`, not a thread under it
       *  (a suggestion the user starts that way). */
      own?: boolean;
      /** Start it with where `sessionId`'s conversation stands (a chat
       *  thread; the daemon writes it into the first message). */
      context?: boolean;
    },
  ): void;
  /**
   * Open the running session whose conversation has this `origin` (a session
   * row's `origin`); false when none is running here.
   */
  openByOrigin(origin: string): boolean;
  /**
   * Step the pane's terminal font size (`delta` +1/-1), or reset to the
   * default (`delta` 0). Same action as the Cmd/Ctrl +/−/0 chords.
   */
  adjustFont(paneId: string, delta: 1 | -1 | 0): void;
  /**
   * Switch an agent session between the chat and terminal surfaces (the
   * pane-bar toggle). Confirms with the user when the agent is mid-task.
   */
  switchView(sessionId: string, target: "chat" | "term"): void;
  /**
   * Tear the tab at `index` out into its own window (the context-menu
   * sibling of the drag-out gesture; the new window opens near the pane).
   */
  detachTabToWindow(paneId: string, index: number): void;
  /**
   * Sibling windows (same host + workspace) the move menu offers. A cached
   * snapshot — `refreshMoveTargets` updates it in the background, so a menu
   * built synchronously reads the previous refresh's roster.
   */
  moveTargets(): { winId: string; label: string; detached: boolean }[];
  refreshMoveTargets(): void;
  /** Move the tab at `index` into the sibling window `winId` (adopt-on-ack:
   *  the tab leaves this window only when the other one confirms). */
  moveTabToWindow(paneId: string, index: number, winId: string): void;
}

interface PaneReg {
  root: HTMLElement;
  content: HTMLElement;
  tabbar: HTMLElement | null;
}

const paneRegs = new Map<string, PaneReg>();

/** The stage element (the pane-tree viewport); its edges are drop targets. */
let stageEl: HTMLElement | null = null;

export function registerStage(el: HTMLElement): void {
  stageEl = el;
}

export function unregisterStage(el: HTMLElement): void {
  if (stageEl === el) stageEl = null;
}

export function registerPane(paneId: string, reg: PaneReg): void {
  paneRegs.set(paneId, reg);
}

export function unregisterPane(paneId: string, root: HTMLElement): void {
  // Guard against a re-registration racing the old registration's cleanup.
  if (paneRegs.get(paneId)?.root === root) paneRegs.delete(paneId);
}

/** Agent rail rows, registered so a shell-terminal drag can drop on one to
 *  link (the always-present target — the agent needn't be open in a pane). */
const linkRowRegs = new Map<string, HTMLElement>();

export function registerLinkRow(sessionId: string, el: HTMLElement): void {
  linkRowRegs.set(sessionId, el);
}

export function unregisterLinkRow(sessionId: string, el: HTMLElement): void {
  if (linkRowRegs.get(sessionId) === el) linkRowRegs.delete(sessionId);
}

export function paneContentEl(paneId: string): HTMLElement | null {
  return paneRegs.get(paneId)?.content ?? null;
}

/** The pane's root element (focus target for freshly split empty panes). */
export function paneRootEl(paneId: string): HTMLElement | null {
  return paneRegs.get(paneId)?.root ?? null;
}

/**
 * The pane whose root contains the viewport point (x, y), if any. OS-desktop
 * file drops (HTML5 dnd — outside the pointer-drag machinery above) hit-test
 * with this against the same registered pane geometry.
 */
export function paneIdAt(x: number, y: number): string | null {
  for (const [paneId, reg] of paneRegs) {
    const r = reg.root.getBoundingClientRect();
    if (r.width > 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
      return paneId;
    }
  }
  return null;
}

/** Shared by desktop uploads and in-app transfers. Ghosts/overlays have
 * pointer-events:none, so the directory under the pointer stays authoritative. */
export function folderTargetAt(x: number, y: number): FolderTarget | null {
  const el = document.elementFromPoint(x, y);
  if (!(el instanceof Element)) return null;
  const row = el.closest<HTMLElement>("[data-drop-dir]");
  if (row?.dataset.dropDir != null && el.closest(".tree-scroll") !== null) {
    return { paneId: null, dir: row.dataset.dropDir, row: false, rowKey: row.dataset.dropKey };
  }
  const root = el.closest<HTMLElement>("[data-tree-root]");
  if (root?.dataset.treeRoot != null) return { paneId: null, dir: root.dataset.treeRoot, row: false };
  const col = el.closest<HTMLElement>("[data-finder-dir]");
  if (col?.dataset.finderDir != null) {
    const paneId = paneIdAt(x, y);
    if (row?.dataset.dropDir != null && col.contains(row)) {
      return { paneId, dir: row.dataset.dropDir, row: true };
    }
    return { paneId, dir: col.dataset.finderDir, row: false };
  }
  return null;
}

/** Scroll only the file surface under an active pointer drag, and only near
 * its edges. Returning true schedules the next frame while the pointer rests. */
function scrollFileTarget(x: number, y: number): boolean {
  const el = document.elementFromPoint(x, y);
  if (!(el instanceof Element)) return false;
  let changed = false;
  const speed = (p: number, lo: number, hi: number) =>
    p < lo + 28 ? -Math.ceil((lo + 28 - p) / 3) : p > hi - 28 ? Math.ceil((p - hi + 28) / 3) : 0;
  const vertical = el.closest<HTMLElement>(".tree-scroll, .col");
  if (vertical !== null) {
    const r = vertical.getBoundingClientRect();
    const before = vertical.scrollTop;
    vertical.scrollTop += speed(y, r.top, r.bottom);
    changed ||= before !== vertical.scrollTop;
  }
  const horizontal = el.closest<HTMLElement>(".cols");
  if (horizontal !== null) {
    const r = horizontal.getBoundingClientRect();
    const before = horizontal.scrollLeft;
    horizontal.scrollLeft += speed(x, r.left, r.right);
    changed ||= before !== horizontal.scrollLeft;
  }
  return changed;
}

export interface DragCallbacks {
  /** Current drop spot under the pointer (null when over nothing). */
  onSpot(spot: DropSpot | null): void;
  onDrop(spot: DropSpot): void;
  /** Pointer released before the drag threshold — treat as a plain click. */
  onClick(): void;
  /** Always fired last (drop, click, or cancel). */
  onEnd(): void;
  /**
   * Context bridge: true when `paneId` currently shows a live session, so a
   * path-carrying drag (file or Finder/dir) over it grows the "@ reference"
   * band along its bottom. Only consulted when the payload sets `refPath` —
   * the band never appears for plain tab moves.
   */
  acceptsRef?(paneId: string): boolean;
}

const DRAG_THRESHOLD_PX = 4;

/** Logical drop-spot equality (exported for the cross-window over stream,
 *  which must not rewrite `dropSpot` — and force layout — on every frame). */
export function sameSpot(a: DropSpot | null, b: DropSpot | null): boolean {
  if (a === null || b === null) return a === b;
  if (a.kind !== b.kind) return false;
  if (a.kind === "edge" && b.kind === "edge") return a.edge === b.edge;
  if (a.kind === "tab" && b.kind === "tab") return a.paneId === b.paneId && a.index === b.index;
  if (a.kind === "zone" && b.kind === "zone") return a.paneId === b.paneId && a.zone === b.zone;
  if (a.kind === "ref" && b.kind === "ref") return a.paneId === b.paneId;
  if (a.kind === "link" && b.kind === "link") return a.paneId === b.paneId;
  if (a.kind === "linkpane" && b.kind === "linkpane") return a.paneId === b.paneId;
  if (a.kind === "linktab" && b.kind === "linktab")
    return a.paneId === b.paneId && a.index === b.index;
  if (a.kind === "linkrow" && b.kind === "linkrow") return a.sessionId === b.sessionId;
  if (a.kind === "rail" && b.kind === "rail") {
    return a.parent === b.parent && a.before === b.before && a.mark === b.mark;
  }
  // The OS-drop spots: dragover fires continuously, so App compares before
  // rewriting dropSpot (else every event re-derives the Finder/tree lights).
  if (a.kind === "upload" && b.kind === "upload") return a.paneId === b.paneId;
  if (a.kind === "uploadDir" && b.kind === "uploadDir") {
    return a.paneId === b.paneId && a.dir === b.dir && a.row === b.row && a.rowKey === b.rowKey;
  }
  if (a.kind === "fileOp" && b.kind === "fileOp") {
    return a.paneId === b.paneId && a.dir === b.dir && a.row === b.row && a.rowKey === b.rowKey &&
      a.operation === b.operation && a.blocked === b.blocked;
  }
  // Out is one logical spot regardless of coords (update() refreshes the
  // coords in place so the eventual drop still lands at the release point).
  if (a.kind === "out" && b.kind === "out") return true;
  return false;
}

/**
 * The one vocabulary for a split direction, shared by the ghost hint, the
 * pane zone labels, and the window-edge preview: it matches the pane-bar
 * buttons ("split right", "split down"), so a drop preview and the chrome
 * that does the same thing use the same words.
 */
export function sideWord(side: Side): "left" | "right" | "up" | "down" {
  return side === "top" ? "up" : side === "bottom" ? "down" : side;
}

/**
 * What releasing on a pane zone does, in words. Shared by the ghost hint and
 * Pane's zone preview so the two surfaces can never disagree; the center
 * wording covers one tab and a whole pane's worth alike.
 */
export function zoneWord(zone: Zone): string {
  return zone === "center" ? "add to this pane" : `split ${sideWord(zone)}`;
}

/**
 * The tab elements a bar shows RIGHT NOW. The strip scrolls, so a tab that is
 * scrolled out of view keeps a rect (sitting under the strip's controls) —
 * it must never become a drop target or an insertion anchor.
 */
function visibleTabs(bar: HTMLElement): HTMLElement[] {
  const strip = bar.querySelector<HTMLElement>(".tabs")?.getBoundingClientRect();
  const out: HTMLElement[] = [];
  for (const t of bar.querySelectorAll<HTMLElement>("[data-tab-index]")) {
    if (strip !== undefined) {
      const tb = t.getBoundingClientRect();
      if (tb.right <= strip.left || tb.left >= strip.right) continue;
    }
    out.push(t);
  }
  return out;
}

/** Spots whose hint takes the accent: they do something other than a tile
 *  move (reference, link, tear out) — the same spots whose previews are
 *  dashed bands rather than translucent zones. */
const SPECIAL_SPOTS: ReadonlySet<DropSpot["kind"]> = new Set([
  "ref",
  "link",
  "linkpane",
  "linktab",
  "linkrow",
  "out",
  "fileOp",
]);

/**
 * What releasing on `spot` will do, in words, for the ghost hint. The
 * caller's `describe` (App knows session names) wins; otherwise a generic
 * reading of the spot. Null for the out spot — its text ("open as new
 * window" / "move into window") is owned by the out/trackOut logic in
 * startDrag's update, which flips it asynchronously.
 */
function hintFor(spot: DropSpot, opts: DragOptions): string | null {
  const named = opts.describe?.(spot);
  // "" is a veto: the caller knows this spot does nothing (a pane hovering
  // its own zones), so no hint — null/undefined mean "use the generic word".
  if (named === "") return null;
  if (named != null) return named;
  switch (spot.kind) {
    case "zone":
      return zoneWord(spot.zone);
    case "tab":
      // The caret in the strip shows WHERE; the words match the center zone.
      return zoneWord("center");
    case "edge":
      return `split window ${sideWord(spot.edge)}`;
    case "ref":
      return "@ reference here";
    case "link":
    case "linkpane":
    case "linktab":
    case "linkrow":
      return "link to this agent";
    case "fileOp":
      return spot.blocked ?? `${spot.operation} into ${spot.dir}`;
    case "rail":
      // A line in the rail says where; nesting is worded by the caller.
      return spot.mark.startsWith("into:") ? "make it a thread" : null;
    case "upload":
    case "uploadDir":
    case "out":
      return null; // never pointer-drag spots / owned elsewhere
  }
}

/** Hysteresis past the viewport edge before a drag reads as "out the window",
 *  so pixel jitter at the boundary can't flicker between edge and out spots. */
const OUT_MARGIN_PX = 8;

function outOfViewport(x: number, y: number): boolean {
  return (
    x < -OUT_MARGIN_PX ||
    y < -OUT_MARGIN_PX ||
    x > window.innerWidth + OUT_MARGIN_PX ||
    y > window.innerHeight + OUT_MARGIN_PX
  );
}

/** Edge bands are ~25% of the pane; the middle half-by-half is "center". */
function zoneAt(nx: number, ny: number): Zone {
  if (nx > 0.25 && nx < 0.75 && ny > 0.25 && ny < 0.75) return "center";
  const edges: [Zone, number][] = [
    ["left", nx],
    ["right", 1 - nx],
    ["top", ny],
    ["bottom", 1 - ny],
  ];
  edges.sort((p, q) => p[1] - q[1]);
  return edges[0][0];
}

/** Pointer within this many px of the stage boundary targets a window edge. */
const WINDOW_EDGE_PX = 16;

function windowEdgeAt(x: number, y: number): DropSpot | null {
  if (stageEl === null) return null;
  const r = stageEl.getBoundingClientRect();
  if (r.width === 0 || x < r.left || x > r.right || y < r.top || y > r.bottom) return null;
  const d: [Side, number][] = [
    ["left", x - r.left],
    ["right", r.right - x],
    ["top", y - r.top],
    ["bottom", r.bottom - y],
  ];
  d.sort((p, q) => p[1] - q[1]);
  return d[0][1] <= WINDOW_EDGE_PX ? { kind: "edge", edge: d[0][0] } : null;
}

/** The "@ reference" / "link to agent" bands cover the bottom ~22% of a
 *  pane (one geometry, two payloads: files reference, terminals link). */
export const REF_BAND_FRAC = 0.22;
/** The most of a pane a band may take: the tile zones keep the rest. */
export const BAND_MAX_FRAC = 0.5;

/**
 * The band's share of a pane: the bottom ~22%, grown to hold the whole input
 * area when that is taller (a long draft, attachments, a short pane). The
 * band means "into this input", so a release anywhere on the input has to
 * land in it: with a fixed share, the top of a tall composer fell in the
 * center zone, and a tab dropped there moved into the pane instead.
 * `inputTop` is the input area's top edge in the pane's own coordinates, or
 * null where the pane shows none (a terminal's agent).
 */
export function bandFraction(paneHeight: number, inputTop: number | null): number {
  if (inputTop === null || !(paneHeight > 0)) return REF_BAND_FRAC;
  const share = (paneHeight - inputTop) / paneHeight;
  return Math.min(BAND_MAX_FRAC, Math.max(REF_BAND_FRAC, share));
}

/** Each pane's band share, measured once per drag: the hit-test runs every
 *  frame, and the measure walks the pane's whole subtree (hidden chats with
 *  their transcripts too) right after the ghost moved, a forced layout per
 *  frame. Nothing it reads changes while the pointer moves; a window resize
 *  clears it. Null outside a drag. */
let bandShares: Map<string, number> | null = null;

/** Hold measured band shares until the returned release (`startDrag` holds
 *  them while a drag is active). */
export function holdBandShares(): () => void {
  const mine = new Map<string, number>();
  bandShares = mine;
  const onResize = () => mine.clear();
  window.addEventListener("resize", onResize);
  return () => {
    window.removeEventListener("resize", onResize);
    if (bandShares === mine) bandShares = null;
  };
}

/** The band's share of `paneId` (`bandFraction` over the shown view's
 *  `data-drop-band` element; a kept-alive view behind it is inert): measured
 *  now, or once per drag while one holds them. */
export function paneBandFraction(paneId: string): number {
  const held = bandShares?.get(paneId);
  if (held !== undefined) return held;
  const reg = paneRegs.get(paneId);
  if (reg === undefined) return REF_BAND_FRAC;
  const r = reg.root.getBoundingClientRect();
  let top: number | null = null;
  for (const el of reg.content.querySelectorAll<HTMLElement>("[data-drop-band]")) {
    if (el.closest("[inert]") !== null) continue;
    const b = el.getBoundingClientRect();
    if (b.height > 0) top = Math.min(top ?? Infinity, b.top - r.top);
  }
  const share = bandFraction(r.height, top);
  bandShares?.set(paneId, share);
  return share;
}

/**
 * Link-intent hit-test (a drag from a pane's link icon): the WHOLE agent view
 * is the target. In priority: an agent's rail row, then an agent's tab (links
 * to that agent even when it isn't the active view), then anywhere inside an
 * agent pane. Over anything else — a non-agent pane, empty space — nothing
 * responds, so the gesture only ever links.
 */
function linkSpotAt(
  x: number,
  y: number,
  linkTargets: ReadonlyMap<string, string> | undefined,
  linkSessions: ReadonlySet<string> | undefined,
): DropSpot | null {
  if (linkSessions !== undefined) {
    for (const [sid, el] of linkRowRegs) {
      if (!linkSessions.has(sid)) continue;
      const r = el.getBoundingClientRect();
      if (r.width > 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
        return { kind: "linkrow", sessionId: sid };
      }
    }
  }
  for (const [paneId, reg] of paneRegs) {
    const r = reg.root.getBoundingClientRect();
    if (r.width === 0 || x < r.left || x > r.right || y < r.top || y > r.bottom) continue;
    // An agent's tab links to THAT agent, active view or not.
    if (reg.tabbar !== null) {
      const tr = reg.tabbar.getBoundingClientRect();
      if (y >= tr.top && y <= tr.bottom) {
        for (const t of visibleTabs(reg.tabbar)) {
          const tb = t.getBoundingClientRect();
          if (x >= tb.left && x <= tb.right) {
            const agentId = t.dataset.linkAgent;
            if (agentId != null && agentId.length > 0) {
              return { kind: "linktab", paneId, index: Number(t.dataset.tabIndex), sessionId: agentId };
            }
            break; // a non-agent tab: fall through to the whole-pane check
          }
        }
      }
    }
    const agentId = linkTargets?.get(paneId);
    if (agentId !== undefined) return { kind: "linkpane", paneId, sessionId: agentId };
    return null; // a non-agent pane during a link drag: no-op
  }
  return null;
}

/**
 * Hit-test priority: tab bars (precise insertion beats everything), then the
 * bottom band when armed — "@ reference" for file drags over session panes,
 * "link to agent" for shell-terminal drags over agent panes; either owns the
 * pane's bottom, including the stage's bottom-edge strip there — then window
 * edges, then pane zones.
 */
function spotAt(
  x: number,
  y: number,
  refFor: ((paneId: string) => boolean) | null,
  linkTargets: ReadonlyMap<string, string> | undefined,
  linkSessions: ReadonlySet<string> | undefined,
  linkIntent: boolean,
): DropSpot | null {
  // A link-intent drag is link-only: the whole agent view is the target and
  // nothing else responds (never a tab move / tile).
  if (linkIntent) return linkSpotAt(x, y, linkTargets, linkSessions);

  let paneHit: { paneId: string; r: DOMRect } | null = null;
  for (const [paneId, reg] of paneRegs) {
    const r = reg.root.getBoundingClientRect();
    if (r.width === 0 || x < r.left || x > r.right || y < r.top || y > r.bottom) continue;
    if (reg.tabbar !== null) {
      const tr = reg.tabbar.getBoundingClientRect();
      if (y >= tr.top && y <= tr.bottom) {
        // Only the tabs in view can anchor the caret; past the last of them
        // the drop lands right after it (a visible caret), never in the
        // scrolled-away run under the strip's controls.
        const tabs = visibleTabs(reg.tabbar);
        const last = tabs.at(-1);
        let index = last === undefined ? 0 : Number(last.dataset.tabIndex) + 1;
        for (const t of tabs) {
          const tb = t.getBoundingClientRect();
          if (x < tb.left + tb.width / 2) {
            index = Number(t.dataset.tabIndex);
            break;
          }
        }
        return { kind: "tab", paneId, index };
      }
    }
    paneHit = { paneId, r };
    break;
  }
  const refActive = paneHit !== null && refFor !== null && refFor(paneHit.paneId);
  const linkActive = paneHit !== null && linkTargets?.has(paneHit.paneId) === true;
  if (paneHit !== null && (refActive || linkActive)) {
    const ny = (y - paneHit.r.top) / paneHit.r.height;
    if (ny >= 1 - paneBandFraction(paneHit.paneId)) {
      // Mutually exclusive by payload: ref only arms for file drags, link
      // only for shell-terminal drags (see startDrag / DragOptions).
      return refActive
        ? { kind: "ref", paneId: paneHit.paneId }
        : { kind: "link", paneId: paneHit.paneId };
    }
  }
  const edge = windowEdgeAt(x, y);
  if (edge !== null) return edge;
  if (paneHit !== null) {
    const { paneId, r } = paneHit;
    const nx = (x - r.left) / r.width;
    const ny = (y - r.top) / r.height;
    let zone = zoneAt(nx, ny);
    // With a bottom band active, the pane's bottom belongs to it — the
    // sliver between center and the band reads as center, never bottom-split.
    if ((refActive || linkActive) && zone === "bottom") zone = "center";
    return { kind: "zone", paneId, zone };
  }
  return null;
}

/**
 * Hit-test for an INCOMING cross-window drag: the shell forwards a sibling
 * window's pointer in THIS window's client coords, and the target renders
 * the same zone/tab/edge previews a local drag would. No ref/link bands —
 * those belong to in-window payload drags.
 */
export function dropSpotAt(x: number, y: number): DropSpot | null {
  return spotAt(x, y, null, undefined, undefined, false);
}

function makeGhost(label: string): HTMLDivElement {
  const ghost = document.createElement("div");
  ghost.className = "drag-ghost";
  const name = document.createElement("span");
  name.className = "ghost-label";
  name.textContent = label;
  // The hint: what releasing here will do. Hidden by CSS until the ghost
  // wears `.hinted` (over an in-window spot; text set on spot change) or
  // `.out` (the pointer left the viewport on a detach-armed drag).
  const hint = document.createElement("span");
  hint.className = "ghost-hint";
  ghost.append(name, hint);
  document.body.appendChild(ghost);
  return ghost;
}

const SVG_NS = "http://www.w3.org/2000/svg";

interface Leash {
  svg: SVGSVGElement;
  line: SVGPathElement;
  start: SVGCircleElement;
  end: SVGCircleElement;
}

/** A body-level SVG overlay: the leash chain (line + a node at each end). */
function makeLeash(): Leash {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("class", "leash-overlay");
  const line = document.createElementNS(SVG_NS, "path");
  line.setAttribute("class", "leash-line");
  const start = document.createElementNS(SVG_NS, "circle");
  start.setAttribute("class", "leash-node start");
  start.setAttribute("r", "3.5");
  const end = document.createElementNS(SVG_NS, "circle");
  end.setAttribute("class", "leash-node end");
  end.setAttribute("r", "5");
  svg.append(line, start, end);
  document.body.appendChild(svg);
  return { svg, line, start, end };
}

/** The point a leash should snap to for a spot (a link target's center), or
 *  null when the spot isn't a link target (the leash then trails the pointer). */
function leashAnchor(spot: DropSpot | null): { x: number; y: number } | null {
  if (spot === null) return null;
  if (spot.kind === "linkrow") {
    const el = linkRowRegs.get(spot.sessionId);
    if (el !== undefined) {
      const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    }
  }
  if (spot.kind === "link") {
    const reg = paneRegs.get(spot.paneId);
    if (reg !== undefined) {
      const r = reg.content.getBoundingClientRect();
      // The band lives on the pane's lower part; aim the leash into it.
      return { x: r.left + r.width / 2, y: r.bottom - (r.height * paneBandFraction(spot.paneId)) / 2 };
    }
  }
  if (spot.kind === "linkpane") {
    const reg = paneRegs.get(spot.paneId);
    if (reg !== undefined) {
      const r = reg.root.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    }
  }
  if (spot.kind === "linktab") {
    const tab = paneRegs
      .get(spot.paneId)
      ?.tabbar?.querySelector<HTMLElement>(`[data-tab-index="${spot.index}"]`);
    if (tab != null) {
      const r = tab.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    }
  }
  return null;
}

/**
 * Draw the leash from the grab origin to the pointer, snapping its far end to
 * the hovered link target's center. A gentle downward sag makes it read as a
 * hanging chain; over a target it goes taut (the `snapped` class solidifies it).
 */
function drawLeash(
  l: Leash,
  sx: number,
  sy: number,
  px: number,
  py: number,
  spot: DropSpot | null,
): void {
  const anchor = leashAnchor(spot);
  const ex = anchor?.x ?? px;
  const ey = anchor?.y ?? py;
  const sag = Math.min(Math.max(Math.hypot(ex - sx, ey - sy) * 0.16, 6), 46);
  const cx = (sx + ex) / 2;
  const cy = (sy + ey) / 2 + sag;
  l.line.setAttribute("d", `M ${sx} ${sy} Q ${cx} ${cy} ${ex} ${ey}`);
  l.start.setAttribute("cx", `${sx}`);
  l.start.setAttribute("cy", `${sy}`);
  l.end.setAttribute("cx", `${ex}`);
  l.end.setAttribute("cy", `${ey}`);
  l.svg.classList.toggle("snapped", anchor !== null);
}

export interface DragOptions {
  /** File transfers take priority over pane geometry. A blocked fileOp is
   * still a target: releasing there must never accidentally rearrange panes. */
  fileTargetAt?: (x: number, y: number, copy: boolean) => DropSpot | null;
  /** The rail's agent list as a target for this payload (an agent session):
   *  over it, the drag moves the agent's row instead of a tab. Null off the
   *  list, where pane geometry answers as usual. */
  railTargetAt?: (x: number, y: number) => DropSpot | null;
  /** Agent panes (paneId → the agent session shown there) whose input band is
   *  a "link to agent" target for a plain shell-terminal TAB drag. */
  linkTargets?: ReadonlyMap<string, string>;
  /** Agent session ids whose rail rows are "link to agent" targets for this
   *  payload (a shell terminal). Independent of whether the agent is open. */
  linkSessions?: ReadonlySet<string>;
  /**
   * This drag started from a pane's link icon: it exists only to link. It
   * draws the leash chain and makes the WHOLE agent view a target — any part
   * of an agent pane, an agent's tab, or an agent's rail row — never a tab
   * move. (A plain tab drag keeps the precise band via linkTargets instead.)
   */
  linkIntent?: boolean;
  /**
   * Leaving the viewport arms the {kind:"out"} spot: releasing detaches the
   * payload into its own window. Off by default — only drags whose drop
   * handler actually implements detach opt in, and link/reference gestures
   * never do.
   */
  allowOut?: boolean;
  /**
   * Native shell only: called (rAF-throttled) while the pointer is out, so
   * the shell can hit-test sibling windows and light the hovered one up.
   * Resolves whether a sibling is under the pointer — the ghost hint flips
   * between "open as new window" and "move into window" accordingly.
   */
  trackOut?: (clientX: number, clientY: number) => Promise<boolean>;
  /** The pointer came back inside the viewport mid-drag: clear any sibling
   *  highlight trackOut lit (the shell's leave event). */
  trackEnd?: () => void;
  /**
   * Names the drop for the ghost's hint ("@ reference in claude-1", "link to
   * codex-2"): dnd.ts knows spot geometry, not session names, so the caller
   * supplies the words and the generic reading (hintFor) covers whatever it
   * returns null for; an empty string VETOES the hint (a spot the caller
   * will refuse on drop). Called once per logical spot change, never per
   * frame.
   */
  describe?: (spot: DropSpot) => string | null;
}

/**
 * An active drag's release is not a click, but the browser still makes one of
 * it, on the source that captured the pointer (Chromium and WebKit both, the
 * native app's web view included: observed live). A source with a click
 * handler of its own (a tab activates, a rail row opens its session) would
 * then act a second time on a gesture the drop already consumed: a tab
 * dropped on the reference band was referenced AND activated, and a linked
 * terminal took the focus the link had just handed the agent. Swallow that
 * one click, for every source at once.
 *
 * The click is dispatched in the release's own task, so the guard leaves on
 * the next one. A drag cancelled while the button is still down (Escape, a
 * window blur) keeps it until that press ends; the next press always ends it,
 * and a click the keyboard makes (Enter or Space on a focused control:
 * `detail` 0) passes, so a release the window never saw cannot cost a later,
 * real click.
 */
function swallowDragClick(released: boolean): void {
  function swallow(e: Event): void {
    off();
    if ((e as MouseEvent).detail === 0) return;
    e.stopPropagation();
    e.preventDefault();
  }
  function off(): void {
    window.removeEventListener("click", swallow, true);
    window.removeEventListener("pointerup", soon, true);
    window.removeEventListener("pointerdown", off, true);
  }
  const soon = () => setTimeout(off, 0);
  window.addEventListener("click", swallow, true);
  window.addEventListener("pointerdown", off, true);
  if (released) soon();
  else window.addEventListener("pointerup", soon, true);
}

/**
 * Start a potential drag from `e` (a pointerdown on the source element).
 * Captures the pointer on the source so terminals never see the moves.
 */
export function startDrag(
  e: PointerEvent,
  payload: DragPayload,
  cb: DragCallbacks,
  opts: DragOptions = {},
): void {
  if (e.button !== 0) return;
  const source = e.currentTarget instanceof Element ? e.currentTarget : null;
  const pointerId = e.pointerId;
  const sx = e.clientX;
  const sy = e.clientY;
  let active = false;
  let ghost: HTMLDivElement | null = null;
  let leash: Leash | null = null;
  let raf = 0;
  let lastX = sx;
  let lastY = sy;
  // Screen coords ride along for the out-of-window drop (window placement);
  // client coords are useless outside the viewport.
  let lastSX = e.screenX;
  let lastSY = e.screenY;
  let copy = e.altKey;
  let spot: DropSpot | null = null;
  let done = false;
  // Out-of-window tracking (native cross-window drags).
  let wasOut = false;
  let outTarget = false;
  let trackSeq = 0;
  let releaseBands: (() => void) | null = null;

  try {
    source?.setPointerCapture(pointerId);
  } catch {
    // capture can fail if the pointer is already gone; drag still works
  }

  // The reference band only exists for path-carrying drags (refPath is the
  // gate; the callback decides per-pane whether a live session sits there).
  const refFor = payload.refPath !== undefined ? (cb.acceptsRef?.bind(cb) ?? null) : null;

  const writeHint = (text: string) => {
    const hint = ghost?.querySelector<HTMLElement>(".ghost-hint");
    if (hint != null) hint.textContent = text;
  };

  // The in-window hint (what releasing here does) is written only when the
  // logical spot changes — never per frame — and its width is measured then,
  // once, so the per-frame clamp below never forces layout.
  let lastHint: string | null = null;
  let ghostW = 0;
  const setHint = (s: DropSpot | null) => {
    if (ghost === null || s?.kind === "out") return;
    const text = s === null ? null : hintFor(s, opts);
    if (text === lastHint) return;
    lastHint = text;
    writeHint(text ?? "");
    ghost.classList.toggle("hinted", text !== null);
    ghost.classList.toggle("special", s !== null && SPECIAL_SPOTS.has(s.kind));
    ghostW = ghost.offsetWidth;
  };

  const update = () => {
    raf = 0;
    const out = opts.allowOut === true && outOfViewport(lastX, lastY);
    if (out !== wasOut) {
      wasOut = out;
      // Either way the cached sibling state resets — or the next out-phase's
      // `over === outTarget` short-circuit would leave a stale "move into
      // window" showing over bare desktop. Out: the detach hint replaces
      // whatever in-window hint was showing (trackOut may flip it). In: the
      // in-window hint re-derives from the fresh spot below.
      outTarget = false;
      lastHint = null;
      writeHint(out ? "open as new window" : "");
      ghost?.classList.remove("hinted", "special");
      // The ghost just changed shape: re-measure so the in-window clamp
      // below never reserves a stale (hinted) width, and retire any
      // sibling-window probe still in flight so a late "move into window"
      // can't land in the now-visible in-window hint.
      if (ghost !== null) ghostW = ghost.offsetWidth;
      trackSeq++;
      if (!out) opts.trackEnd?.();
    }
    if (out && opts.trackOut !== undefined) {
      const seq = ++trackSeq;
      void opts.trackOut(lastX, lastY).then((over) => {
        if (seq !== trackSeq || done || over === outTarget) return;
        outTarget = over;
        writeHint(over ? "move into window" : "open as new window");
      });
    }
    if (ghost !== null) {
      // Outside the viewport the ghost clamps to the nearest edge (it cannot
      // follow the OS cursor out) and wears the hint. The reserve matches the
      // .drag-ghost.out max-width so the widened ghost never overhangs. In
      // the window a hinted ghost clamps by its measured width, so the hint
      // stays readable against the right edge (where "split right" lives).
      const gx = out
        ? Math.min(Math.max(lastX + 14, 8), window.innerWidth - 350)
        : Math.min(lastX + 14, window.innerWidth - ghostW - 8);
      const gy = out ? Math.min(Math.max(lastY + 10, 8), window.innerHeight - 40) : lastY + 10;
      ghost.style.transform = `translate(${gx}px, ${gy}px)`;
      ghost.classList.toggle("out", out);
    }
    const scrolled = !out && opts.fileTargetAt !== undefined && scrollFileTarget(lastX, lastY);
    const next: DropSpot | null = out
      ? { kind: "out", clientX: lastX, clientY: lastY, screenX: lastSX, screenY: lastSY }
      : opts.fileTargetAt?.(lastX, lastY, copy) ??
        opts.railTargetAt?.(lastX, lastY) ??
        spotAt(lastX, lastY, refFor, opts.linkTargets, opts.linkSessions, opts.linkIntent === true);
    if (!sameSpot(next, spot)) {
      spot = next;
      cb.onSpot(spot);
      setHint(spot);
    } else if (next !== null && next.kind === "out") {
      // Same logical spot, fresher coords: keep them without re-notifying so
      // the drop lands where the pointer actually released.
      spot = next;
    }
    if (leash !== null) drawLeash(leash, sx, sy, lastX, lastY, spot);
    if (scrolled && !done) raf = requestAnimationFrame(update);
  };

  const onMove = (ev: PointerEvent) => {
    if (ev.pointerId !== pointerId) return;
    lastX = ev.clientX;
    lastY = ev.clientY;
    lastSX = ev.screenX;
    lastSY = ev.screenY;
    copy = ev.altKey;
    if (!active) {
      if (Math.hypot(lastX - sx, lastY - sy) < DRAG_THRESHOLD_PX) return;
      active = true;
      releaseBands = holdBandShares();
      ghost = makeGhost(payload.label);
      if (opts.linkIntent === true) leash = makeLeash();
      document.body.classList.add("dragging");
    }
    if (raf === 0) raf = requestAnimationFrame(update);
  };

  const finish = (commit: boolean, released = commit) => {
    if (done) return;
    done = true;
    if (active) swallowDragClick(released);
    window.removeEventListener("pointermove", onMove);
    window.removeEventListener("pointerup", onUp);
    window.removeEventListener("pointercancel", onCancel);
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("keyup", onModifier, true);
    window.removeEventListener("blur", onBlur);
    if (raf !== 0) cancelAnimationFrame(raf);
    releaseBands?.();
    ghost?.remove();
    leash?.svg.remove();
    document.body.classList.remove("dragging");
    try {
      source?.releasePointerCapture(pointerId);
    } catch {
      // already released
    }
    if (commit && active && spot !== null) {
      cb.onDrop(spot);
    } else if (commit && !active) {
      cb.onClick();
    }
    cb.onSpot(null);
    cb.onEnd();
  };

  const onUp = (ev: PointerEvent) => {
    if (ev.pointerId !== pointerId) return;
    // The last pointer move may still be waiting for a frame. Commit the
    // release coordinates/modifier, never a stale hovered destination.
    if (active) {
      lastX = ev.clientX;
      lastY = ev.clientY;
      lastSX = ev.screenX;
      lastSY = ev.screenY;
      copy = ev.altKey;
      if (raf !== 0) cancelAnimationFrame(raf);
      update();
    }
    finish(true);
  };
  const onCancel = (ev: PointerEvent) => {
    // The pointer is gone: no click follows, and none is owed a guard.
    if (ev.pointerId === pointerId) finish(false, true);
  };
  const onKey = (ev: KeyboardEvent) => {
    if (ev.key === "Escape") {
      ev.preventDefault();
      ev.stopPropagation();
      finish(false);
    }
    else onModifier(ev);
  };
  const onModifier = (ev: KeyboardEvent) => {
    if (copy === ev.altKey) return;
    copy = ev.altKey;
    if (active && raf === 0) raf = requestAnimationFrame(update);
  };
  const onBlur = () => finish(false);

  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp);
  window.addEventListener("pointercancel", onCancel);
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("keyup", onModifier, true);
  window.addEventListener("blur", onBlur);
}
