<script lang="ts">
  /**
   * One chimaera plugin, as a card (the Plugins segment of the Extensions
   * tab). Folded, it is one scannable row: tile · name (a link to its page)
   * · "not verified" (and "runs programs") only for a plugin outside the
   * curated list · the summary (two lines at most) · on the right the ONE
   * control — Install for a plugin not on this host, else the switch for
   * THIS workspace — and the quiet "…" menu (Check for updates, Use
   * previous, Set up…, Open on GitHub, Activity, Withdraw trust, Remove).
   * The whole top is one button that opens the details in place, in this
   * order and nothing else: the author's description (three lines, "more"),
   * For you / For agents, Permissions (the daemon's Can list, closed for a
   * curated plugin), the agent-side plugin (requirementsModel.ts), an
   * installed plugin's views, tools and settings, then one meta line
   * (version · verified by Chimaera · repository · size). An available
   * card's details come from its release (`/details`, fetched once); its
   * agent rows have no actions until it is installed.
   * Whatever needs the user shows folded or not: an update, a fault, a hold,
   * a refusal, "N setup steps left · Continue" while setup is unfinished
   * (`nextSteps.ts`), and the quiet "checked …" line. A successful change
   * says nothing: the card changing is the answer. Install from a workspace
   * also switches the plugin on there, through the switch's own path, when
   * nothing needs the user first (`switchOnAfterInstall`), then opens the
   * "Set up <Name>" panel in place when anything is left to set up (its
   * tools, its agents' plugins, hooks to review, this workspace); closed,
   * it never opens by itself again (`setupPanel.ts`). Every agent install
   * goes through `agentInstall.ts`.
   * An install, update, switch or Use previous the daemon answers with a
   * trust prompt (`TrustNeeded`) opens `TrustDialog`; confirming repeats it
   * with the capability digest shown.
   * A repository previewed from the form (`preview`) is that opened body in
   * a card of its own, Permissions open, a close button for "…" and its own
   * Install beside the meta line.
   * Versions and verification come from the daemon; agent state from the
   * agents.
   */
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import Switch from "../shared/Switch.svelte";
  import ActivityDialog from "./ActivityDialog.svelte";
  import TrustDialog from "./TrustDialog.svelte";
  import PluginSettings from "./PluginSettings.svelte";
  import PluginTools from "./PluginTools.svelte";
  import PluginScreen from "./ui/PluginScreen.svelte";
  import { fetchTools, openPluginView, type ToolState } from "./platform";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { agentInstalls, dismissAgentInstall, installCommandTitle, installState, runAgentInstall } from "./agentInstall";
  import InstallFailure from "./InstallFailure.svelte";
  import InstallStop from "./InstallStop.svelte";
  import { firstSentence, setupPlan, type SetupStep } from "./nextSteps";
  import { freshInstalls, panelMemory, rememberPanel, takeFreshInstall } from "./setupPanel";
  import { tick } from "svelte";
  import { contextMenu, type ContextMenuEntry } from "../shared/contextMenu.svelte";
  import { isWebUrl, openInSystemBrowser } from "../shared/urlOpen";
  import {
    canReinstall,
    checkedWords,
    holdWords,
    installTitle,
    metaLine,
    repoUrl,
    tileLetters,
    trustAskFor,
  } from "./installCopy";
  import {
    agentSideBlocks,
    hooksAwaitingTrust,
    requirementsModel,
    type AgentsState,
    type RequirementRow,
  } from "./requirementsModel";
  import { agentSideActionable } from "./extensionUpdates";
  import {
    isMissingRoute,
    setWorkspacePluginOn,
    TrustNeeded,
    type AgentId,
    type AgentPlugins,
    type PluginChange,
    type PluginDetails,
    type PluginUpdate,
    type TrustAsk,
    type WorkspacePlugin,
    workspacePlugins,
  } from "./store";
  import {
    changeWorkbenchPlugin,
    checkedAt,
    detailsKey,
    expandedPlugins,
    installFirstPartyPlugin,
    installWorkbenchPlugin,
    pluginDetails,
    switchOnAfterInstall,
    toggleExpanded,
    trustChange,
  } from "./pluginActions";

  interface Props {
    plugin: WorkspacePlugin | PluginDetails;
    agentPlugins: AgentPlugins | null;
    agentState: AgentsState;
    agentError: string | null;
    wsId: string | null;
    /** A clock the view ticks while shown (the "checked …" line ages). */
    now: number;
    onAttach: (pluginId: string) => void;
    onOpenSession: (id: string) => void;
    onRefresh: () => void;
    onRemove?: (p: WorkspacePlugin) => void;
    /** A change is in flight elsewhere (the Remove dialog). */
    removing?: boolean;
    /** A release previewed from the repository form (`plugin` is what it
     *  described): its own Install, and closing it. */
    preview?: { install: (trust?: string) => Promise<PluginChange>; close: () => void } | null;
  }

  let {
    plugin: p,
    agentPlugins,
    agentState,
    agentError,
    wsId,
    now,
    onAttach,
    onOpenSession,
    onRefresh,
    onRemove = () => {},
    removing = false,
    preview = null,
  }: Props = $props();

  type Change = "install" | "update" | "rollback" | "check" | "reinstall";

  let switching = $state(false);
  let working = $state<Change | null>(null);
  /** The "Set up <Name>" panel is open in this card. */
  let panelOpen = $state(false);
  let panelEl = $state<HTMLElement | null>(null);
  /** Step keys this panel showed (they stay, ticked, once done). */
  let seen = $state<string[]>([]);
  /** Bumped when the panel's memory is written, so the plan re-reads it. */
  let remembered = $state(0);
  /** The program tools on this host (null until read). */
  let toolRows = $state<ToolState[] | null>(null);
  let error = $state<string | null>(null);
  /** The description, unclamped ("more"). */
  let descOpen = $state(false);
  let overflowing = $state(false);
  let moreBtn = $state<HTMLButtonElement | null>(null);
  /** An open trust prompt: what it asks, and what confirming does with the
   *  digest shown (and, for an update that asks for more, Skip). */
  let asking = $state<{
    ask: TrustAsk;
    mode: "install" | "update" | "trust";
    retry: (caps: string) => Promise<void>;
    skip: (() => Promise<void>) | null;
  } | null>(null);
  let askBusy = $state(false);
  let askError = $state<string | null>(null);
  let showActivity = $state(false);
  let untrusting = $state(false);
  let untrustBusy = $state(false);
  let untrustError = $state<string | null>(null);

  const previewing = $derived(preview !== null);
  const available = $derived(p.source === "available");
  /** Every card in the list folds (by id, so one opened before its
   *  install stays open); a preview is always open. */
  const open = $derived(previewing || $expandedPlugins.has(p.id));
  const fetched = $derived(available && !previewing ? $pluginDetails.get(detailsKey(p.id, p.version)) : undefined);
  /** What the body describes: an installed card its own entry, a preview
   *  what its release said, an opened card its fetched details (null while
   *  they come, or when they couldn't be read). */
  const shown = $derived<WorkspacePlugin | PluginDetails | null>(
    !available || previewing ? p : fetched?.state === "ok" ? fetched.plugin : null,
  );
  const described = $derived(shown !== null && "download" in shown ? shown : null);
  const busy = $derived(working !== null || removing);
  const homepage = $derived((shown ?? p).homepage);
  const home = $derived(homepage !== null && isWebUrl(homepage) ? homepage : null);
  const meta = $derived(metaLine(shown ?? p, described?.download?.wasm_bytes ?? null));
  const model = $derived.by(() => {
    const x = shown ?? p;
    return requirementsModel({
      requires: x.requires,
      recommends: x.recommends,
      knowledge: x.provides.knowledge,
      report: agentPlugins,
      state: agentState,
    });
  });
  const blocks = $derived.by(() => {
    const x = shown ?? p;
    return agentSideBlocks(model, {
      name: x.name,
      requires: x.requires,
      recommends: x.recommends,
      requires_summary: x.requires_summary,
      recommends_summary: x.recommends_summary,
      knowledge: x.provides.knowledge,
    });
  });
  const checked = $derived($checkedAt.get(p.id));
  /** A plugin that can't run here: the switch can't turn it on (the daemon
   *  refuses) until the fault is gone. A fault while on is the plugin
   *  failing in this workspace, which switching off and on clears. */
  const blocked = $derived((p.fault !== null && !p.on) || (p.hold !== null && p.hold.kind !== "untrusted"));
  const hold = $derived(holdWords(p));
  /** Where the panel's memory lives: the host the agents run on. */
  const scope = $derived(agentPlugins?.host || wsId || "");
  /** Program tools this plugin can download here (its setup panel's
   *  Tools step). */
  const hasTools = $derived(p.installed && p.platform.tools.some((t) => t.kind === "programs" && t.download !== null));
  const plan = $derived.by(() => {
    void remembered;
    const tools =
      toolRows === null
        ? null
        : toolRows
            .filter((t) => t.kind === "programs" && (t.download !== null || t.installed !== null))
            .map((t) => ({ installed: t.installed !== null }));
    return setupPlan({
      model,
      tools: hasTools ? tools : [],
      setup: p.setup !== null,
      detected: p.detected,
      on: p.on,
      panel: panelMemory(scope, p.id),
      seen,
    });
  });
  /** "Set up…" in the menu and the panel are for an installed card with
   *  anything to set up at all. */
  const settable = $derived(!previewing && p.installed && plan.steps.length > 0);
  /** The folded line: setup genuinely unfinished. */
  const setupLeft = $derived(settable && !panelOpen ? plan.left : 0);
  /** Folded, an installed card names its agent-side update on one quiet
   *  line (the first agent behind; the others are in the details). */
  const agentUpdate = $derived(
    open || previewing || !agentSideActionable(p) ? null : (model.rows.find((r) => r.action === "update") ?? null),
  );
  /** A failed agent install for this plugin, as the card's error: a refusal
   *  always, a run that failed while its row (Retry · Details) is folded away
   *  — not the folded update line's, which shows its own. */
  const agentFailure = $derived.by(() => {
    for (const r of model.rows) {
      if (r === agentUpdate) continue;
      const st = installState($agentInstalls, wsId, p.id, r.agent, r.id);
      if (st.state === "failed" && (st.job === null || !open)) return st.message;
    }
    return null;
  });
  /** What shows under the head folded or not (`attentionLines`). */
  const attention = $derived.by(() => {
    const callout = (p.installed && p.update !== null) || (p.installed && p.fault !== null) || hold !== null;
    const doing = working === "rollback" || working === "check";
    const said = error !== null || agentFailure !== null;
    const checkedNow = checked !== undefined && working !== "check";
    return callout || doing || said || checkedNow || setupLeft > 0 || panelOpen || agentUpdate !== null;
  });

  const WORKING: Partial<Record<Change, string>> = {
    rollback: "going back…",
    check: "checking for updates…",
  };

  function message(e: unknown): string {
    return e instanceof Error ? e.message : String(e);
  }

  /** Open the trust prompt the daemon answered with. */
  function ask(
    t: TrustAsk,
    mode: "install" | "update" | "trust",
    retry: (caps: string) => Promise<void>,
    skip: (() => Promise<void>) | null = null,
  ): void {
    askError = null;
    asking = { ask: t, mode, retry, skip };
  }

  /** Confirm: the same change again, with the digest shown. Asked again
   *  (the plugin changed meanwhile) keeps the dialog open on the new list. */
  async function answer(run: (() => Promise<void>) | null = null): Promise<void> {
    if (asking === null || askBusy) return;
    const current = asking;
    askBusy = true;
    askError = null;
    try {
      await (run ?? (() => current.retry(current.ask.caps)))();
      asking = null;
    } catch (e) {
      if (e instanceof TrustNeeded) asking = { ...current, ask: e.ask };
      askError = message(e);
    } finally {
      askBusy = false;
    }
  }

  async function toggle(on: boolean): Promise<void> {
    switching = true;
    error = null;
    try {
      await setWorkspacePluginOn(p.id, on);
    } catch (e) {
      if (e instanceof TrustNeeded) {
        ask(e.ask, "trust", async (caps) => {
          await trustChange("trust", p.id, caps);
          await setWorkspacePluginOn(p.id, true);
        });
      } else {
        error = message(e);
      }
    } finally {
      switching = false;
    }
  }

  /** Installed from this workspace's tab: use it here, through the
   *  switch's path, unless that needs the user first. A refusal leaves the
   *  switch off with its reason; the install itself stands. */
  async function useHere(): Promise<void> {
    if (previewing || wsId === null) return;
    switching = true;
    try {
      await switchOnAfterInstall(p.id);
    } catch (e) {
      error = message(e);
    } finally {
      switching = false;
    }
  }

  /** The card's own "Review and trust" for a build waiting for trust. */
  function openTrust(): void {
    ask(trustAskFor(p), "trust", (caps) => trustChange("trust", p.id, caps));
  }

  /** Use anyway: a build the kill switch turned off (a soft block). */
  async function allowAnyway(): Promise<void> {
    error = null;
    try {
      await trustChange("allow-block", p.id);
    } catch (e) {
      error = message(e);
    }
  }

  async function withdrawTrust(): Promise<void> {
    if (untrustBusy) return;
    untrustBusy = true;
    untrustError = null;
    try {
      await trustChange("untrust", p.id);
      untrusting = false;
    } catch (e) {
      untrustError = message(e);
    } finally {
      untrustBusy = false;
    }
  }

  function run(kind: Change, trust?: string): Promise<PluginChange | { update: PluginUpdate | null }> {
    if (kind === "install") return preview !== null ? preview.install(trust) : installFirstPartyPlugin(p.id);
    if (kind === "reinstall") return installWorkbenchPlugin(p.repo ?? "", p.version, trust);
    return changeWorkbenchPlugin(kind, p.id, trust);
  }

  async function change(kind: Change): Promise<void> {
    if (working !== null) return;
    working = kind;
    error = null;
    try {
      await run(kind);
      if (kind === "install") {
        await useHere();
        if (!previewing) await firstSetup();
      }
    } catch (e) {
      if (e instanceof TrustNeeded) {
        const t = e.ask;
        ask(
          t,
          kind === "install" || kind === "reinstall" ? "install" : kind === "update" || kind === "rollback" ? "update" : "trust",
          async (caps) => {
            await run(kind, caps);
            if (kind === "install") void useHere().then(() => (previewing ? undefined : firstSetup()));
          },
          kind === "update" ? () => trustChange("skip", p.id, t.version) : null,
        );
      } else {
        error =
          (kind === "install" || kind === "reinstall") && isMissingRoute(e)
            ? "this daemon can't install plugins yet — update chimaera"
            : message(e);
      }
    } finally {
      working = null;
    }
  }

  /** The agent's own install (or update) of its plugin, run by the daemon
   *  in the background (`agentInstall.ts`). */
  function installForAgent(r: RequirementRow, update = false): void {
    if (wsId === null || installState($agentInstalls, wsId, p.id, r.agent, r.id).state === "busy") return;
    error = null;
    void runAgentInstall(wsId, p.id, r.agent as AgentId, r.id, update, onOpenSession);
  }

  /** A row's install state: busy from the click until the report shows its
   *  job finished; a failure with its reason and output. */
  function rowInstall(r: RequirementRow) {
    return installState($agentInstalls, wsId, p.id, r.agent, r.id);
  }
  function busyRow(r: RequirementRow): boolean {
    return rowInstall(r).state === "busy";
  }

  async function loadTools(): Promise<void> {
    if (!hasTools) return;
    try {
      toolRows = await fetchTools(p.id);
    } catch {
      // The panel's Tools step reads its own rows (and says why it can't).
    }
  }

  // An installed card with tools knows which are here (the panel's step and
  // the folded line); read once per mount, and again by the panel's rows.
  $effect(() => {
    if (hasTools && toolRows === null) void loadTools();
  });

  /** Open the panel; `focus` moves the keyboard into it. */
  async function openPanel(focus = true): Promise<void> {
    seen = plan.steps.map((st) => st.key);
    panelOpen = true;
    if (panelMemory(scope, p.id) !== "closed") {
      rememberPanel(scope, p.id, "open");
      remembered++;
    }
    if (!focus) return;
    await tick();
    panelEl?.focus();
  }

  /** Done / Later: closed for good (it never reopens by itself). */
  function closePanel(): void {
    panelOpen = false;
    seen = [];
    rememberPanel(scope, p.id, "closed");
    remembered++;
    moreBtn?.focus();
  }

  /** Right after Install: the panel, when anything is left to set up. */
  async function firstSetup(): Promise<void> {
    takeFreshInstall(p.id);
    if (panelMemory(scope, p.id) === "closed") return;
    await loadTools();
    await tick();
    if (plan.steps.some((st) => !st.done)) await openPanel();
  }

  // A card that mounts for a plugin installed elsewhere on this page (the
  // repository preview) opens its panel the same way.
  $effect(() => {
    if (p.installed && !previewing && $freshInstalls.has(p.id)) void firstSetup();
  });

  /** The agents step's heading: the author's first sentence. */
  function agentsLine(st: SetupStep): string {
    const b = blocks.find((x) => x.kind === st.of);
    return b !== undefined ? firstSentence(b.summary) : "";
  }

  function menuItems(): ContextMenuEntry[] {
    const items: ContextMenuEntry[] = [];
    const hint = "wait for the change in progress";
    if (p.installed && p.repo !== null) {
      items.push({ label: "Check for updates", disabled: busy, hint, onSelect: () => void change("check") });
    }
    if (p.installed && p.previous !== null) {
      items.push({
        label: `Use previous version (${p.previous})`,
        disabled: busy,
        hint,
        onSelect: () => void change("rollback"),
      });
    }
    if (settable) {
      items.push({ label: "Set up…", onSelect: () => void openPanel() });
    } else if (p.installed && p.setup !== null) {
      items.push({ label: "Set up in this workspace…", onSelect: () => onAttach(p.id) });
    }
    const repo = repoUrl(p);
    if (repo !== null) items.push({ label: "Open on GitHub", onSelect: () => openInSystemBrowser(repo) });
    if (p.installed) {
      items.push({ label: "Activity…", onSelect: () => (showActivity = true) });
    }
    if (p.installed) {
      if (items.length > 0) items.push("separator");
      if (p.standing === "trusted") {
        items.push({
          label: "Withdraw trust…",
          disabled: busy,
          hint,
          onSelect: () => {
            untrustError = null;
            untrusting = true;
          },
        });
      }
      items.push({ label: "Remove…", danger: true, disabled: busy, hint, onSelect: () => onRemove(p) });
    }
    return items;
  }

  function openMenu(): void {
    const el = moreBtn;
    if (el === null) return;
    const r = el.getBoundingClientRect();
    contextMenu.openAtPoint(r.right, r.bottom + 4, menuItems(), { alignRight: true });
  }

  function external(e: MouseEvent, url: string): void {
    e.preventDefault();
    openInSystemBrowser(url);
  }

  /** Whether the clamped description hides anything (re-measured on
   *  resize; while open the answer is kept, so "less" stays). */
  function clampWatch(node: HTMLElement) {
    const measure = () => {
      if (!descOpen) overflowing = node.scrollHeight > node.clientHeight + 1;
    };
    const ro = new ResizeObserver(measure);
    ro.observe(node);
    measure();
    return { destroy: () => ro.disconnect() };
  }
</script>

{#snippet head()}
  <header class="head">
    <span class="tile" class:on={p.active} aria-hidden="true">{tileLetters(p.name || p.id)}</span>
    <div class="ident">
      <h3 class="name" id="pc-{p.id}{previewing ? '-preview' : ''}">
        {#if home !== null}
          <a
            href={home}
            target="_blank"
            rel="noopener noreferrer"
            title="Open {p.name}'s page"
            onclick={(e) => external(e, home)}>{p.name}</a
          >
        {:else}
          {p.name}
        {/if}
      </h3>
      {#if !p.first_party}
        <!-- The exception, not the rule: every curated plugin is checked,
             so only one outside the list says so (its meta line says
             "verified by Chimaera" for the rest). -->
        <span class="tag" title="Not checked by the Chimaera maintainers">not verified</span>
        {#if p.tier === "privileged"}
          <span class="tag warn" title="It can start programs on this host; Permissions lists which">runs programs</span>
        {/if}
      {/if}
    </div>
    <p class="summary">{p.summary}</p>
    <div class="ctrl">
      {#if preview !== null}
        {@const close = preview.close}
        <button class="more" aria-label="Close the preview of {p.name}" title="Close" onclick={close}>
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
          </svg>
        </button>
      {:else}
        {#if available}
          <button class="opt primary" disabled={busy} title={installTitle(p)} onclick={() => void change("install")}>
            {working === "install" ? "Installing…" : "Install"}
          </button>
        {:else}
          <span title={blocked ? "It can't run until the problem below is fixed" : undefined}>
            <Switch
              on={p.on}
              label="{p.name} {p.on ? 'on' : 'off'} in this workspace"
              disabled={switching || blocked}
              onToggle={(next) => void toggle(next)}
            />
          </span>
        {/if}
        <button
          class="more"
          bind:this={moreBtn}
          aria-haspopup="menu"
          aria-label="More for {p.name}"
          title="More"
          onclick={openMenu}
        >
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
            <circle cx="3.5" cy="8" r="1.3" fill="currentColor" />
            <circle cx="8" cy="8" r="1.3" fill="currentColor" />
            <circle cx="12.5" cy="8" r="1.3" fill="currentColor" />
          </svg>
        </button>
      {/if}
    </div>
    {#if !previewing}
      <!-- The whole top is this button: its `::before` covers it out to the
           card's edge; the controls, the name's link and the tags sit above. -->
      <button
        class="expander"
        aria-expanded={open}
        aria-controls="pc-more-{p.id}"
        aria-label="Details of {p.name}"
        title={open ? "Show less" : "Show details"}
        onclick={() => toggleExpanded(p.id, p.version, available)}
      >
        <svg class="chev" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
          <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
        </svg>
      </button>
    {/if}
  </header>
{/snippet}

<!-- What a 0.2 plugin adds to its card: its tab views to open, its card
     sections (`slot = "card"`), its tools and its settings. -->
{#snippet platformBlock()}
  {@const tabs = p.installed ? p.platform.views.filter((v) => v.slot === "tab") : []}
  {@const cards = p.installed && p.active ? p.platform.views.filter((v) => v.slot === "card") : []}
  {#if p.active && wsId !== null && tabs.length > 0}
    <div class="opens">
      {#each tabs as v (v.id)}
        <button class="opt small" onclick={() => openPluginView(p.id, v.id)}>Open {v.title}</button>
      {/each}
    </div>
  {/if}
  {#if wsId !== null}
    {#each cards as v (v.id)}
      <div class="card-section" aria-label={v.title}>
        <PluginScreen ws={wsId} wsRoot={$workspacePlugins?.root ?? null} plugin={p.id} view={v.id} compact />
      </div>
    {/each}
  {/if}
  {#if p.installed && p.platform.tools.length > 0}
    <!-- The side programs it downloads (§8): Install / Update / Remove. -->
    <div class="card-tools">
      <h4>Tools</h4>
      <PluginTools plugin={p.id} name={p.name} canInstall={p.fault === null && p.hold === null} />
    </div>
  {/if}
  {#if p.installed && p.platform.settings.length > 0}
    <details class="card-settings">
      <summary>Settings</summary>
      <PluginSettings plugin={p.id} name={p.name} {wsId} />
    </details>
  {/if}
{/snippet}

<!-- What it adds: the author's words, before Install as after. -->
{#snippet facts(x: WorkspacePlugin)}
  {#if x.adds.ui.length > 0 || x.adds.agents.length > 0}
    <dl class="facts">
      {#if x.adds.ui.length > 0}
        <dt>For you</dt>
        <dd>{#each x.adds.ui as line, i (i)}<span>{line}</span>{/each}</dd>
      {/if}
      {#if x.adds.agents.length > 0}
        <dt>For agents</dt>
        <dd>{#each x.adds.agents as line, i (i)}<span>{line}</span>{/each}</dd>
      {/if}
    </dl>
  {/if}
{/snippet}

<!-- What it can do, in the daemon's words (the trust prompt's list, which
     names its downloads too). Closed for a curated plugin; open for any
     other, and in a preview. -->
{#snippet permissions(x: WorkspacePlugin)}
  {#if x.can.length > 0}
    <details class="perms" open={previewing || !x.first_party}>
      <summary>Permissions</summary>
      <ul class="plines">
        {#each x.can as line, i (i)}<li class:priv={line.privileged}>{line.text}</li>{/each}
      </ul>
    </details>
  {/if}
{/snippet}

<!-- The agent-side plugin: its title and page, the author's sentence on one
     line, each agent's state and — once the plugin is installed — at most
     one action. -->
{#snippet sides(actions: boolean)}
  {#each blocks as b (b.kind)}
    <section class="side" aria-label={b.title}>
      <div class="side-head">
        <span class="side-title">{b.title}</span>
        {#if b.link !== null}
          {@const link = b.link}
          <a class="side-link" href={link.url} target="_blank" rel="noopener noreferrer" onclick={(e) => external(e, link.url)}
            >{link.label}<span aria-hidden="true"> ↗</span></a
          >
        {/if}
      </div>
      <p class="side-sum" title={b.summary}>{b.summary}</p>
      {#if b.notice !== null}
        <p class="side-note">{b.notice}</p>
      {/if}
      {#if b.rows.length > 0}
        <ul class="arows">
          {#each b.rows as r (`${r.agent}:${r.id}`)}
            {@const st = rowInstall(r)}
            <li class="arow">
              <span class="aname">{r.agent}</span>
              <span class="astate {r.tone}" title={r.scope !== null ? `${r.id} · ${r.scope} scope` : r.id}>{r.state}</span>
              {#if actions && st.state === "failed" && (r.action === "install" || r.action === "update")}
                <InstallFailure
                  message={st.message}
                  output={st.output}
                  onRetry={() => installForAgent(r, r.action === "update")}
                  onDismiss={() => wsId !== null && dismissAgentInstall(wsId, p.id, r.agent, r.id, st)}
                />
              {:else if actions && r.action === "install"}
                <span class="aact">
                  <InstallStop {st} />
                  <button
                    class="opt small"
                    aria-busy={busyRow(r)}
                    title={installCommandTitle(r.agent, r.id, false)}
                    onclick={() => installForAgent(r)}
                  >
                    {busyRow(r) ? "Adding…" : "Install"}
                  </button>
                </span>
              {:else if actions && r.action === "update"}
                <span class="aact">
                  <InstallStop {st} />
                  <button
                    class="opt small"
                    aria-busy={busyRow(r)}
                    title={installCommandTitle(r.agent, r.id, true)}
                    onclick={() => installForAgent(r, true)}
                  >
                    {busyRow(r) ? "Updating…" : "Update"}
                  </button>
                </span>
              {:else if actions && r.action === "review"}
                <button class="opt small" title="See exactly what {r.agent} will run, then trust it" onclick={() => onAttach(p.id)}
                  >Review</button
                >
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
      {#if model.phase === "error" && agentError !== null}
        <p class="side-note err">
          Couldn't ask the agents: {agentError}
          <button class="link" onclick={onRefresh}>Try again</button>
        </p>
      {/if}
    </section>
  {/each}
{/snippet}

{#snippet faultCallout(x: WorkspacePlugin, reinstall: boolean)}
  {#if x.fault !== null}
    <div class="callout fault" role="note">
      <span class="ctext">
        {x.fault}{#if x.on}{" "}Switching it off and on starts it again.{/if}
      </span>
      {#if reinstall && canReinstall(x)}
        <button
          class="opt small"
          disabled={busy}
          title="Downloads {x.name} {x.version} again from its release"
          onclick={() => void change("reinstall")}
        >
          {working === "reinstall" ? "Reinstalling…" : "Reinstall"}
        </button>
      {/if}
    </div>
  {/if}
{/snippet}

{#snippet holdCallout()}
  {#if hold !== null}
    <!-- Waiting for trust, or a soft block, is a question for the user (the
         update callout's tone); a hard block or the policy is a fault. -->
    <div class="callout" class:update={hold.action !== null} class:fault={hold.action === null} role="note">
      <span class="ctext">{hold.text}</span>
      {#if hold.action === "trust"}
        <button class="opt primary small" disabled={busy} title="See what it can do, then trust it" onclick={openTrust}
          >Review and trust</button
        >
      {:else if hold.action === "allow"}
        <button class="opt small" disabled={busy} title="Switch it back on, despite why it was turned off" onclick={() => void allowAnyway()}
          >Use anyway</button
        >
      {/if}
    </div>
  {/if}
{/snippet}

<!-- The details' last line: version · repository · size; a preview's own
     Install beside it. -->
{#snippet metaRow(x: WorkspacePlugin)}
  <div class="meta-row">
    <p class="meta">
      {#if meta.version !== ""}
        <span
          class="part mono"
          title={x.installed && x.first_party && x.pinned_version !== null && x.pinned_version !== x.version
            ? `chimaera pins ${x.pinned_version}`
            : undefined}>{meta.version}</span
        >
      {/if}
      {#if meta.verified}
        <span class="part" title="In Chimaera's curated list, checked by the Chimaera maintainers">verified by Chimaera</span>
      {/if}
      {#if meta.local}
        <span class="part" title="Installed from {x.local_path}">local build</span>
      {/if}
      {#if meta.repo !== null}
        {@const repo = meta.repo}
        <a class="part" href={repo.url} target="_blank" rel="noopener noreferrer" onclick={(e) => external(e, repo.url)}
          >{repo.label}</a
        >
      {/if}
      {#if meta.size !== null}
        <span class="part" title="The download">{meta.size}</span>
      {/if}
    </p>
    {#if previewing}
      <button class="opt primary" disabled={busy} onclick={() => void change("install")}>
        {working === "install" ? "Installing…" : "Install"}
      </button>
    {/if}
  </div>
{/snippet}

<!-- The details, in this order and nothing else. -->
{#snippet details(x: WorkspacePlugin)}
  {#if x.description !== null}
    <div class="prose">
      <p class="desc" class:clamped={!descOpen} use:clampWatch>{x.description}</p>
      {#if overflowing}
        <button class="toggle-more" aria-expanded={descOpen} onclick={() => (descOpen = !descOpen)}>
          {descOpen ? "less" : "more"}
        </button>
      {/if}
    </div>
  {/if}
  {@render facts(x)}
  {@render permissions(x)}
  {@render sides(!previewing && agentSideActionable(x))}
  {#if x.installed && !previewing}
    {@render platformBlock()}
  {:else}
    {@render faultCallout(x, false)}
  {/if}
  {@render metaRow(x)}
{/snippet}

{#snippet tickMark(done: boolean)}
  <span class="tick" class:done aria-hidden="true"
    >{#if done}<svg viewBox="0 0 16 16" width="10" height="10"
        ><path d="M3.5 8.5l3 3 6-6.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" /></svg
      >{/if}</span
  >
{/snippet}

<!-- "Set up <Name>": only the steps that apply, a row each, at most one
     action a row; steps tick off in place. One closing control in words. -->
{#snippet setupBlock()}
  <section class="setup" aria-labelledby="pc-setup-{p.id}" tabindex="-1" bind:this={panelEl}>
    <h4 class="setup-title" id="pc-setup-{p.id}">Set up {p.name}</h4>
    {#each plan.steps as st (st.key)}
      {#if st.kind === "tools"}
        <div class="sstep">
          <span class="shead">Tools <span class="stag">optional</span></span>
          <PluginTools
            compact
            plugin={p.id}
            name={p.name}
            canInstall={p.fault === null && p.hold === null}
            onTools={(t) => (toolRows = t)}
          />
        </div>
      {:else if st.kind === "agents"}
        {@const line = agentsLine(st)}
        <div class="sstep">
          <span class="shead"
            >Agent skills <span class="stag" class:warn={st.required && !st.done}>{st.required ? "needed" : "optional"}</span></span
          >
          {#if line !== ""}<p class="ssum" title={line}>{line}</p>{/if}
          {#each st.rows as r (`${r.agent}:${r.id}`)}
            {@const added = r.status === "installed" || r.status === "disabled"}
            {@const busyR = busyRow(r)}
            {@const inst = rowInstall(r)}
            <div class="srow">
              {@render tickMark(added)}
              <span class="who"><SessionGlyph kind="agent" agentKind={r.agent} size={10} />{r.agent}</span>
              <span class="sstate" title={r.state}
                >{added ? (r.status === "disabled" ? "added, disabled" : "added") : r.action === "install" ? "not added" : r.state}</span
              >
              <!-- The daemon refuses an agent-side install for a held or
                   faulted plugin: the panel offers none either. -->
              {#if !agentSideActionable(p)}
                <!-- nothing to offer until the hold or fault above is cleared -->
              {:else if !added && r.action === "install" && inst.state === "failed"}
                <InstallFailure
                  message={inst.message}
                  output={inst.output}
                  onRetry={() => installForAgent(r)}
                  onDismiss={() => wsId !== null && dismissAgentInstall(wsId, p.id, r.agent, r.id, inst)}
                />
              {:else if !added && r.action === "install"}
                <InstallStop st={inst} />
                <button
                  class="opt small"
                  class:primary={st.required}
                  aria-busy={busyR}
                  title={installCommandTitle(r.agent, r.id, false)}
                  onclick={() => installForAgent(r)}>{busyR ? "Adding…" : "Add"}</button
                >
              {/if}
            </div>
          {/each}
        </div>
      {:else if st.kind === "hooks"}
        {@const n = hooksAwaitingTrust(model).length}
        {@const who = model.rows.find((r) => r.action === "review")?.agent ?? "codex"}
        <div class="srow">
          {@render tickMark(st.done)}
          <span class="sstate main"
            >{st.done ? "Hooks trusted" : `${who} wants to run ${n} hook${n === 1 ? "" : "s"}`}</span
          >
          {#if !st.done}
            <button class="opt small" title="See exactly what {who} will run, then trust it" onclick={() => onAttach(p.id)}
              >Review</button
            >
          {/if}
        </div>
      {:else}
        <div class="srow">
          {@render tickMark(st.done)}
          <span class="sstate main">{st.done ? "This workspace is set up" : "Set up this workspace"}</span>
          {#if !st.done}
            <button class="opt small" title="Set {p.name} up in this workspace" onclick={() => onAttach(p.id)}>Set up</button>
          {/if}
        </div>
      {/if}
    {/each}
    <div class="sfoot">
      <button class="opt small" class:primary={!plan.requiredLeft} onclick={closePanel}>
        {plan.requiredLeft ? "Later" : "Done"}
      </button>
    </div>
  </section>
{/snippet}

{#snippet statusLines()}
  {#if working !== null && WORKING[working] !== undefined}
    <p class="status" role="status">{WORKING[working]}</p>
  {:else if error !== null}
    <p class="status err" role="alert">{error}</p>
  {:else if agentFailure !== null}
    <p class="status err" role="alert">{agentFailure}</p>
  {/if}
  {#if checked !== undefined && working !== "check"}
    <p class="status">{p.update === null ? "No newer version · " : ""}{checkedWords(checked, now)}</p>
  {/if}
{/snippet}

<!-- What needs the user, folded or not. -->
{#snippet attentionLines()}
  {#if p.installed && p.update !== null}
    {@const u = p.update}
    <div class="callout update">
      <span class="ctext"><b>{u.version}</b> is available</span>
      {#if u.url !== "" && isWebUrl(u.url)}
        <a class="link" href={u.url} target="_blank" rel="noopener noreferrer" onclick={(e) => external(e, u.url)}>what changed</a>
      {/if}
      <button
        class="opt primary small"
        disabled={busy}
        title="Downloads {u.version} from its release and switches to it; the version you have now stays as the previous one"
        onclick={() => void change("update")}
      >
        {working === "update" ? "Updating…" : "Update"}
      </button>
    </div>
  {/if}
  {#if agentUpdate !== null}
    {@const r = agentUpdate}
    {@const st = rowInstall(r)}
    <!-- The agent-side plugin is behind the version this plugin names:
         quieter than the plugin's own update, the same Update path as the
         details row. -->
    <div class="callout agent-update" title={r.state}>
      <span class="ctext"><b>{r.name} {r.wanted}</b> for {r.agent}</span>
      {#if st.state === "failed"}
        <InstallFailure
          message={st.message}
          output={st.output}
          onRetry={() => installForAgent(r, true)}
          onDismiss={() => wsId !== null && dismissAgentInstall(wsId, p.id, r.agent, r.id, st)}
        />
      {:else}
        <span class="aact">
          <InstallStop {st} />
          <button
            class="opt small"
            aria-busy={busyRow(r)}
            title={installCommandTitle(r.agent, r.id, true)}
            onclick={() => installForAgent(r, true)}
          >
            {busyRow(r) ? "Updating…" : "Update"}
          </button>
        </span>
      {/if}
    </div>
  {/if}
  {#if p.installed}
    {@render faultCallout(p, true)}
  {/if}
  {@render holdCallout()}
  {#if setupLeft > 0}
    <p class="status setup-left" class:warnline={plan.tone === "warn"}>
      {setupLeft} setup step{setupLeft === 1 ? "" : "s"} left
      <button class="opt small" onclick={() => void openPanel()}>Continue</button>
    </p>
  {/if}
  {@render statusLines()}
{/snippet}

<article
  class="card"
  class:active={p.active}
  class:available
  class:preview={previewing}
  aria-labelledby="pc-{p.id}{previewing ? '-preview' : ''}"
>
  <div class="top" class:open class:follows={open || attention}>
    {@render head()}
  </div>
  {#if open || attention}
    <div class="body" id="pc-more-{p.id}">
      {#if panelOpen && settable}
        {@render setupBlock()}
      {/if}
      {#if open}
        {#if !available || previewing}
          {@render details(p)}
        {:else if fetched === undefined || fetched.state === "loading"}
          <p class="status" role="status">loading…</p>
        {:else if fetched.state === "error"}
          <p class="status err" role="alert">
            {fetched.missingRoute ? "this daemon can't show more yet — update chimaera" : fetched.message}
          </p>
        {:else if shown !== null}
          {@render details(shown)}
        {/if}
      {/if}
      {@render attentionLines()}
    </div>
  {/if}
</article>

{#if asking !== null}
  {@const a = asking}
  <TrustDialog
    ask={a.ask}
    mode={a.mode}
    busy={askBusy}
    error={askError}
    onConfirm={() => void answer()}
    onCancel={() => {
      if (!askBusy) asking = null;
    }}
    onSkip={a.skip === null ? null : () => void answer(a.skip)}
  />
{/if}

{#if showActivity}
  <ActivityDialog pluginId={p.id} name={p.name} onClose={() => (showActivity = false)} />
{/if}

{#if untrusting}
  <ConfirmDialog
    title="Withdraw your trust in {p.name}?"
    body="It goes off in every workspace at once, and stays installed. Trusting it again brings it back."
    confirmLabel={untrustBusy ? "Withdrawing…" : "Withdraw trust"}
    danger
    error={untrustError}
    onConfirm={() => void withdrawTrust()}
    onCancel={() => {
      if (!untrustBusy) untrusting = false;
    }}
  />
{/if}

<style>
  /* Its layout follows the view's width (PluginsView's scroller is the
     container), not the window's, so a split pane gets the narrow layout. */
  .card {
    --pad-y: 14px;
    --pad-x: 16px;
    background: var(--overlay-bg);
    border: 1px solid var(--edge);
    border-radius: 12px;
    padding: var(--pad-y) var(--pad-x);
    display: flex;
    flex-direction: column;
    gap: 12px;
    transition: border-color 0.12s ease;
  }
  .card.active {
    border-color: color-mix(in srgb, var(--accent) 35%, var(--edge));
  }

  /* --- the head: tile · name and summary · the control · the chevron ----- */
  .top {
    position: relative;
    isolation: isolate;
    min-width: 0;
  }
  .head {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto auto;
    grid-template-areas:
      "tile ident ctrl chev"
      "tile summary ctrl chev";
    align-items: center;
    column-gap: 12px;
    row-gap: 1px;
    min-width: 0;
  }
  .card.preview .head {
    grid-template-columns: auto minmax(0, 1fr) auto;
    grid-template-areas:
      "tile ident ctrl"
      "tile summary ctrl";
  }
  .tile {
    grid-area: tile;
    align-self: start;
    width: 32px;
    height: 32px;
    border-radius: 8px;
    background: color-mix(in srgb, var(--fg) 5%, transparent);
    color: var(--muted);
    display: flex;
    align-items: center;
    justify-content: center;
    font-family: var(--mono);
    font-size: var(--text-sm);
    font-weight: 600;
  }
  .tile.on {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent);
  }
  .ident {
    grid-area: ident;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .name {
    margin: 0;
    font-size: var(--text-md);
    font-weight: 600;
    line-height: 1.35;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name a {
    color: inherit;
    text-decoration: none;
    border-radius: 3px;
  }
  .name a:hover {
    text-decoration: underline;
    text-decoration-color: color-mix(in srgb, var(--fg) 40%, transparent);
    text-underline-offset: 3px;
  }
  .tag {
    font-size: 11px;
    line-height: 1.5;
    color: var(--muted);
    border: 1px solid var(--edge);
    border-radius: 999px;
    padding: 0 7px;
    white-space: nowrap;
    flex: none;
  }
  .tag.warn {
    color: var(--warn);
    border-color: color-mix(in srgb, var(--warn) 45%, var(--edge));
  }
  .summary {
    grid-area: summary;
    margin: 0;
    font-size: var(--text-sm);
    line-height: 1.45;
    color: var(--muted);
    min-width: 0;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
  }
  /* --- the setup panel: a few fixed-height rows, no paragraphs ------------- */
  .setup {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    border: 1px solid var(--edge);
    border-radius: 10px;
    background: color-mix(in srgb, var(--fg) 2.5%, transparent);
    min-width: 0;
  }
  .setup:focus {
    outline: none;
  }
  .setup:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .setup-title {
    margin: 0 0 4px;
    font-size: var(--text-sm);
    font-weight: 600;
  }
  .sstep {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .sstep + .sstep,
  .sstep + .srow,
  .srow + .sstep {
    margin-top: 4px;
  }
  .shead {
    height: 24px;
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
  }
  .stag {
    font-weight: 400;
  }
  .stag.warn {
    color: var(--warn);
  }
  .ssum {
    font-size: var(--text-xs);
    line-height: 1.5;
    color: var(--muted);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .srow {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .tick {
    flex: none;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 1px solid var(--edge);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .tick.done {
    border-color: transparent;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--accent-text);
  }
  .who {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--fg);
  }
  .who :global(.sglyph) {
    color: var(--muted);
  }
  .sstate {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .sstate.main {
    font-size: var(--text-sm);
    color: var(--fg);
  }
  .srow .opt {
    flex: none;
  }
  .sfoot {
    display: flex;
    justify-content: flex-end;
    margin-top: 6px;
  }
  /* The folded card's one line while setup is unfinished. */
  .setup-left {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 24px;
  }
  .setup-left.warnline {
    color: var(--warn);
  }
  .ctrl {
    grid-area: ctrl;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ctrl > span {
    display: inline-flex;
  }
  .ctrl .opt {
    white-space: nowrap;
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
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .more:hover {
    color: var(--fg);
    background: var(--row-hover);
  }
  /* Above the expander's cover: the controls, the name's link and the
     tags (for their tooltips). */
  .ctrl,
  .name a,
  .tag {
    position: relative;
    z-index: 1;
  }
  .expander {
    grid-area: chev;
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    width: 18px;
    height: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
    cursor: pointer;
    transition: color 0.12s ease;
  }
  /* The cover: the card's whole top, out to its padded edge (to half the
     gap when something follows). It is the button, so a click anywhere up
     there opens the card, and the focus ring rings all of it. */
  .expander::before {
    content: "";
    position: absolute;
    top: calc(-1 * var(--pad-y));
    left: calc(-1 * var(--pad-x));
    right: calc(-1 * var(--pad-x));
    bottom: calc(-1 * var(--pad-y));
    border-radius: 11px;
  }
  .top.follows .expander::before {
    bottom: -6px;
    border-radius: 11px 11px 0 0;
  }
  .expander:hover,
  .expander:focus-visible,
  .top:hover .expander {
    color: var(--fg);
  }
  .expander:focus-visible {
    outline: none;
  }
  .expander:focus-visible::before {
    outline: 2px solid var(--focus-ring);
    outline-offset: -3px;
  }
  .chev {
    transition: transform 0.15s ease;
  }
  .top.open .chev {
    transform: rotate(180deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .chev {
      transition: none;
    }
  }

  /* --- the body, aligned with the name (past the tile) --------------------- */
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding-left: 44px;
    min-width: 0;
  }
  .body p {
    margin: 0;
  }
  .prose {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .desc {
    font-size: var(--text-sm);
    line-height: 1.55;
    color: var(--fg);
  }
  .desc.clamped {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    overflow: hidden;
  }
  .toggle-more {
    align-self: flex-start;
    appearance: none;
    border: none;
    background: none;
    padding: 0 2px;
    margin: 0 0 0 -2px;
    font: inherit;
    font-size: var(--text-xs);
    color: var(--muted);
    cursor: pointer;
    border-radius: 3px;
  }
  .toggle-more:hover {
    color: var(--accent-text);
  }

  /* For you / For agents: the muted label style, the author's words in
     body text. */
  .facts {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: baseline;
    gap: 6px 16px;
    margin: 0;
  }
  .facts dt {
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
    white-space: nowrap;
  }
  .facts dd {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--text-sm);
    line-height: 1.5;
    color: var(--fg);
    min-width: 0;
    overflow-wrap: anywhere;
  }

  /* Permissions: a quiet disclosure; a privileged line keeps its warn. */
  .perms > summary,
  .card-settings > summary {
    cursor: pointer;
    width: fit-content;
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
    border-radius: 3px;
  }
  .perms > summary,
  .card-settings > summary {
    list-style: none;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .perms > summary::-webkit-details-marker,
  .card-settings > summary::-webkit-details-marker {
    display: none;
  }
  /* The app's chevron, drawn in CSS: right when closed, down when open. */
  .perms > summary::before,
  .card-settings > summary::before {
    content: "";
    width: 4px;
    height: 4px;
    border-right: 1.5px solid currentColor;
    border-bottom: 1.5px solid currentColor;
    transform: rotate(-45deg);
    transition: transform 0.15s ease;
  }
  .perms[open] > summary::before,
  .card-settings[open] > summary::before {
    transform: rotate(45deg);
  }
  @media (prefers-reduced-motion: reduce) {
    .perms > summary::before,
    .card-settings > summary::before {
      transition: none;
    }
  }
  .perms > summary:hover,
  .card-settings > summary:hover {
    color: var(--fg);
  }
  .plines {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: var(--text-sm);
    line-height: 1.5;
    color: var(--fg);
    overflow-wrap: anywhere;
  }
  .plines .priv {
    color: var(--warn);
  }

  /* --- the agent-side plugin, compact --------------------------------------- */
  .side {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .side-head {
    display: flex;
    align-items: baseline;
    gap: 12px;
    min-width: 0;
  }
  .side-title {
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
  }
  .side-link {
    margin-left: auto;
    font-size: var(--text-xs);
    color: var(--accent-text);
    text-decoration: none;
    white-space: nowrap;
    border-radius: 3px;
  }
  .side-link:hover {
    text-decoration: underline;
  }
  .side-sum {
    font-size: var(--text-sm);
    line-height: 1.5;
    color: var(--muted);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .side-note {
    font-size: var(--text-sm);
    line-height: 1.5;
    color: var(--muted);
  }
  .arows {
    list-style: none;
    margin: 2px 0 0;
    padding: 0;
  }
  .arow {
    display: grid;
    grid-template-columns: 58px minmax(0, 1fr) auto;
    align-items: center;
    column-gap: 10px;
    min-height: 30px;
    border-top: 1px solid var(--edge);
    font-size: var(--text-sm);
  }
  /* A busy row's Stop sits left of its button: the button never moves. */
  .aact {
    display: inline-flex;
    align-items: center;
    gap: 10px;
  }
  .aname {
    font-family: var(--name-font);
    font-size: var(--text-sm);
    color: var(--fg);
  }
  .astate {
    color: var(--muted);
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .astate.good {
    color: var(--fg);
  }
  .astate.warn {
    color: var(--warn);
  }
  .opt.small {
    font-size: var(--text-xs);
    padding: 2px 10px;
  }

  /* --- a 0.2 plugin's own additions --------------------------------------- */
  .opens {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .card-section {
    border-top: 1px solid var(--edge);
    padding-top: 12px;
  }
  .card-tools {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .card-tools > h4 {
    margin: 0;
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
  }

  /* --- the meta line: version · repository · size -------------------------- */
  .meta-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 16px;
  }
  .meta {
    flex: 1 1 200px;
    min-width: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    font-size: var(--text-xs);
    line-height: 1.5;
    color: var(--muted);
  }
  .meta .part + .part::before {
    content: "·";
    display: inline-block;
    margin: 0 6px;
    color: var(--muted);
  }
  .meta .mono {
    font-family: var(--mono);
  }
  .meta a {
    color: var(--muted);
    text-decoration: none;
    border-radius: 3px;
    overflow-wrap: anywhere;
  }
  .meta a:hover {
    color: var(--accent-text);
    text-decoration: underline;
  }
  .meta-row .opt {
    margin-left: auto;
    white-space: nowrap;
  }

  /* --- an update, a fault, a hold ----------------------------------------- */
  .callout {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    padding: 8px 10px 8px 12px;
    border-radius: 8px;
    font-size: var(--text-sm);
    line-height: 1.45;
  }
  .callout .opt {
    margin-left: auto;
  }
  .callout.update {
    background: color-mix(in srgb, var(--accent) 8%, transparent);
    border: 1px solid color-mix(in srgb, var(--accent) 28%, var(--edge));
  }
  .callout.update b {
    font-family: var(--mono);
    font-weight: 600;
    font-size: 0.95em;
  }
  /* An agent-side update: the update callout's language, quieter — no
     fill, a fainter edge, muted words. */
  .callout.agent-update {
    padding: 5px 8px 5px 12px;
    color: var(--muted);
    border: 1px solid color-mix(in srgb, var(--accent) 14%, var(--edge));
  }
  .callout.agent-update b {
    font-family: var(--mono);
    font-weight: 500;
    font-size: 0.95em;
    color: var(--fg);
  }
  .callout.agent-update .aact,
  .callout.agent-update :global(.failure) {
    margin-left: auto;
  }
  .callout.fault {
    background: color-mix(in srgb, var(--err) 7%, transparent);
    border: 1px solid color-mix(in srgb, var(--err) 30%, var(--edge));
  }
  .ctext {
    display: inline-block;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .callout.fault .ctext {
    color: var(--fg);
  }
  /* The daemon's fault is a sentence fragment; the callout reads it as a
     sentence. */
  .callout.fault .ctext::first-letter {
    text-transform: uppercase;
  }
  .link {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
    text-decoration: none;
    border-radius: 3px;
  }
  .link:hover {
    text-decoration: underline;
  }
  .status {
    font-size: var(--text-xs);
    line-height: 1.45;
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .status.err,
  .err {
    color: var(--err);
  }

  /* Narrow: the summary runs under the name line at full width; the body
     uses the full width. */
  @container (max-width: 600px) {
    .head,
    .card.preview .head {
      grid-template-areas:
        "tile ident ctrl chev"
        "summary summary summary summary";
      row-gap: 6px;
    }
    .card.preview .head {
      grid-template-areas:
        "tile ident ctrl"
        "summary summary summary";
    }
    .tile {
      align-self: center;
    }
    .body {
      padding-left: 0;
    }
  }
</style>
