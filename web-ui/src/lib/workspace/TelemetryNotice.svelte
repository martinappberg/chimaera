<script lang="ts">
  /**
   * The one-time notice for the app's anonymous active-install count
   * (crates/chimaera-app/src/telemetry.rs, TELEMETRY.md), shown on the local
   * Home screen. It tells, it does not ask: the count is opt-out and runs
   * whether or not the card is answered. OK or Turn off records the answer
   * in the shell and removes the card for good. "See
   * what's sent" opens Settings at the switch, where the exact body shows.
   *
   * Self-contained and inert unless the native bridge says a notice is
   * pending: a plain browser has no bridge, and the shell refuses a remote
   * host's window, so both render nothing.
   */
  import { onMount } from "svelte";
  import { answerTelemetryNotice, telemetryState } from "../net/native";
  import { openSettingsAt } from "../settings/jump";

  let pending = $state(false);
  let busy = $state(false);

  onMount(() => {
    void telemetryState().then((s) => (pending = s?.notice_pending === true));
  });

  async function answer(keepOn: boolean): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const s = await answerTelemetryNotice(keepOn);
      pending = s.notice_pending;
    } catch {
      // Left up: an unrecorded answer must not read as given.
    } finally {
      busy = false;
    }
  }
</script>

{#if pending}
  <div class="telemetry-wrap">
  <section class="telemetry-notice" aria-labelledby="telemetry-notice-title">
    <div class="copy">
      <h3 id="telemetry-notice-title">Chimaera counts active installs</h3>
      <p>Once a day the app sends its version, operating system and CPU type, marked if it is the first this week or month. No ID, nothing about you or your work.</p>
      <button class="link" onclick={() => openSettingsAt("telemetry")}>See what's sent</button>
    </div>
    <div class="actions">
      <button class="quiet" disabled={busy} onclick={() => void answer(false)}>Turn off</button>
      <button class="primary" disabled={busy} onclick={() => void answer(true)}>OK</button>
    </div>
  </section>
  </div>
{/if}

<style>
  .telemetry-notice {
    display: flex;
    align-items: flex-end;
    gap: 14px;
    padding: 12px 14px;
    border: 1px solid var(--edge);
    border-radius: 10px;
    background: color-mix(in srgb, var(--fg) 2%, transparent);
    font-size: var(--text-sm);
  }

  /* The query container must be an ancestor of what it restyles. */
  .telemetry-wrap {
    container-type: inline-size;
  }

  .copy {
    flex: 1;
    min-width: 0;
  }

  h3 {
    margin: 0;
    font-size: var(--text-sm);
    font-weight: 600;
    color: var(--fg);
  }

  p {
    margin: 3px 0 4px;
    line-height: 1.45;
    color: var(--muted);
  }

  .link {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-size: var(--text-xs);
    color: var(--muted);
    text-decoration: underline;
    text-underline-offset: 2px;
    cursor: pointer;
  }

  .link:hover {
    color: var(--fg);
  }

  .actions {
    flex: none;
    display: flex;
    gap: 6px;
  }

  .actions button {
    appearance: none;
    font: inherit;
    font-size: var(--text-sm);
    padding: 4px 11px;
    border-radius: 6px;
    cursor: pointer;
    white-space: nowrap;
  }

  .actions button:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .quiet {
    border: 1px solid transparent;
    background: none;
    color: var(--muted);
  }

  .quiet:hover:enabled {
    color: var(--fg);
    background: var(--row-hover);
  }

  /* Primary, but quiet: the accent only on the edge. */
  .primary {
    border: 1px solid color-mix(in srgb, var(--accent) 45%, var(--edge));
    background: color-mix(in srgb, var(--accent) 6%, transparent);
    color: var(--fg);
  }

  .primary:hover:enabled {
    border-color: var(--accent);
  }

  @container (max-width: 420px) {
    .telemetry-notice {
      flex-direction: column;
      align-items: stretch;
    }

    .actions {
      justify-content: flex-end;
    }
  }
</style>
