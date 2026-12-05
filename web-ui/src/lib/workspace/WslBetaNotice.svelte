<script lang="ts">
  /**
   * The one-time landing for someone who updated the Windows app from its
   * WSL2 beta (the shell's `wsl_beta.rs` found the beta's record). Says what
   * stayed in WSL, what to set up again, and offers to stop the old daemon,
   * on a click and behind a confirm. Local Home only; gone once dismissed.
   */
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import { dismissWslBeta, stopWslBetaDaemon, type WslBetaStatus } from "../net/native";

  interface Props {
    status: WslBetaStatus;
    /** Remote machines are saved: their line only shows then. */
    hasHosts: boolean;
    /** Settings → Agents, where each agent is installed and signed in. */
    onAgentSettings: () => void;
    /** The notice was dismissed and remembered. */
    onDismissed: () => void;
  }

  let { status, hasHosts, onAgentSettings, onDismissed }: Props = $props();

  const distro = $derived(status.distro ?? "WSL");
  /** Where the old data is, in the lede's words. */
  const where = $derived(status.registered && status.distro !== null ? status.distro : null);

  let confirming = $state(false);
  let stopping = $state(false);
  let stopError = $state<string | null>(null);
  let stopResult = $state<"stopped" | "not-running" | null>(null);
  let dismissing = $state(false);
  let dismissError = $state<string | null>(null);

  async function stop(): Promise<void> {
    if (stopping) return;
    stopping = true;
    stopError = null;
    try {
      stopResult = await stopWslBetaDaemon();
      confirming = false;
    } catch (e) {
      stopError = e instanceof Error ? e.message : String(e);
    } finally {
      stopping = false;
    }
  }

  async function dismiss(): Promise<void> {
    if (dismissing) return;
    dismissing = true;
    dismissError = null;
    try {
      await dismissWslBeta();
      onDismissed();
    } catch (e) {
      dismissError = e instanceof Error ? e.message : String(e);
    } finally {
      dismissing = false;
    }
  }
</script>

<section class="wsl-notice" aria-labelledby="wsl-notice-title">
  <div class="head">
    <svg class="mark" viewBox="0 0 16 16" width="15" height="15" aria-hidden="true">
      <rect x="2" y="2" width="5.4" height="5.4" rx="1" fill="currentColor" />
      <rect x="8.6" y="2" width="5.4" height="5.4" rx="1" fill="currentColor" />
      <rect x="2" y="8.6" width="5.4" height="5.4" rx="1" fill="currentColor" />
      <rect x="8.6" y="8.6" width="5.4" height="5.4" rx="1" fill="currentColor" />
    </svg>
    <h2 id="wsl-notice-title">Chimaera now runs natively on Windows</h2>
  </div>
  <p class="lede">
    WSL is no longer needed. The workspaces, chat history and agent sign-ins of the WSL version
    {#if where !== null}stayed in <span class="distro">{where}</span> and{/if} aren't carried over.
  </p>
  <ul class="steps">
    <li>
      <span class="what">Agents</span>
      <span class="how"
        >run from their Windows installs now.
        <button class="link" onclick={onAgentSettings}>Install and sign in under Settings → Agents</button></span
      >
    </li>
    <li>
      <span class="what">Folders</span>
      <span class="how"
        >open again with <b>Open folder</b>. A project under <code>/mnt/c/…</code> is the same folder here, at
        <code>C:\…</code>.</span
      >
    </li>
    {#if hasHosts}
      <li>
        <span class="what">Remote machines</span>
        <span class="how"
          >are still listed, and their workspaces live on them. SSH now uses Windows' own OpenSSH and your
          Windows <code>.ssh</code> folder: if your keys and config were only in WSL, copy them to
          <code>%USERPROFILE%\.ssh</code>.</span
        >
      </li>
    {/if}
    {#if status.registered && status.distro !== null}
      <li>
        <span class="what">Old chimaera</span>
        <span class="how">
          {#if stopResult === "stopped"}
            <span class="done" role="status">Stopped in {distro}.</span>
          {:else if stopResult === "not-running"}
            <span class="done" role="status">Not running in {distro}; nothing to stop.</span>
          {:else}
            may still be running inside {distro}.
            <button
              class="link"
              onclick={() => {
                stopError = null;
                confirming = true;
              }}>Stop it</button
            >
          {/if}
          <span class="aside"
            >{distro} itself stays as it is. If you no longer need it, <code>wsl --unregister {distro}</code> removes
            it, and everything in it.</span
          >
        </span>
      </li>
    {/if}
  </ul>
  <div class="foot">
    {#if dismissError !== null}<span class="err" role="alert">{dismissError}</span>{/if}
    <button class="got-it" disabled={dismissing} onclick={() => void dismiss()}>Got it</button>
  </div>
  <!-- Inside the section: Home lays out its direct children (a width cap),
       which would clip the dialog's fixed backdrop. -->
  {#if confirming}
    <ConfirmDialog
      title="Stop the old chimaera?"
      body={`Any chats and terminals still running in the WSL version end. ${distro} and its files stay as they are.`}
      confirmLabel={stopping ? "stopping…" : "stop"}
      danger
      error={stopError}
      onConfirm={() => void stop()}
      onCancel={() => {
        if (!stopping) confirming = false;
      }}
    />
  {/if}
</section>

<style>
  .wsl-notice {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px 18px 14px;
    border: 1px solid color-mix(in srgb, var(--accent) 32%, var(--edge));
    border-radius: 10px;
    background: color-mix(in srgb, var(--accent) 6%, transparent);
    font-size: var(--text-md);
    line-height: 1.5;
    color: var(--fg);
  }

  .head {
    display: flex;
    align-items: center;
    gap: 9px;
  }

  .mark {
    flex: none;
    color: var(--accent);
  }

  h2 {
    margin: 0;
    font-size: var(--text-md);
    font-weight: 600;
    letter-spacing: -0.01em;
  }

  .lede {
    margin: 0;
    color: color-mix(in srgb, var(--fg) 82%, var(--muted));
  }

  .distro {
    font-weight: 550;
    color: var(--fg);
  }

  .steps {
    margin: 2px 0 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 7px;
  }

  .steps li {
    display: grid;
    grid-template-columns: 9.5em 1fr;
    gap: 12px;
    align-items: baseline;
  }

  .what {
    font-size: var(--text-sm);
    font-weight: 550;
    color: var(--muted);
  }

  .how {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .aside {
    display: block;
    margin-top: 2px;
    font-size: var(--text-sm);
    color: var(--muted);
  }

  code {
    font-family: var(--mono);
    font-size: 0.92em;
    padding: 0 3px;
    border-radius: 3px;
    background: color-mix(in srgb, var(--fg) 7%, transparent);
  }

  .link {
    appearance: none;
    border: none;
    background: none;
    padding: 0 2px;
    margin: 0 -2px;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
    border-radius: 3px;
    text-decoration: underline;
    text-decoration-color: color-mix(in srgb, var(--accent) 45%, transparent);
    text-underline-offset: 2px;
  }

  .link:hover {
    text-decoration-color: currentColor;
  }

  .link:focus-visible,
  .got-it:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }

  .done {
    color: var(--fg);
  }

  .foot {
    display: flex;
    justify-content: flex-end;
    align-items: baseline;
    gap: 12px;
    margin-top: 2px;
  }

  .err {
    font-size: var(--text-sm);
    color: var(--err);
  }

  .got-it {
    appearance: none;
    border: 1px solid var(--edge);
    background: var(--overlay-bg);
    color: var(--fg);
    font: inherit;
    font-size: var(--text-sm);
    padding: 5px 14px;
    border-radius: 6px;
    cursor: pointer;
    transition: border-color 0.12s ease;
  }

  .got-it:hover {
    border-color: var(--accent);
  }

  .got-it:disabled {
    opacity: 0.6;
    cursor: default;
  }

  @media (max-width: 620px) {
    .steps li {
      grid-template-columns: 1fr;
      gap: 0;
    }
  }
</style>
