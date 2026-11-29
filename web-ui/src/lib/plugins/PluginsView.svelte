<script lang="ts">
  /**
   * The Extensions tab (design §6; the layout surface, wire and store keep
   * the id "plugins"): Plugins (chimaera's own
   * plugins with Install / the switch and plain sentences, then the agent
   * plugins each CLI reports), Connections, Skills (every skill each agent
   * can use here). Per workspace, naming the
   * host, because plugins are installed per host. Agent state always comes
   * from the agents themselves (the daemon's probes), never re-derived here.
   *
   * The header is the same in every view (nothing in it depends on which
   * one is shown), and the views swap in place below it, each in its own
   * scroller, so a switch never moves the chrome or loses a scroll position.
   */
  import { untrack } from "svelte";
  import Segmented from "../shared/Segmented.svelte";
  import { pageVisible } from "../shared/visibility";
  import { getHostLabel } from "../net/api";
  import { ApiError } from "../net/api";
  import type { DashCtx } from "../dashboard/dash";
  import type { LayoutCtrl } from "../layout/dnd";
  import InstalledView from "./InstalledView.svelte";
  import SkillsView from "./SkillsView.svelte";
  import ConnectionsView from "./ConnectionsView.svelte";
  import { fetchErrorText } from "./connections";
  import { NO_ANSWER, followOutcome, followProbe, markedAgents, settlePending } from "./probeFollow";
  import {
    agentPluginsRevision,
    noteAgentReport,
    openAttachSheet,
    pluginsAvailable,
    refreshWorkspacePlugins,
    workspacePlugins,
    type AgentPlugins,
    type SkillsReport,
  } from "./store";
  import { fetchAgentPlugins, fetchSkills } from "./pluginActions";

  interface Props {
    dash: DashCtx;
    wsId: string | null;
    wsRoot: string | null;
    paneId: string;
    ctrl: LayoutCtrl;
    /** False while this retained tab is behind another pane tab. */
    visible?: boolean;
  }

  let { dash, wsId, wsRoot, paneId, ctrl, visible = true }: Props = $props();

  let view = $state<"plugins" | "connections" | "skills">("plugins");
  let connectionsMounted = $state(false);
  /** Skills mounts on its first show and then stays, parked, like Plugins. */
  let skillsMounted = $state(false);

  type Fetch<T> = { state: "idle" | "loading" | "ok" | "unavailable" | "error"; data: T | null; error: string | null };
  let agentPlugins = $state<Fetch<AgentPlugins>>({ state: "idle", data: null, error: null });
  let skills = $state<Fetch<SkillsReport>>({ state: "idle", data: null, error: null });

  /** The workspace + revision a read in flight answers for: a return to the
   *  tab while it runs waits for it instead of throwing it away (the probe
   *  can outlast a glance away). An explicit refresh always asks again. */
  let apInflight: string | null = null;
  let skInflight: string | null = null;

  let apSeq = 0;
  async function loadAgentPlugins(refresh = false): Promise<void> {
    if (wsId === null) return;
    const ask = `${wsId}:${$agentPluginsRevision}`;
    if (!refresh && agentPlugins.state === "loading" && apInflight === ask) return;
    apInflight = ask;
    const mine = ++apSeq;
    const ws = wsId;
    agentPlugins = { ...agentPlugins, state: "loading" };
    try {
      // Each agent's answer shows as it lands; the refresh icon turns while
      // more are coming (`probeFollow.ts`).
      const end = await followProbe({
        ask: (have, first) => fetchAgentPlugins(ws, refresh && first, have),
        agents: (data) => data.agents,
        onAnswer: (data) => {
          agentPlugins = { state: "loading", data, error: null };
          // The rail's update mark reads the same answer.
          noteAgentReport(ws, data);
        },
        current: () => mine === apSeq,
        shown: () => visible && $pageVisible && view === "plugins",
      });
      const after = followOutcome(end);
      if (after === null || mine !== apSeq) return;
      // Ended while hidden: still loading, and the return starts a new chain.
      apInflight = null;
      if (after.loading) return;
      const data = agentPlugins.data;
      agentPlugins = {
        state: "ok",
        error: null,
        data:
          after.stalled && data !== null
            ? { ...data, agents: settlePending(data.agents, (a) => ({ ...a, error: NO_ANSWER })) }
            : data,
      };
    } catch (e) {
      if (mine !== apSeq) return;
      agentPlugins =
        e instanceof ApiError && e.status === 404
          ? { state: "unavailable", data: null, error: null }
          : { state: "error", data: agentPlugins.data, error: fetchErrorText(e) };
    }
  }

  let skSeq = 0;
  async function loadSkills(refresh = false): Promise<void> {
    if (wsId === null) return;
    const ask = `${wsId}:${$agentPluginsRevision}`;
    if (!refresh && skills.state === "loading" && skInflight === ask) return;
    skInflight = ask;
    const mine = ++skSeq;
    const ws = wsId;
    skills = { ...skills, state: "loading" };
    try {
      const end = await followProbe({
        ask: (have, first) => fetchSkills(ws, refresh && first, have),
        agents: (data) => markedAgents(data.agents),
        onAnswer: (data) => (skills = { state: "loading", data, error: null }),
        current: () => mine === skSeq,
        shown: () => visible && $pageVisible && view === "skills",
      });
      const after = followOutcome(end);
      if (after === null || mine !== skSeq) return;
      skInflight = null;
      if (after.loading) return;
      skills = { state: "ok", error: null, data: after.stalled && skills.data !== null ? settleSkills(skills.data) : skills.data };
    } catch (e) {
      if (mine !== skSeq) return;
      skills =
        e instanceof ApiError && e.status === 404
          ? { state: "unavailable", data: null, error: null }
          : { state: "error", data: skills.data, error: fetchErrorText(e) };
    }
  }

  /** A skills report whose chain gave up waiting: an agent still answering
   *  is said not to have answered (the "Couldn't load" list, with Try again). */
  function settleSkills(r: SkillsReport): SkillsReport {
    const silent = markedAgents(r.agents).filter((a) => a.pending === true);
    const agents = Object.fromEntries(
      Object.entries(r.agents).map(([id, a]) => [id, { ...a, pending: undefined, refreshing: undefined }]),
    ) as SkillsReport["agents"];
    return {
      ...r,
      agents,
      errors: [...r.errors, ...silent.map((a) => ({ agent: a.agent, message: NO_ANSWER }))],
    };
  }

  // A closed tab ends its chains: no read after it writes here.
  $effect(() => () => {
    apSeq++;
    skSeq++;
  });

  // Another workspace's reports never stay on screen while this one's load:
  // a workspace change drops both and cancels their reads in flight.
  let shownWs: string | null = null;
  $effect(() => {
    const ws = wsId;
    if (ws === shownWs) return;
    const first = shownWs === null;
    shownWs = ws;
    if (first) return;
    apSeq++;
    skSeq++;
    agentPlugins = { state: "idle", data: null, error: null };
    skills = { state: "idle", data: null, error: null };
  });

  // Fetch on show, return, and the daemon's install/trust invalidation.
  // Hidden tabs only catch up on return; no recurring CLI probes.
  let lastShown: string | null = null;
  $effect(() => {
    const on = visible && $pageVisible && wsId !== null;
    const key = on ? `${wsId}:${view}:${$agentPluginsRevision}` : null;
    if (key === null) {
      lastShown = null;
      return;
    }
    if (key === lastShown) return;
    lastShown = key;
    // The loads read and write the fetch state: untracked, so their own
    // writes can't re-run this.
    untrack(() => {
      refreshWorkspacePlugins();
      if (view === "plugins") void loadAgentPlugins();
      if (view === "skills") void loadSkills();
    });
  });

  const host = $derived(agentPlugins.data?.host || skills.data?.host || getHostLabel());
  const plugins = $derived($workspacePlugins?.plugins ?? null);
</script>

<div class="plugins">
  <!-- The header carries nothing view-specific: each view's lead line lives
       in its body, so switching can't change the header's size. -->
  <div class="bar">
    <header class="head">
      <div class="titles">
        <h1>Extensions</h1>
        <span class="chip mono" title="Extensions and connections on this host">on {host}</span>
      </div>
      <!-- Plugins stays first and selected by default. -->
      <div class="segs">
        <Segmented
          label="Extensions sections"
          value={view}
          options={[
            { value: "plugins", label: "Plugins" },
            { value: "connections", label: "Connections" },
            { value: "skills", label: "Skills" },
          ]}
          onChange={(v) => {
            view = v as typeof view;
            if (v === "skills") skillsMounted = true;
            if (v === "connections") connectionsMounted = true;
          }}
        />
      </div>
    </header>
  </div>

  <div class="body">
    {#if $pluginsAvailable === false}
      <div class="view">
        <div class="inner">
          <p class="empty">This daemon can't install plugins yet — update chimaera to add them here.</p>
        </div>
      </div>
    {:else}
      <!-- One scroller per view, all always present (Pane.svelte's layer
           idiom): a switch flips which one shows, so each keeps its scroll
           position — and Skills its filter and search — and no sibling is
           inserted beside the other's content. -->
      <div class="view" class:parked={view !== "plugins"} inert={view !== "plugins"}>
        <div class="inner">
          <InstalledView
            {plugins}
            visible={visible && view === "plugins"}
            agentPlugins={agentPlugins.data}
            agentState={agentPlugins.state}
            agentError={agentPlugins.error}
            onAttach={(pid) => openAttachSheet(pid)}
            onOpenSession={dash.onOpenSession}
            onRefresh={() => {
              refreshWorkspacePlugins();
              void loadAgentPlugins(true);
            }}
            {wsId}
          />
        </div>
      </div>
      <div class="view" class:parked={view !== "connections"} inert={view !== "connections"}>
        {#if connectionsMounted && wsId !== null}
          <div class="inner">
            {#key wsId}
              <ConnectionsView {wsId} onOpenSession={dash.onOpenSession} visible={visible && view === "connections"} />
            {/key}
          </div>
        {/if}
      </div>
      <div class="view" class:parked={view !== "skills"} inert={view !== "skills"}>
        {#if skillsMounted}
          <div class="inner">
            <SkillsView
              report={skills.data}
              status={skills.state}
              error={skills.error}
              {host}
              {wsRoot}
              onOpenFile={(p) => ctrl.openFileFrom(paneId, p, false)}
              onRefresh={() => void loadSkills(true)}
            />
          </div>
        {/if}
      </div>
    {/if}
  </div>
</div>

<style>
  .plugins {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    container-type: inline-size;
  }
  /* The fixed header. `overflow: hidden` makes it a scroll container so
     `scrollbar-gutter: stable` reserves the same gutter the views' scrollers
     do: its column lines up with theirs whether or not the shown view has a
     scrollbar (a classic scrollbar showing in one view only shifted it). */
  .bar {
    flex: none;
    overflow: hidden;
    scrollbar-gutter: stable;
    border-bottom: 1px solid var(--edge);
  }
  .head {
    max-width: 1100px;
    margin: 0 auto;
    padding: 26px 36px 18px;
    display: flex;
    align-items: center;
    gap: 20px;
  }
  .titles {
    flex: 1 1 auto;
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;
  }
  h1 {
    flex: none;
    margin: 0;
    font-size: 22px;
    font-weight: 600;
    letter-spacing: -0.01em;
    white-space: nowrap;
  }
  /* A long host name ellipsizes rather than wrapping the row. */
  .chip {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: 11.5px;
    color: var(--muted);
    padding: 3px 9px;
    border: 1px solid var(--edge);
    border-radius: 999px;
    white-space: nowrap;
  }
  .mono {
    font-family: var(--mono);
  }
  /* In the header's far corner (as Settings' mode switch), never shrunk. */
  .segs {
    flex: none;
    margin-left: auto;
  }
  /* Equal-width segments: a grid of 1fr columns sized to the widest
     label, so the bar is as
     wide in every view (Segmented stays the shared flex recipe elsewhere). */
  .segs :global(.seg) {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: 1fr;
  }
  /* The selected label is bold, so "Connections" is wider when chosen:
     every column reserves its bold width (in em, so it follows the
     interface font size) and the bar keeps one width in every view. */
  .segs :global(.seg-btn) {
    min-width: 8.4em;
  }
  /* Narrow: the title row over the bar — chosen by the tab's width alone,
     never by which view shows. 720px keeps a typical host name whole in the
     one-row layout; below it the bar squeezes to equal columns only when even
     its own width doesn't fit. */
  @container (max-width: 720px) {
    .head {
      flex-direction: column;
      align-items: flex-start;
      gap: 14px;
    }
    /* A phone-width tab keeps a 16px gutter (the views match below). */
    .head {
      padding: 20px 16px 14px;
    }
    .titles,
    .segs {
      max-width: 100%;
    }
    .segs {
      margin-left: 0;
    }
    .segs :global(.seg) {
      grid-auto-columns: minmax(0, 1fr);
    }
  }

  /* Phone width: the three segments share the full row. */
  @container (max-width: 520px) {
    .segs {
      width: 100%;
    }
    .segs :global(.seg-btn) {
      min-width: 0;
    }
  }

  .body {
    flex: 1;
    min-height: 0;
    position: relative;
  }
  .view {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    scrollbar-gutter: stable;
    container-type: inline-size;
  }
  /* Parked, not unmounted: opacity + inert (see .claude/rules/web-ui.md). */
  .view.parked {
    opacity: 0;
  }
  .inner {
    max-width: 1100px;
    margin: 0 auto;
    padding: 22px 36px 48px;
    display: flex;
    flex-direction: column;
    gap: 26px;
  }
  @container (max-width: 720px) {
    .inner {
      padding: 18px 16px 40px;
      gap: 22px;
    }
  }
  .empty {
    margin: 0;
    font-size: var(--text-sm);
    color: var(--muted);
    line-height: 1.5;
  }
</style>
