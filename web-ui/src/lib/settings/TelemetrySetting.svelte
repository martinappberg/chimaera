<script lang="ts">
  /**
   * "Count this install as active": the app's once-a-day anonymous ping
   * (crates/chimaera-app/src/telemetry.rs, TELEMETRY.md). Not a schema row:
   * the app owns the value, never the daemon (which sends nothing on any
   * host), so it is read and written over the native bridge. Native app
   * only; in a browser, or a remote host's window (the shell refuses there),
   * the row is absent.
   *
   * The block under the switch is the bridge's own serialization of the
   * body, so it is literally what would be sent. An env opt-out wins over
   * the switch: it then reads off, looks disabled, and says which variable.
   * A dev build without the debug flag (`dev_locked`) is shown the same way:
   * it shares the release app's data dir and must not choose for it.
   * The row's id `setting-telemetry` is the deep link the Home notice's
   * "See what's sent" opens (`openSettingsAt("telemetry")`).
   */
  import { onMount } from "svelte";
  import { isNativeShell, setTelemetryEnabled, telemetryState, type TelemetryState } from "../net/native";
  import { openInSystemBrowser } from "../shared/urlOpen";
  import Switch from "../shared/Switch.svelte";

  const DOC_URL = "https://github.com/martinappberg/chimaera/blob/main/TELEMETRY.md";
  const native = isNativeShell();

  let info = $state<TelemetryState | null>(null);
  let error = $state<string | null>(null);

  onMount(() => {
    if (!native) return;
    void telemetryState().then((s) => (info = s));
  });

  const locked = $derived(info !== null && (info.env_override !== null || info.dev_locked));
  const on = $derived(info !== null && info.enabled && !locked);

  async function toggle(next: boolean): Promise<void> {
    error = null;
    try {
      info = await setTelemetryEnabled(next);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }
</script>

{#if native}
  <!-- Rendered (empty) before the bridge answers so a deep link can land. -->
  <div class="row setting-row" class:unknown={info === null} id="setting-telemetry">
    {#if info !== null}
      <div class="text">
        <div class="title">Count this install as active</div>
        <p class="desc">Once a day the app sends its version, operating system and CPU type, marked if it is the first this week or month. No ID.</p>
        {#if info.env_override !== null}
          <p class="note">Turned off by {info.env_override}</p>
        {:else if info.dev_locked}
          <p class="note">Development builds never send</p>
        {/if}
        <pre class="payload" aria-label="What a ping sends">{info.payload}</pre>
        <button class="link" onclick={() => openInSystemBrowser(DOC_URL)}>Read more ↗</button>
        {#if error !== null}<p class="err" role="alert">{error}</p>{/if}
      </div>
      <div class="control">
        <Switch
          {on}
          label="Count this install as active"
          disabled={locked}
          onToggle={(next) => void toggle(next)}
        />
      </div>
    {/if}
  </div>
{/if}

<style>
  /* SettingRow's grammar: text | control, the control on the title's line. */
  .row {
    --line: 28px;
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto 28px;
    align-items: start;
    padding: 12px 6px 13px 14px;
    scroll-margin-top: 8px;
  }

  .row.unknown {
    padding: 0;
  }

  :global(.setting-row) + .row:not(.unknown)::before {
    content: "";
    position: absolute;
    top: 0;
    left: 14px;
    right: 34px;
    border-top: 1px solid color-mix(in srgb, var(--edge) 70%, transparent);
  }

  .text {
    min-width: 0;
  }

  .title {
    display: flex;
    align-items: center;
    min-height: var(--line);
    font-size: var(--text-md);
    font-weight: 500;
    line-height: 1.3;
    color: var(--fg);
  }

  .desc,
  .note {
    margin: 1px 0 0;
    font-size: var(--text-sm);
    line-height: 1.45;
    color: var(--muted);
  }

  .note {
    font-style: italic;
  }

  .payload {
    margin: 8px 0 4px;
    padding: 6px 9px;
    border: 1px solid var(--edge);
    border-radius: 6px;
    background: color-mix(in srgb, var(--fg) 3%, transparent);
    font-family: var(--mono);
    font-size: var(--text-xs);
    line-height: 1.5;
    color: var(--fg);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }

  .link {
    appearance: none;
    border: none;
    background: none;
    font: inherit;
    font-size: var(--text-xs);
    color: var(--accent);
    cursor: pointer;
    padding: 0;
  }

  .link:hover {
    text-decoration: underline;
  }

  .err {
    margin: 4px 0 0;
    font-size: var(--text-sm);
    color: var(--err);
  }

  .control {
    display: flex;
    align-items: center;
    min-height: var(--line);
  }
</style>
