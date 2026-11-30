<script lang="ts">
  /**
   * The Plugins segment of the Extensions tab: the chimaera plugins as
   * compact cards under quiet category labels (PluginCard.svelte — one
   * control each, details on a click, everything secondary in its "…"
   * menu), one quiet "Add from GitHub…" row that looks a repository's
   * release up and shows it as a preview card (its own Install installs
   * it), then the agent plugins as each agent CLI reports them, one folded
   * group per agent installed here. Agent state is read from the agents,
   * never guessed; versions, sources and verification from the daemon.
   */
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import { formatTokenCount } from "../shared/format";
  import { pageVisible } from "../shared/visibility";
  import { installedOutcome, type Outcome } from "./installCopy";
  import AgentExtensionControls from "./AgentExtensionControls.svelte";
  import NoticeMark from "./NoticeMark.svelte";
  import PluginCard from "./PluginCard.svelte";
  import { groupByCategory } from "./categories";
  import { markFreshInstall } from "./setupPanel";
  import { agentProblem, showsAgentGroup, type AgentsState } from "./requirementsModel";
  import { cleanVersion } from "./connections";
  import {
    agentName,
    isMissingRoute,
    pluginPolicy,
    type AgentHook,
    type AgentPlugin,
    type AgentPlugins,
    type AgentPluginsEntry,
    type PluginChange,
    type PluginDetails,
    type WorkspacePlugin,
  } from "./store";
  import {
    agentExtensionAction,
    changeWorkbenchPlugin,
    checkedAt,
    installWorkbenchPlugin,
    previewPlugin,
    switchOnAfterInstall,
  } from "./pluginActions";

  interface Props {
    /** null while the first list is on its way. */
    plugins: WorkspacePlugin[] | null;
    agentPlugins: AgentPlugins | null;
    agentState: AgentsState;
    agentError: string | null;
    wsId: string | null;
    /** The tab and this view are showing (the "checked …" clock ticks). */
    visible: boolean;
    onAttach: (pluginId: string) => void;
    onOpenSession: (id: string) => void;
    onRefresh: () => void;
  }

  let { plugins: loaded, agentPlugins, agentState, agentError, wsId, visible, onAttach, onOpenSession, onRefresh }: Props =
    $props();

  /** One of Chimaera's own plugins (in the lock, whatever build runs):
   *  `first_party` is the badge — the build the maintainers approved —
   *  while `pinned_version` comes with every copy of a locked plugin. */
  const ours = (p: WorkspacePlugin): boolean => p.first_party || p.pinned_version !== null;

  /** Chimaera's own plugins first (the curated list), then the rest, each
   *  in the daemon's order. */
  const plugins = $derived([...(loaded ?? [])].sort((a, b) => Number(ours(b)) - Number(ours(a))));
  /** The list under its categories (Writing, Presentations, …). */
  const groups = $derived(groupByCategory(plugins));


  // The "checked 2 hours ago" lines age while someone can see them: one
  // tick a minute, only while shown and only once something was checked.
  let now = $state(Date.now());
  $effect(() => {
    if (!visible || !$pageVisible || $checkedAt.size === 0) return;
    now = Date.now();
    const t = setInterval(() => (now = Date.now()), 60_000);
    return () => clearInterval(t);
  });

  // --- Remove, behind one confirm dialog ---------------------------------------

  let removing = $state<WorkspacePlugin | null>(null);
  let removeBusy = $state(false);
  let removeError = $state<string | null>(null);

  function removeBody(p: WorkspacePlugin): string {
    const versions = [p.version, p.previous].filter((v) => v !== null && v !== "").join(" and ");
    const what = `This deletes ${p.name} ${versions} from this host.`;
    return ours(p) ? `${what} You can install it again from here.` : `${what} Workspaces where it is on lose what it adds.`;
  }

  async function confirmRemove(): Promise<void> {
    if (removing === null || removeBusy) return;
    removeBusy = true;
    removeError = null;
    try {
      await changeWorkbenchPlugin("remove", removing.id);
      removing = null;
    } catch (e) {
      removeError = e instanceof Error ? e.message : String(e);
    } finally {
      removeBusy = false;
    }
  }

  // --- add from GitHub: look the release up, install from its preview ----------

  let adding = $state(false);
  let field = $state<HTMLInputElement | null>(null);
  let repo = $state("");
  let looking = $state(false);
  let added = $state<(Outcome & { error: boolean }) | null>(null);
  /** The repository last looked up (as typed) and what its release says. */
  let previewed = $state<{ github: string; plugin: PluginDetails } | null>(null);
  /** This host's policy: an admin's file or the Unverified Plugins setting
   *  may allow only verified plugins (the form says so up front). */
  const policy = $derived($pluginPolicy);

  // A success clears itself: the new card in the list is the answer. A
  // refusal stays until the next attempt.
  $effect(() => {
    if (added === null || added.error) return;
    const t = setTimeout(() => (added = null), 4000);
    return () => clearTimeout(t);
  });

  function openForm(): void {
    adding = true;
    queueMicrotask(() => field?.focus());
  }

  /** Look up: what the repository's release says, as a card under the
   *  field; nothing is installed. A refusal is the outcome line. */
  async function lookUp(): Promise<void> {
    const github = repo.trim();
    if (github === "" || looking) return;
    looking = true;
    added = null;
    try {
      previewed = { github, plugin: await previewPlugin(github) };
    } catch (e) {
      previewed = null;
      added = {
        text: isMissingRoute(e) ? "this daemon can't look plugins up yet — update chimaera" : e instanceof Error ? e.message : String(e),
        error: true,
      };
    } finally {
      looking = false;
    }
  }

  /** The preview's own Install: the repository it previewed, then — as the
   *  list's Install does — on in this workspace when nothing needs the user
   *  first. Done, the preview gives way to the new card; a refusal stays on
   *  the preview (the card shows it, a trust question as its prompt). */
  async function installPreviewed(trust?: string): Promise<PluginChange> {
    if (previewed === null) throw new Error("nothing previewed");
    const github = previewed.github;
    const res = await installWorkbenchPlugin(github, undefined, trust);
    added = { ...installedOutcome(res, res.id), error: false };
    // Its card in the list opens the setup panel, as an Install there does.
    markFreshInstall(res.id);
    previewed = null;
    if (repo.trim() === github) {
      repo = "";
      adding = false;
    }
    if (wsId !== null) {
      try {
        await switchOnAfterInstall(res.id);
      } catch (e) {
        added = { text: e instanceof Error ? e.message : String(e), error: true };
      }
    }
    return res;
  }

  let actionError = $state<string | null>(null);
  let actionBusy = $state<string | null>(null);
  async function changeAgentPlugin(agent: string, action: string, target: string): Promise<void> {
    if (!wsId || actionBusy) return;
    actionBusy = `${agent}:${target}`;
    actionError = null;
    try {
      onOpenSession(await agentExtensionAction(wsId, agent, action, target));
    } catch (e) {
      actionError = e instanceof Error ? e.message : String(e);
    } finally {
      actionBusy = null;
    }
  }

  // --- agent plugins ------------------------------------------------------------

  /** The codex hooks of one agent plugin still waiting for the user's trust. */
  function waitingHooks(hooks: AgentHook[] | undefined, pl: AgentPlugin): number {
    const base = pl.id.split("@")[0];
    return (hooks ?? []).filter(
      (h) => (h.plugin_id === pl.id || h.plugin_id === base) && (h.trust === "untrusted" || h.trust === "modified"),
    ).length;
  }

  /** The chimaera plugin that asks for agent plugin `id` (as `agent` lists
   *  it) — its attach sheet is where those hooks get reviewed. */
  function wantedBy(agent: string, id: string): WorkspacePlugin | undefined {
    const base = id.split("@")[0];
    return plugins.find((p) =>
      [...p.requires, ...p.recommends].some((r) => r.agent === agent && (r.id === id || r.id.split("@")[0] === base)),
    );
  }

  /** A row's tooltip: everything the row itself leaves out — its id,
   *  scope, origin, and what it brings ("4 skills · 2 hooks · ~1.2k
   *  tokens in every session"). */
  function rowTitle(pl: AgentPlugin): string {
    const parts: string[] = [pl.id];
    if (pl.scope) parts.push(`${pl.scope} scope`);
    if (pl.origin) parts.push(pl.origin);
    if (pl.skills_n !== undefined && pl.skills_n > 0) parts.push(`${pl.skills_n} skill${pl.skills_n === 1 ? "" : "s"}`);
    if (pl.has_hooks && pl.hooks_n === undefined) parts.push("hooks");
    if (pl.hooks_n !== undefined && pl.hooks_n > 0) parts.push(`${pl.hooks_n} hook${pl.hooks_n === 1 ? "" : "s"}`);
    if (pl.always_on_tokens !== undefined && pl.always_on_tokens > 0) {
      parts.push(`~${formatTokenCount(pl.always_on_tokens)} tokens in every session`);
    }
    return parts.join(" · ");
  }

  /** The agents worth a group (`showsAgentGroup`): installed here, with
   *  something to list or manage — never one that isn't on this host. */
  const shownAgents = $derived((agentPlugins?.agents ?? []).filter(showsAgentGroup));

  /** A group opens by itself when something in it needs the user. */
  function needsUser(a: AgentPluginsEntry): boolean {
    return agentProblem(a) !== null || a.plugins.some((pl) => waitingHooks(a.hooks, pl) > 0);
  }

  /** The groups the user opened or closed, by agent (this view's life). */
  let toggled = $state<Record<string, boolean>>({});
  const isOpen = (a: AgentPluginsEntry): boolean => toggled[a.agent] ?? needsUser(a);
</script>

<section class="sec" aria-label="Chimaera plugins">
  {#if loaded === null}
    <p class="empty">looking for plugins…</p>
  {:else if plugins.length === 0}
    <p class="empty">No plugins on this host yet.</p>
  {/if}

  {#each groups as g (g.id)}
    <div class="group" role={g.label === "" ? undefined : "group"} aria-labelledby={g.label === "" ? undefined : `wb-cat-${g.id}`}>
      {#if g.label !== ""}<h3 class="cat" id="wb-cat-{g.id}">{g.label}</h3>{/if}
      {#each g.plugins as p (p.id)}
        <PluginCard
          plugin={p}
          {agentPlugins}
          {agentState}
          {agentError}
          {wsId}
          {now}
          {onAttach}
          {onOpenSession}
          {onRefresh}
          removing={removing?.id === p.id && removeBusy}
          onRemove={(x) => {
            removeError = null;
            removing = x;
          }}
        />
      {/each}
    </div>
  {/each}

  <div class="add">
    {#if !adding}
      <button class="addbtn" onclick={openForm}>Add from GitHub…</button>
    {:else}
      <form
        class="field"
        onsubmit={(e) => {
          e.preventDefault();
          void lookUp();
        }}
      >
        <input
          bind:this={field}
          type="text"
          aria-label="A plugin's GitHub repository"
          placeholder="owner/repo"
          spellcheck="false"
          autocomplete="off"
          autocapitalize="off"
          readonly={looking}
          bind:value={repo}
          onkeydown={(e) => {
            if (e.key === "Escape" && !looking) {
              e.stopPropagation();
              adding = false;
              repo = "";
            }
          }}
        />
        <button type="submit" class="opt" disabled={repo.trim() === "" || looking}>
          {looking ? "Looking…" : "Look up"}
        </button>
        <button
          type="button"
          class="more"
          aria-label="Close"
          title="Close"
          disabled={looking}
          onclick={() => {
            adding = false;
            repo = "";
          }}
        >
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
          </svg>
        </button>
      </form>
    {/if}
    {#if policy !== null && policy.error !== null}
      <p class="help warn" role="note">
        This host's plugin policy couldn't be read, so only verified plugins that run no programs are allowed. Ask
        whoever manages this machine.
      </p>
    {:else if policy !== null && !policy.allow_unverified}
      <p class="help warn" role="note">
        This host only allows plugins the Chimaera maintainers verified{policy.managed
          ? " (set by whoever manages this machine)"
          : " (the Unverified Plugins setting)"}.
      </p>
    {/if}
    {#if added !== null}
      <p class="outcome" class:err={added.error} role={added.error ? "alert" : "status"}>{added.text}</p>
    {/if}
  </div>

  {#if previewed !== null}
    {@const pv = previewed}
    {#key `${pv.github}@${pv.plugin.version}`}
      <PluginCard
        plugin={pv.plugin}
        {agentPlugins}
        {agentState}
        {agentError}
        {wsId}
        {now}
        {onAttach}
        {onOpenSession}
        {onRefresh}
        preview={{ install: installPreviewed, close: () => (previewed = null) }}
      />
    {/key}
  {/if}
</section>

{#if removing !== null}
  <ConfirmDialog
    title="Remove {removing.name}?"
    body={removeBody(removing)}
    confirmLabel={removeBusy ? "Removing…" : "Remove"}
    danger
    error={removeError}
    onConfirm={() => void confirmRemove()}
    onCancel={() => {
      if (!removeBusy) removing = null;
    }}
  />
{/if}

{#if agentState === "unavailable" || agentState === "error" || agentPlugins === null || shownAgents.length > 0}
  <section class="sec" aria-labelledby="ag-title">
    <h2 id="ag-title" class="lbl">Agent plugins</h2>
    {#if actionError}<p class="empty err" role="alert">{actionError}</p>{/if}
    {#if agentState === "unavailable"}
      <p class="empty">This daemon can't ask the agents about their plugins yet — update chimaera.</p>
    {:else if agentState === "error" && agentPlugins === null}
      <p class="empty">
        <span class="err">Couldn't ask the agents: {agentError}</span>
        <button class="link" onclick={onRefresh}>Try again</button>
      </p>
    {:else if agentPlugins === null}
      <p class="empty">Asking your agents…</p>
    {:else}
      <div class="agents">
        {#each shownAgents as a (a.agent)}
          {@const opened = isOpen(a)}
          {@const problem = agentProblem(a)}
          <div class="agroup">
            {#if a.pending}
              <div class="ghead asking" role="status">
                <span class="gname">{agentName(a.agent)}</span>
                <span class="gcount">asking…</span>
              </div>
            {:else}
            <div class="ghrow">
            <button
              class="ghead"
              aria-expanded={opened}
              aria-controls="ag-{a.agent}"
              onclick={() => (toggled = { ...toggled, [a.agent]: !opened })}
            >
              <span class="gname">{agentName(a.agent)}</span>
              {#if a.version}<span class="gver" title={a.version}>{cleanVersion(a.version)}</span>{/if}
              <span class="gcount" class:err={problem !== null} class:warn={problem === null && needsUser(a)}>
                {#if problem !== null}couldn't ask{:else}{a.plugins.length} plugin{a.plugins.length === 1 ? "" : "s"}{/if}
              </span>
              <svg class="chev" class:up={opened} viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
                <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
              </svg>
            </button>
            {#if a.notice}<span class="ghmark"><NoticeMark notice={a.notice} /></span>{/if}
            </div>
            {#if opened}
              <div class="gbody" id="ag-{a.agent}">
                {#if a.available && wsId && a.actions?.includes("manage_plugins")}
                  <div class="gline">
                    <AgentExtensionControls agent={a.agent} {wsId} {onOpenSession} canInstall={a.actions?.includes("install_plugin") ?? false} />
                  </div>
                {/if}
                {#if problem !== null}
                  <p class="gline err">{problem} <button class="link" onclick={onRefresh}>Check again</button></p>
                {:else if a.plugins.length === 0}
                  <p class="gline">No plugins</p>
                {:else}
                  <ul class="plist">
                    <!-- The agent lists one row per installation: the same id can come
                         back at user and project scope, so the id alone isn't a key. -->
                    {#each a.plugins as pl, i (`${i}:${pl.id}`)}
                      {@const waiting = waitingHooks(a.hooks, pl)}
                      {@const wb = waiting > 0 ? wantedBy(a.agent, pl.id) : undefined}
                      <li class="prow" title={rowTitle(pl)}>
                        <span class="pname">{pl.id.split("@")[0]}</span>
                        {#if pl.version && pl.version !== "unknown"}<span class="pver">{pl.version}</span>{/if}
                        <span class="pstate">
                          {#if waiting > 0}
                            <span class="warn">{waiting} hook{waiting === 1 ? "" : "s"} not trusted</span>
                            {#if wb !== undefined}
                              <button class="opt small" title="See exactly what {a.agent} will run, then trust it" onclick={() => onAttach(wb.id)}
                                >Review</button
                              >
                            {:else}
                              <span class="quiet">trust them in codex's /hooks</span>
                            {/if}
                          {/if}
                          <span class="on" class:off={pl.enabled === false}
                            >{pl.enabled === null ? "installed" : pl.enabled ? "enabled" : "disabled"}</span
                          >
                          {#if pl.enabled !== true && pl.actions?.includes("enable_plugin")}
                            <button class="opt small" disabled={actionBusy !== null} onclick={() => void changeAgentPlugin(a.agent, "enable_plugin", pl.id)}
                              >Enable</button
                            >
                          {/if}
                          {#if pl.enabled !== false && pl.actions?.includes("disable_plugin")}
                            <button class="opt small" disabled={actionBusy !== null} onclick={() => void changeAgentPlugin(a.agent, "disable_plugin", pl.id)}
                              >Disable</button
                            >
                          {/if}
                          {#if pl.actions?.includes("update_plugin")}
                            <button class="opt small" disabled={actionBusy !== null} onclick={() => void changeAgentPlugin(a.agent, "update_plugin", pl.id)}
                              >Update</button
                            >
                          {/if}
                        </span>
                      </li>
                    {/each}
                  </ul>
                {/if}
              </div>
            {/if}
            {/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .sec {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .group + .group {
    margin-top: 10px;
  }
  /* The category: a quiet label, in its own case. */
  .cat,
  .lbl {
    margin: 0 0 0 2px;
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
  }
  .lbl {
    margin-top: 14px;
  }
  .empty {
    margin: 0;
    font-size: var(--text-sm);
    color: var(--muted);
    line-height: 1.5;
  }
  .err {
    color: var(--err);
  }
  .warn {
    color: var(--warn);
  }
  .link {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
    border-radius: 3px;
  }
  .link:hover {
    text-decoration: underline;
  }
  .opt.small {
    font-size: var(--text-xs);
    padding: 2px 10px;
  }
  .more {
    appearance: none;
    border: 1px solid transparent;
    background: none;
    color: var(--muted);
    width: 28px;
    height: 28px;
    border-radius: 7px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    cursor: pointer;
    flex: none;
  }
  .more:hover:not(:disabled) {
    color: var(--fg);
    background: var(--row-hover);
  }

  /* --- add from GitHub: one quiet row ---------------------------------------- */
  .add {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-top: 6px;
  }
  .add p {
    margin: 0;
  }
  .addbtn {
    align-self: flex-start;
    appearance: none;
    border: none;
    background: none;
    padding: 4px 2px;
    font: inherit;
    font-size: var(--text-sm);
    color: var(--muted);
    cursor: pointer;
    border-radius: 4px;
    min-height: 28px;
  }
  .addbtn:hover {
    color: var(--accent-text);
  }
  .field {
    display: flex;
    align-items: center;
    gap: 8px;
    max-width: 440px;
    min-height: 28px;
  }
  /* The field and its button share height and radius, like Settings' inputs. */
  .field input {
    flex: 1 1 auto;
    min-width: 0;
    font: inherit;
    font-size: var(--text-sm);
    font-family: var(--mono);
    color: var(--fg);
    background: var(--bg);
    border: 1px solid var(--edge);
    border-radius: 7px;
    padding: 4px 10px;
  }
  .field input:focus {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .field input::placeholder {
    color: var(--muted);
  }
  .field .opt {
    flex: none;
    border-radius: 7px;
    padding: 4px 14px;
  }
  .help {
    font-size: var(--text-xs);
    line-height: 1.5;
    max-width: 70ch;
  }
  .help.warn {
    color: var(--warn);
  }
  /* A refusal can carry a URL: break it rather than widen the page. */
  .outcome {
    font-size: var(--text-xs);
    line-height: 1.45;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .outcome.err {
    color: var(--err);
  }

  /* --- agent plugins: one folded group per agent ------------------------------ */
  .agents {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .agroup {
    border: 1px solid var(--edge);
    border-radius: 12px;
    background: var(--overlay-bg);
    overflow: hidden;
  }
  /* The header button and, when the agent sent one, its notice's mark. */
  .ghrow {
    display: flex;
    align-items: center;
  }
  .ghmark {
    flex: none;
    display: inline-flex;
    padding-right: 12px;
  }
  .ghead {
    appearance: none;
    flex: 1;
    min-width: 0;
    width: 100%;
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 10px 16px;
    border: none;
    background: none;
    font: inherit;
    color: var(--fg);
    text-align: left;
    cursor: pointer;
  }
  .ghead.asking {
    cursor: default;
    opacity: 0.7;
  }
  .ghead:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -3px;
    border-radius: 11px;
  }
  .gname {
    font-family: var(--name-font);
    font-size: var(--text-md);
    font-weight: 600;
  }
  .gver {
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--muted);
  }
  .gcount {
    margin-left: auto;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .gcount.err {
    color: var(--err);
  }
  .gcount.warn {
    color: var(--warn);
  }
  .chev {
    align-self: center;
    color: var(--muted);
    transition: transform 0.15s ease;
  }
  .ghead:hover .chev {
    color: var(--fg);
  }
  .chev.up {
    transform: rotate(180deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .chev {
      transition: none;
    }
  }
  .gbody {
    border-top: 1px solid var(--edge);
  }
  .gline {
    margin: 0;
    padding: 2px 16px;
    font-size: var(--text-sm);
    color: var(--muted);
  }
  p.gline {
    padding: 10px 16px;
  }
  .gline.err {
    color: var(--err);
    overflow-wrap: anywhere;
  }
  .gline + .plist {
    border-top: 1px solid var(--edge);
  }
  .plist {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* Name · version · state and actions, one line per plugin; the rest is
     the row's tooltip. */
  .prow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 8px;
    min-height: 36px;
    padding: 4px 16px;
    font-size: var(--text-sm);
  }
  .prow + .prow {
    border-top: 1px solid var(--edge);
  }
  .pname {
    font-family: var(--name-font);
    font-weight: 600;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .pver {
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--muted);
    white-space: nowrap;
  }
  .pstate {
    margin-left: auto;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 4px 10px;
    font-size: var(--text-xs);
  }
  .pstate .on {
    color: var(--accent-text);
  }
  .pstate .off,
  .pstate .quiet {
    color: var(--muted);
  }
</style>
