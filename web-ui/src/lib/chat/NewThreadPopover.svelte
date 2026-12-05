<script lang="ts">
  import { untrack } from "svelte";
  import { contextMenu } from "../shared/contextMenu.svelte";
  import { dismiss, type DismissReason } from "../shared/dismiss";
  import { focusOnMount } from "../shared/focusOnMount";
  import ThreadGlyph from "./ThreadGlyph.svelte";
  import ThreadOptions from "./ThreadOptions.svelte";
  import { threadStart, type ThreadChoice, type ThreadStart } from "./threadOptions";

  /**
   * The composer's "New thread": a small card above the composer with what
   * the thread should do (the draft, when there is one; empty starts a clean
   * thread), the same Agent / Model / Worktree rows as a suggested thread,
   * and Start thread (⌘/Ctrl-Enter). Escape or a press outside closes it.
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
  }
  let { draft, chatAgent, onStart, onClose, host }: Props = $props();

  const initial = untrack(() => draft);
  let prompt = $state(initial);
  let choice = $state<ThreadChoice>(untrack(() => ({ agent: chatAgent, model: null, worktree: false })));
  let root = $state<HTMLElement | null>(null);
  const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

  function start(): void {
    onStart(threadStart(choice, chatAgent, prompt), initial.trim() !== "");
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.isComposing) {
      e.preventDefault();
      start();
    }
  }

  /** Put the caret at the end of a prefilled draft. */
  function caretToEnd(node: HTMLTextAreaElement): void {
    queueMicrotask(() => node.setSelectionRange(node.value.length, node.value.length));
  }
</script>

<div
  class="new-thread overlay-surface"
  role="dialog"
  aria-label="New thread"
  data-thread-host={host}
  bind:this={root}
  use:dismiss={{
    enabled: true,
    // Pane-local: another pane's Escape (a terminal's) is its own.
    region: () => root?.closest("[data-pane-id]") ?? document.body,
    keepOpenWithin: `[data-thread-host="${host}"]`,
    onDismiss: (reason) => {
      // A press or Escape meant for the open menu is the menu's.
      if (contextMenu.open) return;
      onClose(reason);
    },
  }}
>
  <div class="head">
    <ThreadGlyph size={12} />
    <span>New thread</span>
  </div>
  <textarea
    bind:value={prompt}
    rows="3"
    maxlength="8000"
    placeholder="What should the thread do?"
    aria-label="What should the thread do?"
    use:focusOnMount
    use:caretToEnd
    onkeydown={onKeydown}
  ></textarea>
  <ThreadOptions {choice} {chatAgent} onChange={(next) => (choice = next)} />
  <div class="actions">
    <span class="hint" aria-hidden="true">{prompt.trim() === "" ? "Starts a clean thread" : ""}</span>
    <button type="button" class="opt primary" title="Start thread ({mac ? "⌘" : "Ctrl+"}Enter)" onclick={start}>
      Start thread<kbd>{mac ? "⌘↩" : "Ctrl+↩"}</kbd>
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
    width: min(380px, calc(100% - 2 * var(--composer-pad-x, 10px)));
    box-sizing: border-box;
    padding: 10px 12px 10px;
    border-radius: 12px;
    animation: rise 0.12s ease;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 7px;
    color: var(--muted);
    font-size: var(--text-xs);
    font-weight: 500;
  }
  textarea {
    width: 100%;
    box-sizing: border-box;
    min-height: 4.6em;
    max-height: 12em;
    resize: vertical;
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
    gap: 8px;
  }
  .hint {
    flex: 1;
    min-width: 0;
    color: var(--muted);
    font-size: var(--text-xs);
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
