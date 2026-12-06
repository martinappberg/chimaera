<script lang="ts">
  // The one sign-in flow, wherever an agent turns out to be signed out: a
  // Settings → Agents card, a chat that could not start. The daemon runs the
  // CLI's own login; this card shows the page it printed (and a device code),
  // takes a pasted code back, and reports what the CLI's status command said
  // — never a success of its own.
  import { onMount } from "svelte";
  import { pageVisible } from "../shared/visibility";
  import { openInSystemBrowser } from "../shared/urlOpen";
  import { copyText } from "../shared/clipboard";
  import { resolvedTheme } from "../settings/store.svelte";
  import { ApiError } from "../net/api";
  import type { AgentInfo } from "./launcher";
  import { attemptLanded, attemptShown, cancelSignIn, getSignIn, historyAttempt, sendSignInCode, startSignIn, type SignInProgress, type SignInStatus } from "./agentSignIn";
  import { operationRunning } from "./operations";

  interface Props {
    agent: AgentInfo;
    /** The workspace the login runs in (the CLI's cwd and prelude). Null
     *  (Settings over Home): the daemon serving this page signs in on its
     *  own host, from the home folder. */
    workspaceId: string | null;
    /** The chat this card sits in: the daemon relaunches it in place once
     *  the login lands. */
    sessionId?: string | null;
    /** Start the login at once (the user already clicked Sign in elsewhere). */
    autostart?: boolean;
    /** Framed as a card of its own (a chat's empty state) or inline under a
     *  row that already names the agent (Settings). */
    framed?: boolean;
    /** The CLI confirmed the login. */
    onSignedIn?: () => void;
    /** The user is done here without signing in. */
    onDismiss?: () => void;
  }
  let { agent, workspaceId, sessionId = null, autostart = false, framed = false, onSignedIn, onDismiss }: Props = $props();

  let status = $state<SignInStatus | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let code = $state("");
  let copied = $state<"url" | "code" | null>(null);
  let requestId: string | null = null;
  let checking = $state(false);
  let disposed = false;
  let announced: string | null = null;
  /** The finished attempt the agent already had when this card first read
   *  it (`undefined` until that read): history, not this card's state, and
   *  never this card's success. Everything after it is shown. */
  let history = $state<string | null | undefined>(undefined);

  const operation = $derived<SignInProgress | null>(
    history !== undefined && status?.operation && attemptShown(history, status.operation) ? status.operation : null,
  );
  const running = $derived(operationRunning(operation));
  /** Signed in, and this CLI's login can't replace the account (its
   *  headless login only finds the existing one): nothing to start. */
  const noSecondSignIn = $derived(agent.signedIn === true && agent.signIn?.relogin === false);
  const pageHost = $derived.by(() => {
    try { return operation?.url ? new URL(operation.url).hostname : null; } catch { return null; }
  });

  /** Tell the host once per landed sign-in (its own, or one finished
   *  elsewhere since this card opened). */
  function announce(op: SignInProgress | null): void {
    if (history === undefined || op === null || !attemptLanded(history, op) || announced === op.id) return;
    announced = op.id;
    onSignedIn?.();
  }

  async function check(fresh = false): Promise<void> {
    if (checking || disposed) return;
    checking = true;
    try {
      const next = await getSignIn(agent.id, fresh);
      if (disposed) return;
      if (history === undefined) history = historyAttempt(next.operation);
      status = next;
      if (next.operation?.id === requestId) requestId = null;
      announce(next.operation);
    } catch (e) {
      if (!disposed) error = e instanceof Error ? e.message : "Couldn't check the sign-in.";
    } finally { checking = false; }
  }
  onMount(() => {
    // Asked to start (a chat's /login): a login already running is joined
    // through the daemon, which then knows this chat waits on it too.
    void check().then(() => { if (autostart && !noSecondSignIn) void start(true); });
    return () => { disposed = true; };
  });
  // Only a sign-in in progress needs the daemon again, and only while someone
  // can see it: a hidden window stops asking.
  $effect(() => {
    if (!$pageVisible || !running) return;
    const timer = setInterval(() => void check(), 1500);
    return () => clearInterval(timer);
  });

  async function start(join = false): Promise<void> {
    if (disposed || busy || (running && !join)) return;
    busy = true; error = null; code = "";
    requestId ??= crypto.randomUUID();
    try {
      const next = await startSignIn(agent.id, workspaceId, requestId, resolvedTheme(), sessionId);
      if (disposed) return;
      // The first read failed: what is there now is this card's to show.
      if (history === undefined) history = null;
      status = status ? { ...status, operation: next } : null;
      if (!status) await check();
      requestId = null;
      // A retried request can answer with its attempt already landed.
      announce(next);
    } catch (e) {
      if (!disposed) {
        error = e instanceof Error ? e.message : "Couldn't start the sign-in.";
        // A refused request is settled; a lost one keeps its id so a retry joins it.
        if (e instanceof ApiError) requestId = null;
      }
    } finally { busy = false; }
  }
  async function cancel(): Promise<void> {
    if (!operation || busy) return;
    busy = true;
    try { status = status ? { ...status, operation: await cancelSignIn(agent.id, operation.id) } : status; }
    catch (e) { error = e instanceof Error ? e.message : "Couldn't stop the sign-in."; }
    finally { busy = false; }
  }
  async function submitCode(): Promise<void> {
    const trimmed = code.trim();
    if (!operation || busy || trimmed === "") return;
    busy = true; error = null;
    try {
      status = status ? { ...status, operation: await sendSignInCode(agent.id, operation.id, trimmed) } : status;
      code = "";
    } catch (e) { error = e instanceof Error ? e.message : "Couldn't send the code."; }
    finally { busy = false; }
  }
  async function copy(what: "url" | "code"): Promise<void> {
    const text = what === "url" ? operation?.url : operation?.code;
    if (!text) return;
    if (await copyText(text)) {
      copied = what;
      setTimeout(() => { if (copied === what) copied = null; }, 1200);
    }
  }
</script>

<div class="signin" class:framed class:pinned-card={framed} role="group" aria-label="Sign in to {agent.name}">
  {#if operation?.phase === "succeeded"}
    <p class="line ok" role="status">Signed in to {agent.name}.</p>
  {:else if running}
    <p class="line" role="status">
      {#if operation?.url}
        {`Finish signing in at ${pageHost ?? "the page"}.`}
      {:else}
        {operation?.message ?? "Starting the sign-in…"}
      {/if}
    </p>
    {#if operation?.url}
      <div class="actions">
        <button class="opt primary" onclick={() => openInSystemBrowser(operation!.url!)}>Open ↗</button>
        <button class="opt-link" onclick={() => void copy("url")}>{copied === "url" ? "Copied" : "Copy link"}</button>
      </div>
      {#if operation.code}
        <!-- A device-code flow: the page asks for this. Large and copyable;
             the user types it on another device as often as here. -->
        <button class="code" title="Copy the code" onclick={() => void copy("code")}>
          <span class="digits">{operation.code}</span>
          <span class="hint">{copied === "code" ? "copied" : "enter this code on the page"}</span>
        </button>
      {/if}
      {#if operation.accepts_code}
        <!-- The page shows a code to bring back (Claude, Antigravity). -->
        <form class="paste" onsubmit={(e) => { e.preventDefault(); void submitCode(); }}>
          <input bind:value={code} placeholder="Paste the code the page shows" spellcheck="false" autocomplete="off" disabled={busy} aria-label="Code from the sign-in page" />
          <button class="opt" type="submit" disabled={busy || code.trim() === ""}>Continue</button>
        </form>
      {/if}
    {/if}
    {#if operation?.printed}
      <!-- The CLI's own words. Open when its page isn't one the daemon
           knows for this agent: whatever it asked for is right here. -->
      <details class="printed" open={!operation.url}>
        <summary>{operation.url ? `What ${status?.command ?? agent.name} printed` : `${agent.name} printed this — no sign-in page recognized yet`}</summary>
        <pre>{operation.printed}</pre>
      </details>
    {/if}
    <div class="actions">
      <button class="opt-link quiet" disabled={busy || operation?.phase === "cancelling"} onclick={() => void cancel()}>{operation?.phase === "cancelling" ? "Stopping…" : "Cancel"}</button>
    </div>
  {:else}
    <p class="line" class:failure={operation?.phase === "failed"} role="status">
      {#if operation?.phase === "failed" || operation?.phase === "cancelled"}
        {operation.message}
      {:else if noSecondSignIn}
        {agent.name} is signed in on this host.
      {:else if agent.signedIn === true}
        {agent.name} is signed in on this host. Sign in again to switch accounts or refresh the login.
      {:else if agent.signedIn === null}
        {agent.name}'s sign-in couldn't be checked. Sign in here, or carry on if you already have.
      {:else}
        {agent.name} isn't signed in on this host.
      {/if}
    </p>
    <div class="actions">
      {#if !noSecondSignIn}
        <button class="opt primary" disabled={busy || !status} onclick={() => void start()}>
          {busy ? "Starting…" : operation ? "Try again" : agent.signedIn === true ? "Sign in again" : "Sign in"}
        </button>
      {/if}
      <!-- A login done elsewhere (a terminal, another window): ask the CLI again. -->
      <button class="opt-link quiet" disabled={checking} onclick={() => void check(true)}>Check again</button>
      {#if onDismiss}<button class="opt-link quiet" onclick={onDismiss}>Not now</button>{/if}
    </div>
  {/if}
  {#if error}<p class="line failure" role="alert">{error}</p>{/if}
</div>

<style>
  .signin { display: flex; flex-direction: column; gap: 10px; font-size: var(--text-sm); color: var(--fg); min-width: 0; }
  /* Frame, radius and fill come from the shared `.pinned-card` (app.css);
     a card that replaces a startup error should not animate in. */
  .signin.framed { width: min(420px, 100%); margin: 0 auto; padding: 18px 20px; text-align: left; animation: none; }
  .line { margin: 0; line-height: 1.5; color: var(--muted); overflow-wrap: anywhere; }
  .line.ok { color: var(--fg); }
  .line.failure { color: var(--err); }
  .actions { display: flex; align-items: center; gap: 14px; flex-wrap: wrap; }
  /* Buttons are the shared `.opt` / `.opt.primary` / `.opt-link` (app.css). */
  .code { font: inherit; cursor: pointer; display: flex; flex-direction: column; align-items: flex-start; gap: 2px; width: fit-content; padding: 8px 14px; border: 1px dashed color-mix(in srgb, var(--fg) 25%, transparent); border-radius: 8px; background: none; color: var(--fg); text-align: left; }
  .code:hover { border-color: var(--accent); }
  .digits { font: 600 20px/1.2 var(--mono); letter-spacing: .14em; }
  .hint { font-size: var(--text-xs); color: var(--muted); }
  .paste { display: flex; gap: 8px; align-items: center; }
  .paste input { flex: 1; min-width: 0; box-sizing: border-box; border: 1px solid var(--edge); background: var(--term-bg); color: var(--fg); border-radius: 6px; padding: 6px 9px; font: var(--text-sm) var(--mono); }
  .paste input:focus { outline: 2px solid var(--focus-ring); outline-offset: 1px; }
  button:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 1px; }
  .printed summary { cursor: pointer; font-size: var(--text-xs); color: var(--muted); }
  .printed pre { margin: 6px 0 0; max-height: 160px; overflow: auto; padding: 8px 10px; border: 1px solid var(--edge); border-radius: 6px; background: var(--term-bg); color: var(--fg); font: var(--text-xs)/1.45 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
</style>
