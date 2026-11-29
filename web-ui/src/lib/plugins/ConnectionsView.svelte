<script lang="ts">
  /**
   * Connections: per agent, one line per connection — a status dot, the
   * name, its source when that says something, the status in words only
   * when it needs the user, and at most one action. Rows that are merely
   * available (Codex's ChatGPT apps) wait behind one closed disclosure.
   * What a control does lives in its tooltip, not in prose.
   */
  import { untrack } from "svelte";
  import { ApiError, getHostLabel, isRemoteHost } from "../net/api";
  import { pageVisible } from "../shared/visibility";
  import { openInSystemBrowser } from "../shared/urlOpen";
  import Chevron from "../shared/Chevron.svelte";
  import { agentName, agentPluginsRevision, type AgentId } from "./store";
  import { agentExtensionAction } from "./pluginActions";
  import {
    arrangeConnections,
    cleanVersion,
    connectionStatus,
    fetchConnections,
    fetchErrorText,
    managementUrl,
    shared,
    sourceLabel,
    statusShown,
    statusTitle,
    statusTone,
    type Connection,
    type ConnectionsReport,
  } from "./connections";

  import AgentExtensionControls from "./AgentExtensionControls.svelte";
  import ConnectionDialog from "./ConnectionDialog.svelte";
  import NoticeMark from "./NoticeMark.svelte";
  import RefreshButton from "./RefreshButton.svelte";
  import { NO_ANSWER, followOutcome, followProbe, settlePending } from "./probeFollow";

  let { wsId, visible, onOpenSession }: { wsId: string; visible: boolean; onOpenSession: (id: string) => void } = $props();
  let report = $state<ConnectionsReport | null>(null);
  let loading = $state(false);
  let unavailable = $state(false);
  let error = $state<string | null>(null);
  let signingIn = $state<{agent: AgentId; name: string} | null>(null);
  /** The agents whose "N more available" tail is open (by section key). */
  let openTails = $state(new Set<string>());
  /** A CLI whose MCP sign-in runs only in its own terminal: open one. */
  let terminalBusy = $state<string | null>(null);
  async function signInInTerminal(agent: AgentId, name: string): Promise<void> {
    if (terminalBusy !== null) return;
    terminalBusy = `${agent}:${name}`;
    error = null;
    try { onOpenSession(await agentExtensionAction(wsId, agent, "login_connection", name)); }
    catch (e) { error = e instanceof Error ? e.message : String(e); }
    finally { terminalBusy = null; }
  }
  let sequence = 0;
  $effect(() => () => { sequence++; });
  const host = $derived(report?.host || getHostLabel());
  const agents = $derived(report?.agents.filter(a => a.available) ?? []);
  /** Cursor's terminal sign-in waits for its OAuth callback on a localhost
   *  port of the daemon's host, so it only completes where this browser is
   *  that host: a local workspace. */
  const terminalSignIn = !isRemoteHost();

  async function load(refresh = false): Promise<void> {
    const mine = ++sequence;
    loading = true;
    error = null;
    try {
      // Each agent's answer shows as it lands (`probeFollow.ts`); the
      // refresh icon turns while more are coming.
      const end = await followProbe({
        ask: (have, first) => fetchConnections(wsId, refresh && first, have),
        agents: (result) => result.agents,
        onAnswer: (result) => {
          report = result;
          unavailable = false;
        },
        current: () => mine === sequence,
        shown: () => visible && $pageVisible,
      });
      const after = followOutcome(end);
      if (after === null || mine !== sequence) return;
      // Ended while hidden: still loading, and the return starts a new chain.
      inflightRevision = null;
      if (after.loading) return;
      if (after.stalled && report !== null) {
        report = { ...report, agents: settlePending(report.agents, (a) => ({ ...a, errors: [...a.errors, NO_ANSWER] })) };
      }
      loading = false;
    } catch (e) {
      if (mine !== sequence) return;
      unavailable = e instanceof ApiError && e.status === 404;
      error = fetchErrorText(e);
      loading = false;
    }
  }

  // Read on show, on return and on the daemon's invalidation. Hiding never
  // cancels a read in flight, and a return while one runs waits for it: the
  // probe can take longer than a glance away, and restarting it on every
  // return threw each answer away before it could land.
  let inflightRevision: number | null = null;
  $effect(() => {
    const revision = $agentPluginsRevision;
    if (!visible || !$pageVisible) return;
    untrack(() => {
      if (loading && inflightRevision === revision) return;
      inflightRevision = revision;
      void load();
    });
  });

  function toggleTail(key: string): void {
    const next = new Set(openTails);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    openTails = next;
  }
</script>

{#snippet manageLink(url: string, label: string)}
  <a class="manage" href={url} rel="noopener noreferrer" title={label} onclick={(event) => { event.preventDefault(); void openInSystemBrowser(url); }}>Manage ↗</a>
{/snippet}

{#snippet row(agent: AgentId, connection: Connection, withSource: boolean, withManage: boolean)}
  {@const manage = withManage ? managementUrl(connection) : null}
  {@const source = withSource ? sourceLabel(connection) : null}
  {@const words = statusTitle(connection.status, connection.source)}
  <div class="row">
    <span class="dot {statusTone(connection.status)}" role="img" aria-label={words} title={words}></span>
    <span class="identity">
      <span class="name" title={connection.name}>{connection.name}</span>
      {#if source}<span class="source">{source}</span>{/if}
    </span>
    {#if statusShown(connection.status)}
      <span class="status {statusTone(connection.status)}">{connectionStatus(connection.status, connection.source)}</span>
    {/if}
    <span class="action">
      {#if connection.login}
        <button class="opt" disabled={loading} title={connection.source === "claude.ai" ? `Opens Claude's connector settings for ${connection.name}` : `Sign in to ${connection.name} for ${agentName(agent)} on ${host}`} onclick={() => signingIn = {agent, name: connection.name}}>{connection.source === "claude.ai" ? "Set up" : "Sign in"}</button>
      {:else if connection.login_terminal && terminalSignIn}
        <button class="opt" disabled={loading || terminalBusy !== null} title={`Opens a terminal running ${agentName(agent)}'s own sign-in for this server`} onclick={() => void signInInTerminal(agent, connection.name)}>Sign in</button>
      {:else if connection.login_terminal}
        <span class="hint" title={`${agentName(agent)}'s sign-in waits for the browser's callback on ${host}: sign in from a terminal there`}>sign in on the host</span>
      {:else if manage}
        {@render manageLink(manage, `Manage ${connection.name} in ${connection.kind === "app" ? "ChatGPT" : "Claude"}`)}
      {/if}
    </span>
  </div>
{/snippet}

<div class="connections">
  <div class="refresh-at"><RefreshButton busy={loading} label="Ask the agents again" onclick={() => void load(true)} /></div>
  {#if unavailable}
    <p class="empty">Update chimaera on this host to see agent connections here.</p>
  {:else}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if report === null && loading}
      <p class="empty" role="status">Asking your agents…</p>
    {:else if report !== null && agents.length === 0}
      <p class="empty">Install an agent on {host} to see its connections.</p>
    {/if}
    {#each agents as agent, agentIndex (`${agentIndex}:${agent.agent}`)}
      {@const key = `${agentIndex}:${agent.agent}`}
      {@const arranged = arrangeConnections(agent.connections)}
      {@const tailOpen = openTails.has(key)}
      {@const tailSource = shared(arranged.tail, sourceLabel)}
      {@const tailManage = shared(arranged.tail, managementUrl)}
      <section aria-label={`${agentName(agent.agent)} connections`}>
        <header>
          <h2>{agentName(agent.agent)}</h2>
          {#if agent.version}<span class="version">{cleanVersion(agent.version)}</span>{/if}
          {#if agent.notice}<NoticeMark notice={agent.notice} />{/if}
          {#if agent.connections.length > 0}<span class="count" title={`${agent.connections.length} connection${agent.connections.length === 1 ? "" : "s"}`}>{agent.connections.length}</span>{/if}
        </header>
        {#if agent.actions?.includes("manage_connections")}<AgentExtensionControls agent={agent.agent} {wsId} {onOpenSession} section="connections" />{/if}
        {#each agent.errors as problem, i (i)}<p class="error">{problem}</p>{/each}
        {#if agent.pending}
          <p class="asking" role="status">asking {agentName(agent.agent)}…</p>
        {:else if agent.connections.length === 0 && agent.errors.length === 0}
          <p class="empty">No connections.</p>
        {/if}
        {#if agent.connections.length > 0}
          <div class="list">
            {#each arranged.rows as connection, index (`${index}:${connection.kind}:${connection.name}`)}
              {@render row(agent.agent, connection, true, true)}
            {/each}
            {#if arranged.tail.length > 0}
              <div class="row more">
                <button class="disclose" aria-expanded={tailOpen} onclick={() => toggleTail(key)}>
                  <Chevron open={tailOpen} />
                  <span>{arranged.rows.length > 0 ? `${arranged.tail.length} more available` : `${arranged.tail.length} available`}</span>
                  {#if tailSource}<span class="source">{tailSource}</span>{/if}
                </button>
                <span class="action">
                  {#if tailManage}{@render manageLink(tailManage, `Manage them in ${tailSource ?? "the service"}`)}{/if}
                </span>
              </div>
              {#if tailOpen}
                {#each arranged.tail as connection, index (`tail:${index}:${connection.kind}:${connection.name}`)}
                  {@render row(agent.agent, connection, tailSource === null, tailManage === null)}
                {/each}
              {/if}
            {/if}
          </div>
        {/if}
      </section>
    {/each}
  {/if}
</div>

{#if signingIn}
  <ConnectionDialog {wsId} {visible} agent={signingIn.agent} name={signingIn.name} onClose={() => signingIn = null} onConnected={() => void load(true)} />
{/if}

<style>
  .connections { position: relative; display: flex; flex-direction: column; gap: 26px; min-width: 0; }
  /* Top right of the view, on the first agent's heading line. */
  .refresh-at { position: absolute; top: -3px; right: 0; }
  section { min-width: 0; }
  header { display: flex; align-items: baseline; gap: 10px; min-height: 20px; margin: 0 34px 6px 0; }
  h2 { font-family: var(--name-font); font-size: var(--text-sm); font-weight: 600; margin: 0; }
  .version { font-family: var(--mono); color: var(--muted); font-size: var(--text-xs); }
  .count { color: var(--muted); font-size: var(--text-xs); font-variant-numeric: tabular-nums; }
  .count::before { content: "·"; margin-right: 10px; }

  .list { display: flex; flex-direction: column; }
  /* One line per connection; nothing a hover reveals takes or gives space. */
  .row {
    display: grid;
    grid-template-columns: 8px minmax(0, 1fr) auto minmax(64px, auto);
    align-items: center;
    gap: 12px;
    min-height: 34px;
    padding: 0 6px;
    border-bottom: 1px solid color-mix(in srgb, var(--edge) 70%, transparent);
  }
  .row:last-child { border-bottom: none; }
  .row.more { grid-template-columns: minmax(0, 1fr) minmax(64px, auto); padding-left: 0; }

  .dot { width: 8px; height: 8px; border-radius: 50%; box-sizing: border-box; }
  .dot.ok { background: var(--accent); }
  .dot.warn { background: var(--warn); }
  .dot.error { background: var(--err); }
  .dot.quiet { border: 1.5px solid color-mix(in srgb, var(--muted) 75%, transparent); }

  .identity { display: flex; align-items: baseline; gap: 8px; min-width: 0; }
  .name { font-size: var(--text-sm); min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .source { flex: none; color: var(--muted); font-size: var(--text-xs); }
  .status { font-size: var(--text-xs); color: var(--muted); white-space: nowrap; }
  .status.warn { color: var(--warn); }
  .status.error { color: var(--err); }

  .action { display: flex; justify-content: flex-end; align-items: center; }
  .action .opt { padding: 1px 10px; font-size: var(--text-xs); }
  .hint { color: var(--muted); font-size: var(--text-xs); white-space: nowrap; }
  /* Revealed on the row's hover or focus, always in the layout. */
  .manage { color: var(--muted); font-size: var(--text-xs); text-decoration: none; white-space: nowrap; opacity: 0; transition: opacity 0.12s ease; border-radius: 3px; }
  .row:hover .manage, .row:focus-within .manage { opacity: 1; }
  .manage:hover { color: var(--fg); text-decoration: underline; }
  @media (hover: none) { .manage { opacity: 1; } }

  .disclose {
    appearance: none;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    height: 34px;
    padding: 0 6px;
    border: none;
    border-radius: 5px;
    background: none;
    font: inherit;
    font-size: var(--text-sm);
    color: var(--muted);
    cursor: pointer;
    text-align: left;
  }
  .disclose:hover { color: var(--fg); }
  .disclose:focus-visible { outline-offset: -2px; }
  /* Its chevron sits in the dots' column. */
  .disclose :global(.chev) { width: 8px; display: inline-flex; justify-content: center; }

  .empty, .error { margin: 0; font-size: var(--text-sm); line-height: 1.5; }
  .empty { color: var(--muted); }
  /* An agent still answering: one quiet line where its rows will land. */
  .asking { color: var(--muted); opacity: 0.7; font-size: var(--text-sm); margin: 0; }
  .error { color: var(--warn); overflow-wrap: anywhere; }

  @container (max-width: 520px) {
    .source { display: none; }
    .row { gap: 10px; }
  }
</style>
