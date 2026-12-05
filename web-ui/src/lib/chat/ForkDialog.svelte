<script lang="ts">
  /**
   * Destination picker for a non-destructive transcript branch. Same-agent
   * exact boundaries advertise the native protocol; every cross-agent choice
   * uses Chimaera's normalized transcript handoff.
   *
   * A pane-local dialog (ui-contracts §3), not a window modal: no
   * `modalFocus` (that would stand App's chords down and pull focus back
   * from every other pane), no `aria-modal` (the rest of the window stays
   * usable), and Tab is not trapped. Focus starts on cancel (the safe
   * default). Escape anywhere in its pane, or a press in its pane outside the
   * dialog (the veil, the tab strip), cancels — so focus that Tabbed out to
   * the composer behind the veil can still close it, and that Escape never
   * reaches the composer's interrupt. Other panes keep their own Escape and
   * presses. While a fork is applying, cancel is blocked but Escape is still
   * swallowed. Focus returns to the opener on close when it was still inside
   * the dialog or nowhere.
   */
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { dismiss } from "../shared/dismiss";
  import { focusOnMount } from "../shared/focusOnMount";
  import { returnFocus } from "../shared/returnFocus";

  interface AgentChoice {
    id: string;
    name: string;
  }

  interface Props {
    agents: AgentChoice[];
    sourceAgent: string;
    nativeAt: string | null;
    restoreDraft: boolean;
    applying: boolean;
    onCancel: () => void;
    onConfirm: (agent: string) => void;
    /** Threads on: the fork opens as a thread under this conversation. */
    threads?: boolean;
  }

  let {
    agents,
    sourceAgent,
    nativeAt,
    restoreDraft,
    applying,
    onCancel,
    onConfirm,
    threads = false,
  }: Props = $props();
  const keeps = $derived(
    threads ? "it sits under this conversation, which keeps running" : "this session keeps running",
  );

  let veil = $state<HTMLElement | null>(null);

  /** The pane this dialog sits in (`layout/Pane.svelte`'s root); the chat
   *  itself when it is hosted outside a pane. */
  function pane(): Element | null {
    return veil?.closest("[data-pane-id]") ?? veil?.parentElement ?? null;
  }
</script>

<div class="dialog-veil" bind:this={veil}>
  <div
    class="dialog"
    role="dialog"
    aria-label="fork conversation"
    tabindex="-1"
    use:returnFocus
    use:dismiss={{
      enabled: true,
      region: pane,
      onDismiss: () => {
        if (!applying) onCancel();
      },
    }}
  >
    <div class="dialog-title">{threads ? "continue in a new thread" : "continue in a new chat"}</div>
    <div class="dialog-note">
      {restoreDraft
        ? `opens before this message and restores it as an unsent draft; ${keeps}`
        : `opens after this response without sending anything; ${keeps}`}
    </div>

    <div class="agent-list">
      {#each agents as agent (agent.id)}
        {@const native = agent.id === sourceAgent && nativeAt !== null}
        <button class="agent" disabled={applying} onclick={() => onConfirm(agent.id)}>
          <SessionGlyph kind="agent" agentKind={agent.id} size={16} />
          <span class="identity">
            <span class="name">{agent.name}</span>
            <span class="method">
              {native
                ? "preserves the agent’s conversation state"
                : "copies the conversation as context"}
            </span>
          </span>
          <span class="arrow">{applying ? "…" : "→"}</span>
        </button>
      {/each}
    </div>

    <details class="dialog-note fork-details">
      <summary>What carries over?</summary>
      <p>Conversation copies include messages and tool results. Long histories may
      be shortened; images and running tasks are not transferred.
      All chats share this workspace’s files.</p>
    </details>

    <div class="dialog-actions">
      <button class="opt quiet" disabled={applying} use:focusOnMount onclick={onCancel}>cancel</button>
    </div>
  </div>
</div>

<style>
  .dialog-veil {
    position: absolute;
    inset: 0;
    background: color-mix(in srgb, var(--bg) 55%, transparent);
    display: grid;
    place-items: center;
    z-index: 30;
    animation: fade 0.12s ease;
  }
  .dialog {
    width: min(410px, 90%);
    background: var(--overlay-bg);
    border: 1px solid var(--edge);
    border-radius: 8px;
    box-shadow: 0 10px 32px rgba(0, 0, 0, 0.28);
    padding: 12px 14px;
    font-size: var(--text-sm);
    animation: rise 0.14s ease;
  }
  .dialog-title {
    color: var(--fg);
  }
  .dialog-note {
    color: var(--muted);
    margin-top: 4px;
  }
  .agent-list {
    display: grid;
    gap: 5px;
    margin-top: 12px;
  }
  .fork-details { margin-top: 12px; line-height: 1.45; }
  .agent {
    display: grid;
    grid-template-columns: auto 1fr auto;
    align-items: center;
    gap: 9px;
    min-width: 0;
    border: 1px solid var(--edge);
    border-radius: 7px;
    padding: 8px 9px;
    background: color-mix(in srgb, var(--fg) 3%, transparent);
    color: var(--fg);
    text-align: left;
    cursor: pointer;
  }
  .agent:hover:not(:disabled) {
    border-color: color-mix(in srgb, var(--accent) 55%, var(--edge));
    background: color-mix(in srgb, var(--accent) 8%, transparent);
  }
  .agent:disabled {
    opacity: 0.65;
    cursor: default;
  }
  .identity {
    display: grid;
    gap: 2px;
    min-width: 0;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .method {
    color: var(--muted);
    font-size: var(--text-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .arrow {
    color: var(--accent);
  }
  .dialog-actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 10px;
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .dialog-veil,
    .dialog {
      animation: none;
    }
  }
</style>
