<script lang="ts">
  /**
   * chi, the workspace assistant, as a floating card: a header, the latest
   * exchange, one field. Closed, chi is only the χ in the rail's footer
   * (`App.svelte`); the card rises from there, can be dragged anywhere, and
   * can be attached as the window's side pane (`AssistantPanel.svelte`).
   * The conversation is the workspace's bound Mastermind chat (the daemon's
   * privileged session), created on the first question.
   *
   * It never opens or takes the keyboard unasked: the shortcut or the χ opens
   * it, Escape closes it and gives the keyboard back. Every question carries
   * what the window showed when it was asked (`assistantState.svelte.ts`,
   * `context.ts`); the user manages none of it. The few choices there are
   * (which agent, back to its corner) sit behind the header's menu.
   *
   * A spoken question (the mic) is answered aloud with the device's voice,
   * and any key or press stops it.
   */
  import { tick, untrack } from "svelte";
  import { contextMenu, type ContextMenuEntry } from "../shared/contextMenu.svelte";
  import ChatView from "../chat/ChatView.svelte";
  import SpinOff from "./SpinOff.svelte";
  import Markdown from "../chat/Markdown.svelte";
  import { acquireChat, releaseChat, type ChatTransport } from "../chat/chatPool";
  import type { OpenPathFn } from "../chat/paths";
  import type { ChatStore } from "../chat/store.svelte";
  import { Dictation, hostCanDictate } from "../chat/voice.svelte";
  import { ApiError } from "../net/api";
  import { resolvedTheme } from "../settings/store.svelte";
  import { keyHintSuffix } from "../shared/keybindings";
  import { activeSelection } from "../shared/reference";
  import { getAgentDefault } from "../workspace/launcher";
  import { putMastermind, type Session } from "../workspace/sessions";
  import {
    assistantControls,
    assistantNear,
    assistantSnapshot,
    assistantUi,
    setAssistantAttached,
    setAssistantOpen,
    setAssistantPlace,
    takeAssistantAsk,
    type AssistantPlace,
    type AssistantSnapshot,
  } from "./assistantState.svelte";
  import { composeAssistantMessage, latestExchange, SPIN_OFF_ASK } from "./context";
  import { followToBottom } from "../chat/composerBus";

  interface Props {
    wsId: string;
    /** The workspace's binding; null until the first question creates it. */
    cfg: { session_id: string; mode: "ask" | "auto"; agent?: string } | null;
    session: Session | null;
    /** Re-read the workspaces (the binding) after a create. */
    refresh: () => Promise<void>;
    onOpenPath?: OpenPathFn;
    onOpenFile: (path: string) => void;
    /** It replied unseen, or waits on the user: open on that, not minimal. */
    attention: boolean;
    /** Start a new agent session from this brief. */
    onSpinOff: (brief: string) => void;
  }
  let { wsId, cfg, session, refresh, onOpenPath, onOpenFile, attention, onSpinOff }: Props = $props();

  type Agent = "claude" | "codex";
  const AGENT_KEY = "chimaera.assistant.agent";
  /** Speech stops here: an answer is short, and a long one is read, not heard. */
  const SPEAK_MAX = 700;
  const DRAG_SLOP = 4;
  /** A card dropped this close to its home goes home. */
  const SNAP_HOME = 56;

  function readAgent(): Agent {
    try {
      const v = localStorage.getItem(AGENT_KEY);
      if (v === "claude" || v === "codex") return v;
    } catch {
      // storage blocked: the launcher's default below
    }
    return getAgentDefault().agent === "codex" ? "codex" : "claude";
  }
  let agent = $state<Agent>(readAgent());

  let creating = $state(false);
  let error = $state<string | null>(null);
  /** The PUT's row, until the roster snapshot carries it. */
  let justCreated = $state<Session | null>(null);

  const live = $derived.by(() => {
    if (cfg === null) return null;
    if (session !== null) return session.alive ? session : null;
    return justCreated !== null && justCreated.id === cfg.session_id ? justCreated : null;
  });
  const failed = $derived(cfg !== null && session !== null && session.agent_state === "errored");
  const boundAgent = $derived(cfg === null ? null : (cfg.agent ?? session?.agent_kind ?? null));
  const shownAgent = $derived<string>(boundAgent ?? agent);

  // Keyed on the id string: every roster snapshot is a fresh session object.
  const chatId = $derived(live !== null && live.ui === "chat" ? live.id : null);
  let chat = $state<{ store: ChatStore; socket: ChatTransport } | null>(null);
  $effect(() => {
    const id = chatId;
    if (id === null) {
      chat = null;
      return;
    }
    chat = acquireChat(id);
    return () => {
      releaseChat(id);
      chat = null;
    };
  });

  type Block = Record<string, unknown>;
  let draft = $state("");
  /** Blocks waiting for the chat to exist and connect. */
  let queued = $state<Block[] | null>(null);
  /** The words just asked, shown until the transcript carries them. */
  let asked = $state<string | null>(null);
  /** What the window showed when the card last took the keyboard: the
   *  selection is gone once the field has it, so it is held from then. */
  let snap = $state<AssistantSnapshot>(assistantSnapshot());
  // What chi holds is shown where it is: the selected text keeps a tint in
  // its own view for as long as the next question is about it (the CSS
  // Custom Highlight API, as the reply box does), not as a copy in the card.
  const HELD = "chi-held";
  let heldRange = $state<Range | null>(null);
  /** With a fresh snapshot: keep the document's selection range, if the
   *  snapshot's selection is text that is selected in the page right now. */
  function hold(): void {
    const sel = document.getSelection();
    const live = sel !== null && !sel.isCollapsed && sel.rangeCount > 0 ? sel.getRangeAt(0) : null;
    const held = snap.ctx.selection?.text.replace(/\s+/g, " ").trim() ?? "";
    const shown = live?.toString().replace(/\s+/g, " ").trim() ?? "";
    // Only when the page's selection IS what chi holds: a terminal, editor
    // or region selection lives in its view's own state, and an older text
    // selection elsewhere must not be tinted in its name.
    const same = held !== "" && shown !== "" && (shown === held || shown.startsWith(held) || held.startsWith(shown));
    heldRange = live !== null && same && !(root?.contains(live.commonAncestorContainer) ?? false) ? live.cloneRange() : null;
  }
  $effect(() => {
    const range = snap.ctx.selection !== null ? heldRange : null;
    const registry = typeof CSS !== "undefined" ? (CSS as { highlights?: Map<string, unknown> }).highlights : undefined;
    const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight;
    if (range === null || registry === undefined || Highlight === undefined) return;
    registry.set(HELD, new Highlight(range));
    return () => void registry.delete(HELD);
  });
  // It follows what is marked while it is open: a new selection made
  // elsewhere replaces the held one at once, and a selection dropped
  // elsewhere drops it. Only the field taking the keyboard keeps it (that
  // is what ends the page's selection, not the user).
  $effect(() => {
    const sel = $activeSelection;
    untrack(() => {
      const inCard = root !== null && root.contains(document.activeElement);
      // Its own conversation (the largest size) is never its subject.
      const own = root !== null && root.contains(document.getSelection()?.anchorNode ?? null);
      if (own) return;
      if (sel !== null) {
        handed = false;
        unreferenced = false;
        snap = assistantSnapshot();
        hold();
      } else if (!inCard && !handed && snap.ctx.selection !== null) {
        snap = { ...snap, ctx: { ...snap.ctx, selection: null }, image: null };
        heldRange = null;
      }
    });
  });
  /** The held passage was handed over (the reply box's χ), so the page's
   *  selection ending does not drop it. */
  let handed = false;
  /** What the window shows now (the app's layout is reactive state). */
  const now = $derived(assistantSnapshot());
  /** A question's context: the window as it is, with the held selection. */
  function context(): AssistantSnapshot {
    const fresh = assistantSnapshot();
    if (unreferenced) return { ctx: { ...fresh.ctx, selection: null }, image: null, label: fresh.label };
    if (fresh.ctx.selection !== null || snap.ctx.selection === null) return fresh;
    return { ctx: { ...fresh.ctx, selection: snap.ctx.selection }, image: snap.image, label: snap.label };
  }
  /** The user took the reference out of the field: it stays out until
   *  something else is selected. */
  let unreferenced = $state(false);
  /** What the next question is about, shown as a chip in the field (and
   *  tinted in its own view where it is page text). */
  const referenced = $derived(unreferenced ? null : (snap.ctx.selection ?? now.ctx.selection));
  const refLabel = $derived.by(() => {
    if (referenced === null) return "";
    const text = referenced.text.replace(/\s+/g, " ").trim();
    if (text === "") return referenced.image ? "a region" : referenced.where;
    return text.length > 44 ? `${text.slice(0, 43)}…` : text;
  });
  function unreference(): void {
    unreferenced = true;
    handed = false;
    heldRange = null;
    if (snap.ctx.selection !== null) snap = { ...snap, ctx: { ...snap.ctx, selection: null }, image: null };
    field?.focus();
  }
  /** The next finished reply is read aloud (it answers a spoken question). */
  let speakNext = false;
  let speaking = $state(false);

  let root = $state<HTMLElement | null>(null);
  let field = $state<HTMLTextAreaElement | null>(null);
  /** What had the keyboard before the card took it. */
  let opener: HTMLElement | null = null;

  const running = $derived(chat?.store.running ?? false);
  const waiting = $derived(creating || queued !== null);
  const needsYou = $derived(session !== null && session.alive && session.agent_state === "needs_permission");

  /** The latest exchange: the last thing asked and what came after it. */
  const exchange = $derived(latestExchange(chat?.store.blocks ?? []));
  // The transcript caught up with what was asked: it is the source again.
  $effect(() => {
    if (asked !== null && exchange !== null && exchange.question === asked) asked = null;
  });
  const question = $derived(asked ?? exchange?.question ?? null);
  const answer = $derived(asked !== null ? "" : (exchange?.answer ?? ""));

  // Spun off: chi writes a brief, and the card it ends in starts a session.
  const briefing = $derived(question === SPIN_OFF_ASK);
  let briefGone = $state<string | null>(null);
  function spinOff(): void {
    briefGone = null;
    if (size === "l") size = "m";
    void ask(SPIN_OFF_ASK, assistantSnapshot(), false);
  }

  function toBase64(blob: Blob): Promise<string> {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result).replace(/^data:[^,]*,/, ""));
      reader.onerror = () => reject(reader.error ?? new Error("unreadable image"));
      reader.readAsDataURL(blob);
    });
  }

  async function create(): Promise<void> {
    if (creating) return;
    creating = true;
    error = null;
    try {
      justCreated = await putMastermind(wsId, {
        agent,
        mode: "auto",
        theme: resolvedTheme(),
        // A side chat answers in a breath: the quick model, where one is named.
        ...(agent === "claude" ? { model: "sonnet" } : {}),
      });
      await refresh();
    } catch (e) {
      error = e instanceof ApiError ? e.message : String(e);
      queued = null;
      asked = null;
    } finally {
      creating = false;
    }
  }

  function deliver(blocks: Block[]): void {
    if (chat === null) return;
    if (!chat.socket.send({ type: "send", blocks })) {
      error = "Not connected, so it was not sent. Try again.";
      asked = null;
    }
  }

  /** False when the question was not taken (empty, or one is still on its
   *  way to a chat that is starting): the caller keeps the words. */
  async function ask(words: string, from: AssistantSnapshot, spoken: boolean): Promise<boolean> {
    const text = words.trim();
    if (text === "" || waiting) return false;
    hush();
    error = null;
    const blocks: Block[] = [{ type: "text", text: composeAssistantMessage(from.ctx, text) }];
    if (from.image !== null) {
      try {
        blocks.push({ type: "image", media_type: "image/png", data: await toBase64(from.image) });
      } catch {
        // the words still go; the context line says a region was selected
      }
    }
    speakNext = spoken;
    asked = text;
    handed = false;
    if (snap.ctx.selection !== null) snap = { ...snap, ctx: { ...snap.ctx, selection: null }, image: null };
    if (chat !== null && chat.store.connected) deliver(blocks);
    else {
      queued = blocks;
      if (live === null) void create();
    }
    return true;
  }
  // The chat a question waits for ended before it connected (or could not
  // start): the question is given up, so the next one can start it again.
  $effect(() => {
    if (queued === null || creating) return;
    if (failed || (cfg !== null && session !== null && !session.alive)) {
      untrack(() => {
        queued = null;
        asked = null;
        error = "The assistant stopped before it could answer. Ask again to restart it.";
      });
    }
  });
  $effect(() => {
    if (queued === null || chat === null || !chat.store.connected) return;
    const blocks = queued;
    untrack(() => {
      queued = null;
      deliver(blocks);
    });
  });

  // A question asked from elsewhere (the reply box's side question).
  $effect(() => {
    if (assistantUi.ask === null) return;
    untrack(() => {
      const a = takeAssistantAsk();
      if (a !== null) {
        snap = a.snapshot;
        heldRange = null;
        unreferenced = false;
        if (a.words === "") {
          // A passage with no words yet: hold it and wait for them.
          handed = true;
          if (size === "l") size = "m";
          void tick().then(() => field?.focus());
        } else void ask(a.words, a.snapshot, false);
      }
    });
  });

  // A summon: remember who had the keyboard and what the window showed.
  $effect(() => {
    if (assistantUi.focus === 0) return;
    untrack(() => {
      const active = document.activeElement;
      if (active instanceof HTMLElement && root !== null && !root.contains(active)) opener = active;
      snap = assistantSnapshot();
      hold();
      // The largest size has no field of its own: a selection brought to
      // chi is asked about from the exchange size, where it travels along.
      if (size === "l" && snap.ctx.selection !== null) size = "m";
      void tick().then(() => field?.focus());
    });
  });

  // --- replies: the dot, and speech for a spoken question ---------------------

  function plain(md: string): string {
    return md
      .replace(/```[\s\S]*?```/g, " ")
      .replace(/!\[[^\]]*\]\([^)]*\)/g, " ")
      .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
      .replace(/[`*_#>|]/g, "")
      .replace(/\s+/g, " ")
      .trim();
  }
  function speak(text: string): void {
    const synth = typeof window !== "undefined" ? window.speechSynthesis : undefined;
    const words = plain(text).slice(0, SPEAK_MAX);
    if (synth === undefined || words === "") return;
    synth.cancel();
    const u = new SpeechSynthesisUtterance(words);
    u.lang = navigator.language;
    u.onend = u.onerror = () => {
      speaking = false;
    };
    speaking = true;
    synth.speak(u);
  }
  function hush(): void {
    if (!speaking) return;
    window.speechSynthesis?.cancel();
    speaking = false;
  }
  $effect(() => {
    if (!speaking) return;
    window.addEventListener("keydown", hush, true);
    window.addEventListener("pointerdown", hush, true);
    return () => {
      window.removeEventListener("keydown", hush, true);
      window.removeEventListener("pointerdown", hush, true);
    };
  });
  $effect(() => () => window.speechSynthesis?.cancel());

  let wasRunning = false;
  $effect(() => {
    const on = running;
    untrack(() => {
      if (wasRunning && !on) {
        if (speakNext) {
          speakNext = false;
          if (exchange !== null) speak(exchange.answer);
        }
      }
      wasRunning = on;
    });
  });

  // --- voice in ---------------------------------------------------------------

  const dictation = new Dictation();
  let voiceSnap: AssistantSnapshot | null = null;
  $effect(() => () => dictation.cancel());
  async function toggleMic(): Promise<void> {
    if (!dictation.active) {
      hush();
      voiceSnap = context();
      await dictation.start({ keyterms: [] });
    } else if (dictation.state !== "finishing") {
      const text = await dictation.finish();
      if (text !== null) void ask(text, voiceSnap ?? snap, true);
    }
  }
  const heard = $derived([dictation.finals, dictation.interim].filter((s) => s !== "").join(" "));

  // --- the field --------------------------------------------------------------

  $effect(() => {
    void draft;
    const el = field;
    if (el === null) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 168)}px`;
    el.style.overflowY = el.scrollHeight > 168 ? "auto" : "hidden";
  });

  /** Three sizes, always the same three: one row to ask in (where it starts),
   *  the latest exchange (where asking takes it, or a reply that waits
   *  unseen), and the whole conversation. The header steps between them. */
  let size = $state<"s" | "m" | "l">(untrack(() => (attention ? "m" : "s")));
  $effect(() => {
    if (asked !== null || running || waiting || needsYou || failed || error !== null) {
      untrack(() => {
        if (size === "s") size = "m";
      });
    }
  });
  /** One step smaller: the conversation, the latest exchange, one row. */
  function shrink(): void {
    size = size === "l" ? "m" : "s";
  }
  // The whole conversation needs its chat: without one it is the exchange.
  $effect(() => {
    if (size === "l" && live === null) size = "m";
  });
  // The whole conversation opens where it is now: at its latest words.
  $effect(() => {
    if (size !== "l" || live === null) return;
    const id = live.id;
    const timers = [0, 120, 400].map((ms) => setTimeout(() => followToBottom(id), ms));
    return () => timers.forEach(clearTimeout);
  });
  const expanded = $derived(size !== "s");
  const hasMore = $derived(question !== null || error !== null || failed || needsYou);

  function close(): void {
    if (dictation.active) dictation.cancel();
    hush();
    setAssistantOpen(false);
    const back = opener;
    opener = null;
    if (back !== null && back.isConnected) back.focus();
  }

  function onFieldKey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === "Enter" && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      const words = draft;
      // Kept while an earlier question is still on its way.
      if (words.trim() === "" || waiting) return;
      draft = "";
      void ask(words, context(), false);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  }

  /** A press on the card from outside it: note what the window shows before
   *  the press moves the selection and the keyboard. */
  function onCardPress(): void {
    if (root !== null && !root.contains(document.activeElement)) {
      const active = document.activeElement;
      if (active instanceof HTMLElement) opener = active;
      snap = assistantSnapshot();
      hold();
    }
  }

  function useAgent(next: Agent): void {
    if (next === shownAgent) return;
    agent = next;
    try {
      localStorage.setItem(AGENT_KEY, next);
    } catch {
      // unpersisted
    }
    // A bound assistant is another agent's chat: the next one starts anew.
    if (cfg !== null) void create();
  }

  /** The few choices, out of sight until asked for. */
  function openMenu(e: MouseEvent): void {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const busy = waiting || running;
    const items: ContextMenuEntry[] = [
      { label: "Answer with Claude", checked: shownAgent === "claude", disabled: busy, onSelect: () => useAgent("claude") },
      { label: "Answer with Codex", checked: shownAgent === "codex", disabled: busy, onSelect: () => useAgent("codex") },
      {
        label: "Model and settings",
        checked: assistantControls.shown,
        disabled: live === null,
        onSelect: () => {
          assistantControls.shown = !assistantControls.shown;
          if (assistantControls.shown) size = "l";
        },
      },
      { label: "Continue in a new session", disabled: busy || exchange === null, onSelect: spinOff },
    ];
    contextMenu.openAtPoint(box.right, box.bottom + 4, items, { alignRight: true });
  }

  // --- where it sits ----------------------------------------------------------

  /** Home: hanging off the χ in the rail's footer, growing up from it. */
  let home = $state<{ left: number; bottom: number }>({ left: 8, bottom: 36 });
  function findHome(): void {
    const glyph = document.querySelector<HTMLElement>("[data-chi-home]");
    const box = glyph?.getBoundingClientRect();
    if (box === undefined || box.width === 0) {
      home = { left: 8, bottom: 36 };
      return;
    }
    const rail = glyph?.closest<HTMLElement>("[data-chi-rail]")?.getBoundingClientRect();
    home = { left: (rail?.left ?? 0) + 8, bottom: Math.max(8, window.innerHeight - box.top + 6) };
  }
  $effect(() => {
    void assistantUi.focus;
    findHome();
    window.addEventListener("resize", findHome);
    return () => window.removeEventListener("resize", findHome);
  });

  let within = $state(false);
  let drag: { dx: number; dy: number; x0: number; y0: number; moved: boolean; toggles: boolean } | null = null;
  let dragAt = $state<{ left: number; top: number } | null>(null);

  function onDragDown(e: PointerEvent, toggles = false): void {
    if (e.button !== 0 || root === null) return;
    const box = root.getBoundingClientRect();
    drag = { dx: e.clientX - box.left, dy: e.clientY - box.top, x0: e.clientX, y0: e.clientY, moved: false, toggles };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onDragMove(e: PointerEvent): void {
    if (drag === null || root === null) return;
    if (!drag.moved && Math.hypot(e.clientX - drag.x0, e.clientY - drag.y0) < DRAG_SLOP) return;
    drag.moved = true;
    const box = root.getBoundingClientRect();
    dragAt = {
      left: Math.min(Math.max(4, e.clientX - drag.dx), window.innerWidth - box.width - 4),
      top: Math.min(Math.max(4, e.clientY - drag.dy), window.innerHeight - box.height - 4),
    };
  }
  function onDragUp(): void {
    const d = drag;
    drag = null;
    if (d === null) return;
    if (!d.moved) {
      if (d.toggles && hasMore) size = "m";
      return;
    }
    if (root !== null && dragAt !== null) {
      const box = root.getBoundingClientRect();
      const right = window.innerWidth - dragAt.left - box.width;
      const bottom = window.innerHeight - dragAt.top - box.height;
      // Let go near where it came from: it is home again.
      const homeTop = window.innerHeight - home.bottom - box.height;
      if (Math.hypot(dragAt.left - home.left, dragAt.top - homeTop) < SNAP_HOME) {
        setAssistantPlace(null);
        dragAt = null;
        return;
      }
      const place: AssistantPlace = {
        h: dragAt.left <= right ? "left" : "right",
        x: Math.round(Math.min(dragAt.left, right)),
        v: dragAt.top <= bottom ? "top" : "bottom",
        y: Math.round(Math.min(dragAt.top, bottom)),
      };
      setAssistantPlace(place);
    }
    dragAt = null;
  }

  const place = $derived(assistantUi.place);
  const where = $derived(
    dragAt !== null
      ? `left:${dragAt.left}px;top:${dragAt.top}px`
      : assistantNear.at !== null
        ? `left:${assistantNear.at.x}px;top:${assistantNear.at.y}px`
      : place !== null
        ? `${place.h}:min(${place.x}px, calc(100vw - 120px));${place.v}:min(${place.y}px, calc(100vh - 80px))`
        : `left:${home.left}px;bottom:${home.bottom}px`,
  );
  // Whatever size it takes where it sits, all of it stays on screen: it is
  // pushed back in by as much as it would overhang (it grows away from its
  // anchor, and a tall one near an edge would lose its header).
  let shift = $state({ x: 0, y: 0 });
  function keepIn(): void {
    if (root === null || dragAt !== null) return;
    const box = root.getBoundingClientRect();
    const left = box.left - shift.x;
    const top = box.top - shift.y;
    const x = Math.max(8 - left, Math.min(0, window.innerWidth - 8 - (left + box.width)));
    const y = Math.max(8 - top, Math.min(0, window.innerHeight - 8 - (top + box.height)));
    if (x !== shift.x || y !== shift.y) shift = { x, y };
  }
  $effect(() => {
    void size;
    void where;
    void answer;
    void question;
    void tick().then(keepIn);
    window.addEventListener("resize", keepIn);
    // Its own growth too (the field, an answer streaming in), and once the
    // opening scale has settled (measured mid-way it reads a little short).
    const el = root;
    const seen = el !== null ? new ResizeObserver(keepIn) : null;
    if (el !== null) {
      seen?.observe(el);
      el.addEventListener("animationend", keepIn);
    }
    return () => {
      window.removeEventListener("resize", keepIn);
      seen?.disconnect();
      el?.removeEventListener("animationend", keepIn);
    };
  });
  /** Grows away from where it is anchored. */
  const origin = $derived(
    place === null ? "bottom left" : `${place.v} ${place.h}`,
  );
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="chi"
  class:dragging={dragAt !== null}
  class:large={size === "l"}
  onfocusin={() => (within = true)}
  onfocusout={() => queueMicrotask(() => (within = root !== null && root.contains(document.activeElement)))}
  bind:this={root}
  style="{where};transform-origin:{origin};translate:{dragAt !== null ? '0 0' : `${shift.x}px ${shift.y}px`}"
  role="dialog"
  aria-label="chi, the workspace assistant"
  tabindex="-1"
  onpointerdowncapture={onCardPress}
>
  {#if expanded}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="head"
    onpointerdown={(e) => {
      if (!(e.target as HTMLElement).closest("button")) onDragDown(e);
    }}
    onpointermove={onDragMove}
    onpointerup={onDragUp}
    onpointercancel={onDragUp}
    ondblclick={(e) => {
      if (!(e.target as HTMLElement).closest("button")) setAssistantPlace(null);
    }}
  >
    <span class="glyph" class:busy={running || waiting} aria-hidden="true">χ</span>
    <span class="name">chi</span>
    <span class="grow"></span>
    <button type="button" class="act" title="More" aria-label="More" aria-haspopup="menu" onclick={openMenu}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 12h.01M12 12h.01M18 12h.01" /></svg>
    </button>
    {#if live !== null && size === "m"}
      <button type="button" class="act" title="Show the whole conversation" aria-label="Show the whole conversation" onclick={() => (size = "l")}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7" /></svg>
      </button>
    {/if}
    {#if chatId !== null}
      <button
        type="button"
        class="act"
        title="Attach as a side pane"
        aria-label="Attach as a side pane"
        onclick={() => setAssistantAttached(true)}
      >
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2zM14 4v16" /></svg>
      </button>
    {/if}
    <button type="button" class="act" title="Minimize" aria-label="Minimize chi" onclick={shrink}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 12h12" /></svg>
    </button>
    <button type="button" class="act" title={`Close${keyHintSuffix("mastermind")}`} aria-label="Close chi" onclick={close}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
    </button>
  </div>

  {#if size === "l" && live !== null}
    <div class="full">
      {#key live.id}
        <ChatView session={live} focused={within} bare={!assistantControls.shown} visible {onOpenFile} onOpenPath={onOpenPath ?? (() => {})} />
      {/key}
    </div>
  {:else if question !== null || error !== null || failed || needsYou}
    <div class="body" aria-live="polite">
      {#if briefing}
        {#if briefGone === null || briefGone !== answer}
          <SpinOff
            brief={answer}
            writing={running || waiting || answer === ""}
            {onOpenPath}
            onStart={() => {
              briefGone = answer;
              onSpinOff(answer);
            }}
            onDismiss={() => (briefGone = answer)}
          />
        {:else}
          <div class="quiet">Handed to a new session.</div>
        {/if}
      {:else}
      {#if question !== null}<div class="q">{question}</div>{/if}
      {/if}
      {#if briefing}
        <!-- shown in the card above -->
      {:else if answer !== ""}
        <div class="a"><Markdown text={answer} streaming={running} visible {onOpenPath} /></div>
      {:else if question !== null && (running || waiting) && error === null}
        <div class="quiet">{creating ? "Starting…" : "Thinking…"}</div>
      {/if}
      {#if needsYou && chatId !== null}
        <button type="button" class="line" onclick={() => setAssistantAttached(true)}>It needs your OK to go on. Open it</button>
      {:else if failed && cfg !== null}
        <button type="button" class="line" onclick={() => setAssistantAttached(true)}>It couldn’t start. See why</button>
      {/if}
      {#if error !== null}<div class="err">{error}</div>{/if}
    </div>
  {/if}

  {/if}
  {#if size !== "l"}
  {#if !expanded}
    <!-- The grip every sheet has: take it here to move the card. -->
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="grab"
      title="Drag to move"
      onpointerdown={(e) => onDragDown(e)}
      onpointermove={onDragMove}
      onpointerup={onDragUp}
      onpointercancel={onDragUp}
      ondblclick={() => setAssistantPlace(null)}
    ><span></span></div>
    {#if answer !== ""}
      <!-- Small, but plainly a conversation: its last words, one line,
           and the way back into it. -->
      <button type="button" class="last" title="Show the conversation" onclick={() => (size = "m")}>
        <span class="last-text">{plain(answer).slice(0, 160)}</span>
      </button>
    {/if}
  {/if}
  <div class="ask" class:min={!expanded}>
    {#if !expanded}
      <!-- Minimal: the χ is the handle (drag it) and, where there is an
           exchange to show, the way to open it out. -->
      <button
        type="button"
        class="glyph handle"
        class:busy={running || waiting}
        title={hasMore ? "Show the last answer · drag to move" : "Drag to move"}
        aria-label={hasMore ? "Show the last answer" : "chi"}
        onpointerdown={(e) => onDragDown(e, true)}
        onpointermove={onDragMove}
        onpointerup={onDragUp}
        onpointercancel={onDragUp}
        onkeydown={(e) => {
          if ((e.key === "Enter" || e.key === " ") && hasMore) {
            e.preventDefault();
            size = "m";
          }
        }}>χ</button
      >
    {/if}
    {#if dictation.active}
      <div class="heard" aria-live="polite">{heard === "" ? "Listening…" : heard}</div>
    {:else}
      <div class="entry">
        {#if referenced !== null}
          <!-- What the question is about rides in the field, as a tag the
               user can take out; nothing else says it. -->
          <span class="ref" title={referenced.where}>
            <span class="ref-text">{refLabel}</span>
            <button
              type="button"
              class="ref-x"
              title="Ask without it"
              aria-label="Remove the reference"
              onpointerdown={(e) => e.preventDefault()}
              onclick={unreference}
            >
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
            </button>
          </span>
        {/if}
        <textarea
          bind:this={field}
          bind:value={draft}
          rows="1"
          placeholder="Ask chi"
          aria-label="Ask chi"
          spellcheck="true"
          onkeydown={(e) => {
            if (e.key === "Backspace" && draft === "" && referenced !== null) {
              e.preventDefault();
              unreference();
              return;
            }
            onFieldKey(e);
          }}
        ></textarea>
      </div>
    {/if}
    {#if hostCanDictate()}
      <button
        type="button"
        class="act mic"
        class:on={dictation.active}
        title={dictation.active ? "Stop and ask" : "Speak"}
        aria-label={dictation.active ? "Stop and ask" : "Speak"}
        aria-pressed={dictation.active}
        onclick={() => void toggleMic()}
      >
        <svg viewBox="0 0 24 24" aria-hidden="true"
          ><path d="M9 5a3 3 0 0 1 6 0v6a3 3 0 0 1-6 0zM5 11a7 7 0 0 0 14 0M12 18v3" /></svg
        >
      </button>
    {/if}
    {#if !expanded}
      <button type="button" class="act" title={`Close${keyHintSuffix("mastermind")}`} aria-label="Close chi" onclick={close}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
      </button>
    {/if}
  </div>
  {#if dictation.error !== null}
    <div class="err foot">{dictation.error}</div>
  {/if}
  {/if}
</div>

<style>
  .chi {
    position: fixed;
    z-index: 60;
    /* One width wherever it is: moving it never resizes it. */
    width: min(340px, calc(100vw - 16px));
    max-height: min(70vh, 560px);
    display: flex;
    flex-direction: column;
    font-family: var(--ui-font);
    font-size: var(--text-md);
    color: var(--fg);
    border: 1px solid var(--edge);
    border-radius: var(--overlay-radius);
    background: var(--overlay-bg, var(--bg));
    box-shadow: var(--overlay-shadow);
    overflow: hidden;
    outline: none;
    animation: chi-open 0.14s ease-out;
  }
  /* The whole conversation: a steady window, not one that follows its text. */
  .chi.large {
    width: min(460px, calc(100vw - 16px));
    height: min(640px, calc(100vh - 56px));
    max-height: none;
  }
  .full {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-top: 1px solid var(--edge);
  }
  /* (No animation switch while dragging: turning it back on at the drop
     would replay the opening and make the card bounce.) */
  .last {
    appearance: none;
    display: block;
    width: 100%;
    padding: 5px 12px 0;
    border: 0;
    background: none;
    font: inherit;
    font-size: 12.5px;
    color: var(--muted);
    text-align: left;
    cursor: pointer;
  }
  .last-text {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .last:hover {
    color: var(--fg);
  }
  .last:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .grab {
    display: flex;
    justify-content: center;
    padding: 5px 0 0;
    cursor: grab;
    touch-action: none;
  }
  .grab span {
    width: 30px;
    height: 3px;
    border-radius: 2px;
    background: var(--edge);
  }
  .grab:hover span,
  .chi.dragging .grab span {
    background: var(--muted);
  }
  .chi:focus-within {
    border-color: var(--focus-edge);
  }
  .head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 5px 5px 3px 11px;
    cursor: grab;
    touch-action: none;
    user-select: none;
    -webkit-user-select: none;
  }
  .glyph {
    font-family: "STIX Two Math", "Cambria Math", "Times New Roman", Georgia, serif;
    font-style: italic;
    font-size: 17px;
    line-height: 1;
    color: var(--accent-text);
    margin-right: 5px;
  }
  .glyph.handle {
    appearance: none;
    flex: none;
    align-self: center;
    border: 0;
    background: none;
    padding: 2px 4px 4px 0;
    margin-right: 4px;
    cursor: grab;
    touch-action: none;
  }
  .glyph.handle:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
    border-radius: 4px;
  }
  .ask.min {
    padding-left: 11px;
  }
  .glyph.busy {
    animation: chi-think 1.3s ease-in-out infinite;
  }
  .name {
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
  .act:hover {
    color: var(--fg);
    background: var(--row-hover);
  }
  .act:focus-visible,
  .line:focus-visible {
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
  .mic.on {
    color: var(--accent-text);
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    padding: 2px 12px 8px;
    border-bottom: 1px solid var(--edge);
  }
  .q {
    color: var(--muted);
    font-size: var(--text-sm);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
    margin-bottom: 4px;
  }
  .a {
    font-size: var(--text-md);
    overflow-wrap: anywhere;
  }
  .quiet {
    color: var(--muted);
    font-size: var(--text-sm);
  }
  .line {
    appearance: none;
    display: block;
    margin-top: 6px;
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    font-size: var(--text-sm);
    color: var(--accent-text);
    cursor: pointer;
    text-align: left;
  }
  .err {
    margin-top: 6px;
    color: var(--err);
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }
  .err.foot {
    margin: 0;
    padding: 0 12px 8px;
  }
  .ask {
    flex: none;
    display: flex;
    align-items: flex-end;
    gap: 4px;
    padding: 6px 6px 6px 12px;
  }
  .entry {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
  }
  .entry textarea {
    align-self: stretch;
  }
  .ref {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    max-width: 100%;
    margin-top: 2px;
    padding: 1px 2px 1px 7px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--accent) 16%, transparent);
    font-size: 12px;
    line-height: 1.5;
    color: var(--fg);
  }
  .ref-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ref-x {
    appearance: none;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: 0;
    border-radius: 4px;
    background: none;
    color: var(--muted);
    cursor: pointer;
  }
  .ref-x:hover {
    color: var(--fg);
  }
  .ref-x:focus-visible {
    outline: 2px solid var(--focus-ring);
  }
  .ref-x svg {
    width: 10px;
    height: 10px;
    fill: none;
    stroke: currentColor;
    stroke-width: 2.2;
    stroke-linecap: round;
  }
  textarea,
  .heard {
    flex: 1;
    min-width: 0;
    box-sizing: border-box;
    padding: 3px 0;
    border: 0;
    outline: none;
    resize: none;
    background: none;
    color: var(--fg);
    font: inherit;
    line-height: 1.4;
  }
  textarea::placeholder {
    color: var(--muted);
  }
  .heard {
    color: var(--muted);
    max-height: 168px;
    overflow-y: auto;
  }
  :global(::highlight(chi-held)) {
    background-color: color-mix(in srgb, var(--accent) 22%, transparent);
  }
  @keyframes chi-open {
    from {
      opacity: 0;
      transform: scale(0.96);
    }
  }
  @keyframes chi-think {
    50% {
      opacity: 0.35;
    }
  }
  :global(html.app-hidden) .glyph.busy {
    animation-play-state: paused;
  }
  @media (prefers-reduced-motion: reduce) {
    .chi,
    .glyph.busy {
      animation: none;
    }
  }
</style>
