<script lang="ts">
  /**
   * Small confirmation modal for destructive actions (file-manager delete),
   * and for writes that must show exactly what they write (`detail`, a
   * scrollable verbatim block that widens the dialog).
   * Scrim + dialog per the AskpassModal/FolderPicker pattern; focus lands on
   * Cancel (the safe default) unless `enterConfirms`, Escape cancels, Enter
   * activates the focused button. A failure keeps the dialog open with an
   * inline error, so the caller passes `error` instead of closing.
   *
   * Use this (or ask inline), never `window.confirm`/`alert`/`prompt`: the
   * native app's web view doesn't implement them (wry leaves WKWebView's
   * JavaScript panels unhandled), so `confirm()` answers false unseen.
  */
  import { focusOnMount } from "./focusOnMount";
  import { modalFocus } from "./modalFocus";

  interface Props {
    title: string;
    body: string;
    confirmLabel: string;
    cancelLabel?: string;
    busy?: boolean;
    /** Err-tinted confirm button (delete). */
    danger?: boolean;
    /** Inline failure line; the dialog stays open while set. */
    error?: string | null;
    /** Verbatim text shown in a scrollable monospace block. */
    detail?: string | null;
    /** Initial focus on the confirm button, so Enter confirms — the default
     *  button of the `window.confirm` this replaces. Tab still reaches cancel. */
    enterConfirms?: boolean;
    onConfirm(): void;
    onCancel(): void;
  }

  let {
    title,
    body,
    confirmLabel,
    cancelLabel = "cancel",
    busy = false,
    danger = false,
    error = null,
    detail = null,
    enterConfirms = false,
    onConfirm,
    onCancel,
  }: Props = $props();
</script>

<div
  class="backdrop"
  role="presentation"
  onclick={() => !busy && onCancel()}
  onkeydown={(e) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      if (!busy) onCancel();
    } else if (e.key === "Enter" && e.repeat) {
      // A held Enter that opened this dialog (a keyboard-activated trigger)
      // auto-repeats into it: never let the repeat answer for the user.
      e.preventDefault();
    }
  }}
>
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div
    class="dialog"
    class:wide={detail !== null}
    role="dialog"
    aria-modal="true"
    aria-label={title}
    tabindex="-1"
    use:modalFocus
    onclick={(e) => e.stopPropagation()}
  >
    <div class="title">{title}</div>
    <div class="body">{body}</div>
    {#if detail !== null}
      <pre class="detail">{detail}</pre>
    {/if}
    {#if error !== null}
      <div class="error">{error}</div>
    {/if}
    <div class="actions">
      <button class="opt quiet" use:focusOnMount={!enterConfirms} disabled={busy} onclick={onCancel}>{cancelLabel}</button>
      <button class="opt confirm" class:danger disabled={busy} use:focusOnMount={enterConfirms} onclick={onConfirm}
        >{confirmLabel}</button
      >
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 110; /* above the context menu (90) and pickers (100) */
    display: grid;
    place-items: center;
    padding: 24px;
    background: var(--scrim);
    backdrop-filter: blur(2px);
  }

  .dialog {
    width: min(400px, 100%);
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 18px 20px;
    background: var(--bg);
    border: 1px solid var(--edge);
    border-radius: 10px;
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.35);
  }

  .dialog.wide {
    width: min(640px, 100%);
    max-height: calc(100vh - 48px);
  }

  .detail {
    margin: 0;
    min-height: 0;
    max-height: 50vh;
    overflow: auto;
    padding: 10px 12px;
    font-family: var(--mono);
    font-size: var(--text-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    /* Verbatim: `<!--` must not ligate into an arrow. */
    font-variant-ligatures: none;
    color: var(--fg);
    background: var(--term-bg);
    border: 1px solid var(--edge);
    border-radius: 6px;
  }

  .title {
    overflow-wrap: anywhere;
    font-size: var(--text-md);
    font-weight: 600;
    color: var(--fg);
  }

  .body {
    font-size: var(--text-sm);
    line-height: 1.5;
    color: var(--muted);
    word-break: break-word;
  }

  .error {
    font-size: var(--text-sm);
    color: var(--err);
    word-break: break-word;
  }

  .actions {
    flex-wrap: wrap;
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 4px;
  }

  /* Err-tinted confirm: the .opt.primary accent formula, on --err. */
  .confirm.danger {
    background: color-mix(in srgb, var(--err) 15%, transparent);
    border-color: color-mix(in srgb, var(--err) 55%, var(--edge));
  }

  .confirm.danger:hover {
    background: color-mix(in srgb, var(--err) 24%, transparent);
  }
</style>
