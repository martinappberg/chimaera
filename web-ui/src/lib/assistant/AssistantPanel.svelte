<script lang="ts">
  /**
   * chi attached: the window's one right-hand side pane, holding the same
   * conversation the card asks, in full. A sibling of the pane cards (same
   * radius and edge), never a tab: it cannot be mixed into a pane's tabs,
   * split or dragged between panes. On a window too narrow to keep the panes
   * usable it lies over the stage's right edge instead of crushing them.
   * The shell (width, resize edge, overlay rule) is the old Mastermind
   * panel's, with its state (`dashboard/mastermindPanelState.svelte.ts`).
   */
  import { openSettingsAt } from "../settings/jump";
  import VoiceTools from "./VoiceTools.svelte";
  import { VoiceCall, voiceAvailable } from "./voiceCall.svelte";
  import KaiEmpty from "./KaiEmpty.svelte";
  import ChatView from "../chat/ChatView.svelte";
  import type { OpenPathFn } from "../chat/paths";
  import { keyHintSuffix } from "../shared/keybindings";
  import { startResizeDrag } from "../shared/resizeDrag";
  import type { Session } from "../workspace/sessions";
  import {
    mastermindPanel,
    panelOverlays,
    setMastermindPanelDrag,
    setMastermindPanelWidth,
    PANEL_DEFAULT,
    PANEL_MAX,
    PANEL_MIN,
    STAGE_MIN,
  } from "../dashboard/mastermindPanelState.svelte";
  import { untrack } from "svelte";
  import { acquireChat, releaseChat } from "../chat/chatPool";
  import { askAssistant, assistantControls, assistantMarkStale, assistantUi, adoptCarriedPassage, assistantPassageWaiting, dropAssistantMark, releaseAssistantMark, setAssistantAttached, setAssistantOpen, takeAssistantAsk } from "./assistantState.svelte";
  import { activeSelection } from "../shared/reference";
  import { composeAssistantMessage, latestExchange, SPIN_OFF_ASK } from "./context";
  import { insertIntoComposer } from "../chat/composerBus";
  import { insertReplyTags, quoteTag } from "../chat/replyTags";
  import { contextMenu } from "../shared/contextMenu.svelte";
  import NewThreadPopover from "../chat/NewThreadPopover.svelte";
  import ThreadGlyph from "../chat/ThreadGlyph.svelte";
  import type { ThreadStart } from "../chat/threadOptions";
  import { getAgentDefault } from "../workspace/launcher";

  interface Props {
    session: Session;
    /** The window body's width (rail + stage + this): docked or overlaid. */
    hostWidth: number;
    onOpenFile: (path: string) => void;
    onOpenPath: OpenPathFn;
    /** Start a new agent session from this brief. */
    onSpinOff: (brief: string, how?: { agent?: string; model?: string; worktree?: boolean }) => void;
    /** The agents kai can run on here, and the switch to another of them
     *  (a new conversation on that agent). */
    agents: ("claude" | "codex")[];
    onUseAgent: (agent: "claude" | "codex") => Promise<void>;
  }
  let { session, hostWidth, onOpenFile, onOpenPath, onSpinOff, agents, onUseAgent }: Props = $props();

  const dragWidth = $derived(mastermindPanel.dragWidth);
  const preferred = $derived(dragWidth ?? mastermindPanel.width);
  const overlay = $derived(panelOverlays(hostWidth, preferred));
  const maxWidth = $derived(
    hostWidth > 0 ? Math.max(PANEL_MIN, Math.min(PANEL_MAX, hostWidth - (overlay ? 48 : STAGE_MIN))) : PANEL_MAX,
  );
  const width = $derived(Math.min(preferred, maxWidth));

  function onResizeDown(e: PointerEvent): void {
    if (e.button !== 0) return;
    const startW = width;
    setMastermindPanelDrag(startW);
    startResizeDrag(e, {
      axis: "x",
      initial: startW,
      frame: false,
      escape: false,
      cancelRestores: false,
      compute: (x, startX) => Math.min(Math.max(startW + (startX - x), PANEL_MIN), maxWidth),
      apply: (w) => {
        setMastermindPanelDrag(w);
      },
      onEnd: () => {
        if (dragWidth !== null) setMastermindPanelWidth(dragWidth);
        setMastermindPanelDrag(null);
      },
    });
  }

  let focused = $state(false);
  let cardEl = $state<HTMLElement | null>(null);
  function syncFocus(): void {
    focused = cardEl !== null && cardEl.contains(document.activeElement);
  }
  // A question asked from elsewhere (the reply box's side question) goes
  // into this conversation with its context, as the card would send it.
  // Held until the chat is connected; a refused send says so in the pane.
  let sendError = $state<string | null>(null);
  let held = $state<ReturnType<typeof acquireChat> | null>(null);
  const exchange = $derived(latestExchange(held?.store.blocks ?? []));
  const running = $derived(held?.store.running ?? false);
  const briefing = $derived(exchange?.question === SPIN_OFF_ASK);
  /** Nothing asked yet, said only once the conversation has loaded. */
  const empty = $derived(held !== null && held.store.liveEpoch > 0 && held.store.initialized && exchange === null && !running);
  /** This pane asked for the brief and has not started its session yet. */
  let spinning = $state(false);
  $effect(() => {
    if (!spinning || !briefing || running || exchange === null || exchange.answer === "") return;
    const brief = exchange.answer;
    untrack(() => {
      spinning = false;
      const how = spinHow;
      const words = spinWith;
      spinHow = {};
      spinWith = "";
      onSpinOff(words === "" ? brief : `${brief}\n\n${words}`, how);
    });
  });
  // A passage handed over that is not a chat's (a file's selection) stays
  // marked by the range kai holds until it is asked about, another
  // selection is made, or the pane goes. A chat's passage is marked by its
  // tag in this pane's draft instead (`chat/ReplyMarks.svelte`).
  $effect(() => {
    if (running || ($activeSelection !== null && assistantMarkStale())) dropAssistantMark();
  });
  const wsId = untrack(() => session.workspace_id);
  $effect(() => () => releaseAssistantMark(wsId));
  // Docked from the card with a passage held: it comes along (whichever
  // of the two, this mounting or the card going, happens first).
  $effect(() => {
    if (assistantPassageWaiting()) untrack(() => adoptCarriedPassage(wsId));
  });
  /** The hand-off's options card (the one a thread starts from), open. */
  let handing = $state(false);
  let onward = $state<HTMLElement | null>(null);
  let spinHow: { agent?: string; model?: string; worktree?: boolean } = {};
  let spinWith = "";
  function spinOff(first: ThreadStart): void {
    handing = false;
    spinHow = { agent: first.agent ?? undefined, model: first.model, worktree: first.worktree };
    spinWith = first.prompt ?? "";
    if (first.context !== true) {
      const how = spinHow;
      spinHow = {};
      onSpinOff(spinWith, how);
      spinWith = "";
      return;
    }
    spinning = true;
    sendError = held !== null && held.socket.send({ type: "send", blocks: [{ type: "text", text: SPIN_OFF_ASK }] })
      ? null
      : "Not connected, so it was not sent. Try again.";
    if (sendError !== null) spinning = false;
  }
  const call = $derived(assistantUi.voice);
  function talk(): void {
    if (call || !canTalk() || running) return;
    VoiceCall.begin(session.workspace_id, Promise.resolve(session.id));
    setAssistantAttached(false);
  }
  const canTalk = voiceAvailable(() => session.workspace_id, () => agents.includes("codex") && session.agent_kind === "codex");

  function openMenu(e: MouseEvent): void {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    contextMenu.openAtPoint(
      box.right,
      box.bottom + 4,
      [
        // The same choice the card's menu gives, where there is one.
        ...(agents.length > 1
          ? (["claude", "codex"] as const).map((a) => ({
              label: a === "claude" ? "Answer with Claude" : "Answer with Codex",
              checked: session.agent_kind === a,
                disabled: running || !!call,
              onSelect: () => {
                if (session.agent_kind === a) return;
                sendError = null;
                onUseAgent(a).catch((err: unknown) => {
                  sendError = `Could not switch: ${err instanceof Error ? err.message : String(err)}`;
                });
              },
            }))
          : []),
        {
          label: "Model and settings",
          checked: assistantControls.shown,
          onSelect: () => (assistantControls.shown = !assistantControls.shown),
        },
        { label: "Turn off in Settings…", onSelect: () => openSettingsAt("mastermind.enabled") },
      ],
      { alignRight: true },
    );
  }
  $effect(() => {
    const id = session.id;
    const chat = acquireChat(id);
    held = chat;
    $effect(() => {
      if (assistantUi.ask === null || !chat.store.connected) return;
      untrack(() => {
        const a = takeAssistantAsk();
        if (a === null) return;
        if (a.words === "") {
          // A passage with no words yet: quoted into the composer.
          const sel = a.snapshot.ctx.selection;
          const passage = sel?.text ?? "";
          // A chat's passage (its place reads "agent NAME (ID)") goes in
          // as a quote tag that names that chat, so it stays marked there
          // while the tag is in this draft; anything else as quoted lines.
          const from = /^agent .* \(([^()\s]+)\)$/.exec(sel?.where ?? "")?.[1];
          const tag = from !== undefined ? quoteTag(passage) : null;
          if (tag !== null) insertReplyTags(id, [{ ...tag, from }]);
          else if (passage !== "") insertIntoComposer(id, passage.split("\n").map((l) => `> ${l}`).join("\n"), "block");
          return;
        }
        const text = composeAssistantMessage(a.snapshot.ctx, a.words);
        sendError = chat.socket.send({ type: "send", blocks: [{ type: "text", text }] })
          ? null
          : "Not connected, so the side question was not sent. Ask it again.";
      });
    });
    return () => {
      held = null;
      releaseChat(id);
    };
  });
  // A summon (the shortcut, the χ) puts the keyboard in the composer.
  $effect(() => {
    if (assistantUi.focus === 0) return;
    queueMicrotask(() => cardEl?.querySelector<HTMLElement>("textarea, [contenteditable='true']")?.focus());
  });
</script>

<!-- Over the stage (a window too narrow to dock it), the card is an overlay
     to a pane view: a native page is drawn above the DOM and would cover it. -->
<aside
  class="chipanel"
  class:overlay
  data-overlay={overlay ? "" : undefined}
  class:resizing={dragWidth !== null}
  style:width="{width + (overlay ? 16 : 8)}px"
  aria-label="kai, the workspace assistant"
>
  <div
    class="resize"
    role="separator"
    aria-orientation="vertical"
    aria-label="Resize kai"
    title="drag to resize · double-click to reset"
    onpointerdown={onResizeDown}
    ondblclick={() => setMastermindPanelWidth(PANEL_DEFAULT)}
  ></div>
  <div class="card" class:focused bind:this={cardEl} onfocusin={syncFocus} onfocusout={() => queueMicrotask(syncFocus)}>
    <div class="head">
      <span class="glyph" aria-hidden="true">χ</span>
      <span class="name">kai</span>
      <span class="grow"></span>
      {#if call}
        <VoiceTools active={call} />
      {:else}
        <button
          type="button"
          class="act"
          bind:this={onward}
          data-thread-host="chi-pane"
          title="Continue in a new session"
          aria-label="Continue in a new session"
          aria-haspopup="dialog"
          aria-expanded={handing}
          disabled={running || exchange === null}
          onclick={() => (handing = !handing)}
        >
          <ThreadGlyph size={14} />
        </button>
      {/if}
      <button type="button" class="act" title="More" aria-label="More" aria-haspopup="menu" onclick={openMenu}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 12h.01M12 12h.01M18 12h.01" /></svg>
      </button>
      <button type="button" class="act" title="Float as a card" aria-label="Float as a card" onclick={() => { if (call) call.compact = false; setAssistantAttached(false); }}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 4h9a2 2 0 0 1 2 2v9M4 10a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z" /></svg>
      </button>
      <button type="button" class="act" title={call ? "Close kai and stop voice" : `Close${keyHintSuffix("mastermind")}`} aria-label="Close kai" onclick={() => setAssistantOpen(false)}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
      </button>
    </div>
    {#if assistantUi.voiceError}<div class="err" role="alert">{assistantUi.voiceError}</div>{/if}
    {#if sendError !== null}<div class="err" role="alert">{sendError}</div>{/if}
    <div class="chat" class:blank={empty}>
      {#key session.id}
        <ChatView {session} voiceExchange={call} onTalk={!call && canTalk() ? talk : undefined} {focused} bare={!assistantControls.shown} visible {onOpenFile} {onOpenPath} />
      {/key}
      {#if call && empty && !call.lines.length}
        <div class="listening" role="status">{call.status}</div>
      {:else if empty && !call}<KaiEmpty fill starters={$activeSelection === null} onAsk={(words) => askAssistant(words)} />{/if}
    </div>
  </div>
</aside>
{#if handing && onward !== null}
  <NewThreadPopover
    draft=""
    chatAgent=""
    host="chi-pane"
    anchor={onward}
    startLabel="Start session"
    initial={{ agent: getAgentDefault().agent, context: true }}
    onStart={(first) => spinOff(first)}
    onClose={() => (handing = false)}
  />
{/if}

<style>
  .chipanel {
    position: relative;
    flex: none;
    display: flex;
    min-width: 0;
    min-height: 0;
    /* The stage's own 8px padding is the gap on the left; match it on the
       other three sides so the card lines up with the pane cards. */
    padding: 8px 8px 8px 0;
    background: var(--bg);
    animation: chi-in 0.16s ease-out;
    /* Its width is always set (the `width` prop), so the header can ask how
       wide the pane is (App's Windows title-row rules). */
    container: chi-panel / inline-size;
  }
  .chipanel.overlay {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    z-index: 25;
    padding: 8px;
    background: transparent;
  }

  .card {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    border: 1px solid var(--edge);
    border-radius: 10px;
    overflow: hidden;
    transition: border-color 0.12s ease;
  }
  .card.focused {
    border-color: var(--focus-edge);
  }
  .overlay .card {
    box-shadow: -14px 0 36px rgba(0, 0, 0, 0.22);
  }

  /* The resize edge: the rail-resize idiom — invisible until hovered or
     dragged, then an accent hairline in the gap beside the card. */
  .resize {
    position: absolute;
    top: 8px;
    bottom: 8px;
    left: -6px;
    width: 10px;
    cursor: col-resize;
    z-index: 2;
  }
  .overlay .resize {
    left: 2px;
  }
  .resize::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: 4px;
    width: 2px;
    border-radius: 1px;
    background: transparent;
    transition: background-color 0.12s ease;
  }
  .resize:hover::after,
  .resizing .resize::after {
    background: color-mix(in srgb, var(--accent) 60%, transparent);
  }
  .resizing {
    user-select: none;
  }

  @keyframes chi-in {
    from {
      opacity: 0;
      transform: translateX(10px);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .chipanel {
      animation: none;
    }
  }

  .head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    height: var(--pane-tab-height, 30px);
    padding: 0 5px 0 11px;
    border-bottom: 1px solid var(--edge);
  }
  .glyph {
    font-family: "STIX Two Math", "Cambria Math", "Times New Roman", Georgia, serif;
    font-style: italic;
    font-size: 17px;
    line-height: 1;
    color: var(--accent-text);
    margin-right: 5px;
  }
  /* The one part of the header that gives way: on Windows the header also
     leaves the window buttons' room (App's `.chipanel` title-row rules), and
     a large interface font can then squeeze it at the narrowest width; the
     buttons never shrink. */
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--name-font);
    font-size: var(--text-sm);
    color: var(--muted);
  }
  .grow {
    flex: 1;
  }
  .act {
    appearance: none;
    flex: none;
    width: 24px;
    height: 24px;
    display: grid;
    place-items: center;
    padding: 0;
    border: 0;
    border-radius: 5px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }
  .act:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .act:hover {
    color: var(--fg);
    background: var(--row-hover);
  }
  .act:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .act svg {
    width: 15px;
    height: 15px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .err {
    flex: none;
    padding: 6px 12px;
    color: var(--err);
    font-size: var(--text-sm);
    border-bottom: 1px solid var(--edge);
  }
  /* Ours says it instead of the chat's own "… is ready" line. */
  .listening {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    pointer-events: none;
    color: var(--muted);
  }
  .chat.blank :global(.empty[role="status"]) {
    display: none;
  }
  .chat {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
</style>
