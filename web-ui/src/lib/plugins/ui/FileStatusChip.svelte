<script lang="ts" module>
  let chipSeq = 0;
</script>

<script lang="ts">
  /**
   * One plugin's status above a file (`status/1`), in the file's gate bar:
   * a tone dot, the line, and its buttons. Everything from the plugin is
   * text (no markup), the line ellipsizes inside the bar, and its detail
   * opens under the line on a click (and shows on hover as the tooltip).
   * A `danger` button asks first. The live region keeps its element and
   * its text across reads, so an identical status is never announced again.
   */
  import ConfirmDialog from "../../shared/ConfirmDialog.svelte";
  import { dismiss } from "../../shared/dismiss";
  import { statusTooltip, type FileStatus, type StatusButton } from "../fileStatus";

  interface Props {
    status: FileStatus;
    pluginName: string;
    /** A button of the bar is running: every one waits. */
    disabled: boolean;
    onPress(id: string): void;
  }

  let { status, pluginName, disabled, onPress }: Props = $props();

  let open = $state(false);
  let asking = $state<StatusButton | null>(null);
  const tip = $derived(statusTooltip(pluginName, status));
  /** Unique per chip: two panes may show the same file. */
  const detailId = `file-status-detail-${++chipSeq}`;

  // A detail withdrawn while open closes its popover.
  $effect(() => {
    if (status.detail === null) open = false;
  });

  function press(b: StatusButton): void {
    if (disabled) return;
    if (b.tone === "danger") asking = b;
    else onPress(b.id);
  }
</script>

<div class="file-status" data-tone={status.tone} data-chip={detailId}>
  <span class="dot" aria-hidden="true"></span>
  {#if status.detail !== null}
    <button
      class="say"
      title={tip}
      aria-expanded={open}
      aria-controls={detailId}
      onclick={() => (open = !open)}
    >
      <span role="status" aria-live="polite"><span class="sr-only">{pluginName}: </span>{status.text}</span>
    </button>
  {:else}
    <span class="say" title={tip} role="status" aria-live="polite"
      ><span class="sr-only">{pluginName}: </span>{status.text}</span
    >
  {/if}
  {#each status.actions as b (b.id)}
    <button
      class="opt small"
      class:primary={b.tone === "primary"}
      class:quiet={b.tone !== "primary"}
      class:danger={b.tone === "danger"}
      title="{b.label} ({pluginName})"
      {disabled}
      onclick={() => press(b)}>{b.label}</button
    >
  {/each}
  {#if open && status.detail !== null}
    <div
      class="detail"
      id={detailId}
      role="note"
      use:dismiss={{ enabled: open, onDismiss: () => (open = false), keepOpenWithin: `[data-chip="${detailId}"]` }}
    >
      <span class="from">{pluginName}</span>
      {status.detail}
    </div>
  {/if}
</div>

{#if asking !== null}
  <ConfirmDialog
    title={asking.label}
    body={`${pluginName}: ${status.text}`}
    confirmLabel={asking.label}
    danger
    onConfirm={() => {
      const id = asking?.id;
      asking = null;
      if (id !== undefined) onPress(id);
    }}
    onCancel={() => (asking = null)}
  />
{/if}

<style>
  /* One flex item of the bar: it shrinks before it wraps, and wrapped it
     is at most the bar's width. Inside it the line gives way first (it
     ellipsizes down to a few words) and the buttons keep their whole
     labels: a button cut to "App…" says nothing. Only when even that does
     not fit do the buttons drop under the line. */
  .file-status {
    position: relative;
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 6px;
    min-width: 0;
    max-width: 100%;
    flex: 0 1 auto;
    font-size: var(--text-xs);
  }
  .dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--muted);
  }
  [data-tone="ok"] .dot {
    background: var(--accent);
  }
  [data-tone="warn"] .dot {
    background: var(--warn);
  }
  /* Busy: a ring that breathes (still a ring under reduced motion or a
     hidden window, so the tone reads without the motion). */
  [data-tone="busy"] .dot {
    background: none;
    box-shadow: inset 0 0 0 1.5px var(--accent);
    animation: pulse 1.6s ease-in-out infinite;
  }
  :global(html.app-hidden) [data-tone="busy"] .dot {
    animation-play-state: paused;
  }
  @media (prefers-reduced-motion: reduce) {
    [data-tone="busy"] .dot {
      animation: none;
    }
  }
  .say {
    flex: 1 1 14ch;
    min-width: 3ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--fg);
  }
  button.say {
    appearance: none;
    border: none;
    background: none;
    font: inherit;
    padding: 0;
    cursor: pointer;
    text-align: left;
    /* The affordance is the dotted underline, present always: hover only
       changes its colour, never the layout. */
    text-decoration: underline dotted var(--edge);
    text-underline-offset: 3px;
  }
  button.say:hover {
    text-decoration-color: var(--muted);
  }
  button.say > span {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .opt.small {
    flex: none;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-xs);
    padding: 2px 10px;
  }
  .opt.small.danger {
    color: var(--err);
  }
  .opt.small.danger:not(:disabled):hover {
    border-color: color-mix(in srgb, var(--err) 55%, var(--edge));
  }
  .detail {
    position: absolute;
    top: calc(100% + 6px);
    left: 0;
    z-index: 20;
    width: max-content;
    max-width: min(360px, 80vw);
    padding: 8px 10px;
    background: var(--bg);
    color: var(--fg);
    border: 1px solid var(--edge);
    border-radius: 6px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.18);
    white-space: pre-line;
    overflow-wrap: anywhere;
    line-height: 1.45;
  }
  .from {
    display: block;
    color: var(--muted);
    margin-bottom: 2px;
  }
</style>
