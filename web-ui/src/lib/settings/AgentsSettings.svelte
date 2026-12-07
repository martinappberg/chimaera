<script lang="ts">
  import { untrack } from "svelte";
  import { getActiveWorkspaceId } from "../net/api";
  import { pageVisible } from "../shared/visibility";
  import { openInSystemBrowser } from "../shared/urlOpen";
  import {
    agentCatalog, agentRechecks, listAgents, pollAgents, recheckAgent, uninstallAgent,
    versionNumber, watchCatalogOnFocus, type AgentInfo,
  } from "../workspace/launcher";
  import { openAgentSetup, type SetupAction } from "../workspace/agentSetup";
  import { needsSignIn } from "../workspace/agentSignIn";
  import AgentSignInCard from "../workspace/AgentSignInCard.svelte";
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { flushSettings, getSetting, setSetting, settingsSaveRejection } from "./store.svelte";
  import { agentUpdateStatus } from "./agentStatus";
  import UsageBars from "../shared/UsageBars.svelte";
  import { USAGE_AGENTS, getAgentUsage, type AgentUsage } from "./agentUsage";
  import Badge from "../shared/ui/Badge.svelte";
  import type { Tone } from "../shared/ui/tone";
  import {
    agentSandbox, loadAgentSandbox, sandboxFor, setupRunning, SANDBOX_STATE_LABEL,
    type AgentSandbox, type SandboxState,
  } from "../workspace/agentSandbox";
  import SandboxSetupConfirm from "../workspace/SandboxSetupConfirm.svelte";

  let { visible = true }: { visible?: boolean } = $props();
  type AgentPathKey = "agents.claude.path" | "agents.codex.path" | "agents.agy.path" | "agents.grok.path" | "agents.cursor.path" | "agents.agy.chatPath";
  // Only built-ins own schema keys. Extension identities must never be
  // coerced into settings belonging to an unrelated built-in agent.
  const pathKeys: Partial<Record<string, AgentPathKey>> = {
    claude: "agents.claude.path", codex: "agents.codex.path",
    agy: "agents.agy.path", grok: "agents.grok.path", cursor: "agents.cursor.path",
  };
  const pathKey = (id: string): AgentPathKey | undefined => pathKeys[id];
  /** Null over Home. Agents are per host and the host is the daemon serving
   *  this page, so install and sign-in work without a workspace; one that is
   *  open still lends a sign-in its folder and prelude. */
  const wsId = getActiveWorkspaceId();
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  let inputs = $state<Partial<Record<AgentPathKey, string>>>({});
  let baseline: Partial<Record<AgentPathKey, string>> = {};
  let saving = $state<Record<string, boolean>>({});
  let rowError = $state<Record<string, string | null>>({});
  let messages = $state<Record<string, string | null>>({});
  let uninstallAsk = $state<AgentInfo | null>(null);
  /** Agents whose sign-in card is open under their row (a click, or a
   *  sign-in already running on the daemon). */
  let signingIn = $state<Record<string, boolean>>({});
  /** Agents whose retry couldn't check either (said only while the card
   *  still reads so). */
  let stillUnchecked = $state<Record<string, boolean>>({});
  let uninstallError = $state<string | null>(null);
  let removing = $state(false);
  /** Each account's plan usage, read live from its CLI when its section is
   *  first opened (collapsed by default — a look, not a dashboard), and on
   *  Refresh. */
  let usage = $state<Record<string, AgentUsage>>({});
  let usageReading = $state<Record<string, boolean>>({});
  let usageNow = $state(Date.now());
  /** The agent whose sandbox setup is being asked about. */
  let sandboxAsk = $state<{ row: AgentSandbox; name: string } | null>(null);
  const SANDBOX_TONE: Record<SandboxState, Tone> = {
    on: "good", not_set_up: "warn", unavailable: "neutral", not_offered: "neutral", unknown: "neutral",
  };
  const showsUsage = (a: AgentInfo) => USAGE_AGENTS.has(a.id) && a.installed && !needsSignIn(a);

  async function readUsage(id: string, refresh = false): Promise<void> {
    if (usageReading[id]) return;
    usageReading[id] = true;
    try {
      usage[id] = await getAgentUsage(id, refresh);
    } catch (e) {
      usage[id] = { rows: [], limitReached: false, checkedAtMs: Date.now(), error: e instanceof Error ? e.message : "Couldn't read usage" };
    } finally {
      usageReading[id] = false;
      usageNow = Date.now();
    }
  }

  function syncInputs(list: AgentInfo[]): void {
    const next = { ...inputs };
    const keys = [...list.flatMap(a => pathKey(a.id) ? [pathKey(a.id)!] : []), "agents.agy.chatPath" as const];
    for (const key of keys) {
      const value = getSetting(key);
      // Re-checking or saving another row must preserve an unfinished edit.
      if (next[key] === undefined || next[key] === baseline[key]) next[key] = value;
      baseline[key] = value;
    }
    inputs = next;
  }

  async function load(check = false): Promise<void> {
    loading = true;
    loadError = null;
    // Windows only reports anything; Check asks Codex again.
    void loadAgentSandbox(check);
    try {
      let list = await listAgents(true, check);
      // A fast installer can finish during the initial executable probes.
      // Reconcile once after that result so a reload cannot retain stale
      // “needs setup” rows after successful installation.
      if (list.some(a => a.setup && !a.setup.running)) list = await pollAgents();
      syncInputs(list);
    }
    catch (e) { loadError = e instanceof Error ? e.message : "Couldn't load agents"; }
    finally { loading = false; }
  }
  $effect(() => {
    if (visible && $pageVisible) untrack(() => { void load(); });
  });
  // A window that only lost focus never goes hidden on Windows, so the effect
  // above misses an agent installed in another terminal meanwhile. The store
  // re-reads the catalog on focus; the cards render it, and the path inputs
  // are left alone (syncInputs runs only from load()).
  $effect(() => {
    if (visible) return watchCatalogOnFocus();
  });

  async function save(a: AgentInfo): Promise<void> {
    const key = pathKey(a.id);
    if (saving[a.id] || key === undefined) return;
    saving[a.id] = true;
    rowError[a.id] = null;
    try {
      const keys = a.id === "agy" ? [key, "agents.agy.chatPath" as const] : [key];
      for (const key of keys) {
        const value = (inputs[key] ?? "").trim();
        setSetting(key, value);
        inputs[key] = baseline[key] = value;
      }
      // false = the daemon refused or never got the write; load() would then
      // show the old path as if it had been saved.
      if (!(await flushSettings())) throw new Error(settingsSaveRejection() || "Couldn't save");
      await load();
    } catch (e) { rowError[a.id] = e instanceof Error ? e.message : "Couldn't save"; }
    finally { saving[a.id] = false; }
  }

  /** Retry a check the login shell couldn't finish; a second miss says so. */
  async function recheck(a: AgentInfo): Promise<void> {
    rowError[a.id] = null;
    stillUnchecked[a.id] = false;
    try {
      const found = await recheckAgent(a.id);
      stillUnchecked[a.id] = found.unchecked !== null;
    } catch (e) { rowError[a.id] = e instanceof Error ? e.message : "Couldn't check"; }
  }

  function install(a: AgentInfo, action: SetupAction = "install", showResult = false): void {
    openAgentSetup(a, wsId, action, showResult);
  }

  $effect(() => {
    if (!visible || !$pageVisible || !$agentCatalog.some(a => a.setup?.running || a.signIn?.operation?.running)) return;
    let pending = false;
    const timer = setInterval(async () => {
      if (pending) return;
      pending = true;
      try { await pollAgents(AbortSignal.timeout(15_000)); } catch { /* Next visible tick retries. */ }
      finally { pending = false; }
    }, 3000);
    return () => clearInterval(timer);
  });

  // A sandbox setup waits on the administrator prompt: follow it while
  // shown. The daemon keeps Codex's answer, so these reads spawn nothing
  // until the setup ends.
  $effect(() => {
    if (!visible || !$pageVisible || !setupRunning($agentSandbox)) return;
    const timer = setInterval(() => void loadAgentSandbox(), 2000);
    return () => clearInterval(timer);
  });

  async function uninstall(a: AgentInfo): Promise<void> {
    if (removing) return;
    removing = true;
    uninstallError = null;
    try {
      await uninstallAgent(a.id);
      uninstallAsk = null;
      messages[a.id] = null;
      await load();
    } catch (e) { uninstallError = e instanceof Error ? e.message : "Couldn't uninstall"; }
    finally { removing = false; }
  }
</script>

<section class="agents">
  <div class="cat-row">
    <h2>Agents</h2>
    <button class="link" disabled={loading} onclick={() => void load(true)}>{loading ? "Checking…" : "Check for updates"}</button>
  </div>
  <p class="intro">Uses each agent’s account, provider, and configuration on this host.</p>
  {#if loadError}<p class="err" role="alert">{loadError}</p>{/if}
  <div class="cards">
    {#each $agentCatalog as a (a.id)}
      {@const status = agentUpdateStatus(a)}
      {@const busy = a.setup?.running}
      {@const key = pathKey(a.id)}
      <article>
        <div class="main">
          <span class="glyph"><SessionGlyph kind="agent" agentKind={a.id} size={20} title={a.name} /></span>
          <div class="text">
            <div class="head"><h3>{a.name}</h3>{#if a.version}<span class="version" title={a.version}>{versionNumber(a.version)}</span>{/if}</div>
            <p class="state">{!a.installed ? (a.unchecked !== null ? "Couldn't check" : "Not installed") : a.outdated ? "Needs an update" : a.chatSetupRequired ? "Installed · Chat companion missing" : needsSignIn(a) ? "Installed · Not signed in" : a.chatCapable ? "Installed · Supports chat and terminal" : "Installed · Terminal only"}</p>
            {#if a.installed}<p class="detail" title={a.latestError ?? undefined}>{a.managed ? "Managed by Chimaera" : "Your installation"}{#if status.text} · {status.text}{/if}</p>
            {#if a.prerequisite}{@const need = a.prerequisite}<p class="detail prerequisite">{need.text}{#if need.command}{" "}Install it with <code class="cmd">{need.command}</code>, or{/if} <button class="link" onclick={() => openInSystemBrowser(need.url)}>{need.label} ↗</button></p>{/if}
            {@const sb = sandboxFor($agentSandbox, a.id)}
            {#if sb}
              <div class="sandbox">
                <div class="sb-text">
                  <p class="sb-head"><span class="sb-name">Windows sandbox</span> <Badge text={sb.setup?.running ? "Setting up…" : SANDBOX_STATE_LABEL[sb.state]} tone={sb.setup?.running ? "accent" : sb.warning ? "warn" : SANDBOX_TONE[sb.state]} /></p>
                  <p class="detail">{sb.text}</p>
                  {#if sb.warning}<p class="detail sb-warn">{sb.warning}</p>{/if}
                  {#if sb.setup?.running}<p class="detail" role="status">Waiting for {a.name}'s setup. If Windows asks for administrator permission, answer it on this computer.</p>
                  {:else if sb.setup?.error}<p class="err" role="alert">Setup didn't finish: {sb.setup.error}</p>{/if}
                </div>
                {#if sb.setup && !sb.setup.running}
                  <div class="sb-actions">
                    <button class="btn" class:primary={sb.state === "not_set_up"} onclick={() => { sandboxAsk = { row: sb, name: a.name }; }}>{sb.state === "on" ? "Set up default sandbox" : "Set up"}</button>
                    {#if sb.setup.admin}<span class="sb-admin">Needs administrator</span>{/if}
                  </div>
                {/if}
              </div>
            {/if}
            {:else if a.unchecked !== null}<p class="detail">{a.unchecked}</p>
              {#if stillUnchecked[a.id] && !$agentRechecks.has(a.id)}<p class="detail" role="status">Still couldn't check.</p>{/if}{/if}
          </div>
          <div class="actions">
            {#if a.setup?.running}<button class="btn" onclick={() => install(a, "install", true)}>View progress</button>
            {:else if !a.installed && a.unchecked !== null}
              <!-- It may well be installed: look again, never install over it. -->
              <button class="btn primary" disabled={$agentRechecks.has(a.id)} onclick={() => void recheck(a)}>{$agentRechecks.has(a.id) ? "Checking…" : "Retry"}</button>
            {:else if (!a.installed || a.chatSetupRequired) && a.managedInstall}
              <button class="btn primary" onclick={() => void install(a)}>{a.chatSetupRequired ? "Set up chat" : "Install"}</button>
            {:else if a.managed && (a.updateAvailable || a.outdated)}
              <button class="btn primary" onclick={() => void install(a, "update")}>Update</button>
            {:else if (!a.installed || a.updateAvailable || a.outdated) && a.installUrl}
              <button class="link" onclick={() => openInSystemBrowser(a.installUrl!)}>{a.installed ? "Update instructions ↗" : "Install instructions ↗"}</button>
            {/if}
            <!-- Sign-in is its own need, beside an update or a missing chat
                 companion rather than behind them. -->
            {#if a.installed && needsSignIn(a) && !busy && !signingIn[a.id] && !a.signIn?.operation?.running}
              <button class="btn primary" onclick={() => { signingIn[a.id] = true; }}>Sign in</button>
            {/if}
          </div>
        </div>
        {#if a.installed && (signingIn[a.id] || a.signIn?.operation?.running)}
          <!-- The same card a chat shows; here under the row that names the agent. -->
          <div class="signin-slot">
            <AgentSignInCard agent={a} workspaceId={wsId} autostart={signingIn[a.id] === true && !a.signIn?.operation?.running} onSignedIn={() => { signingIn[a.id] = false; void load(); }} onDismiss={() => { signingIn[a.id] = false; }} />
          </div>
        {/if}
        {#if a.setup && !busy}<button class="link setup-result" onclick={() => install(a, "install", true)}>{a.setup.phase === "failed" ? "Setup needs attention — view result" : a.setup.phase === "cancelled" ? "Installation cancelled — view result" : "View installation result"}</button>{/if}
        {#if messages[a.id]}<p class="notice" role="status">{messages[a.id]}</p>{/if}
        {#if rowError[a.id]}<p class="err" role="alert">{rowError[a.id]}</p>{/if}
        {#if showsUsage(a)}
          {@const u = usage[a.id]}
          <details
            class="usage"
            ontoggle={(e) => {
              if ((e.currentTarget as HTMLDetailsElement).open && usage[a.id] === undefined) void readUsage(a.id);
            }}
          >
            <summary>Plan usage</summary>
            <div class="usage-body">
              {#if u === undefined}
                <p class="detail">Reading…</p>
              {:else if u.error !== null}
                <p class="detail" title={u.error}>Couldn't read usage from {a.name}.</p>
              {:else if u.rows.length === 0}
                <p class="detail">No plan limits reported for this account.</p>
              {:else}
                <UsageBars rows={u.rows} now={usageNow} refused={u.limitReached} />
              {/if}
              {#if u !== undefined}
                <button class="link refresh" disabled={usageReading[a.id]} onclick={() => void readUsage(a.id, true)}>{usageReading[a.id] ? "Checking…" : "Refresh"}</button>
              {/if}
            </div>
          </details>
        {/if}
        {#if key !== undefined || a.managed}
        <details>
          <summary>Advanced</summary>
          <div class="advanced">
            {#if a.path}<p class="detail">Using <code>{a.path}</code></p>{/if}
            {#if key !== undefined}
            <label>Custom executable
              <input bind:value={inputs[key]} placeholder="Automatic" spellcheck="false" disabled={saving[a.id]} onkeydown={e => { if (e.key === "Enter") void save(a); }} />
            </label>
            {/if}
            {#if a.id === "agy"}
              <label>Custom chat executable
                <input bind:value={inputs["agents.agy.chatPath"]} placeholder="Automatic" spellcheck="false" disabled={saving[a.id]} />
              </label>
              <p class="detail">Chat runs through agy itself (<code>agy acp</code>, agy 1.5.15 and newer). Set this only to chat through another agy or Google's separate chat server.</p>
            {/if}
            <div class="advanced-actions">
              {#if key !== undefined}<button class="btn" disabled={saving[a.id] || ((inputs[key] ?? "") === getSetting(key) && (a.id !== "agy" || (inputs["agents.agy.chatPath"] ?? "") === getSetting("agents.agy.chatPath")))} onclick={() => void save(a)}>{saving[a.id] ? "Saving…" : "Save"}</button>{/if}
              {#if a.managed}
                <button class="link" disabled={busy} onclick={() => void install(a, "reinstall")}>Reinstall</button>
                <button class="link danger" disabled={busy || removing} onclick={() => { uninstallError = null; uninstallAsk = a; }}>Uninstall</button>
              {/if}
            </div>
          </div>
        </details>
        {/if}
      </article>
    {/each}
  </div>
</section>

{#if uninstallAsk !== null}
  {@const a = uninstallAsk}
  <ConfirmDialog title="Uninstall {a.name}?" body="This removes Chimaera's copy. Your other installations and conversations are kept." confirmLabel={removing ? "Uninstalling…" : "Uninstall"} danger enterConfirms error={uninstallError} onConfirm={() => void uninstall(a)} onCancel={() => { if (!removing) uninstallAsk = null; }} />
{/if}

{#if sandboxAsk}
  <SandboxSetupConfirm row={sandboxAsk.row} name={sandboxAsk.name} onClose={() => { sandboxAsk = null; }} />
{/if}

<style>
  .sandbox { display:flex; gap:12px; align-items:flex-start; flex-wrap:wrap; margin-top:10px; padding-top:9px; border-top:1px dashed color-mix(in srgb,var(--edge) 80%,transparent); }
  .sb-text { flex:1; min-width:200px; }
  .sb-head { display:flex; align-items:center; gap:7px; margin:0; font-size:var(--text-xs); }
  .sb-name { color:var(--fg); font-weight:550; }
  .sb-warn { color:var(--warn); }
  .sb-actions { display:flex; flex-direction:column; align-items:flex-end; gap:4px; }
  .sb-admin { font-size:var(--text-xs); color:var(--muted); white-space:nowrap; }
  .setup-result { margin:4px 14px 12px; }
  .signin-slot { margin:12px 0 2px 32px; }
  .usage-body { margin-top:10px; max-width:440px; display:flex; flex-direction:column; gap:8px; }
  .refresh { align-self:flex-start; }
  .cat-row { display:flex; align-items:center; justify-content:space-between; gap:12px; margin:30px 14px 6px; }
  h2 { margin:0; font-size:var(--text-lg); font-weight:600; color:var(--fg); }
  .intro { margin:0 14px 14px; font-size:var(--text-sm); color:var(--muted); line-height:1.5; }
  .cards { margin:0 14px 12px; border:1px solid var(--edge); border-radius:10px; overflow:hidden; }
  article { padding:16px; background:color-mix(in srgb,var(--fg) 2%,transparent); }
  article + article { border-top:1px solid var(--edge); }
  .main { display:flex; align-items:center; gap:12px; flex-wrap:wrap; }
  .glyph { color:var(--muted); align-self:flex-start; margin-top:3px; }
  .text { flex:1; min-width:170px; }
  .head { display:flex; gap:8px; align-items:baseline; flex-wrap:wrap; }
  h3 { margin:0; font-size:var(--text-md); font-weight:550; }
  .version { font:var(--text-xs) var(--mono); color:var(--muted); }
  p { margin:3px 0 0; }
  .state { font-size:var(--text-sm); }
  .detail,.notice { font-size:var(--text-xs); color:var(--muted); line-height:1.5; overflow-wrap:anywhere; }
  .notice { margin-top:8px; }
  button { font:inherit; font-size:var(--text-xs); cursor:pointer; }
  button:disabled { opacity:.5; cursor:default; }
  .cmd { font-family:var(--mono); user-select:all; white-space:nowrap; color:var(--fg); }
  .link { border:0; padding:3px 0; background:none; color:var(--accent); }
  .link:hover:not(:disabled) { text-decoration:underline; }
  .btn { border:1px solid var(--edge); border-radius:6px; padding:6px 12px; background:var(--term-bg); color:var(--fg); }
  .primary { border-color:color-mix(in srgb,var(--accent) 45%,var(--edge)); color:var(--accent); }
  .btn:hover:not(:disabled) { background:color-mix(in srgb,var(--accent) 8%,transparent); }
  details { margin-top:10px; }
  summary { width:fit-content; cursor:pointer; font-size:var(--text-xs); color:var(--muted); }
  .advanced { display:flex; flex-direction:column; gap:10px; margin-top:12px; }
  label { display:flex; flex-direction:column; gap:5px; font-size:var(--text-xs); color:var(--muted); }
  input { width:100%; box-sizing:border-box; border:1px solid var(--edge); background:var(--term-bg); color:var(--fg); border-radius:6px; padding:7px 9px; font:var(--text-xs) var(--mono); }
  .advanced-actions { display:flex; gap:16px; align-items:center; }
  .danger,.err { color:var(--err); }
  .err { font-size:var(--text-sm); margin:8px 0; overflow-wrap:anywhere; }
  code { font:var(--text-xs) var(--mono); }
</style>
