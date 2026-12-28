<script lang="ts">
  import type { Component } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { get } from "svelte/store";
  import { findTargetsChanged } from "../shared/find";
  import { dirtyFiles } from "../shared/editing";
  import type { PaneNode, Tab } from "./layout";
  import type { LayoutCtrl } from "./dnd";
  import type { Session } from "../workspace/sessions";
  import type { LinkCtrl } from "../workspace/agentLinks";
  import type { DashCtx } from "../dashboard/dash";
  import { browserLinks } from "../browser/agentBrowserRuntime";
  import LinkChips from "../workspace/LinkChips.svelte";
  import ChangesChip from "../workspace/ChangesChip.svelte";
  import TabLayer from "./TabLayer.svelte";
  import { viewLayers, type PaneHost } from "./viewLayers";
  import { loadPaneView, retryPaneView, type PaneViewKind } from "./lazyViews";
  import {
    clearChunkFailure,
    noteChunkFailure,
    requestAssetReload,
  } from "./assetTransition";
  import Spinner from "../previews/Spinner.svelte";
  import { browserOpener } from "../browser/agentOpen";

  interface Props {
    panes: PaneNode[];
    hosts: ReadonlyMap<string, PaneHost>;
    zoomedPaneId: string | null;
    focusedPaneId: string;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    links: Map<string, string>;
    linkCtrl: LinkCtrl;
    wsRoot: string | null;
    wsId: string | null;
    dash: DashCtx;
    ctrl: LayoutCtrl;
  }

  let {
    panes, hosts, zoomedPaneId, focusedPaneId, sessions, names, links, linkCtrl, wsRoot, wsId, dash, ctrl,
  }: Props = $props();

  // Only a committed layout can advance the live set. A file edit by itself
  // never mounts a new view or invalidates the whole window.
  let recent: string[] = [];
  const plan = $derived(viewLayers(panes, zoomedPaneId, recent, sessions, get(dirtyFiles)));
  $effect(() => { recent = plan.recent; });

  // Keep a tab under its real pane for keyboard navigation, native pages
  // and drop targets. Move it before the old pane can be removed. A new
  // split registers its host in the same flush.
  const elements = new SvelteMap<string, HTMLElement>();
  function register(key: string, el: HTMLElement) {
    elements.set(key, el);
    return () => { elements.delete(key); };
  }

  $effect.pre(() => {
    let moved = false;
    for (const { key, pane } of plan.layers) {
      const el = elements.get(key);
      const target = hosts.get(pane.id)?.content;
      if (!el || !target || el.parentElement === target) continue;
      if (!el.parentElement?.hidden) moved = true;
      if (target.moveBefore && el.isConnected && target.isConnected) target.moveBefore(el, null);
      else target.appendChild(el);
    }
    // Find targets stay registered while moving. Refresh the destination
    // toolbar once its active layer is in place.
    if (moved) findTargetsChanged.update((n) => n + 1);
  });

  // Only load kinds in the bounded live set, once per window.
  let views = $state<Partial<Record<PaneViewKind, Component<any>>>>({});
  let viewErrors = $state<Partial<Record<PaneViewKind, unknown>>>({});

  const loading = new Set<PaneViewKind>();
  function requestView(kind: PaneViewKind, retryError?: unknown) {
    if (loading.has(kind)) return;
    loading.add(kind);
    const isRetry = retryError !== undefined;
    const request = retryError === undefined ? loadPaneView(kind) : retryPaneView(kind, retryError);
    void request.then(
      (view) => {
        loading.delete(kind);
        views = { ...views, [kind]: view };
        // The browser may re-emit the original preload failure while the
        // recovery path fresh-loads its asset. Settle the shared notice only
        // after the affected pane proves it rendered successfully.
        if (isRetry) clearChunkFailure();
      },
      (error: unknown) => {
        // Lazy chunks are immutable per daemon build. A reconnect/update can
        // atomically replace that set underneath an already-open window; the
        // old import URL can never succeed on Retry. Keep the useful detail in
        // the console. The shared transition notice covers nested chunks too;
        // this pane still keeps an in-place retry for ordinary network loss.
        loading.delete(kind);
        console.error(`could not load ${kind} view`, error);
        noteChunkFailure();
        viewErrors = { ...viewErrors, [kind]: error ?? new Error(`could not load ${kind} view`) };
      },
    );
  }

  function retryView(kind: PaneViewKind) {
    const error = viewErrors[kind];
    if (error === undefined) return;
    const next = { ...viewErrors };
    delete next[kind];
    viewErrors = next;
    clearChunkFailure();
    requestView(kind, error);
  }

  function reloadWindow() {
    requestAssetReload();
  }

  /** Never throws: it renders inside the error card itself. */
  function errorText(error: unknown): string {
    let text: string;
    try {
      const message =
        typeof error === "object" && error !== null && "message" in error
          ? (error as { message: unknown }).message
          : error;
      text = typeof message === "string" ? message : (JSON.stringify(message) ?? String(message));
    } catch {
      text = "unknown error";
    }
    return text.length > 300 ? `${text.slice(0, 300)}…` : text;
  }

  function viewKind(tab: Tab): PaneViewKind | null {
    // A subagent's conversation renders in the chat view.
    if (tab.surface === "subagent") return "chat";
    if (tab.surface !== "terminal") return tab.surface;
    const session = sessions.get(tab.sessionId);
    if (session === undefined) return null;
    return session.ui === "chat" ? "chat" : "terminal";
  }

  $effect(() => {
    for (const { tab, mounted } of plan.layers) {
      if (!mounted) continue;
      const kind = viewKind(tab);
      if (!kind || views[kind] !== undefined || viewErrors[kind] !== undefined) continue;
      requestView(kind);
    }
  });
</script>

{#snippet loadFailure(kind: PaneViewKind, label: string)}
  <div class="hint load-failure">
    <span>could not load {label}</span>
    <button type="button" onclick={() => retryView(kind)}>retry</button>
    <button type="button" onclick={reloadWindow}>reload window</button>
  </div>
{/snippet}

<!-- A view that throws while rendering (a bug, or data it didn't expect —
     plugin output is untrusted) fails alone: without a boundary the error
     escapes Svelte's update and every view in the window stops updating. -->
{#snippet viewCrash(error: unknown, reset: () => void)}
  <div class="hint load-failure crash">
    <span>this view hit an error</span>
    <span class="crash-msg" title={errorText(error)}>{errorText(error)}</span>
    <button type="button" onclick={reset}>try again</button>
    <button type="button" onclick={reloadWindow}>reload window</button>
  </div>
{/snippet}

{#snippet surface(tab: Tab, active: boolean, node: PaneNode, host: PaneHost | undefined)}
  {@const focused = node.id === focusedPaneId}
  {#if tab.surface === "terminal"}
    <!-- The surface follows server truth: which process runs behind the session
         id (a chat driver or a PTY). Same tab, same identity — the view toggle
         just flips this field on the bus. -->
    {@const s = sessions.get(tab.sessionId)}
    {#if s === undefined}
      <!-- The session is gone (mid-teardown, before pruneSessions drops the
           tab): render nothing, never a fresh TerminalView against a dead id. -->
      <div class="hint"><span>closing…</span></div>
    {:else if s.ui === "chat"}
      {@const ChatView = views.chat}
      {@const changed = s.files_touched?.length ?? 0}
      {@const linkChips = host?.linkChips ?? []}
      <!-- What this chat holds and has changed, drawn in the chat's own bar
           rather than the tab bar, whose tabs then keep their
           places from one chat to the next. -->
      {#snippet chatContext()}
        <LinkChips chips={linkChips} label="linked terminals and browser panes" />
        {#if changed > 0}
          <ChangesChip count={changed} onOpen={(newSplit) => ctrl.openChangesFrom(node.id, s.id, newSplit)} />
        {/if}
      {/snippet}
      {#if ChatView !== undefined}
        <ChatView
          session={s}
          focused={focused && active}
          visible={active}
          terminals={[...sessions.values()]
            .filter((t) => t.kind === "shell" && t.alive && t.workspace_id === s.workspace_id)
            .map((t) => ({ id: t.id, name: names.get(t.id) ?? t.name,
              referenceName: t.display_name ?? t.name,
              cwd: t.cwd_current ?? t.cwd,
              status: t.exec_stage === "executing" ? "Agent running" : t.exec_stage === "queued" ? "Queued" : t.phase === "running" ? "Running" : t.phase === "ready" ? "At prompt" : "Live",
              linkedAgentId: links.get(t.id), linkedAgentName: names.get(links.get(t.id) ?? ""),
            }))}
          onOpenTerminal={(id: string) => linkCtrl.reveal(id, node.id)}
          onOpenFile={(p: string) => ctrl.openFileFrom(node.id, p, false)}
          onOpenPath={(p: string, k: "file" | "dir") => ctrl.openPathFrom(node.id, p, k, false)}
          onForked={(forked: Session) =>
            ctrl.revealWorktreeSession(forked.id, forked.workspace_id)}
          onOpenSubagent={(agentId: string, title: string, newSplit: boolean) =>
            ctrl.openSubagentFrom(node.id, s.id, agentId, title, newSplit)}
          onRunCommand={(command: string, lang: string) => ctrl.runCommandFrom(node.id, s.id, command, lang)}
          runShell={() => ctrl.runShellFor(s.id)}
          onStartThread={(first: Parameters<LayoutCtrl["startThreadFrom"]>[1]) => ctrl.startThreadFrom(s.id, first)}
          onOpenThread={(origin: string) => ctrl.openByOrigin(origin)}
          headerContext={active && (linkChips.length > 0 || changed > 0) ? chatContext : undefined}
        />
      {:else if viewErrors.chat}
        {@render loadFailure("chat", "chat view")}
      {:else}
        <Spinner />
      {/if}
    {:else}
      {@const TerminalView = views.terminal}
      {#if TerminalView !== undefined}
        <TerminalView sessionId={tab.sessionId} focused={focused && active} fontSize={node.fontSize} />
      {:else if viewErrors.terminal}
        {@render loadFailure("terminal", "terminal view")}
      {:else}
        <Spinner />
      {/if}
    {/if}
  {:else if tab.surface === "file"}
    {@const FileView = views.file}
    {#if FileView !== undefined}
      <FileView
        path={tab.path}
        {wsRoot}
        fontSize={node.fontSize}
        visible={active}
        onFocusRequest={() => ctrl.focusPane(node.id)}
      />
    {:else if viewErrors.file}
      {@render loadFailure("file", "file view")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "finder"}
    {@const FinderView = views.finder}
    {@const folderDrop = host?.folderDrop}
    {#if FinderView !== undefined}
      <FinderView
        path={tab.path}
        {wsRoot}
        visible={active}
        dropDir={active ? folderDrop?.dir ?? null : null}
        dropOnRow={active && folderDrop?.row === true}
        dropAction={folderDrop?.kind === "fileOp" ? folderDrop.operation : "upload"}
        onDragStart={ctrl.dragFileEntry}
        onOpenFile={(p: string, split: boolean) => ctrl.openFileFrom(node.id, p, split, true)}
        onNavigate={(p: string) => ctrl.navigateFinder(tab.id, p)}
      />
    {:else if viewErrors.finder}
      {@render loadFailure("finder", "Finder")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "diff"}
    {@const DiffView = views.diff}
    {#if DiffView !== undefined}
      <DiffView path={tab.path} mode={tab.mode} rev={tab.rev} repo={tab.repo} orig={tab.orig} {wsId} />
    {:else if viewErrors.diff}
      {@render loadFailure("diff", "diff view")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "gitx"}
    {@const GitDetailView = views.gitx}
    {#if GitDetailView !== undefined}
      <GitDetailView {wsId} paneId={node.id} {ctrl} {tab} />
    {:else if viewErrors.gitx}
      {@render loadFailure("gitx", "history view")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "git"}
    {@const GitView = views.git}
    {#if GitView !== undefined}
      <GitView {wsId} paneId={node.id} {ctrl} {sessions} {names} onOpenSession={ctrl.revealWorktreeSession} />
    {:else if viewErrors.git}
      {@render loadFailure("git", "git view")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "subagent"}
    <!-- One of a chat's subagents, as a read-only chat of its own. `session`
         stays the PARENT: the view reads the subagent through it. -->
    {@const parent = sessions.get(tab.sessionId)}
    {#if parent === undefined}
      <div class="hint"><span>session closed</span></div>
    {:else}
      {@const ChatView = views.chat}
      {#if ChatView !== undefined}
        <ChatView
          session={parent}
          subagent={{
            agentId: tab.agentId,
            title: tab.title,
            parentName: names.get(parent.id) ?? parent.name,
            onOpenParent: () => ctrl.revealWorktreeSession(parent.id, parent.workspace_id),
          }}
          focused={focused && active}
          visible={active}
          onOpenFile={(p: string) => ctrl.openFileFrom(node.id, p, false)}
          onOpenPath={(p: string, k: "file" | "dir") => ctrl.openPathFrom(node.id, p, k, false)}
          onRunCommand={(command: string, lang: string) => ctrl.runCommandFrom(node.id, parent.id, command, lang)}
          runShell={() => ctrl.runShellFor(parent.id)}
        />
      {:else if viewErrors.chat}
        {@render loadFailure("chat", "chat view")}
      {:else}
        <Spinner />
      {/if}
    {/if}
  {:else if tab.surface === "changes"}
    {@const cs = sessions.get(tab.sessionId)}
    {#if cs !== undefined}
      {@const SessionChangesView = views.changes}
      {#if SessionChangesView !== undefined}
        <SessionChangesView session={cs} {wsRoot} paneId={node.id} {ctrl} />
      {:else if viewErrors.changes}
        {@render loadFailure("changes", "changes view")}
      {:else}
        <Spinner />
      {/if}
    {:else}
      <div class="hint"><span>session closed</span></div>
    {/if}
  {:else if tab.surface === "dashboard"}
    {@const DashboardView = views.dashboard}
    {#if DashboardView !== undefined}
      <DashboardView
        {dash}
        {sessions}
        {names}
        {wsId}
        {wsRoot}
        paneId={node.id}
        {ctrl}
        visible={active}
      />
    {:else if viewErrors.dashboard}
      {@render loadFailure("dashboard", "dashboard")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "timeline"}
    {@const TimelineView = views.timeline}
    {#if TimelineView !== undefined}
      <TimelineView {dash} {sessions} {names} {wsId} {wsRoot} paneId={node.id} {ctrl} visible={active} />
    {:else if viewErrors.timeline}
      {@render loadFailure("timeline", "timeline")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "knowledge"}
    {@const KnowledgeView = views.knowledge}
    {#if KnowledgeView !== undefined}
      <KnowledgeView {wsId} {wsRoot} paneId={node.id} {ctrl} visible={active} />
    {:else if viewErrors.knowledge}
      {@render loadFailure("knowledge", "knowledge")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "plugins"}
    {@const PluginsView = views.plugins}
    {#if PluginsView !== undefined}
      <PluginsView {dash} {wsId} {wsRoot} paneId={node.id} {ctrl} visible={active} />
    {:else if viewErrors.plugins}
      {@render loadFailure("plugins", "extensions")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "plugin"}
    {@const PluginTab = views.plugin}
    {#if PluginTab !== undefined}
      <PluginTab {wsId} {wsRoot} plugin={tab.plugin} view={tab.view} />
    {:else if viewErrors.plugin}
      {@render loadFailure("plugin", "plugin view")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "sessions"}
    {@const SessionsView = views.sessions}
    {#if SessionsView !== undefined}
      <SessionsView {dash} {sessions} {names} {wsId} {wsRoot} paneId={node.id} {ctrl} visible={active} />
    {:else if viewErrors.sessions}
      {@render loadFailure("sessions", "all sessions")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "browser"}
    {@const BrowserView = views.browser}
    {#if BrowserView !== undefined}
      <BrowserView
        tabId={tab.id}
        host={tab.host}
        port={tab.port}
        path={tab.path}
        visible={active}
        onNavigate={(p: string) => ctrl.navigateBrowser(tab.id, p)}
        onRetarget={(h: string, p: number, pth: string, found: boolean) =>
          ctrl.retargetBrowser(tab.id, h, p, pth, found)}
        onFocusRequest={() => ctrl.focusPane(node.id)}
        opener={tab.openedBy !== undefined ? browserOpener(tab.openedBy, sessions, names) : null}
        onRevealOpener={() => {
          if (tab.openedBy !== undefined) linkCtrl.reveal(tab.openedBy, node.id);
        }}
        adopt={tab.adopt}
        sharedWith={$browserLinks.has(tab.id)
          ? browserOpener($browserLinks.get(tab.id) ?? "", sessions, names)
          : null}
        onRevealShared={() => {
          const agent = $browserLinks.get(tab.id);
          if (agent !== undefined) linkCtrl.reveal(agent, node.id);
        }}
      />
    {:else if viewErrors.browser}
      {@render loadFailure("browser", "browser pane")}
    {:else}
      <Spinner />
    {/if}
  {:else if tab.surface === "settings"}
    {@const SettingsView = views.settings}
    {#if SettingsView !== undefined}
      <SettingsView visible={active} />
    {:else if viewErrors.settings}
      {@render loadFailure("settings", "settings")}
    {:else}
      <Spinner />
    {/if}
  {/if}
{/snippet}

<!-- Every session push plans new layer objects. Take each field through a
     `const` (a derived), so a view's props change only when the value does:
     destructured in the #each they would re-run every effect in every view,
     and a terminal would park and re-attach under the user's typing. -->
{#each plan.layers as layer (layer.key)}
  {@const key = layer.key}
  {@const pane = layer.pane}
  {@const tab = layer.tab}
  {@const active = layer.active}
  {@const mounted = layer.mounted}
  {@const host = hosts.get(pane.id)}
  <TabLayer {active} register={(el) => register(key, el)}>
    {#if mounted}
      <svelte:boundary onerror={(e) => console.error("pane view failed", e)}>
        {@render surface(tab, active, pane, host)}
        {#snippet failed(error, reset)}
          {@render viewCrash(error, reset)}
        {/snippet}
      </svelte:boundary>
    {/if}
  </TabLayer>
{/each}

<style>
  .hint {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 0.45rem;
    color: var(--muted);
    font-size: var(--text-sm);
    user-select: none;
  }

  .load-failure button {
    border: 1px solid var(--edge);
    border-radius: 5px;
    padding: 0.2rem 0.55rem;
    color: var(--text);
    background: var(--bg);
    font: inherit;
    cursor: pointer;
  }

  .load-failure button:hover {
    border-color: color-mix(in srgb, var(--accent) 60%, var(--edge));
  }

  .crash {
    flex-wrap: wrap;
    align-content: center;
    row-gap: 0.6rem;
    padding: 0 24px;
  }

  .crash-msg {
    flex-basis: 100%;
    order: 1;
    text-align: center;
    font-family: var(--mono);
    font-size: var(--text-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
