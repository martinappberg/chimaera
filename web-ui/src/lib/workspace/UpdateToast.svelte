<!--
  The update toast: one small, dismissible card, bottom-right, shown when
  `currentNotice` has something worth saying. One primary action per offer
  kind — the full app+daemon chain (native), a daemon-only restart (skew),
  a new job for a cluster job window (its daemon is the job's), or a
  pointer at the release (browser windows, which cannot apply updates
  themselves). The copy states consequences plainly: layouts and sessions
  come back (ledger + handoff + window registry), running terminal programs
  restart. "later" snoozes until tomorrow; "skip" mutes that version.

  An explicit check answers here too: "checking…", then an offer, "you're
  up to date" (which fades on its own), or "couldn't check" with the reason
  and a retry — never silence, which is what made the old flow unclear.

  Capability note: this UI is embedded in — and served by — the daemon it
  talks to, so a toast can never over-promise resurrection: if the daemon
  were too old to have the session ledger, it would be serving a UI too old
  to have this toast.
-->
<script lang="ts">
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import type { UpdateNotice } from "./update.svelte";
  import {
    checkForUpdates,
    dismissAnswer,
    snoozeUpdate,
    skipUpdateVersion,
    updateInJob,
    updateState,
  } from "./update.svelte";
  import { isRemoteHost } from "../net/api";
  import { beginUpdate, connectHost, updateLocalDaemon } from "../net/native";
  import { openInSystemBrowser } from "../shared/urlOpen";

  let { notice }: { notice: UpdateNotice } = $props();

  /** "You're up to date" needs no action; it fades unless hovered. */
  const ANSWER_MS = 6000;

  let busy = $state(false);
  let error = $state<string | null>(null);
  let hovered = $state(false);
  /** A job window's new job is in the queue: nothing left to click — the
   *  window moves over when it starts. */
  let queued = $state(false);
  /** A job window's workspace reopened on this build: the window re-homes
   *  onto it by itself; a second click would restart it again. */
  let restarted = $state(false);
  /** A job window from an older build (no workspace id) can't update in its
   *  job; it continues in a new one. */
  const newJob = $derived(notice.kind === "daemon-job" && notice.job.cws === null);

  const isAnswer = $derived(
    notice.kind === "checking" ||
      notice.kind === "current" ||
      notice.kind === "dev" ||
      notice.kind === "failed",
  );

  $effect(() => {
    if ((notice.kind !== "current" && notice.kind !== "dev") || hovered) return;
    const timer = setTimeout(dismissAnswer, ANSWER_MS);
    return () => clearTimeout(timer);
  });

  const title = $derived.by(() => {
    switch (notice.kind) {
      case "app":
      case "release":
        return `chimaera ${notice.version} is available`;
      case "daemon-local":
        return "daemon is older than this app";
      case "daemon-remote":
        return `Update Chimaera on ${notice.alias}?`;
      case "daemon-job":
        return `daemon in job ${notice.job.jobId} is outdated`;
      case "checking":
        return "Checking for updates…";
      case "current":
        return notice.pending ? "No update for the app yet" : "You're up to date";
      case "dev":
        return "Development build";
      case "failed":
        return "Couldn't check for updates";
    }
  });

  const body = $derived.by(() => {
    switch (notice.kind) {
      case "app":
        return "Windows and supported chats reopen. Local shells restart and interactive Slurm allocations can end. Idle remotes update on reconnect.";
      case "daemon-local":
        return "Restart the daemon into this app's build. Layouts and sessions come back; running terminal programs restart.";
      case "daemon-remote":
        return "Chimaera will update automatically when this host is idle. Restarting now can stop commands and background tasks. Supported chats reopen and shells start fresh.";
      case "daemon-job":
        if (queued) return "The new job is queued. This window moves to it when it starts.";
        if (restarted) return "Updated. This window reloads into it.";
        return newJob
          ? "Continue in a new job, which runs this app's build. Chats come back there; running terminal programs restart."
          : "Update it in this job. Chats come back; running terminal programs restart.";
      case "release":
        return "Update from the chimaera app, or rerun chimaera connect from your machine.";
      case "checking":
        return "Asking GitHub for the newest chimaera release.";
      case "current":
        return notice.pending
          ? `${notice.pending} is published but not offered to the app yet; this app is ${notice.version}.`
          : `chimaera ${notice.version} is the newest release.`;
      case "dev":
        return "Release updates don't apply to a development build.";
      case "failed":
        return notice.error;
    }
  });

  const action = $derived.by(() => {
    switch (notice.kind) {
      case "app":
        // The shell installs app updates only from a window on this machine.
        return isRemoteHost() ? null : "update now";
      case "daemon-local":
        return "update daemon";
      case "daemon-remote":
        return "Restart and update";
      case "daemon-job":
        if (queued || restarted) return null;
        return newJob ? "continue in a new job" : "update in this job";
      case "failed":
        return "try again";
      default:
        return null;
    }
  });

  const skippable = $derived(notice.kind === "app" || notice.kind === "release");

  async function run(): Promise<void> {
    busy = true;
    error = null;
    try {
      switch (notice.kind) {
        case "app":
          // Diverges on success: the app relaunches into the new build and
          // this window comes back via the shell's window registry.
          await beginUpdate();
          break;
        case "daemon-local":
          // Same port + token via the daemon's handoff: sockets reconnect
          // in place; the skew signal clears on the next health poll.
          await updateLocalDaemon();
          break;
        case "daemon-remote":
          if ((await connectHost(notice.alias, true)).outdated) {
            error = "The previous build is still running. You can keep working and try again later.";
          }
          break;
        case "daemon-job":
          queued = await updateInJob(notice.alias, updateState.scope, notice.job);
          restarted = !queued;
          break;
        case "failed":
          await checkForUpdates(true);
          break;
        default:
          break;
      }
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }

  function skip(): void {
    if (notice.kind === "app" || notice.kind === "release") {
      skipUpdateVersion(notice.version);
    }
  }

  const releaseUrl = $derived(notice.kind === "release" ? notice.url : null);
</script>

{#if notice.kind === "daemon-remote"}
  <ConfirmDialog
    {title}
    {body}
    {busy}
    {error}
    cancelLabel="Keep working"
    confirmLabel={busy ? "Restarting…" : "Restart and update"}
    onCancel={() => {
      updateState.remoteDeferred = true;
      dismissAnswer();
    }}
    onConfirm={() => void run()}
  />
{:else}
<div
  class="update-toast"
  data-kind={notice.kind}
  role="status"
  aria-live="polite"
  onmouseenter={() => (hovered = true)}
  onmouseleave={() => (hovered = false)}
>
  <div class="head">
    <span class="dot" aria-hidden="true"></span>
    <span class="title">{title}</span>
  </div>
  <p class="body">{body}</p>
  {#if error !== null}
    <p class="error">{error}</p>
  {/if}
  <div class="actions">
    {#if action !== null}
      <button class="primary" disabled={busy} onclick={() => void run()}>
        {busy
          ? notice.kind === "failed"
            ? "checking…"
            : newJob
              ? "queueing…"
              : "updating…"
          : action}
      </button>
    {/if}
    {#if releaseUrl !== null}
      <!-- Through the shell: in the app a _blank navigation is swallowed by
           the window's origin guard. -->
      <a
        class="notes"
        href={releaseUrl}
        target="_blank"
        rel="noreferrer"
        onclick={(e) => {
          e.preventDefault();
          openInSystemBrowser(releaseUrl);
        }}>release notes</a
      >
    {/if}
    {#if isAnswer}
      <!-- Never disabled: an answer (even mid-retry) can always be put away. -->
      <button class="quiet" onclick={dismissAnswer}>close</button>
    {:else}
      <button class="quiet" disabled={busy} onclick={snoozeUpdate}>later</button>
    {/if}
    {#if skippable}
      <button class="quiet subtle" disabled={busy} onclick={skip}>skip this version</button>
    {/if}
  </div>
</div>
{/if}

<style>
  .update-toast {
    position: fixed;
    right: 14px;
    bottom: 14px;
    z-index: 180; /* under the auth/reconnect overlays (190+) */
    width: 320px;
    padding: 12px 14px;
    background: var(--bg);
    border: 1px solid var(--edge);
    border-radius: 10px;
    box-shadow: 0 8px 28px color-mix(in srgb, var(--fg) 12%, transparent);
    animation: toastin 0.16s ease-out;
  }

  @keyframes toastin {
    from {
      opacity: 0;
      transform: translateY(6px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }

  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
    flex: none;
  }

  .update-toast[data-kind="current"] .dot,
  .update-toast[data-kind="dev"] .dot {
    background: var(--muted);
  }

  .update-toast[data-kind="failed"] .dot {
    background: var(--warn);
  }

  /* The shared app.css pulse; transient (a check lasts seconds), so no
     app-hidden gate. */
  .update-toast[data-kind="checking"] .dot {
    background: var(--muted);
    animation: pulse 1.1s ease-in-out infinite;
  }

  @media (prefers-reduced-motion: reduce) {
    .update-toast[data-kind="checking"] .dot {
      animation: none;
    }
  }

  .title {
    min-width: 0;
    font-size: var(--text-sm);
    font-weight: 600;
    color: var(--fg);
    /* A host alias can be one unbroken user@host token. */
    overflow-wrap: anywhere;
  }

  .body {
    margin: 6px 0 0;
    font-size: var(--text-xs);
    line-height: 1.45;
    color: var(--muted);
  }

  .error {
    margin: 6px 0 0;
    font-size: var(--text-xs);
    color: var(--danger, #c4554d);
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-top: 10px;
  }

  .primary {
    min-width: 0;
    overflow-wrap: anywhere;
    padding: 4px 12px;
    border-radius: 6px;
    border: 1px solid var(--accent);
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--fg);
    font-size: var(--text-xs);
    cursor: pointer;
  }

  .primary:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 24%, transparent);
  }

  .primary:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .notes {
    font-size: var(--text-xs);
    color: var(--accent);
    text-decoration: none;
  }

  .notes:hover {
    text-decoration: underline;
  }

  .quiet {
    padding: 4px 6px;
    border: none;
    background: none;
    color: var(--muted);
    font-size: var(--text-xs);
    cursor: pointer;
  }

  .quiet:hover:not(:disabled) {
    color: var(--fg);
  }

  .subtle {
    margin-left: auto;
    opacity: 0.8;
  }
</style>
