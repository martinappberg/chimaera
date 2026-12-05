<script lang="ts">
  import { gitRepos, openFileHistory, repoForPath } from "../workspace/git";
  /**
   * The pane's always-present top bar (28px): type glyph + tab name per
   * tab (active marked by a quiet fill and underline), pane controls at the
   * right edge (secondary actions share a menu; the zoom badge stays persistent
   * while zoomed). The bar's empty area is a drag handle for the active
   * tab, so every pane can always be re-tiled by its bar.
   *
   * Surface parity: terminal and file tabs share one anatomy — glyph +
   * name + close, same drag, same middle-click close, same dblclick zoom.
   * A terminal's glyph carries its session-state color.
   */
  import { tabNavigation } from "../shared/tabNavigation";
  import { untrack } from "svelte";
  import { isPreviewTab, tabKey, MAX_PANES, type PaneNode, type Tab } from "./layout";
  import { TAB_FADE_PX, revealTabScrollLeft, tabFadeWidths, tabInView, type TabBounds } from "./tabScroll";
  import type { Session } from "../workspace/sessions";
  import { renameSession, sessionLabel as labelSession, switchingViews } from "../workspace/sessions";
  import { glyphState, glyphTitle } from "../workspace/comms.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import type { DropSpot, LayoutCtrl } from "./dnd";
  import { agentHue, type LinkCtrl } from "../workspace/agentLinks";
  import { basename, fsDownload, midTruncate, viewKindFor } from "../previews/files";
  import { dirname, joinPath } from "../shared/paths";
  import { isRemoteHost } from "../net/api";
  import { fsRenameOp } from "../workspace/fsEvents";
  import { validateEntryName } from "../shared/fsNames";
  import { InlineRename, renameFocus } from "../shared/inlineRename.svelte";
  import { contextMenu, type ContextMenuEntry } from "../shared/contextMenu.svelte";
  import { revealEntries, writeClipboard } from "../net/native";
  import { dirtyFiles } from "../shared/editing";
  import { volatileChatDrafts } from "../chat/drafts";
  import { gitIndex } from "../workspace/git";
  import { isUnread } from "../workspace/unread.svelte";
  import { decoFor } from "../workspace/gitDeco";
  import { PINNED } from "../shared/keys";
  import { keyHint, keyHintSuffix, paneMoveHint } from "../shared/keybindings";
  import BrandMark from "../shared/BrandMark.svelte";
  import { mastermindPanel, setMastermindPanelOpen } from "../dashboard/mastermindPanelState.svelte";
  import { activeSelection, referenceTarget, requestReference } from "../shared/reference";
  import { dismiss } from "../shared/dismiss";
  import FileIcon from "../shared/FileIcon.svelte";
  import FolderIcon from "../shared/FolderIcon.svelte";
  import { browserTitles, targetLabel } from "../browser/proxy";
  import { agentBrowser, browserLinks } from "../browser/agentBrowserRuntime";
  import { paneViewsPossible } from "../shared/paneViewRoute";
  import ExtensionsGlyph from "../plugins/ExtensionsGlyph.svelte";
  import { workspacePlugins } from "../plugins/store";
  import { pluginViewIcon, pluginViewTitle } from "../plugins/platform";

  interface Props {
    node: PaneNode;
    /** True while this pane is rendered zoomed (fullscreen in the window). */
    zoomed?: boolean;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    /** Open-file tab titles (basename, disambiguated), keyed by path. */
    fileNames: Map<string, string>;
    /** terminal session id -> agent session id (the linked-terminal edges). */
    links: Map<string, string>;
    linkCtrl: LinkCtrl;
    /** The window's workspace (a browser tab shares with its agents). */
    wsId?: string | null;
    dropSpot: DropSpot | null;
    ctrl: LayoutCtrl;
    /** Bound by Pane so the dnd hit-tester can target this bar. */
    el?: HTMLElement | null;
    onFind?: () => void;
  }

  let {
    node,
    zoomed = false,
    sessions,
    names,
    fileNames,
    links,
    linkCtrl,
    wsId = null,
    dropSpot,
    ctrl,
    el = $bindable(null),
    onFind,
  }: Props = $props();

  /** This bar's part in the Windows title bar row (windowChrome.ts). */
  const titleRole = $derived(ctrl.titleBarRole(node.id));

  const activeSession = $derived.by(() => {
    const tab = node.tabs[node.active];
    return tab !== undefined && tab.surface === "terminal"
      ? (sessions.get(tab.sessionId) ?? null)
      : null;
  });

  /** Chips on an AGENT pane: the terminals this agent holds a leash to. */
  const linkedTerminals = $derived.by(() => {
    if (activeSession === null || activeSession.kind !== "agent") return [];
    const out: string[] = [];
    for (const [terminal, agent] of links) {
      if (agent === activeSession.id) out.push(terminal);
    }
    return out;
  });

  /** The pane's active tab, when it is a browser on a target. */
  const activeBrowser = $derived.by(() => {
    const t = node.tabs[node.active];
    return t !== undefined && t.surface === "browser" && t.host !== "" ? t : null;
  });

  /** The agent a shown browser pane is shared with (its own chrome says
   *  so; this marks the menu row). */
  const browserAgentId = $derived(
    activeBrowser !== null ? ($browserLinks.get(activeBrowser.id) ?? null) : null,
  );

  /** Chips on an AGENT pane: the browser panes in this window shared with
   *  it (one held elsewhere has nothing here to reveal). */
  const linkedBrowsers = $derived.by(() => {
    if (activeSession === null || activeSession.kind !== "agent") return [];
    const out: { tab: string; label: string }[] = [];
    for (const [tab, agent] of $browserLinks) {
      if (agent !== activeSession.id) continue;
      const fallback = linkCtrl.browserLabel(tab);
      if (fallback === null) continue;
      out.push({ tab, label: $browserTitles.get(tab) ?? fallback });
    }
    return out;
  });

  const browserDrive = agentBrowser.driveState;

  /** Chip dot modifier for a shared browser pane: what is its agent doing? */
  function browserChipState(tab: string): string {
    const d = $browserDrive.get(tab);
    if (d?.paused === true) return "queued";
    if (d?.driving === true) return "exec";
    return "ready";
  }

  function browserChipTitle(tab: string): string {
    const d = $browserDrive.get(tab);
    const doing =
      d?.paused === true ? "paused, you took over" : d?.driving === true ? "the agent is driving it" : "shared";
    return `browser pane · ${doing} — click to show`;
  }

  /** Back-reference on a TERMINAL pane: the agent holding its leash. */
  const linkedAgentId = $derived(
    activeSession !== null && activeSession.kind === "shell"
      ? (links.get(activeSession.id) ?? null)
      : null,
  );

  function sessionLabel(id: string): string {
    return labelSession(names, sessions, id);
  }

  /** Chip dot modifier for a linked terminal: what is that shell doing? */
  function chipState(id: string): string {
    const s = sessions.get(id);
    if (s === undefined || !s.alive) return "quiet";
    if (s.exec_stage === "executing") return "exec";
    if (s.exec_stage === "queued") return "queued";
    if (s.phase === "running") return "busy";
    return "ready";
  }

  function chipTitle(id: string): string {
    const s = sessions.get(id);
    const doing =
      s === undefined || !s.alive
        ? "exited"
        : s.exec_stage === "executing"
          ? "agent is running a command here"
          : s.exec_stage === "queued"
            ? "agent exec queued for the prompt"
            : s.phase === "running"
              ? "a command is running"
              : "at the prompt";
    return `linked terminal · ${doing} — click to focus`;
  }

  /** The chat⇄terminal toggle target for the active agent session, when the
   *  agent supports the structured chat surface; null hides the control. */
  const viewToggle = $derived.by(() => {
    if (activeSession === null || activeSession.kind !== "agent") return null;
    if (activeSession.chat_capable !== true || activeSession.view_switchable === false) return null;
    return activeSession.ui === "chat" ? ("term" as const) : ("chat" as const);
  });

  /** A view switch for the active session is in flight (its POST hasn't
   *  resolved, or a mid-task agent's question is open): the toggle reads as
   *  pending, and switchView drops a second click. aria-disabled, not
   *  disabled — a disabled button drops focus, so the question's dialog
   *  couldn't hand it back when it closes. */
  const switchPending = $derived(
    activeSession !== null && $switchingViews.has(activeSession.id),
  );

  // --- "link to agent…" menu (parity path for the drag gesture) ------------

  let linkMenuOpen = $state(false);

  /** Live agents in this terminal's workspace — or, for a browser pane
   *  (the app only: an agent drives a page through its pane view), in the
   *  window's — offered by the link menu. */
  const agentChoices = $derived.by(() => {
    let workspace: string | null;
    if (activeSession !== null && activeSession.kind === "shell") workspace = activeSession.workspace_id;
    else if (activeBrowser !== null && paneViewsPossible()) workspace = wsId;
    else return [];
    return [...sessions.values()].filter(
      (s) => s.kind === "agent" && s.alive && s.workspace_id === workspace,
    );
  });

  /** The agent the link menu marks as holding this pane. */
  const menuLinkedId = $derived(activeBrowser !== null ? browserAgentId : linkedAgentId);

  function chooseAgent(agentId: string): void {
    if (activeBrowser !== null) {
      if (browserAgentId === agentId) linkCtrl.unlinkBrowser(activeBrowser.id);
      else linkCtrl.linkBrowser(activeBrowser.id, agentId);
    } else if (activeSession !== null) {
      if (linkedAgentId === agentId) linkCtrl.unlink(activeSession.id);
      else linkCtrl.link(activeSession.id, agentId);
    }
    linkMenuOpen = false;
  }

  /** Insertion index while a drag hovers this tab bar, else null. */
  const insertIndex = $derived(
    dropSpot?.kind === "tab" && dropSpot.paneId === node.id ? dropSpot.index : null,
  );

  // --- the tab strip: fit-width tabs on a hidden horizontal scroller -------
  //
  // Tabs never shrink (VS Code "fit" sizing): each takes its natural width,
  // capped, so a name is always readable and a strip of N tabs is a stable
  // sequence the eye can track. Overflow scrolls (wheel + trackpad), the
  // active tab is scrolled into view whenever it changes, and the clipped
  // sides fade + a "N more" control lists every tab.

  /** The scroller (`.tabs`); the dnd hit-tester keeps targeting `el`. */
  let tabsEl = $state<HTMLElement | null>(null);

  /**
   * Strip overflow state, replaced wholesale by measure(): fades per clipped
   * side, whether the strip overflows at all (the "more" control), and how
   * many tabs are out of view. One raw state so a scroll costs one update;
   * measure() compares against it untracked, so the effects that call it
   * never read the state they write.
   */
  interface Clip {
    left: boolean;
    right: boolean;
    over: boolean;
    hidden: number;
    leftFade: number;
    rightFade: number;
  }
  let clip = $state.raw<Clip>({
    left: false, right: false, over: false, hidden: 0,
    leftFade: TAB_FADE_PX, rightFade: TAB_FADE_PX,
  });
  /** Only scrolling in a settled layout can opt out of following the active
   *  tab. A resize can emit a scroll before its observer runs (notably when
   *  the dropdown appears); that is not the user scrolling away. */
  let activeVisible = true;
  let measuredWidth = 0;

  /** Reads only (scroll metrics + tab offsets), then one state write — no
   *  interleaved layout so a scroll event never thrashes. */
  function measure(): void {
    const strip = tabsEl;
    if (strip === null) return;
    const sl = strip.scrollLeft;
    const cw = strip.clientWidth;
    const sw = strip.scrollWidth;
    // A tab is capped at the strip's width, so a lone tab can only overflow a
    // strip narrower than a tab's floor — nothing to list there, no control.
    const over = sw > cw + 1 && node.tabs.length > 1;
    let hidden = 0;
    let active: TabBounds | null = null;
    for (const t of strip.querySelectorAll<HTMLElement>("[data-tab-index]")) {
      const bounds = { left: t.offsetLeft, width: t.offsetWidth };
      const clipped = !tabInView(sl, cw, bounds);
      if (clipped && over) hidden++;
      if (Number(t.dataset.tabIndex) === node.active) active = bounds;
    }
    const fades = tabFadeWidths(sl, cw, active);
    const next: Clip = {
      left: sl > 1, right: sl + cw < sw - 1, over, hidden,
      leftFade: fades.left, rightFade: fades.right,
    };
    const p = untrack(() => clip);
    if (next.left !== p.left || next.right !== p.right || next.over !== p.over ||
        next.hidden !== p.hidden || next.leftFade !== p.leftFade || next.rightFade !== p.rightFade) {
      clip = next;
    }
  }

  function onStripScroll(): void {
    const strip = tabsEl;
    if (strip === null) return;
    const tab = strip.querySelector<HTMLElement>(`[data-tab-index="${node.active}"]`);
    if (tab !== null && strip.clientWidth === measuredWidth) {
      activeVisible = tabInView(strip.scrollLeft, strip.clientWidth, {
        left: tab.offsetLeft, width: tab.offsetWidth,
      });
    }
    measure();
  }

  /** Scroll tab `i` into the strip's view (own scrollLeft math — never
   *  scrollIntoView, which would also scroll every ancestor). */
  function revealTab(i: number): void {
    const strip = tabsEl;
    if (strip === null) return;
    const tab = strip.querySelector<HTMLElement>(`[data-tab-index="${i}"]`);
    if (tab === null) return;
    // offsetLeft is relative to .tabs (position: relative) and ignores scroll.
    strip.scrollLeft = revealTabScrollLeft(strip.scrollLeft, strip.clientWidth, strip.scrollWidth, {
      left: tab.offsetLeft,
      width: tab.offsetWidth,
    });
  }

  // Active tab changed (click, Mod+Alt+[/], open, restore, a preview slot
  // replaced): reveal it. Effects run after the DOM is patched, so a tab
  // added in the same batch already has its box.
  $effect(() => {
    const i = node.active;
    const t = node.tabs[i];
    void (t === undefined ? null : tabKey(t));
    if (tabsEl === null) return;
    revealTab(i);
    activeVisible = true;
    measuredWidth = tabsEl.clientWidth;
    measure();
  });

  // Strip resized (split dragged, window resized, a control appeared): keep
  // the active tab in view when it WAS in view, and re-measure. Torn down
  // with the element.
  $effect(() => {
    const strip = tabsEl;
    if (strip === null) return;
    // Deferred a frame: measure() can flip the "more" control, which resizes
    // this very element — a synchronous state write inside the observer
    // callback would loop the observation cycle ("undelivered notifications").
    let raf = 0;
    const ro = new ResizeObserver(() => {
      if (raf !== 0) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        if (activeVisible) revealTab(node.active);
        measuredWidth = strip.clientWidth;
        measure();
      });
    });
    ro.observe(strip);
    return () => {
      ro.disconnect();
      if (raf !== 0) cancelAnimationFrame(raf);
    };
  });

  /** A vertical wheel over the strip scrolls it sideways (the standard tab-bar
   *  gesture); a trackpad's horizontal delta is left to native scrolling. */
  function onStripWheel(e: WheelEvent): void {
    const strip = e.currentTarget as HTMLElement;
    if (strip.scrollWidth <= strip.clientWidth) return;
    if (Math.abs(e.deltaX) >= Math.abs(e.deltaY)) return;
    e.preventDefault();
    // Line and page deltas (some Windows mice / Firefox settings) scale to
    // pixels; a swallowed page delta must not become a 1px nudge.
    const px =
      e.deltaMode === 1 ? e.deltaY * 16 : e.deltaMode === 2 ? e.deltaY * strip.clientWidth : e.deltaY;
    strip.scrollLeft += px;
  }

  /** The "N more" control: every tab in strip order, the active one checked;
   *  picking one activates it (the reveal effect scrolls it into view). */
  function tabListMenu(): ContextMenuEntry[] {
    return node.tabs.map((tab, i) => ({
      label: label(tab),
      checked: i === node.active,
      onSelect: () => ctrl.activateTab(node.id, i),
    }));
  }

  /** The list hangs under the control's bottom-left, keyboard-opened too. */
  function openTabList(btn: HTMLElement): void {
    const r = btn.getBoundingClientRect();
    contextMenu.openAtPoint(r.left, r.bottom + 2, tabListMenu());
  }

  /** A tab drag hovering this strip; drives the edge auto-scroll below. */
  const dragOverStrip = $derived(insertIndex !== null);

  // Auto-scroll an overflowed strip while a hovering tab drag sits near its
  // left/right edge (~24px). The rAF loop runs only while the pointer is in
  // an edge zone and ends with the hover (effect teardown); the dnd layer
  // re-hit-tests on the next pointer move, so the caret follows the scroll.
  $effect(() => {
    if (!dragOverStrip) return;
    const strip = tabsEl;
    if (strip === null) return;
    const SPEED = 6;
    let dir = 0;
    let raf = 0;
    const step = () => {
      raf = 0;
      if (dir === 0) return;
      const before = strip.scrollLeft;
      strip.scrollLeft = before + dir * SPEED;
      if (strip.scrollLeft !== before) raf = requestAnimationFrame(step);
    };
    const onMove = (e: PointerEvent) => {
      const r = strip.getBoundingClientRect();
      dir = e.clientX < r.left + TAB_FADE_PX ? -1 : e.clientX > r.right - TAB_FADE_PX ? 1 : 0;
      if (dir !== 0 && raf === 0) raf = requestAnimationFrame(step);
    };
    window.addEventListener("pointermove", onMove);
    return () => {
      window.removeEventListener("pointermove", onMove);
      if (raf !== 0) cancelAnimationFrame(raf);
    };
  });

  /**
   * Context bridge: true when this pane's ACTIVE tab is the terminal that
   * owns the current selection — the bar grows a quiet "reference" action
   * (the terminal itself has no floating overlay; the bar is its affordance).
   */
  const hasTermSelection = $derived.by(() => {
    const sel = $activeSelection;
    const active = node.tabs[node.active];
    return (
      sel !== null &&
      sel.kind === "terminal" &&
      active !== undefined &&
      active.surface === "terminal" &&
      active.sessionId === sel.sessionId
    );
  });

  function label(tab: Tab): string {
    if (tab.surface === "terminal") return sessionLabel(tab.sessionId);
    if (tab.surface === "settings") return "Settings";
    if (tab.surface === "dashboard") return "Dashboard";
    if (tab.surface === "timeline") return "Timeline";
    if (tab.surface === "knowledge") return "Knowledge";
    if (tab.surface === "plugins") return "Extensions";
    if (tab.surface === "plugin") return pluginViewTitle($workspacePlugins?.plugins, tab.plugin, tab.view);
    if (tab.surface === "sessions") return "All sessions";
    if (tab.surface === "finder") return basename(tab.path) || "Finder";
    if (tab.surface === "git") return "Source Control";
    if (tab.surface === "diff") {
      if (tab.mode === "commit" && tab.rev) return `${basename(tab.path)} @ ${tab.rev.slice(0, 7)}`;
      return `${basename(tab.path)} (diff)`;
    }
    if (tab.surface === "gitx") {
      if (tab.view === "commit") return tab.title ?? `Commit ${tab.sha?.slice(0, 7) ?? ""}`;
      if (tab.view === "branch") return tab.title ? `Changes · ${tab.title}` : "Changes on this branch";
      return tab.path ? `History · ${basename(tab.path)}` : tab.title ? `History · ${tab.title}` : "History";
    }
    if (tab.surface === "changes") {
      const n = names.get(tab.sessionId) ?? sessions.get(tab.sessionId)?.name;
      return n !== undefined ? `Changes · ${n}` : "Changes";
    }
    if (tab.surface === "subagent") return tab.title;
    if (tab.surface === "browser") {
      // The live page title (Jupyter renames it per notebook), else the target.
      return $browserTitles.get(tab.id) ?? targetLabel(tab.host, tab.port);
    }
    return fileNames.get(tab.path) ?? basename(tab.path);
  }

  /** The pane's active tab, when it is a terminal (font controls target). */
  const activeTerminal = $derived.by(() => {
    const t = node.tabs[node.active];
    return t !== undefined && t.surface === "terminal" ? t : null;
  });

  /** Surfaces that carry a per-pane text size: terminals and rendered
   *  markdown documents both grow the A−/A+ controls (same handler). */
  const fontTarget = $derived.by(() => {
    const t = node.tabs[node.active];
    if (t === undefined) return false;
    // Chat panes have no font-sizable surface: ChatView never reads
    // node.fontSize, and a chord writing it would surprise on toggle-to-
    // terminal. Only real terminal surfaces and rendered markdown carry A−/A+.
    if (t.surface === "terminal") return sessions.get(t.sessionId)?.ui !== "chat";
    return t.surface === "file" && viewKindFor(t.path) === "markdown";
  });

  /**
   * Touched-files chip: agent panes get a quiet "N files" chip once the
   * session's hook-derived files_touched list is non-empty; newest last on
   * the wire, newest FIRST in the popover.
   */
  const touched = $derived.by(() => {
    if (activeTerminal === null) return null;
    const s = sessions.get(activeTerminal.sessionId);
    if (s === undefined || s.kind !== "agent") return null;
    const files = s.files_touched;
    return files != null && files.length > 0 ? files : null;
  });

  /** The chip opens this session's changes review (its touched files, on the
   *  git status/diff APIs) in a pane — Cmd/Ctrl forces a fresh split. */
  function openChanges(e: MouseEvent): void {
    if (activeTerminal === null) return;
    ctrl.openChangesFrom(node.id, activeTerminal.sessionId, e.metaKey || e.ctrlKey);
  }

  function paneMenu(): ContextMenuEntry[] {
    const entries: ContextMenuEntry[] = [
      { label: `New empty pane${keyHintSuffix("newPane")}`, disabled: ctrl.paneTargets().length >= MAX_PANES, onSelect: () => ctrl.newPaneAt(node.id) },
      { label: `Split right${keyHintSuffix("splitRight")}`, disabled: ctrl.paneTargets().length >= MAX_PANES, onSelect: () => ctrl.splitPaneAt(node.id, "row") },
      { label: `Split down${keyHintSuffix("splitDown")}`, disabled: ctrl.paneTargets().length >= MAX_PANES, onSelect: () => ctrl.splitPaneAt(node.id, "col") },
    ];
    if (fontTarget) entries.push("separator",
      { label: `Smaller text (${PINNED.fontMinus})`, onSelect: () => ctrl.adjustFont(node.id, -1) },
      { label: `Larger text (${PINNED.fontPlus})`, onSelect: () => ctrl.adjustFont(node.id, 1) },
      { label: `Reset text size (${PINNED.fontReset})`, onSelect: () => ctrl.adjustFont(node.id, 0) });
    if (touched !== null && activeTerminal !== null) {
      const sid = activeTerminal.sessionId;
      entries.push("separator", { label: `Review ${touched.length} changed files`, onSelect: () => ctrl.openChangesFrom(node.id, sid, false) });
    }
    const active = node.tabs[node.active];
    entries.push("separator");
    if (active !== undefined) entries.push(newWindowEntry(active, node.active));
    entries.push({ label: `Close view (${keyHint("closeView")})`, onSelect: () => ctrl.closeView(node.id) });
    return entries;
  }

  function openPaneMenu(button: HTMLElement): void {
    button.focus({ preventScroll: true });
    const r = button.getBoundingClientRect();
    contextMenu.openAtPoint(r.right, r.bottom + 4, paneMenu(), { alignRight: true });
  }

  /** Empty bar area drags the pane's ACTIVE tab (capture runs before the
   *  tabs' own handlers; anything inside a tab or a button is theirs). */
  function onBarPointerDown(e: PointerEvent): void {
    if (!(e.target instanceof Element)) return;
    if (e.target.closest("[data-tab-index], button, .pane-grip") !== null) return;
    // In the Windows title bar row the free space is the window's caption:
    // the OS drags the window from it, so the page must not start a tab drag.
    if (titleRole !== null) return;
    const active = node.tabs[node.active];
    if (active !== undefined) ctrl.dragTab(e, node.id, node.active, active);
  }

  // --- tab context menu + inline rename --------------------------------------
  //
  // The "master name" pattern: renaming a terminal/chat tab pins the SESSION
  // name (the same PATCH the rail rows and /rename use); renaming a file tab
  // renames the file ON DISK (open tabs follow via App's mutation
  // subscription). The tab label is never an independent alias.

  /** The tab being renamed inline. Its tabKey pins the identity (session id
   *  or path), so the tab captured at begin is the one committed. */
  const inline = new InlineRename<Tab>({
    check(tab, name) {
      if (tab.surface === "terminal") return name === label(tab) ? "unchanged" : "submit";
      if (tab.surface !== "file" || name === basename(tab.path)) return "unchanged";
      const invalid = validateEntryName(name, { allowSlashes: false, dir: dirname(tab.path) });
      return invalid === null ? "submit" : { invalid };
    },
    async submit(tab, name, close) {
      if (tab.surface === "terminal") {
        close();
        renameSession(tab.sessionId, name).catch(() => {
          // next sessions snapshot restores the truth (rail-rename semantics)
        });
        return;
      }
      if (tab.surface !== "file") return;
      await fsRenameOp(tab.path, joinPath(dirname(tab.path), name));
      // App's mutation subscription rewrites this tab
    },
    errorText: (e) => (e instanceof Error ? e.message : "rename failed"),
  });
  /** tabKey of the tab being renamed inline, if any. */
  const renamingTab = $derived(inline.target === null ? null : tabKey(inline.target));
  const renameError = $derived(inline.error);

  // Everything that moves the strip's fold without resizing the strip — the
  // tab set, their labels, an inline rename (a 12ch input replaces the name)
  // — is read here so the effect re-measures after the DOM settles.
  $effect(() => {
    for (const t of node.tabs) void label(t);
    void renamingTab;
    if (tabsEl === null) return;
    measure();
  });

  function beginTabRename(tab: Tab): void {
    inline.begin(tab, tab.surface === "file" ? basename(tab.path) : label(tab));
  }

  async function copyPath(p: string): Promise<void> {
    if (await writeClipboard(p)) return;
    try {
      await navigator.clipboard.writeText(p);
    } catch {
      // clipboard unavailable — quiet
    }
  }

  /** Unsaved buffers and volatile drafts live in this window, so both
   *  menu entry points must block moving their owning tab elsewhere. */
  function windowMoveGuard(tab: Tab): { disabled: boolean; hint?: string } {
    const dirty =
      (tab.surface === "file" && $dirtyFiles.has(tab.path)) ||
      (tab.surface === "terminal" && $volatileChatDrafts.has(tab.sessionId));
    const hint = dirty
      ? tab.surface === "file"
        ? "save the file first — moving would drop unsaved edits"
        : "send or clear the chat draft first — it cannot follow to another window"
      : undefined;
    return { disabled: dirty, hint };
  }

  function newWindowEntry(tab: Tab, i: number): ContextMenuEntry {
    return {
      label: "Move to New Window",
      ...windowMoveGuard(tab),
      onSelect: () => ctrl.detachTabToWindow(node.id, i),
    };
  }

  /** Same-host/workspace siblings use the last refresh's snapshot;
   *  refreshing here keeps it current for the next menu open. */
  function moveEntries(tab: Tab, i: number): ContextMenuEntry[] {
    ctrl.refreshMoveTargets();
    const guard = windowMoveGuard(tab);
    const rows: ContextMenuEntry[] = [
      ...ctrl.paneTargets().filter((p) => p.id !== node.id).map((p) => ({
        label: `Move to pane ${p.number}${paneMoveHint(p.number) ? ` (${paneMoveHint(p.number)})` : ""}`,
        onSelect: () => ctrl.moveTabToPane(node.id, i, p.id),
      })),
      newWindowEntry(tab, i),
    ];
    for (const w of ctrl.moveTargets()) {
      rows.push({
        label: `Move to “${w.label || "window"}”`,
        ...guard,
        onSelect: () => ctrl.moveTabToWindow(node.id, i, w.winId),
      });
    }
    rows.push("separator");
    return rows;
  }

  /** Close every tab of this pane except `keep` (or all), from the right so
   *  the indices still to visit never shift. A file with unsaved edits asks
   *  first — App gathers them into one "save changes?" dialog. */
  function closeMany(keep: number | null): void {
    for (let j = node.tabs.length - 1; j >= 0; j--) {
      if (j !== keep) ctrl.closeTab(node.id, j);
    }
  }

  function tabMenu(tab: Tab, i: number): ContextMenuEntry[] {
    const others = node.tabs.length > 1;
    const close: ContextMenuEntry[] = [
      { label: "Close", onSelect: () => ctrl.closeTab(node.id, i) },
      { label: "Close Others", disabled: !others, onSelect: () => closeMany(i) },
      { label: "Close All", onSelect: () => closeMany(null) },
    ];
    const move = moveEntries(tab, i);
    if (tab.surface === "terminal") {
      return [
        { label: "Rename…", onSelect: () => beginTabRename(tab) },
        "separator",
        ...move,
        ...close,
      ];
    }
    if (tab.surface === "browser") {
      return [
        ...(tab.host !== ""
          ? [
              {
                label: "Copy Address",
                onSelect: () =>
                  void copyPath(`http://${targetLabel(tab.host, tab.port)}${tab.path}`),
              } as ContextMenuEntry,
              "separator" as const,
            ]
          : []),
        ...move,
        ...close,
      ];
    }
    if (tab.surface === "file") {
      // Renaming a file with unsaved edits is safe: its buffer follows the
      // rename (previews/buffers re-keys on the fs mutation).
      return [
        ...(tab.preview === true
          ? [{ label: "Keep Open", onSelect: () => ctrl.pinTab(node.id, i) } as ContextMenuEntry, "separator" as const]
          : []),
        { label: "Rename…", onSelect: () => beginTabRename(tab) },
        { label: "Reveal in File Tree", onSelect: () => ctrl.revealPathInTree(tab.path) },
        "separator",
        ...(isRemoteHost()
          ? [{ label: "Download", onSelect: () => void fsDownload(tab.path) } as ContextMenuEntry]
          : []),
        { label: "Copy Path", onSelect: () => void copyPath(tab.path) },
        ...revealEntries(tab.path),
        ...(repoForPath($gitRepos, tab.path) !== null
          ? [{ label: "File history", onSelect: () => openFileHistory(tab.path) } as ContextMenuEntry]
          : []),
        "separator",
        ...move,
        ...close,
      ];
    }
    return [
      ...(isPreviewTab(tab)
        ? [{ label: "Keep Open", onSelect: () => ctrl.pinTab(node.id, i) } as ContextMenuEntry, "separator" as const]
        : []),
      ...move,
      ...close,
    ];
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="bar" class:title-bar={titleRole !== null} class:corner={titleRole === "corner"} data-title-drag={titleRole !== null ? "" : undefined}
  bind:this={el} onpointerdowncapture={onBarPointerDown} oncontextmenu={(e) => contextMenu.openAt(e, paneMenu())}>
  <!-- .strip owns the edge fades + the "more" control; .tabs is the
       scroller (hidden scrollbar, wheel → sideways). -->
  <div class="strip" class:clip-left={clip.left} class:clip-right={clip.right} class:over={clip.over}
    style:--left-fade="{clip.leftFade}px" style:--right-fade="{clip.rightFade}px">
    <div class="tabs" role="tablist" aria-label="Pane tabs" title={`Next tab${keyHintSuffix("cycleNext")} · previous tab${keyHintSuffix("cyclePrev")}`} use:tabNavigation bind:this={tabsEl} onscroll={onStripScroll} onwheel={onStripWheel}>
      {#each node.tabs as tab, i (tabKey(tab))}
        {@const sid = tab.surface === "terminal" ? tab.sessionId : null}
        {@const ts = sid !== null ? (sessions.get(sid) ?? null) : null}
        {@const fEntry = tab.surface === "file" ? $gitIndex.files.get(tab.path) : undefined}
        {@const fDeco = fEntry ? decoFor(fEntry) : null}
        {@const unread = sid !== null && i !== node.active && isUnread(sid)}
        <!-- Keyboard activation is delegated to tabNavigation on the strip. -->
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div
          class="tab"
          class:active={i === node.active}
          class:unread
          class:insert={insertIndex === i}
          class:link-target={dropSpot?.kind === "linktab" &&
            dropSpot.paneId === node.id &&
            dropSpot.index === i}
          style:--hue={sid !== null && ts?.kind === "agent" ? agentHue(sid) : null}
          data-link-agent={sid !== null && ts?.kind === "agent" && ts.alive ? sid : undefined}
          role="tab"
          aria-label={label(tab)}
          aria-selected={i === node.active}
          tabindex={i === node.active ? 0 : -1}
          onclick={(e) => { if (e.target === e.currentTarget) ctrl.activateTab(node.id, i); }}
          data-tab-index={i}
          title={tab.surface === "file" || tab.surface === "finder" || tab.surface === "diff"
            ? tab.path
            : tab.surface === "browser" && tab.host !== ""
              ? `${targetLabel(tab.host, tab.port)}${tab.path}`
              : label(tab)}
          onpointerdowncapture={(e) => {
            // Capture-phase (directly attached, not delegated); ignore presses
            // on the close button and the rename input so they stay plain
            // interactive targets.
            if (e.target instanceof Element && e.target.closest(".tab-close, .tab-rename-input"))
              return;
            ctrl.dragTab(e, node.id, i, tab);
          }}
          onauxclick={(e) => {
            // Middle-click closes the tab (detaches the view, never the session).
            if (renamingTab === tabKey(tab)) return;
            if (e.button === 1) {
              e.preventDefault();
              ctrl.closeTab(node.id, i);
            }
          }}
          ondblclick={() => {
            if (renamingTab === tabKey(tab)) return;
            // VS Code: double-clicking a PREVIEW (italic) tab pins it;
            // otherwise the pane zooms (the long-standing gesture).
            if (isPreviewTab(tab)) {
              ctrl.pinTab(node.id, i);
            } else {
              ctrl.zoomPane(node.id);
            }
          }}
          oncontextmenu={(e) => contextMenu.openAt(e, tabMenu(tab, i))}
        >
          {#if tab.surface === "terminal"}
            {@const s = sessions.get(tab.sessionId)}
            <!-- Session-type glyph (agent_kind-driven) carrying the state color. -->
            <SessionGlyph
              kind={s?.kind ?? "shell"}
              agentKind={s?.agent_kind}
              state={s ? glyphState(s) : ""}
              size={10}
              title={s ? glyphTitle(s) : "terminal"}
            />
          {:else if tab.surface === "settings"}
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>settings</title>
              <!-- A cog: settings. -->
              <path
                d="M6.77 3.05L6.98 1.18A6.9 6.9 0 0 1 9.02 1.18L9.23 3.05A5.1 5.1 0 0 1 10.63 3.63L12.10 2.45A6.9 6.9 0 0 1 13.55 3.90L12.37 5.37A5.1 5.1 0 0 1 12.95 6.77L14.82 6.98A6.9 6.9 0 0 1 14.82 9.02L12.95 9.23A5.1 5.1 0 0 1 12.37 10.63L13.55 12.10A6.9 6.9 0 0 1 12.10 13.55L10.63 12.37A5.1 5.1 0 0 1 9.23 12.95L9.02 14.82A6.9 6.9 0 0 1 6.98 14.82L6.77 12.95A5.1 5.1 0 0 1 5.37 12.37L3.90 13.55A6.9 6.9 0 0 1 2.45 12.10L3.63 10.63A5.1 5.1 0 0 1 3.05 9.23L1.18 9.02A6.9 6.9 0 0 1 1.18 6.98L3.05 6.77A5.1 5.1 0 0 1 3.63 5.37L2.45 3.90A6.9 6.9 0 0 1 3.90 2.45L5.37 3.63A5.1 5.1 0 0 1 6.77 3.05Z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linejoin="round"
              />
              <circle cx="8" cy="8" r="2.2" fill="none" stroke="currentColor" stroke-width="1.3" />
            </svg>
          {:else if tab.surface === "finder"}
            <span class="tab-glyph" class:on={i === node.active}>
              <FolderIcon size={13} plain={i === node.active} />
            </span>
          {:else if tab.surface === "git"}
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>source control</title>
              <path
                d="M5 4v5.2M11 4v2a2.4 2.4 0 0 1-2.4 2.4H5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linecap="round"
              />
              <circle cx="5" cy="12" r="1.7" fill="none" stroke="currentColor" stroke-width="1.4" />
              <circle cx="5" cy="2.6" r="1.7" fill="none" stroke="currentColor" stroke-width="1.4" />
              <circle cx="11" cy="2.6" r="1.7" fill="none" stroke="currentColor" stroke-width="1.4" />
            </svg>
          {:else if tab.surface === "diff"}
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>diff</title>
              <path
                d="M2.5 2.5h4v11h-4zM9.5 2.5h4v11h-4z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linejoin="round"
              />
              <path d="M3.6 6.2h1.8M10.6 6.2h1.8M11.5 5.3v1.8" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
            </svg>
          {:else if tab.surface === "gitx"}
            <!-- A commit: a dot on a line (the history glyph's grammar). -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>{tab.view === "commit" ? "commit" : tab.view === "branch" ? "changes on this branch" : "history"}</title>
              <path d="M8 1.5v4M8 10.5v4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
              <circle cx="8" cy="8" r="2.5" fill="none" stroke="currentColor" stroke-width="1.3" />
            </svg>
          {:else if tab.surface === "subagent"}
            <!-- A branch off a line: work one chat handed to another agent. -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>subagent</title>
              <path
                d="M4 2.5v11M4 8h4.5a3 3 0 0 0 3-3V4.5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linecap="round"
              />
              <circle cx="11.5" cy="3.5" r="1.6" fill="none" stroke="currentColor" stroke-width="1.3" />
            </svg>
          {:else if tab.surface === "changes"}
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>changes</title>
              <path
                d="M4 2v5m0 0a2 2 0 1 0 0 4m0-4a2 2 0 1 1 0 4m0 0v3M12 14V9m0 0a2 2 0 1 0 0-4m0 4a2 2 0 1 1 0-4m0 0V2"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linecap="round"
              />
            </svg>
          {:else if tab.surface === "dashboard"}
            <!-- The workspace mark: the brand hexagon, plain stroke. -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>dashboard</title>
              <path
                d="M8 1.8l5.4 3.1v6.2L8 14.2l-5.4-3.1V4.9z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linejoin="round"
              />
            </svg>
          {:else if tab.surface === "timeline"}
            <!-- A clock face: what happened, when. -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>timeline</title>
              <circle cx="8" cy="8" r="5.7" fill="none" stroke="currentColor" stroke-width="1.4" />
              <path d="M8 4.8V8l2.4 1.6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" />
            </svg>
          {:else if tab.surface === "knowledge"}
            <!-- An open notebook: what the project knows. -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>knowledge</title>
              <path
                d="M2.5 3.2c1.8-.7 3.6-.6 5.5.5v9c-1.9-1.1-3.7-1.2-5.5-.5zM13.5 3.2c-1.8-.7-3.6-.6-5.5.5v9c1.9-1.1 3.7-1.2 5.5-.5z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linejoin="round"
              />
            </svg>
          {:else if tab.surface === "sessions"}
            <!-- Stacked rows: every past session. -->
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>all sessions</title>
              <path d="M3 4h10M3 8h10M3 12h6" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
            </svg>
          {:else if tab.surface === "plugin" && pluginViewIcon($workspacePlugins?.plugins, tab.plugin, tab.view) !== null}
            <!-- A plugin tab whose view names an icon wears it (24-unit
                 Tabler strokes, so 12px keeps the line near the 1.3px of
                 the glyphs beside it). -->
            <svg
              class="glyph plugin-glyph"
              viewBox="0 0 24 24"
              width="12"
              height="12"
              fill="none"
              stroke="currentColor"
              stroke-width="2.2"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              {#each pluginViewIcon($workspacePlugins?.plugins, tab.plugin, tab.view) ?? [] as d, n (n)}<path {d} />{/each}
            </svg>
          {:else if tab.surface === "plugins" || tab.surface === "plugin"}
            <!-- Extensions: three cells and a plus (plugins/glyph.ts), at its
                 own 12px pixel grid. -->
            <ExtensionsGlyph class="glyph" title="extensions" />
          {:else if tab.surface === "browser"}
            <svg class="glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
              <title>browser</title>
              <circle cx="8" cy="8" r="5.7" fill="none" stroke="currentColor" stroke-width="1.3" />
              <ellipse cx="8" cy="8" rx="2.5" ry="5.7" fill="none" stroke="currentColor" stroke-width="1.1" />
              <path d="M2.6 6h10.8M2.6 10h10.8" fill="none" stroke="currentColor" stroke-width="1.1" />
            </svg>
          {:else if $dirtyFiles.has(tab.path)}
            <!-- Dirty dot replaces the type glyph in its slot (unsaved edits). -->
            <span class="dirty-dot" title="unsaved changes"></span>
          {:else}
            <span class="tab-glyph" class:on={i === node.active}>
              <FileIcon path={tab.path} size={13} plain={i === node.active} />
            </span>
          {/if}
          {#if renamingTab === tabKey(tab)}
            <input
              class="tab-rename-input"
              class:invalid={renameError !== null}
              type="text"
              spellcheck="false"
              autocomplete="off"
              aria-label="rename"
              title={renameError ?? undefined}
              bind:value={inline.draft}
              use:renameFocus={tab.surface === "file"}
              onkeydown={(e) => inline.keydown(e)}
              onblur={() => inline.blur()}
            />
          {:else}
            <!-- data-label feeds the ::after bold duplicate that reserves the
                 active weight's width, so activation never resizes a tab. -->
            <span
              class="tab-name"
              class:preview={isPreviewTab(tab)}
              class:file={tab.surface === "file"}
              class:unread
              data-label={label(tab)}
              style:color={fDeco ? fDeco.color : undefined}>{label(tab)}</span
            >
          {/if}
          <button
            class="tab-close"
            tabindex={i === node.active ? 0 : -1}
            aria-label={`Close ${label(tab)}`}
            title="close tab"
            onclick={(e) => {
              e.stopPropagation();
              ctrl.closeTab(node.id, i);
            }}>&times;</button
          >
        </div>
      {/each}
      <div class="tab-tail" class:insert={insertIndex === node.tabs.length}></div>
    </div>
    {#if clip.over}
      <!-- Overflow control: the count of tabs out of view; opens the full tab
           list (the app-wide context-menu singleton, anchored under it). -->
      <button
        class="tab-more"
        title="{clip.hidden} tab{clip.hidden === 1 ? '' : 's'} out of view — list all tabs"
        aria-label="list all tabs"
        aria-haspopup="menu"
        onclick={(e) => {
          e.stopPropagation();
          openTabList(e.currentTarget);
        }}
      >
        <svg viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
          <path d="M3.5 6l4.5 4.5L12.5 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
        {#if clip.hidden > 0}<span class="tab-more-n">{clip.hidden}</span>{/if}
      </button>
    {/if}
  </div>

  <!-- Linked-terminal chips: on an agent pane, the complete map of the
       terminals it holds; on a linked terminal, the way back to its agent.
       Always visible (the bond is state, not chrome), hue = the agent's. -->
  {#if (linkedTerminals.length > 0 || linkedBrowsers.length > 0) && activeSession !== null}
    {@const hue = agentHue(activeSession.id)}
    <div class="links" role="group" aria-label="linked terminals and browser panes">
      {#each linkedTerminals as tid (tid)}
        <span class="chip" style:--hue={hue}>
          <button class="chip-main" title={chipTitle(tid)} onclick={() => linkCtrl.reveal(tid, node.id)}>
            <span class="chip-dot {chipState(tid)}"></span>
            <span class="chip-name">{sessionLabel(tid)}</span>
          </button>
          <button class="chip-x" title="unlink" aria-label="unlink {sessionLabel(tid)}" onclick={() => linkCtrl.unlink(tid)}>&times;</button>
        </span>
      {/each}
      {#each linkedBrowsers as b (b.tab)}
        <span class="chip" style:--hue={hue}>
          <button class="chip-main" title={browserChipTitle(b.tab)} onclick={() => linkCtrl.revealBrowser(b.tab)}>
            <span class="chip-dot {browserChipState(b.tab)}"></span>
            <svg class="chip-globe" viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
              <circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.3" />
              <path d="M2 8h12M8 2c1.8 1.7 2.6 3.7 2.6 6S9.8 12.3 8 14M8 2C6.2 3.7 5.4 5.7 5.4 8s.8 4.3 2.6 6" fill="none" stroke="currentColor" stroke-width="1.1" />
            </svg>
            <span class="chip-name">{b.label}</span>
          </button>
          <button class="chip-x" title="stop sharing" aria-label="stop sharing {b.label}" onclick={() => linkCtrl.unlinkBrowser(b.tab)}>&times;</button>
        </span>
      {/each}
    </div>
  {:else if linkedAgentId !== null && activeSession !== null}
    <div class="links" role="group" aria-label="linked agent">
      <span class="chip" style:--hue={agentHue(linkedAgentId)}>
        <button
          class="chip-main"
          title="linked to this agent — click to jump"
          onclick={() => linkCtrl.reveal(linkedAgentId, node.id)}
        >
          <svg class="chip-spark" viewBox="0 0 16 16" width="9" height="9" aria-hidden="true">
            <path d="M8 1.5v13M1.5 8h13M3.9 3.9l8.2 8.2M12.1 3.9l-8.2 8.2" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
          </svg>
          <span class="chip-name">{sessionLabel(linkedAgentId)}</span>
        </button>
        <button class="chip-x" title="unlink" aria-label="unlink from agent" onclick={() => linkCtrl.unlink(activeSession.id)}>&times;</button>
      </span>
    </div>
  {/if}

  <!-- Find and view actions stay visible; secondary pane commands share
       the actions menu. Tooltips retain their keyboard shortcuts. -->
  <div
    class="bar-right"
    use:dismiss={{ enabled: linkMenuOpen, onDismiss: () => (linkMenuOpen = false) }}
  >
    {#if onFind !== undefined}
      <button class="ctl" aria-label="Find in current pane" title={`find in current pane${keyHintSuffix("find")}`}
        onclick={onFind}>
        <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
          <circle cx="6.8" cy="6.8" r="4.2" /><path d="m10 10 3.5 3.5" />
        </svg>
      </button>
    {/if}
    {#if hasTermSelection}
      <!-- Selection-driven, not hover-driven: visible exactly while the
           terminal holds a selection. Same handler as the chord. -->
      <button
        class="ref-btn"
        disabled={$referenceTarget === null}
        title={$referenceTarget === null
          ? "no agent session in this workspace — start one to reference"
          : `reference selection in ${$referenceTarget.name} (${PINNED.reference})`}
        onclick={(e) => {
          e.stopPropagation();
          requestReference();
        }}
      >
        <span class="ref-at" aria-hidden="true">@</span>
        reference
        {#if $referenceTarget !== null}
          <!-- The destination is always named — never a mystery landing. -->
          <span class="ref-target">→ {midTruncate($referenceTarget.name, 16)}</span>
        {/if}
      </button>
    {/if}
    {#if touched !== null}
      <!-- Hook-derived "files changed": a quiet chip that opens the session's
           git-diff review in a pane. Not hover-gated — it is information. -->
      <button
        class="touched-chip"
        title="review the {touched.length} file{touched.length === 1
          ? ''
          : 's'} this agent changed — opens a diff (⌘-click for a new split)"
        onclick={(e) => {
          e.stopPropagation();
          openChanges(e);
        }}
      >
        <svg class="touched-edit" viewBox="0 0 24 24" width="11" height="11" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M4 20h4l10.5 -10.5a2.828 2.828 0 1 0 -4 -4l-10.5 10.5v4" />
          <path d="M13.5 6.5l4 4" />
        </svg>
        {touched.length} file{touched.length === 1 ? "" : "s"} changed
      </button>
    {/if}
    {#if zoomed}
      <!-- Persistent while zoomed — the always-visible exit. Reads as an
           action ("restore"), not a state ("zoom"): the pane is already
           zoomed, so a collapse glyph + label says what the click DOES. -->
      <button
        class="zoom-badge"
        title="restore — exit zoom ({keyHint("zoom")})"
        aria-label="restore pane"
        onclick={() => ctrl.zoomPane(node.id)}
      >
        <svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true">
          <path
            d="M2.5 9.5h4v4M13.5 6.5h-4v-4M9.5 6.5L14 2M2 14L6.5 9.5"
            fill="none"
            stroke="currentColor"
            stroke-width="1.3"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
        <span>restore</span>
      </button>
    {/if}
    <div class="controls">
      {#if !zoomed}
        <!-- Pointer-only grip, not a click action or an extra keyboard tab stop.
             Tab context menus provide keyboard moves; Pane actions owns splits. -->
        <span
          class="pane-grip"
          role="img"
          title="Drag pane"
          aria-label="Drag pane"
          onpointerdown={(e) => ctrl.dragPane(e, node.id)}
        >
          <svg viewBox="0 0 12 16" width="10" height="14" fill="currentColor" aria-hidden="true">
            <circle cx="4" cy="4" r="1" /><circle cx="8" cy="4" r="1" />
            <circle cx="4" cy="8" r="1" /><circle cx="8" cy="8" r="1" />
            <circle cx="4" cy="12" r="1" /><circle cx="8" cy="12" r="1" />
          </svg>
        </span>
      {/if}

      {#if viewToggle !== null && activeSession !== null}
        <!-- The same conversation, the other surface: stops the process and
             resumes it in chat / as the real TUI (same session id). -->
        <button
          class="ctl"
          class:pending={switchPending}
          aria-disabled={switchPending}
          title={switchPending
            ? "switching…"
            : viewToggle === "chat"
              ? "open as chat"
              : "open as terminal"}
          aria-label={viewToggle === "chat" ? "open as chat" : "open as terminal"}
          onclick={() => ctrl.switchView(activeSession.id, viewToggle)}
        >
          {#if viewToggle === "chat"}
            <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
              <path
                d="M3 3.5h10a1 1 0 011 1v6a1 1 0 01-1 1H8l-3 2.5v-2.5H3a1 1 0 01-1-1v-6a1 1 0 011-1z"
                fill="none"
                stroke="currentColor"
                stroke-width="1.3"
                stroke-linejoin="round"
              />
            </svg>
          {:else}
            <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
              <rect x="2" y="3" width="12" height="10" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.3" />
              <path d="M4.5 6.5l2 1.7-2 1.7M8 10.5h3.5" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" />
            </svg>
          {/if}
        </button>
      {/if}
      {#if agentChoices.length > 0}
        <!-- The link icon is a drag handle: drag it onto an agent pane to
             link this terminal there (drop on the "link to ⟨agent⟩" band).
             A plain click (or Enter/Space) opens the picker menu as the
             parity path. -->
        <button
          class="ctl"
          class:on={linkMenuOpen}
          title={menuLinkedId !== null
            ? "linked — drag onto an agent to move · click to choose"
            : activeBrowser !== null
              ? "drag onto an agent to let it use this page · click to choose"
              : "drag onto an agent to link · click to choose"}
          aria-label="link to agent"
          aria-haspopup="menu"
          aria-expanded={linkMenuOpen}
          onpointerdown={(e) => {
            const subject = activeTerminal ?? activeBrowser;
            if (subject !== null) {
              ctrl.dragSurface(e, subject, () => (linkMenuOpen = !linkMenuOpen));
            }
          }}
          onkeydown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              linkMenuOpen = !linkMenuOpen;
            }
          }}
        >
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path
              d="M6.5 9.5l3-3M5 7l-1.8 1.8a2.3 2.3 0 003.2 3.2L8.2 10.2M11 9l1.8-1.8a2.3 2.3 0 00-3.2-3.2L7.8 5.8"
              fill="none"
              stroke="currentColor"
              stroke-width="1.3"
              stroke-linecap="round"
            />
          </svg>
        </button>
      {/if}
      <button class="ctl" aria-label="Pane actions" title="Pane actions" aria-haspopup="menu"
        onclick={(e) => openPaneMenu(e.currentTarget)}>
        <svg viewBox="0 0 16 16" width="14" height="14" fill="currentColor" aria-hidden="true">
          <circle cx="3" cy="8" r="1.2" /><circle cx="8" cy="8" r="1.2" /><circle cx="13" cy="8" r="1.2" />
        </svg>
      </button>
      {#if !zoomed}
        <button class="ctl" title="zoom ({keyHint("zoom")})" aria-label="zoom" onclick={() => ctrl.zoomPane(node.id)}>
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path d="M9.5 2.5h4v4M6.5 13.5h-4v-4M13.5 2.5L9 7M2.5 13.5L7 9" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" />
          </svg>
        </button>
      {/if}
    </div>
    {#if mastermindPanel.available && !mastermindPanel.open && mastermindPanel.cornerPaneId === node.id}
      <!-- The window's ONE way into its Mastermind panel: only in the pane
           whose bar touches the window's top-right corner, where the panel
           opens. Persistent but quiet; the dot is the only signal it ever
           gives (it needs you, or answered while the panel was closed). -->
      <button
        class="mm-toggle"
        class:attn={mastermindPanel.attention}
        title="Mastermind{keyHintSuffix('mastermind')}{mastermindPanel.attention
          ? ' — needs you or has a new reply'
          : ''}"
        aria-label="open the Mastermind"
        onclick={(e) => {
          e.stopPropagation();
          setMastermindPanelOpen(true);
        }}
      >
        <BrandMark size={13} title="Mastermind" />
        {#if mastermindPanel.attention}<span class="mm-dot" aria-hidden="true"></span>{/if}
      </button>
    {/if}

    {#if linkMenuOpen}
      <div class="overlay-surface link-menu" role="menu" aria-label="link to agent">
        <div class="link-menu-title">link to agent</div>
        {#each agentChoices as a (a.id)}
          <button class="overlay-row link-menu-item" role="menuitem" onclick={() => chooseAgent(a.id)}>
            <span class="chip-dot menu-dot" style:--hue={agentHue(a.id)}></span>
            <span class="link-menu-name">{sessionLabel(a.id)}</span>
            {#if menuLinkedId === a.id}
              <span class="link-menu-state">linked · click to unlink</span>
            {/if}
          </button>
        {/each}
      </div>
    {/if}
  </div>
</div>

<style>
  .bar {
    --pane-control-size: 24px;
    container: pane-chrome / inline-size;
    flex: none;
    display: flex;
    align-items: stretch;
    height: var(--pane-tab-height);
    overflow: hidden;
    border-bottom: 1px solid var(--edge);
    padding: 0 4px 0 0;
    user-select: none;
  }

  /* In the Windows title bar row (windowChrome.ts) the bar is the row's
     height, its free space is the window's caption, and the corner pane's
     bar leaves the window buttons' room. Everything that acts stays
     clickable: tabs, the right-hand controls, the grip. */
  .bar.title-bar {
    height: var(--title-bar-height);
  }
  .bar.title-bar.corner {
    padding-right: calc(var(--title-controls-width) - 4px);
  }
  .bar.title-bar .bar-right,
  .bar.title-bar .pane-grip {
    -webkit-app-region: no-drag;
  }
  /* A narrow corner pane (three panes in a row at the window's minimum
     width): its right-hand controls give way from the start, keeping the
     actions menu, rather than slide under the window buttons. */
  @container pane-chrome (max-width: 160px) {
    .bar.title-bar.corner .bar-right {
      flex-shrink: 1;
      min-width: 0;
      justify-content: flex-end;
      overflow-x: clip;
    }
  }

  /* --- the tab strip ------------------------------------------------------
     .strip is the positioned frame (edge fades, the "more" control); .tabs
     is the scroller. The scrollbar is hidden: the fades + control ARE the
     overflow affordance, without reserving another row for a track. */
  .strip {
    position: relative;
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: stretch;
  }

  .tabs {
    position: relative; /* tabs' offsetLeft resolves against the scroller */
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: stretch;
    overflow-x: auto;
    overflow-y: hidden;
    overscroll-behavior-x: contain;
    scrollbar-width: none;
  }

  .tabs::-webkit-scrollbar {
    display: none;
  }

  /* Edge fades: a clipped side dissolves into the pane ground (--term-bg is
     the pane's background) so cut-off tabs read as "more this way". Opacity
     toggled, never mounted/unmounted, so a scroll costs no layout. The right
     fade stops short of the "more" control while it is shown. */
  .strip::before,
  .strip::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    z-index: 2;
    pointer-events: none;
    opacity: 0;
    transition: opacity 0.12s ease;
  }

  /* Solid for the first third, then dissolve: a clipped name shows as a
     hint, not as legible text (dark ground otherwise let it read through). */
  .strip::before {
    left: 0;
    width: var(--left-fade);
    background: linear-gradient(to right, var(--term-bg) 30%, transparent);
  }

  .strip::after {
    right: 0;
    width: var(--right-fade);
    background: linear-gradient(to left, var(--term-bg) 30%, transparent);
  }

  .strip.over::after {
    right: 32px;
  }

  .strip.clip-left::before,
  .strip.clip-right::after {
    opacity: 1;
  }

  /* "N more": chevron + count of tabs out of view; same hover recipe as the
     right-edge .ctl cluster. Fixed floor width so the right fade's inset
     (.strip.over::after) stays true for 1–2 digit counts. */
  .tab-more {
    appearance: none;
    border: none;
    background: none;
    flex: none;
    align-self: center;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 2px;
    min-width: 32px;
    height: var(--pane-control-size);
    padding: 0 4px;
    border-radius: 4px;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    color: var(--muted);
    cursor: pointer;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .tab-more:hover {
    background: var(--row-hover);
    color: var(--fg);
  }

  .tab-more:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }

  .tab-more-n {
    line-height: 1;
  }

  /* A grip is a drag affordance: no button-shaped hover fill or pressed state. */
  .pane-grip {
    flex: none;
    align-self: center;
    display: flex;
    align-items: center;
    justify-content: center;
    width: var(--pane-control-size);
    height: var(--pane-control-size);
    padding: 0;
    border: none;
    background: none;
    color: var(--muted);
    cursor: grab;
    opacity: 0.55;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }

  .bar:hover .pane-grip {
    opacity: 1;
    pointer-events: auto;
  }

  .pane-grip:hover {
    color: var(--fg);
  }

  .pane-grip:active {
    cursor: grabbing;
  }

  /* Fit sizing: a tab is its natural width — never shrunk by its siblings —
     capped at 180px (long names ellipsize) with a floor that keeps a short
     name a decent hit target. Widths therefore depend on the tab alone, so
     opening/closing/activating a neighbour moves nothing. */
  .tab {
    position: relative;
    flex: none;
    display: flex;
    align-items: center;
    gap: 7px;
    padding: 0 0.4rem 0 0.55rem;
    min-width: 64px;
    /* Never wider than the strip: a lone long name ellipsizes instead of
       overflowing under the bar's controls. */
    max-width: min(180px, 100%);
    font-family: var(--name-font);
    font-size: var(--text-sm);
    color: var(--muted);
    cursor: default;
    user-select: none;
    transition: color 0.12s ease;
  }

  .tab:hover {
    color: var(--fg);
  }

  /* The Extensions glyph is drawn for whole pixels at 12px; centred in the
     25px tab it would sit on a half pixel. One pixel down lands it on the
     grid, level with the 11px glyphs beside it. */
  .tab :global(.ext-glyph) {
    margin-top: 1px;
  }

  /* The underline and subtle fill identify the active tab without changing
     label weight or width when selection moves. */
  .tab.active {
    background: color-mix(in srgb, var(--fg) 4%, transparent);
    border-radius: 6px 6px 0 0;
    color: var(--fg);
    box-shadow: inset 0 -2px 0 color-mix(in srgb, var(--accent) 55%, transparent);
  }

  /* Hairline between neighbours: absolute, so it costs no width. Vertically
     inset so it reads as a divider, not a cell border. */
  .tab + .tab::after {
    content: "";
    position: absolute;
    left: 0;
    top: 7px;
    bottom: 7px;
    width: 1px;
    pointer-events: none;
    background: color-mix(in srgb, var(--edge) 85%, transparent);
  }

  /* A link-intent drag hovers this agent's tab: light it in the agent's hue
     (the tab is a link target even when it isn't the active view). */
  .tab.link-target {
    color: var(--fg);
    background: hsl(var(--hue) 55% 55% / 0.18);
    box-shadow: inset 0 0 0 1px hsl(var(--hue) 55% 55% / 0.6);
    border-radius: 5px;
  }

  /* Drag insertion caret (above the neighbour hairline it overlaps). */
  .tab.insert::before,
  .tab-tail.insert::before {
    content: "";
    position: absolute;
    top: 5px;
    bottom: 5px;
    left: -1px;
    width: 2px;
    z-index: 1;
    border-radius: 1px;
    background: var(--accent);
  }

  .tab-tail {
    position: relative;
    flex: 1;
    min-width: 8px;
  }

  /* The terminal type glyph moved into SessionGlyph (shared with quick-open
     and the launcher); its state palette lives there too. */

  /* File type glyph slot; quiet by default, lifts to full strength on the
     active tab (parity with the weight-based active emphasis). */
  .tab-glyph {
    flex: none;
    display: flex;
    align-items: center;
    opacity: 0.85;
  }

  .tab-glyph.on {
    opacity: 1;
  }

  /* Unsaved-edits marker: sits in the glyph slot, same footprint as a glyph. */
  .dirty-dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }

  .tab-name {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Width reserve for the active weight: a hidden zero-height bold copy of
     the label sizes the name at its 600 width in every state, so switching
     tabs changes nothing but the ink. */
  .tab-name::after {
    content: attr(data-label);
    display: block;
    height: 0;
    overflow: hidden;
    visibility: hidden;
    font-weight: 600;
    font-style: normal;
  }

  /* Unread: an agent in a background tab finished work you haven't looked
     at — the rail row's cue (a bolder, full-ink name), so the tab that needs
     a look reads at a glance. The ::after reserve already sizes the name at
     this weight, so marking never shifts the strip. */
  .tab-name.unread {
    color: var(--fg);
    font-weight: 600;
  }

  /* A file's tab is its file name (app.css --file-font); a session's or a
     view's is a title. */
  .tab-name.file {
    font-family: var(--file-font);
    font-size: var(--text-xs);
  }
  /* A VS Code preview tab: italic until it is pinned (dbl-click / edit). */
  .tab-name.preview {
    font-style: italic;
  }

  /* Inline tab rename, sized like the name it replaces. */
  .tab-rename-input {
    min-width: 0;
    width: 12ch;
    font: inherit;
    color: var(--fg);
    background: var(--bg);
    border: 1px solid color-mix(in srgb, var(--accent) 45%, var(--edge));
    border-radius: 3px;
    padding: 0 4px;
    outline: none;
  }

  .tab-rename-input.invalid {
    border-color: var(--err);
  }

  .tab-close {
    /* Anchors the unread dot drawn in this slot (see .tab.unread below). */
    position: relative;
    appearance: none;
    border: none;
    background: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--pane-control-size);
    height: var(--pane-control-size);
    padding: 0;
    font: inherit;
    font-size: var(--text-md);
    font-weight: 400;
    line-height: 1;
    color: var(--muted);
    cursor: pointer;
    opacity: 0;
    flex: none;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }

  .tab:hover .tab-close,
  .tab.active .tab-close {
    opacity: 0.7;
  }

  .tab-close:hover {
    opacity: 1;
    color: var(--fg);
  }

  /* Unread's scannable half: an accent dot in the close button's slot that
     turns back into × under the pointer (the editor "dirty dot" gesture,
     here meaning "finished — not looked at yet"). No reflow either way. */
  .tab.unread:not(:hover) .tab-close {
    opacity: 1;
    color: transparent;
  }

  .tab.unread:not(:hover) .tab-close::after {
    content: "";
    position: absolute;
    left: 50%;
    top: 50%;
    width: 6px;
    height: 6px;
    margin: -3px 0 0 -3px;
    border-radius: 50%;
    background: var(--accent);
  }

  /* --- linked-terminal chips ------------------------------------------- */

  .links {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 0 4px;
    min-width: 0;
    overflow: hidden;
  }

  /* One chip = the visible bond: agent hue, quiet until something happens. */
  .chip {
    display: flex;
    align-items: center;
    height: 18px;
    border: 1px solid hsl(var(--hue) 45% 55% / 0.45);
    border-radius: 9px;
    background: hsl(var(--hue) 50% 55% / 0.08);
    color: var(--fg);
    font-family: var(--name-font);
    font-size: var(--text-xs);
    max-width: 150px;
    min-width: 0;
  }

  .chip-main {
    appearance: none;
    border: none;
    background: none;
    display: flex;
    align-items: center;
    gap: 5px;
    height: 100%;
    padding: 0 2px 0 7px;
    font: inherit;
    color: inherit;
    cursor: pointer;
    min-width: 0;
  }

  .chip-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .chip-spark,
  .chip-globe {
    flex: none;
    color: hsl(var(--hue) 55% 55%);
  }

  /* The globe sits close to its dot: one mark, two facts (state, kind). */
  .chip-globe {
    margin-left: -2px;
  }

  .chip-dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
  }

  /* Chip dot states: what the linked shell is doing right now. */
  .chip-dot.ready {
    background: hsl(var(--hue) 40% 55% / 0.55);
  }

  .chip-dot.busy {
    background: var(--accent);
  }

  .chip-dot.quiet {
    background: none;
    border: 1px solid var(--muted);
    opacity: 0.6;
  }

  /* Agent exec queued: hollow agent-hue ring, waiting its turn. */
  .chip-dot.queued {
    background: none;
    border: 1.5px solid hsl(var(--hue) 60% 55%);
  }

  /* Agent exec running: the leash is being pulled — a gentle hue pulse. The
     halo is a STATIC disc on a pseudo-element breathed via transform/opacity
     (composited) instead of box-shadow keyframes (a repaint per frame for
     the whole agent turn). */
  .chip-dot.exec {
    position: relative;
    background: hsl(var(--hue) 65% 55%);
  }

  .chip-dot.exec::after {
    content: "";
    position: absolute;
    inset: -3.5px;
    pointer-events: none;
    border-radius: 50%;
    background: hsl(var(--hue) 65% 55% / 0.35);
    opacity: 0;
    transform: scale(0.5);
    animation: chip-pulse 1.4s ease-in-out infinite;
  }

  @keyframes chip-pulse {
    50% {
      opacity: 1;
      transform: scale(1);
    }
  }

  /* Hidden document: nobody sees the pulse — stop burning frames (the
     html.app-hidden contract; see app.css). */
  :global(html.app-hidden) .chip-dot.exec::after {
    animation-play-state: paused;
  }

  .chip-x {
    appearance: none;
    border: none;
    background: none;
    padding: 0 6px 0 2px;
    font: inherit;
    font-size: var(--text-md);
    line-height: 1;
    color: var(--muted);
    cursor: pointer;
    opacity: 0;
    flex: none;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }

  .chip:hover .chip-x {
    opacity: 0.7;
  }

  .chip-x:hover {
    opacity: 1;
    color: var(--fg);
  }

  /* --- link-to-agent menu ------------------------------------------------
     .overlay-surface / .overlay-row live in app.css; these add only the bar
     anchor (positioned in .bar-right) and the dot-row layout. */

  .link-menu {
    top: 25px;
    right: 4px;
    z-index: 20;
    min-width: 180px;
  }

  .link-menu-title {
    padding: 3px 8px 5px;
    font-size: var(--text-xs);
    font-weight: 500;
    color: var(--muted);
  }

  .link-menu-item {
    display: flex;
    align-items: center;
    gap: 7px;
  }

  .menu-dot {
    background: hsl(var(--hue) 55% 55%);
  }

  .link-menu-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .link-menu-state {
    margin-left: auto;
    padding-left: 10px;
    font-size: var(--text-xs);
    color: var(--muted);
  }

  @media (prefers-reduced-motion: reduce) {
    .chip-dot.exec::after {
      animation: none;
    }
  }

  /* --- controls at the bar's right edge --- */

  .bar-right {
    position: relative;
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding-left: 4px;
  }

  .mm-toggle {
    position: relative;
    flex: none;
    appearance: none;
    display: flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 22px;
    margin-right: 2px;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    opacity: 0.7;
    cursor: pointer;
    transition:
      opacity 0.12s ease,
      background-color 0.12s ease,
      border-color 0.12s ease;
  }
  .mm-toggle:hover,
  .mm-toggle:focus-visible,
  .mm-toggle.attn {
    opacity: 1;
  }
  .mm-toggle:hover {
    background: var(--row-hover);
    border-color: var(--edge);
  }
  .mm-dot {
    position: absolute;
    top: 2px;
    right: 2px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
    box-shadow: 0 0 0 1.5px var(--bg);
  }

  .controls {
    display: flex;
    align-items: center;
    gap: 1px;
    flex: none;
  }

  .ctl {
    appearance: none;
    border: none;
    background: none;
    display: flex;
    align-items: center;
    justify-content: center;
    width: var(--pane-control-size);
    height: var(--pane-control-size);
    padding: 0;
    border-radius: 4px;
    color: var(--muted);
    cursor: pointer;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .ctl:hover {
    background: var(--row-hover);
    color: var(--fg);
  }

  /* The link control stays lit while its menu is open (its mouse home). */
  .ctl.on {
    background: var(--row-hover);
    color: var(--fg);
  }

  /* A view switch is in flight: the toggle stands down quietly (no hover
     affordance) until the POST resolves, so it can't fire a second switch. */
  .ctl:disabled {
    cursor: default;
  }

  .ctl.pending {
    opacity: 0.5;
    cursor: default;
  }

  .ctl.pending:hover {
    background: none;
    color: var(--muted);
  }

  /* Context bridge: quiet selection-driven action in the bar (no hover
     gating — it appears exactly while the terminal holds a selection). */
  .ref-btn {
    appearance: none;
    border: none;
    display: flex;
    align-items: center;
    gap: 4px;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    background: color-mix(in srgb, var(--fg) 7%, transparent);
    padding: 0 7px;
    height: 18px;
    border-radius: 4px;
    cursor: pointer;
    white-space: nowrap;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .ref-target {
    color: var(--muted);
    max-width: 130px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .ref-btn:hover:enabled .ref-target {
    color: inherit;
  }

  .ref-btn:hover:enabled {
    background: color-mix(in srgb, var(--fg) 12%, transparent);
    color: var(--fg);
  }

  .ref-btn:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }

  .ref-btn:disabled {
    opacity: 0.55;
    cursor: default;
  }

  .ref-at {
    color: var(--accent);
    font-weight: 600;
  }

  .ref-btn:disabled .ref-at {
    color: var(--muted);
  }

  /* --- "N files changed" chip: opens the session's diff review --- */

  .touched-chip {
    appearance: none;
    border: none;
    display: flex;
    align-items: center;
    gap: 4px;
    font: inherit;
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    color: var(--muted);
    background: color-mix(in srgb, var(--fg) 7%, transparent);
    padding: 0 7px;
    height: 18px;
    border-radius: 4px;
    cursor: pointer;
    white-space: nowrap;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .touched-edit {
    flex: none;
    opacity: 0.8;
  }

  .touched-chip:hover {
    background: color-mix(in srgb, var(--fg) 12%, transparent);
    color: var(--fg);
  }

  /* Persistent while zoomed — the always-visible mouse exit from zoom.
     Collapse glyph + "restore" label: an action, not the "ZOOM" state. */
  .zoom-badge {
    appearance: none;
    border: none;
    display: flex;
    align-items: center;
    gap: 4px;
    font: inherit;
    font-size: var(--text-xs);
    color: var(--muted);
    background: color-mix(in srgb, var(--fg) 7%, transparent);
    padding: 0 7px;
    height: 18px;
    border-radius: 4px;
    cursor: pointer;
    transition:
      background-color 0.12s ease,
      color 0.12s ease;
  }

  .zoom-badge:hover {
    background: color-mix(in srgb, var(--fg) 12%, transparent);
    color: var(--fg);
  }
  .tab:focus-visible, .bar button:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  @container pane-chrome (max-width: 560px) {
    .touched-chip { display: none; }
    .ref-target { display: none; }
    .links { max-width: 72px; }
  }
</style>
