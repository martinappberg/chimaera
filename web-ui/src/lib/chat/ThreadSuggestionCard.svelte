<script lang="ts">
  import { contextMenu } from "../shared/contextMenu.svelte";
  import { dismiss } from "../shared/dismiss";
  import { focusOnMount } from "../shared/focusOnMount";
  import { returnFocus } from "../shared/returnFocus";
  import { agentCatalog } from "../workspace/launcher";
  import type { ChatBlock } from "./store.svelte";
  import ThreadGlyph from "./ThreadGlyph.svelte";
  import ThreadOptions from "./ThreadOptions.svelte";
  import {
    pickThreadAgent,
    pickThreadModel,
    threadAgents,
    threadModelLabel,
    threadStart,
    type ThreadChoice,
    type ThreadStart,
  } from "./threadOptions";

  /**
   * An agent's suggestion to hand a task on, where it made it in the
   * transcript: to a thread under this chat, or (bigger work that stands
   * apart) to a session of its own. The agent proposes which; Options lets
   * the user start it the other way. Offered: a quiet label, the title, the reason, the
   * first message behind a disclosure, and one action row (Options, "Do it
   * here", "Start thread"). Then one of: a "Started" line that opens the
   * thread, a "Doing it here" line, or (dismissed) a single muted line. Every
   * string is the agent's: plain text, never markup.
   */
  type Suggestion = Extract<ChatBlock, { kind: "thread_suggestion" }>;
  interface Props {
    block: Suggestion;
    sourceIndex: number;
    /** This chat's own agent (the fallback, and "Same as this chat"). */
    chatAgent: string;
    /** Absent in a read-only transcript: no actions. */
    onStart?: (first: ThreadStart) => void;
    onHere?: () => Promise<void> | void;
    onDismiss?: () => Promise<void> | void;
    /** Open the running thread with this origin; false when it is not running. */
    onOpenThread?: (origin: string) => boolean;
  }
  let { block, sourceIndex, chatAgent, onStart, onHere, onDismiss, onOpenThread }: Props = $props();

  const agents = $derived(threadAgents($agentCatalog));
  /** The suggestion's own choice, resolved against what this host can run. */
  const suggested = $derived.by((): ThreadChoice => {
    const agent = pickThreadAgent(block.agent, chatAgent, agents);
    // The suggested model belongs to the suggested agent only.
    const model = agent === block.agent ? pickThreadModel(block.model, agents.find((a) => a.id === agent)) : null;
    return { agent, model, worktree: false, own: block.standalone };
  });
  let picked = $state<ThreadChoice | null>(null);
  const choice = $derived(picked ?? suggested);
  /** What Options holds when it differs from a plain start ("Codex · worktree"). */
  const summary = $derived.by(() => {
    const parts: string[] = [];
    const agent = agents.find((a) => a.id === choice.agent);
    if (choice.agent !== chatAgent) parts.push(agent?.name ?? choice.agent);
    if (choice.model !== null) parts.push(threadModelLabel(choice.model, agent, chatAgent));
    if (choice.worktree) parts.push("worktree");
    if ((choice.own === true) !== block.standalone) parts.unshift(choice.own === true ? "session" : "thread");
    return parts.join(" · ");
  });

  /** What the agent proposed, in the card's quiet label. */
  const what = $derived(block.standalone ? "session" : "thread");
  const offered = $derived(block.started === null && block.closed === null);
  const canAct = $derived(onStart !== undefined);

  let optionsOpen = $state(false);
  let anchorEl = $state<HTMLElement | null>(null);
  /** Set by a press, cleared by the started marker or after 5 s: one click
   *  starts one thread. */
  let starting = $state(false);
  let busy = $state(false);
  let threadGone = $state(false);

  $effect(() => {
    if (!starting) return;
    const timer = setTimeout(() => (starting = false), 5000);
    return () => clearTimeout(timer);
  });

  function start(): void {
    if (starting || onStart === undefined) return;
    starting = true;
    optionsOpen = false;
    const first = threadStart(choice, chatAgent, block.prompt, block.id);
    onStart(block.title === "" ? first : { ...first, title: block.title });
  }

  async function act(run: (() => Promise<void> | void) | undefined): Promise<void> {
    if (run === undefined || busy) return;
    busy = true;
    optionsOpen = false;
    try {
      await run();
    } catch {
      // The host reports the reason; the card stays offered.
    } finally {
      busy = false;
    }
  }

  function openThread(): void {
    if (block.started === null || onOpenThread === undefined) return;
    if (!onOpenThread(block.started)) threadGone = true;
  }
</script>

{#if block.closed === "dismissed"}
  <p class="thread-line dismissed" data-block-index={sourceIndex} data-block-uid={block.uid}>
    <ThreadGlyph size={12} />
    <span class="line-text">Suggested {what} dismissed{#if block.title !== ""}{" · "}{block.title}{/if}</span>
  </p>
{:else}
  <section
    class="thread-card"
    aria-label="Suggested {what}"
    data-block-index={sourceIndex}
    data-block-uid={block.uid}
  >
    <div class="head">
      <ThreadGlyph size={12} />
      <span class="lbl">Suggested {what}</span>
      {#if offered && canAct && onDismiss}
        <button
          type="button"
          class="dismiss"
          aria-label="Dismiss suggested {what}"
          title="Dismiss"
          disabled={busy || starting}
          onclick={() => act(onDismiss)}
        >
          <svg viewBox="0 0 16 16" width="10" height="10" aria-hidden="true"
            ><path d="M4 4l8 8M12 4l-8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" /></svg
          >
        </button>
      {/if}
    </div>
    {#if block.title !== ""}<p class="title">{block.title}</p>{/if}
    {#if block.why !== null}<p class="why">{block.why}</p>{/if}
    {#if block.prompt !== ""}
      <details class="first">
        <summary>First message</summary>
        <div class="prompt">{block.prompt}</div>
      </details>
    {/if}

    {#if offered && canAct}
      <div class="actions">
        <div
          class="options-anchor"
          bind:this={anchorEl}
          use:dismiss={{
            enabled: optionsOpen,
            // Pane-local: another pane's Escape (a terminal's) is its own.
            region: () => anchorEl?.closest("[data-pane-id]") ?? document.body,
            onDismiss: () => {
              // A press or Escape meant for the open menu is the menu's.
              if (contextMenu.open) return;
              optionsOpen = false;
            },
          }}
        >
          <button
            type="button"
            class="options"
            aria-haspopup="dialog"
            aria-expanded={optionsOpen}
            onclick={() => (optionsOpen = !optionsOpen)}
          >
            Options{#if summary !== ""}<span class="summary">{summary}</span>{/if}
          </button>
          {#if optionsOpen}
            <div
              class="options-pop overlay-surface"
              role="dialog"
              aria-label="Thread options"
              tabindex="-1"
              use:returnFocus
              use:focusOnMount
            >
              <ThreadOptions {choice} {chatAgent} onChange={(next) => (picked = next)} />
            </div>
          {/if}
        </div>
        <span class="spacer"></span>
        {#if onHere}
          <button type="button" class="opt quiet" disabled={busy || starting} onclick={() => act(onHere)}>Do it here</button>
        {/if}
        <button type="button" class="opt primary" disabled={busy || starting} onclick={start}>
          {choice.own === true ? "Start session" : "Start thread"}
        </button>
      </div>
    {:else if block.started !== null}
      {#if onOpenThread && !threadGone}
        <button type="button" class="state link" title="Open it" onclick={openThread}>Started</button>
      {:else}
        <p class="state">Started</p>
      {/if}
    {:else if block.closed === "here"}
      <p class="state">Doing it here</p>
    {/if}
  </section>
{/if}

<style>
  /* The Open card's family: the edge and tint of a pinned card, the
     transcript's own type for the title, labels a size down and muted. */
  .thread-card {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    margin: 4px 0;
    padding: 9px 12px 10px 14px;
    border: 1px solid var(--edge);
    border-radius: var(--radius-card);
    background: color-mix(in srgb, var(--fg) 2%, var(--bg));
    font-size: var(--chat-font-size, var(--text-md));
    line-height: var(--chat-line-height, 1.5);
    color: var(--fg);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 7px;
    min-height: 20px;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .lbl {
    flex: 1;
    font-weight: 500;
  }
  .dismiss {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    margin-right: -4px;
    padding: 0;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .dismiss:hover:not(:disabled) {
    color: var(--fg);
    background: var(--row-hover);
  }
  .dismiss:focus-visible,
  .options:focus-visible,
  .state.link:focus-visible,
  summary:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 3px;
  }
  .dismiss:disabled {
    opacity: 0.45;
    cursor: default;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .title {
    font-weight: 600;
  }
  .why {
    color: var(--muted);
    font-size: 0.93em;
  }
  .first {
    margin-top: 2px;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  summary {
    width: fit-content;
    cursor: pointer;
    user-select: none;
  }
  summary:hover {
    color: var(--fg);
  }
  .prompt {
    margin-top: 6px;
    padding: 7px 10px;
    max-height: 16em;
    overflow-y: auto;
    border-left: 2px solid var(--edge);
    color: var(--fg);
    font-size: var(--text-sm);
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 6px;
  }
  .spacer {
    flex: 1;
  }
  .options-anchor {
    position: relative;
    min-width: 0;
  }
  .options {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
    max-width: 100%;
    padding: 3px 0;
    border: none;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-sm);
    cursor: pointer;
  }
  .options:hover,
  .options[aria-expanded="true"] {
    color: var(--fg);
  }
  .summary {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  /* Above the row: the card is most often the transcript's newest. */
  .options-pop {
    bottom: calc(100% + 6px);
    left: -6px;
    z-index: 5;
    width: 260px;
    padding: 4px 6px;
    outline: none;
    animation: rise 0.12s ease;
  }
  .state {
    width: fit-content;
    margin-top: 4px;
    padding: 0;
    border: none;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-sm);
  }
  .state.link {
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .state.link:hover {
    color: var(--fg);
    text-decoration-style: solid;
  }
  .thread-line {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    margin: 2px 0;
    color: var(--muted);
    font-size: var(--text-sm);
  }
  .line-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  @media (prefers-reduced-motion: reduce) {
    .options-pop {
      animation: none;
    }
  }
</style>
