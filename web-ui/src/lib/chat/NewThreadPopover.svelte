<script lang="ts">
  import { untrack } from "svelte";
  import { contextMenu } from "../shared/contextMenu.svelte";
  import { dismiss, type DismissReason } from "../shared/dismiss";
  import Chevron from "../shared/Chevron.svelte";
  import { focusOnMount } from "../shared/focusOnMount";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { agentCatalog, listAgents } from "../workspace/launcher";
  import ThreadOptions from "./ThreadOptions.svelte";
  import { threadAgents, threadChoiceLine, threadStart, type ThreadChoice, type ThreadStart } from "./threadOptions";

  /**
   * "New thread": a small card. Folded (how it opens) it is an optional
   * first message (the composer's draft, when there is one) that grows as it
   * is typed, one line saying what the thread will be ("Claude Code · same
   * model · no context"), and Start thread (⌘/Ctrl-Enter; Enter alone while
   * nothing is typed). That line unfolds the same Agent / Model / Worktree
   * rows as a suggested thread plus Context. Escape or a press outside
   * closes it. Above the composer by default; with `anchor` (the rail's
   * agent row) it floats beside that row instead.
   */
  interface Props {
    /** The composer's draft when it opened (its mentions written out). */
    draft: string;
    chatAgent: string;
    /** `fromDraft`: the prompt began as the composer's draft. */
    onStart: (first: ThreadStart, fromDraft: boolean) => void;
    onClose: (reason: DismissReason) => void;
    /** Marks the card and the button that toggles it (`data-thread-host`):
     *  a press on either is inside, so the button's own click toggles. */
    host: string;
    /** Float beside this element (a rail row: to its right, top-aligned,
     *  kept inside the window) instead of above the composer. Then the
     *  whole window is its region, and it is an overlay pane views give
     *  way to. */
    anchor?: HTMLElement;
    /** The conversation's current model, as it labels it, when known: what
     *  the folded line shows for a thread that keeps the model. */
    chatModel?: string | null;
    /** What Start is called where it is not a thread (chi's hand-off). */
    startLabel?: string;
    /** What the choice opens on, over the plain defaults. */
    initial?: Partial<ThreadChoice>;
  }
  let { draft, chatAgent, onStart, onClose, host, anchor, chatModel = null, startLabel = "Start thread", initial: opening = {} }: Props = $props();

  const initial = untrack(() => draft);
  let prompt = $state(initial);
  let choice = $state<ThreadChoice>(untrack(() => ({ agent: chatAgent, model: null, worktree: false, context: false, ...opening })));
  let root = $state<HTMLElement | null>(null);
  /** The option rows are folded until asked for. */
  let expanded = $state(false);
  // The folded line names the agent before the rows (which also ask) mount.
  void listAgents().catch(() => {});
  const agents = $derived(threadAgents($agentCatalog));
  const agentName = $derived(agents.find((a) => a.id === choice.agent)?.name ?? choice.agent);
  const line = $derived(threadChoiceLine(choice, chatAgent, agents, chatModel));
  const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

  function start(): void {
    onStart(threadStart(choice, chatAgent, prompt), initial.trim() !== "");
  }

  /** ⌘/Ctrl-Enter starts it from anywhere in the card (a switch just
   *  flipped keeps the focus). */
  function onKeydown(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing) return;
    // With nothing typed a bare Enter has no line to break: it starts the
    // thread, so a clean one is "New thread…", Enter.
    const bare = !e.shiftKey && !e.altKey && e.target instanceof HTMLTextAreaElement && prompt.trim() === "";
    if (e.metaKey || e.ctrlKey || bare) {
      e.preventDefault();
      start();
    }
  }

  /** Where the card sits beside `anchor`, kept 8px inside the window;
   *  re-placed when the card (its textarea) or the window resizes. */
  let at = $state<{ left: number; top: number } | null>(null);
  $effect(() => {
    const card = root;
    const row = anchor;
    if (card === null || row === undefined) return;
    const place = (): void => {
      const r = row.getBoundingClientRect();
      const edge = 8;
      at = {
        left: Math.max(edge, Math.min(r.right + 6, window.innerWidth - card.offsetWidth - edge)),
        top: Math.max(edge, Math.min(r.top, window.innerHeight - card.offsetHeight - edge)),
      };
    };
    place();
    const resize = new ResizeObserver(place);
    resize.observe(card);
    window.addEventListener("resize", place);
    return () => {
      resize.disconnect();
      window.removeEventListener("resize", place);
    };
  });

  /** One line that grows with what is typed (CSS caps it and scrolls). */
  function autosize(node: HTMLTextAreaElement): { destroy: () => void } {
    const fit = (): void => {
      node.style.height = "auto";
      // +2: the border, which scrollHeight leaves out of a border-box.
      node.style.height = `${node.scrollHeight + 2}px`;
    };
    fit();
    node.addEventListener("input", fit);
    return { destroy: () => node.removeEventListener("input", fit) };
  }

  /** Put the caret at the end of a prefilled draft. */
  function caretToEnd(node: HTMLTextAreaElement): void {
    queueMicrotask(() => node.setSelectionRange(node.value.length, node.value.length));
  }
</script>

<div
  class="new-thread overlay-surface"
  class:beside={anchor !== undefined}
  role="dialog"
  aria-label="New thread"
  tabindex="-1"
  data-thread-host={host}
  data-overlay={anchor !== undefined ? "" : undefined}
  style:left={anchor !== undefined && at !== null ? `${at.left}px` : undefined}
  style:top={anchor !== undefined && at !== null ? `${at.top}px` : undefined}
  style:visibility={anchor !== undefined && at === null ? "hidden" : undefined}
  bind:this={root}
  onkeydown={onKeydown}
  use:dismiss={{
    enabled: true,
    // Pane-local: another pane's Escape (a terminal's) is its own. Beside
    // a rail row there is no pane: the window is its region.
    region: () => (anchor !== undefined ? document.body : (root?.closest("[data-pane-id]") ?? document.body)),
    keepOpenWithin: `[data-thread-host="${host}"]`,
    onDismiss: (reason) => {
      // A press or Escape meant for the open menu is the menu's.
      if (contextMenu.open) return;
      onClose(reason);
    },
  }}
>
  <textarea
    bind:value={prompt}
    rows="1"
    maxlength="8000"
    placeholder="First message (optional)"
    aria-label="First message (optional)"
    use:focusOnMount
    use:caretToEnd
    use:autosize
  ></textarea>
  <button
    type="button"
    class="more"
    aria-expanded={expanded}
    title={expanded ? "hide the options" : "change the agent, model, worktree or context"}
    onclick={() => (expanded = !expanded)}
  >
    <SessionGlyph kind="agent" agentKind={choice.agent} size={11} />
    <span class="what"><span class="agent">{agentName}</span>{#each line as part (part)}<span class="part">{part}</span>{/each}</span>
    <Chevron open={expanded} />
  </button>
  {#if expanded}
    <ThreadOptions {choice} {chatAgent} onChange={(next) => (choice = next)} />
  {/if}
  <div class="actions">
    <button type="button" class="opt primary" title="{startLabel} ({mac ? "⌘" : "Ctrl+"}Enter)" onclick={start}>
      {startLabel}<kbd>{mac ? "⌘↩" : "Ctrl+↩"}</kbd>
    </button>
  </div>
</div>

<style>
  /* Above the composer at its right, where the button is; the overlay
     surface recipe (app.css) gives the edge, fill and shadow. */
  .new-thread {
    right: var(--composer-pad-x, 10px);
    bottom: calc(100% - 2px);
    z-index: 11;
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: min(340px, calc(100% - 2 * var(--composer-pad-x, 10px)));
    box-sizing: border-box;
    padding: 10px;
    border-radius: 12px;
    animation: rise 0.12s ease;
  }
  /* Beside a rail row: fixed in the window, under the shared menu (90) so
     the Agent and Model pickers open over it. */
  .new-thread.beside {
    position: fixed;
    right: auto;
    bottom: auto;
    z-index: 80;
    width: min(340px, calc(100vw - 16px));
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    max-height: 11em;
    resize: none;
    overflow-y: auto;
    padding: 7px 10px;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: none;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-sm);
    line-height: 1.5;
    outline: none;
    transition: border-color 0.12s ease;
  }
  textarea:focus {
    border-color: var(--focus-edge);
  }
  textarea::placeholder {
    color: var(--muted);
    opacity: 0.85;
  }
  .actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
  /* What the thread will be, as one quiet line that opens the rows. */
  .more {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
    padding: 4px 6px;
    border: none;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .more:hover,
  .more[aria-expanded="true"] {
    color: var(--fg);
  }
  .more:hover {
    background: var(--hover-tint);
  }
  .more:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .more :global(.chev) {
    opacity: 0.55;
  }
  .what {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
  }
  .agent {
    color: var(--fg);
  }
  .part::before {
    content: " · ";
    opacity: 0.6;
  }
  .opt kbd {
    margin-left: 7px;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
  }
  .opt:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  @media (prefers-reduced-motion: reduce) {
    .new-thread {
      animation: none;
    }
  }
</style>
