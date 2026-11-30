<script lang="ts">
  /**
   * A failed agent-side install or update on its row: "failed" (the reason
   * as its tooltip) · Retry · Details. Details reveals the reason and, for
   * a run that failed (not a refusal), the output it captured, as plain text
   * in the bounded code excerpt; closing it dismisses the failure (the
   * daemon's job is acknowledged, so other windows drop it too).
   */
  import ExtensionCode from "../shared/ExtensionCode.svelte";

  let {
    message,
    output,
    disabled = false,
    onRetry,
    onDismiss,
  }: {
    message: string;
    output: string | null;
    disabled?: boolean;
    onRetry: () => void;
    onDismiss: () => void;
  } = $props();

  let open = $state(false);
  const detailsId = `install-failure-${Math.random().toString(36).slice(2)}`;

  function toggle(): void {
    if (open) {
      open = false;
      onDismiss();
    } else {
      open = true;
    }
  }
</script>

<span class="failure">
  <span class="word" title={message}>failed</span>
  <button class="opt compact" {disabled} onclick={onRetry}>Retry</button>
  <button class="opt-link quiet" aria-expanded={open} aria-controls={detailsId} title={open ? "Hide and dismiss" : "Show what went wrong"} onclick={toggle}
    >{open ? "Hide" : "Details"}</button
  >
</span>
{#if open}
  <div class="details" id={detailsId}>
    <div class="why">{message}</div>
    {#if output !== null && output !== ""}
      <div class="out"><ExtensionCode source={output} /></div>
    {/if}
  </div>
{/if}

<style>
  .failure {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
  }
  .word {
    color: var(--err);
    font-size: var(--text-sm);
  }
  .compact {
    padding: 1px 10px;
  }
  /* Its own line under the row: across a grid row, or a wrapping flex one. */
  .details {
    grid-column: 1 / -1;
    flex-basis: 100%;
    width: 100%;
    margin-bottom: 6px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
    margin-top: 4px;
  }
  .why {
    color: var(--err);
    font-size: var(--text-sm);
  }
  .out {
    max-height: 220px;
    overflow: auto;
    min-width: 0;
  }
</style>
