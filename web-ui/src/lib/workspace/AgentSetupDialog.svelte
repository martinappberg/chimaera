<script lang="ts">
  import { ApiError } from "../net/api";
  import { onMount } from "svelte";
  import { modalFocus } from "../shared/modalFocus";
  import { pageVisible } from "../shared/visibility";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { agentCatalog, agentRechecks, pollAgents, recheckAgent, versionNumber, type LaunchPick } from "./launcher";
  import { acknowledgeSetupResult, cancelAgentSetup, getAgentSetup, pendingSetupId, recoverSetupResult, startAgentSetup, type SetupDetails, type SetupRequest } from "./agentSetup";
  import { operationRunning } from "./operations";
  import AgentSignInCard from "./AgentSignInCard.svelte";

  let { request, onclose, onlaunch }: { request: SetupRequest; onclose(): void; onlaunch(pick: LaunchPick): void } = $props();
  let details = $state<SetupDetails | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let refreshError = $state<string | null>(null);
  let connected = $state(false);
  let requestId: string | null = null;
  let checking = $state(false);
  let initial = true;
  let ignoredOperationId: string | null = null;
  let disposed = false;
  const operation = $derived(details?.operation ?? null);
  const running = $derived(operationRunning(operation));
  const verified = $derived(operation?.verified ?? null);
  /** The installer finished but the login shell couldn't say where the
   *  agent is: the way on is to look again, not to install again. */
  const unchecked = $derived(operation?.phase === "failed" && verified?.state === "unchecked");
  const rechecking = $derived($agentRechecks.has(request.agent.id));
  /** A check asked for while one runs runs after it: a Check again must
   *  show the result it caused, not one fetched before. */
  let checkAgain = false;
  const agent = $derived($agentCatalog.find(a => a.id === request.agent.id) ?? request.agent);
  const verb = $derived(({ install: "Install", update: "Update", reinstall: "Reinstall" })[request.action]);
  /** What the button will do, before it runs. Only an existing copy has an
   *  account and conversations to keep. */
  const intro = $derived(({
    install: agent.installed && agent.chatSetupRequired
      ? "Install the latest version with its chat companion. Your account and conversations are kept."
      : "Install the latest official release.",
    update: "Update to the latest version. Your account and conversations are kept.",
    reinstall: "Replace Chimaera's copy with a fresh install of the latest version. Your account and conversations are kept.",
  })[request.action]);
  /** Opened from Settings over Home: there is no workspace to start a chat
   *  or terminal in, so the result offers none. */
  const canLaunch = $derived(request.workspaceId !== null);
  const title = $derived(operation?.phase === "succeeded" ? `${agent.name} ${operation.action === "update" ? "updated" : operation.action === "reinstall" ? "reinstalled" : "installed"}` : unchecked ? `Couldn't check ${agent.name}` : operation?.phase === "failed" ? `Couldn't install ${agent.name}` : operation?.phase === "cancelled" ? "Installation cancelled" : operation?.phase === "cancelling" ? "Stopping installation…" : running ? `${operation?.action === "update" ? "Updating" : operation?.action === "reinstall" ? "Reinstalling" : "Installing"} ${agent.name}…` : `${verb} ${agent.name}`);

  async function check(): Promise<void> {
    if (checking) { checkAgain = true; return; }
    checking = true;
    try {
      const next = await getAgentSetup(agent.id);
      if (disposed) return;
      if (next.operation && !operationRunning(next.operation) && (initial || next.operation.phase !== details?.operation?.phase || pendingSetupId(agent.id) === next.operation.id)) {
        // Refresh before deciding whether this is an old result: nobody polls
        // the catalog while the dialog and Settings are both closed.
        const catalog = await pollAgents(AbortSignal.timeout(15_000));
        if (disposed) return;
        if (initial && !recoverSetupResult(request, next.operation, catalog.find(a => a.id === agent.id)?.installed === true)) {
          ignoredOperationId = next.operation.id;
        }
      }
      if (next.operation?.id === ignoredOperationId && !operationRunning(next.operation)) next.operation = null;
      initial = false;
      if (next.operation?.id === requestId) requestId = null;
      details = next;
      connected = true;
      refreshError = null;
      if (next.operation && !operationRunning(next.operation)) acknowledgeSetupResult(agent.id, next.operation.id);
    } catch (e) {
      if (!disposed) {
        connected = false;
        refreshError = `Couldn't refresh setup. ${e instanceof Error ? e.message : "Check the connection."} The installer may still be running.`;
      }
    } finally {
      checking = false;
      if (checkAgain && !disposed) { checkAgain = false; void check(); }
    }
  }
  onMount(() => { void check(); return () => { disposed = true; }; });
  $effect(() => {
    if (!$pageVisible || (!running && connected)) return;
    const timer = setInterval(() => void check(), 2000);
    return () => clearInterval(timer);
  });
  async function start(): Promise<void> {
    if (busy || running || !connected || !details) return;
    busy = true; error = null;
    requestId ??= crypto.randomUUID();
    try {
      const next = await startAgentSetup({ ...request, action: operation?.action ?? request.action }, requestId);
      if (!disposed) details = { ...details, operation: next };
      requestId = null;
      void pollAgents(AbortSignal.timeout(15_000)).catch(() => {});
      if (!disposed && !operationRunning(next)) void check();
    } catch (e) {
      if (!disposed) {
        error = e instanceof Error ? e.message : "Couldn't start installation.";
        // Preserve the idempotency ID for an ambiguous reply; fetch before
        // enabling another start so reconnect cannot duplicate a running job.
        if (!(e instanceof ApiError)) connected = false;
      }
    } finally { busy = false; }
  }
  async function cancel(): Promise<void> {
    if (!operation || !details || busy) return;
    busy = true;
    try {
      details = { ...details, operation: await cancelAgentSetup(agent.id, operation.id) };
      if (!operationRunning(details.operation)) void check();
    }
    catch (e) { error = e instanceof Error ? e.message : "Couldn't stop the installer."; }
    finally { busy = false; }
  }
  /** Look for the agent again with the patient budget. A find confirms the
   *  install on the daemon; refetching the result shows it. */
  async function recheck(): Promise<void> {
    if (rechecking) return;
    error = null;
    try {
      const found = await recheckAgent(agent.id);
      if (disposed) return;
      // A find or a completed miss settles the result on the daemon (a
      // success, or missing with Retry installation); refetch to show it.
      await check();
      if (!found.installed && found.unchecked !== null) error = "Still couldn't check.";
    } catch (e) {
      if (!disposed) error = e instanceof Error ? e.message : "Couldn't check.";
    }
  }
  function launch(ui: "chat" | "term"): void {
    // Start while the request still exists: closing clears the shared store
    // and invalidates this component’s derived agent synchronously.
    onlaunch({ agent: agent.id, ui, explicit: true });
    onclose();
  }
</script>

<div class="backdrop" role="presentation" onclick={onclose} onkeydown={e => { if (e.key === "Escape") { e.stopPropagation(); onclose(); } }}>
  <div class="dialog" role="dialog" aria-modal="true" aria-labelledby="setup-title" tabindex="-1" use:modalFocus onclick={e => e.stopPropagation()} onkeydown={e => { if (e.key === "Escape") onclose(); e.stopPropagation(); }}>
    <header>
      <span class="glyph"><SessionGlyph kind="agent" agentKind={agent.id} size={25} title={agent.name} /></span>
      <h2 id="setup-title" role="status">{title}</h2>
      <button class="close" aria-label="Close setup" onclick={onclose}>×</button>
    </header>
    <div class="body">
      {#if operation?.phase === "succeeded"}
        <!-- What was checked, shown rather than claimed: the build and the
             executable new sessions will run. -->
        {#if verified?.state === "found"}
          <p class="found">{#if verified.version}<span class="version" title={verified.version}>{versionNumber(verified.version)}</span>{/if}<code>{verified.path}</code></p>
        {/if}
        {#if agent.installed && agent.signedIn === true}
          <p class="intro">{canLaunch ? "Signed in. Open chat when you're ready." : "Signed in. Open a workspace to start a chat."}</p>
        {:else if agent.installed}
          <!-- The same sign-in every surface uses; the terminal is never the way in. -->
          <div class="signin"><AgentSignInCard {agent} workspaceId={request.workspaceId} onSignedIn={() => { void pollAgents(AbortSignal.timeout(15_000)).catch(() => {}); }} /></div>
        {/if}
      {:else if running}
        <p class="intro">You can keep working. Check back in Settings → Agents.</p>
      {:else if operation}
        <p class="intro" class:error={operation.phase === "failed" && !unchecked} role="status">{operation.message}</p>
      {:else}
        <p class="intro">{intro}</p>
      {/if}
      <details class="details">
        <summary>Details</summary>
        <dl>
          <dt>Host</dt><dd>{details?.host ?? "Checking…"}</dd>
          <dt>Install location</dt><dd><code>{details?.root ?? "Checking…"}</code></dd>
          {#if agent.path}<dt>Executable for new sessions</dt><dd><code>{agent.path}</code></dd>{/if}
        </dl>
        {#if operation}
          <p class="output-label">Installer output{operation.truncated ? " · latest 64 KB" : ""}</p>
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (keyboard users must be able to scroll the bounded output region) -->
          <pre role="region" aria-label="Installer output" tabindex="0">{operation.output || (running ? "Waiting for installer output…" : "The installer produced no output.")}</pre>
        {/if}
      </details>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
      {#if refreshError}<p class="error" role="alert">{refreshError}</p>{/if}
      {#if !connected}<button class="opt-link" disabled={checking} onclick={() => void check()}>Refresh status</button>{/if}
    </div>
    <footer>
      <button class="opt" onclick={onclose}>{running ? "Keep working" : operation?.phase === "succeeded" ? "Done" : operation ? "Close" : "Cancel"}</button>
      <div class="next">
        {#if running}
          <button class="opt" disabled={busy || operation?.phase === "cancelling" || !connected} onclick={() => void cancel()}>{operation?.phase === "cancelling" ? "Stopping…" : "Cancel installation"}</button>
        {:else if operation?.phase === "succeeded"}
          {#if canLaunch && agent.installed && !agent.chatCapable}<button class="opt" onclick={() => launch("term")}>Open terminal</button>{/if}
          {#if canLaunch && agent.installed && agent.chatCapable}<button class="opt primary" onclick={() => launch("chat")}>Open chat</button>{/if}
        {:else if unchecked}
          <button class="opt primary" disabled={rechecking || !connected} onclick={() => void recheck()}>{rechecking ? "Checking…" : "Check again"}</button>
        {:else}
          <button class="opt primary" disabled={busy || !connected} onclick={() => void start()}>{busy ? "Starting…" : operation ? "Retry installation" : verb}</button>
        {/if}
      </div>
    </footer>
  </div>
</div>

<style>
  .backdrop { position:fixed; inset:0; z-index:1500; background:var(--scrim); display:grid; place-items:center; padding:24px; }
  .dialog { width:min(480px, 100%); max-height:calc(100vh - 48px); overflow:auto; background:var(--bg); color:var(--fg); border:1px solid var(--edge); border-radius:16px; box-shadow:0 24px 80px var(--scrim); }
  header { display:flex; align-items:center; gap:12px; padding:24px 24px 0; }
  .glyph { color:var(--accent); display:flex; }
  h2 { font-size:18px; line-height:1.3; margin:0; font-weight:600; letter-spacing:-.025em; }
  .close { margin-left:auto; align-self:flex-start; background:none; border:0; color:var(--muted); font-size:24px; cursor:pointer; }
  .body { padding:20px 24px; }
  .intro { color:var(--muted); font-size:13px; line-height:1.6; margin:0 0 16px; }
  .found { display:flex; align-items:baseline; gap:8px; flex-wrap:wrap; margin:0 0 16px; font-size:13px; }
  .found .version { font:12px var(--mono); color:var(--fg); }
  .found code { color:var(--muted); }
  .signin { margin:0 0 16px; }
  code { overflow-wrap:anywhere; color:var(--fg); font-size:11px; }
  .details { color:var(--muted); font-size:12px; }
  summary { cursor:pointer; width:fit-content; }
  dl { margin:16px 0; font-size:11px; line-height:1.6; }
  dt { margin-top:10px; } dd { margin:2px 0 0; overflow-wrap:anywhere; color:var(--fg); }
  .output-label { font-size:11px; margin:12px 0 6px; }
  pre { margin:0; padding:12px; max-height:220px; overflow:auto; white-space:pre-wrap; overflow-wrap:anywhere; background:var(--rail-bg); border-radius:7px; font-size:11px; line-height:1.6; }
  .error { color:var(--err); font-size:12px; line-height:1.6; }
  footer { display:flex; justify-content:space-between; flex-wrap:wrap; gap:10px; padding:16px 24px; border-top:1px solid var(--edge); }
  .next { display:flex; gap:8px; flex-wrap:wrap; }
  /* Buttons are the app's shared .opt / .opt.primary / .opt-link recipes (app.css). */
  @media(max-width:520px) { .backdrop { padding:10px; } header { padding:16px 16px 0; } .body { padding:16px; } footer { padding:14px 16px; } }
</style>
