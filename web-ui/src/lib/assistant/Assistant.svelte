<script lang="ts">
  /**
   * chi, the workspace assistant, as a floating card: a header, the latest
   * exchange, one field (the whole conversation is the attached pane). Closed, chi is only the χ in the rail's footer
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
  import NewThreadPopover from "../chat/NewThreadPopover.svelte";
  import ThreadGlyph from "../chat/ThreadGlyph.svelte";
  import type { ThreadStart } from "../chat/threadOptions";
  import FileIcon from "../shared/FileIcon.svelte";
  import FolderIcon from "../shared/FolderIcon.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import Markdown from "../chat/Markdown.svelte";
  import { acquireChat, releaseChat, type ChatTransport } from "../chat/chatPool";
  import { insertIntoComposer } from "../chat/composerBus";
  import type { OpenPathFn } from "../chat/paths";
  import type { ChatStore } from "../chat/store.svelte";
  import { Dictation, hostCanDictate } from "../chat/voice.svelte";
  import { ApiError } from "../net/api";
  import { resolvedTheme } from "../settings/store.svelte";
  import { openSettingsAt } from "../settings/jump";
  import VoiceWave from "./VoiceWave.svelte";
  import VoiceTools from "./VoiceTools.svelte";
  import { VoiceCall, voiceAvailable } from "./voiceCall.svelte";
  import KaiEmpty from "./KaiEmpty.svelte";
  import { keyHint, keyHintSuffix } from "../shared/keybindings";
  import { TITLE_BAR_HEIGHT, windowsShell } from "../layout/windowChrome";
  import { activeSelection, takeHandedRange } from "../shared/reference";
  import { getAgentDefault } from "../workspace/launcher";
  import { putMastermind, type Session } from "../workspace/sessions";
  import {
    assistantControls,
    assistantNear,
    assistantSnapshot,
    assistantUi,
    setAssistantAttached,
    setAssistantLeaver,
    setAssistantOpen,
    setAssistantPlace,
    takeAssistantAsk,
    type AssistantPlace,
    type AssistantSnapshot, AGENT_KEY, assistantPassageWaiting, leaveAssistantPassage, takeCarriedPassage, } from "./assistantState.svelte";
  import { composeAssistantMessage, latestExchange, SPIN_OFF_ASK } from "./context";

  interface Props {
    wsId: string;
    /** The workspace's binding; null until the first explicit action creates it. */
    cfg: { session_id: string; mode: "ask" | "auto"; agent?: string } | null;
    session: Session | null;
    /** Re-read the workspaces (the binding) after a create. */
    refresh: () => Promise<void>;
    onOpenPath?: OpenPathFn;
    /** Start a new agent session from this brief. */
    onSpinOff: (brief: string, how?: { agent?: string; model?: string; worktree?: boolean }) => void;
    /** The agents kai can run on here (installed Claude Code and/or Codex). */
    agents: ("claude" | "codex")[];
  }
  let { wsId, cfg, session, refresh, onOpenPath, onSpinOff, agents }: Props = $props();

  type Agent = "claude" | "codex";
  /** Speech stops here: an answer is short, and a long one is read, not heard. */
  const SPEAK_MAX = 700;
  const DRAG_SLOP = 4;
  /** A card dropped this close to its home goes home. */
  const SNAP_HOME = 56;
  /** The highest the card goes. In the Windows app the title row is the
   *  window caption, and its minimize / maximize / close are a native window
   *  over the page: a card under them would lose its own buttons to them. */
  const TOP_EDGE = windowsShell ? TITLE_BAR_HEIGHT : 0;

  function readAgent(): string | null {
    try {
      return localStorage.getItem(AGENT_KEY);
    } catch {
      return null;
    }
  }
  let preferred = $state(readAgent());
  // The card can open before the host has answered the catalog request.
  const agent = $derived.by((): Agent => {
    const available = (a: string | null): a is Agent =>
      (a === "claude" || a === "codex") && (!agents.length || agents.includes(a));
    if (available(preferred)) return preferred;
    const usual = getAgentDefault().agent;
    return available(usual) ? usual : (agents[0] ?? "claude");
  });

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
  let draft = $state(untrack(() => assistantUi.voice?.draft ?? ""));
  /** Blocks waiting for the chat to exist and connect. */
  let queued = $state<Block[] | null>(null);
  /** The words just asked, shown until the transcript carries them. */
  let asked = $state<string | null>(null);
  /** What the window showed when the card last took the keyboard: the
   *  selection is gone once the field has it, so it is held from then. */
  let snap = $state<AssistantSnapshot>(assistantSnapshot());
  // It follows what is marked while it is open: a new selection made
  // elsewhere replaces the held one at once, and a selection dropped
  // elsewhere drops it. Only the field taking the keyboard keeps it (that
  // is what ends the page's selection, not the user).
  $effect(() => {
    const sel = $activeSelection;
    untrack(() => {
      const inCard = root !== null && root.contains(document.activeElement);
      // Its own answer is never its subject.
      const own = root !== null && root.contains(document.getSelection()?.anchorNode ?? null);
      // Drawing a region need not move the DOM caret out of the card.
      if (own && (sel === null || sel.kind === "chat")) return;
      if (sel !== null) {
        handed = false;
        unreferenced = false;
        snap = assistantSnapshot();
        mark = null;
        grabMark();
      } else if (!inCard && !handed && snap.ctx.selection !== null) {
        snap = { ...snap, ctx: { ...snap.ctx, selection: null }, image: null };
        mark = null;
      }
    });
  });
  /** The held passage was handed over (the reply box's χ), so the page's
   *  selection ending does not drop it. */
  let handed = false;
  /** What the window shows now (the app's layout is reactive state). */
  const now = $derived.by(() => {
    // The provider reads this store imperatively for socket requests.
    void $activeSelection;
    return assistantSnapshot();
  });
  /** A question's context: the window as it is, with the held selection. */
  function context(): AssistantSnapshot {
    const fresh = assistantSnapshot();
    if (unreferenced) return { ctx: { ...fresh.ctx, selection: null }, image: null, label: fresh.label };
    if (fresh.ctx.selection !== null || snap.ctx.selection === null || snap.region) return fresh;
    return { ctx: { ...fresh.ctx, selection: snap.ctx.selection }, image: snap.image, label: snap.label };
  }
  /** The user took the reference out of the field: it stays out until
   *  something else is selected. */
  let unreferenced = $state(false);
  /** What the next question is about, shown as a tag in the field. */
  const referenced = $derived(unreferenced ? null : (snap.region ? now.ctx.selection : snap.ctx.selection ?? now.ctx.selection));
  const refLabel = $derived.by(() => {
    if (referenced === null) return "";
    const text = referenced.text.replace(/\s+/g, " ").trim();
    if (text === "") return referenced.image ? "a region" : referenced.where;
    return text.length > 44 ? `${text.slice(0, 43)}…` : text;
  });
  /** With no selection, the view the question will be read against. */
  const seeing = $derived(unreferenced && now.ctx.selection ? "" : now.label.replace(/ · selection$/, ""));
  function unreference(): void {
    unreferenced = true;
    handed = false;
    if (snap.ctx.selection !== null) snap = { ...snap, ctx: { ...snap.ctx, selection: null }, image: null };
    field?.focus();
  }
  /** Taking the keyboard ends the page's selection, so what chi was handed
   *  stays marked where it was selected by a highlight of its own (the CSS
   *  Custom Highlight API; a terminal's or a region's selection is not
   *  text in the page, and is named by the tag alone). */
  let mark = $state.raw<Range | null>(null);
  function grabMark(): void {
    const given = takeHandedRange();
    if (given !== null) {
      mark = given;
      return;
    }
    const sel = document.getSelection();
    if (sel === null || sel.rangeCount === 0 || sel.isCollapsed) return;
    const range = sel.getRangeAt(0);
    if (root !== null && root.contains(range.commonAncestorContainer)) return;
    mark = range.cloneRange();
  }
  type RangeSet = { add(r: Range): void; delete(r: Range): boolean; size: number };
  $effect(() => {
    const range = mark;
    const registry = typeof CSS !== "undefined" ? (CSS as { highlights?: Map<string, RangeSet> }).highlights : undefined;
    const Highlight = (globalThis as { Highlight?: new (...ranges: Range[]) => RangeSet }).Highlight;
    if (range === null || referenced === null || registry === undefined || Highlight === undefined) return;
    const set = registry.get("chi-reference") ?? new Highlight();
    set.add(range);
    registry.set("chi-reference", set);
    return () => {
      set.delete(range);
      if (set.size === 0) registry.delete("chi-reference");
    };
  });
  /** The next finished reply is read aloud (it answers a spoken question). */
  let speakNext = false;
  let speaking = $state(false);

  let root = $state<HTMLElement | null>(null);
  // Opened on a selection: mark it before the field takes the keyboard.
  grabMark();
  // Floated from the docked pane with a passage held: it comes along.
  $effect(() => {
    if (!assistantPassageWaiting()) return;
    untrack(() => {
      const carriedIn = takeCarriedPassage(wsId);
      // A selection made since wins: the card opened on it.
      if (carriedIn === null || (!unreferenced && mark !== null)) return;
      snap = carriedIn.snapshot;
      mark = carriedIn.range;
      unreferenced = false;
      handed = true;
    });
  });
  // Docked with a passage held: the pane takes it.
  $effect(() => () => {
    // `context()`: the held passage, or one still selected in the page.
    // Only for the pane: a card that was closed hands nothing on.
    if (!unreferenced && !closed) leaveAssistantPassage(mark, context(), wsId);
  });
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
  /** This card asked for the brief and has not started its session yet
   *  (in memory: a reload never starts one from an old brief). */
  let spinning = $state(false);
  /** A hand-off that is over leaves nothing behind in the card: it shows
   *  the exchange before it again. */
  const earlier = $derived(latestExchange(chat?.store.blocks ?? [], SPIN_OFF_ASK));
  const done = $derived(exchange?.question === SPIN_OFF_ASK && asked === null && !spinning && !(chat?.store.running ?? false));
  const shown = $derived(done ? earlier : exchange);
  const question = $derived(asked ?? shown?.question ?? null);
  const answer = $derived(asked !== null ? "" : (shown?.answer ?? ""));

  // Continued in a new session: chi writes a brief, and the session starts
  // from it. Nothing of the brief is shown here; it is in the new session.
  const briefing = $derived(question === SPIN_OFF_ASK);
  /** The hand-off's options card (the one a thread starts from), open. */
  let handing = $state(false);
  let onward = $state<HTMLElement | null>(null);
  /** How the new session starts, and the words it opens with. */
  let spinHow: { agent?: string; model?: string; worktree?: boolean } = {};
  let spinWith = "";
  function spinOff(first: ThreadStart): void {
    handing = false;
    spinHow = { agent: first.agent ?? undefined, model: first.model, worktree: first.worktree };
    spinWith = first.prompt ?? "";
    // Without context it starts on the words alone: no brief to write.
    if (first.context !== true) {
      const how = spinHow;
      spinHow = {};
      onSpinOff(spinWith, how);
      spinWith = "";
      return;
    }
    spinning = true;
    void ask(SPIN_OFF_ASK, assistantSnapshot(), false);
  }
  $effect(() => {
    if (!spinning) return;
    if (error !== null) {
      spinning = false;
      return;
    }
    if (!briefing || asked !== null || running || waiting || answer === "") return;
    const brief = spinWith === "" ? answer : `${answer}\n\n${spinWith}`;
    untrack(() => {
      spinning = false;
      const how = spinHow;
      spinHow = {};
      spinWith = "";
      onSpinOff(brief, how);
    });
  });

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
    // The answer is asked to fit the card as it is sized (a brief is not).
    const room = text === SPIN_OFF_ASK ? undefined : dims.h >= 560 ? "large" : dims.h <= 240 ? "small" : dims.w <= 340 ? "small" : "medium";
    const blocks: Block[] = [{ type: "text", text: composeAssistantMessage({ ...from.ctx, room }, text) }];
    if (from.image !== null) {
      try {
        blocks.push({ type: "image", media_type: "image/png", data: await toBase64(from.image) });
      } catch {
        // the words still go; the context line says a region was selected
      }
    }
    call?.clearCaptions();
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
        stay();
        if (call) call.compact = false;
        snap = a.snapshot;
        grabMark();
        unreferenced = false;
        if (a.words === "") {
          // A passage with no words yet: hold it and wait for them.
          handed = true;
          void tick().then(() => field?.focus());
        } else void ask(a.words, a.snapshot, false);
      }
    });
  });

  // A summon: remember who had the keyboard and what the window showed.
  $effect(() => {
    if (assistantUi.focus === 0) return;
    untrack(() => {
      stay();
      const active = document.activeElement;
      if (active instanceof HTMLElement && root !== null && !root.contains(active)) opener = active;
      resnap();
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

  // Keep an existing Claude conversation intact. Only the waveform starts audio.
  const canTalk = voiceAvailable(() => wsId, () => agents.includes("codex") && (cfg === null || shownAgent === "codex"));
  const call = $derived(assistantUi.voice);
  $effect(() => {
    assistantUi.cardContext = context;
    return () => { assistantUi.cardContext = undefined; };
  });
  $effect(() => {
    const active = call;
    if (active) return () => { active.draft = draft; };
  });
  $effect(() => {
    if (assistantUi.voiceError) {
      error = assistantUi.voiceError;
      assistantUi.voiceError = null;
    }
  });
  async function voiceSession(): Promise<string> {
    if (chatId === null) {
      preferred = "codex";
      await create();
    }
    if (!chatId || shownAgent !== "codex") throw new Error(error ?? "Couldn’t start kai with Codex.");
    return chatId;
  }
  function startCall(): void {
    if (call || !canTalk() || waiting || running || needsYou || dictation.active) return;
    hush();
    speakNext = false;
    error = null;
    VoiceCall.begin(wsId, voiceSession());
    if (!pinned && opener?.isConnected) opener.focus({ preventScroll: true });
  }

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


  function close(): void {
    if (dictation.active) dictation.cancel();
    hush();
    setAssistantOpen(false);
    const back = opener;
    opener = null;
    if (back !== null && back.isConnected) back.focus();
  }

  // --- it lives in the χ: unpinned, a press elsewhere sends it back -----------

  const PIN_KEY = "chimaera.assistant.pinned";
  function readPinned(): boolean {
    try {
      return localStorage.getItem(PIN_KEY) === "1";
    } catch {
      return false;
    }
  }
  /** Pinned, it floats until closed; unpinned (how it starts), it goes back
   *  into the χ as soon as the user presses anywhere else. */
  let pinned = $state(readPinned());
  const orb = $derived(!pinned && !!call?.compact);
  function togglePin(): void {
    pinned = !pinned;
    // Unpinning keeps the card open until the next press or focus outside.
    if (call) call.compact = false;
    try {
      localStorage.setItem(PIN_KEY, pinned ? "1" : "0");
    } catch {
      // unpersisted
    }
  }
  const LEAVE_MS = 70;
  /** Going back: it shrinks away where it stands, then closes. */
  let leaving = $state(false);
  let leaveTimer: ReturnType<typeof setTimeout> | null = null;
  /** Closed by the user (not docked): its passage is let go with it. */
  let closed = false;
  function stay(): void {
    if (leaveTimer !== null) clearTimeout(leaveTimer);
    leaveTimer = null;
    leaving = false;
  }
  /** `handBack`: the keyboard returns to what had it (× and Escape). A
   *  press elsewhere has already put it where the user pressed. */
  function leave(handBack = false): void {
    if (leaving || root === null) return;
    const end = () => {
      leaveTimer = null;
      closed = true;
      if (!handBack) opener = null;
      close();
    };
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true) {
      end();
      return;
    }
    leaving = true;
    leaveTimer = setTimeout(end, LEAVE_MS);
  }
  $effect(() => () => {
    if (leaveTimer !== null) clearTimeout(leaveTimer);
  });
  // The shortcut and the rail's χ close it the same way.
  $effect(() => {
    setAssistantLeaver(() => leave(true));
    return () => setAssistantLeaver(null);
  });
  $effect(() => {
    if (pinned || call) return;
    const onPress = (e: PointerEvent) => {
      const t = e.target;
      if (root === null || !(t instanceof Element) || root.contains(t)) return;
      // Its own menu and hand-off card are part of it; so is talking to it.
      // The rail's χ toggles it and a χ beside a selection hands it one:
      // their click decides, and a close here would only reopen it.
      if (t.closest(".ctx, [data-thread-host], [data-chi-home], [data-chi-ask]") !== null || dictation.active) return;
      leave();
    };
    document.addEventListener("pointerdown", onPress, true);
    return () => document.removeEventListener("pointerdown", onPress, true);
  });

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
      leave(true);
    }
  }

  /** A press on the card from outside it: note what the window shows before
   *  the press moves the selection and the keyboard. */
  function onCardPress(): void {
    if (root !== null && !root.contains(document.activeElement)) {
      const active = document.activeElement;
      if (active instanceof HTMLElement) opener = active;
      resnap();
    }
  }
  /** Read the window again, keeping a passage that was handed over (it is
   *  no longer selected in the page, so the window would not name it). */
  function resnap(): void {
    const fresh = assistantSnapshot();
    if (handed && fresh.ctx.selection === null && snap.ctx.selection !== null) return;
    snap = fresh;
    grabMark();
  }

  function useAgent(next: Agent): void {
    if (next === shownAgent) return;
    preferred = next;
    try {
      localStorage.setItem(AGENT_KEY, next);
    } catch {
      // unpersisted
    }
    // A bound assistant is another agent's chat: the next one starts anew.
    if (cfg !== null) void create();
  }

  async function openModelSettings(): Promise<void> {
    if (waiting) return;
    // Model choices come from the live agent. Never replace a bound session
    // just because its roster row hasn't arrived yet.
    if (cfg === null) {
      setAssistantAttached(false);
      await create();
    }
    if (!root?.isConnected || leaving || !chatId) return;
    if (draft.trim()) insertIntoComposer(chatId, draft, "block");
    assistantControls.shown = true;
    setAssistantAttached(true);
  }

  /** The few choices, out of sight until asked for. */
  function openMenu(e: MouseEvent): void {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const busy = waiting || running;
    const items: ContextMenuEntry[] = [
      // A choice only where there is one: both on this host.
      ...(agents.length > 1
        ? [
            { label: "Answer with Claude", checked: shownAgent === "claude", disabled: busy, onSelect: () => useAgent("claude") },
            { label: "Answer with Codex", checked: shownAgent === "codex", disabled: busy, onSelect: () => useAgent("codex") },
          ]
        : []),
      {
        label: "Model and settings",
        disabled: waiting || (cfg !== null && chatId === null),
        onSelect: openModelSettings,
      },
      // Where kai is switched off, so nobody has to hunt for it.
      { label: "Turn off in Settings…", onSelect: () => openSettingsAt("mastermind.enabled") },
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

  let drag: { dx: number; dy: number; x0: number; y0: number; moved: boolean } | null = null;
  let dragAt = $state<{ left: number; top: number } | null>(null);
  /** Held against the window's right edge: letting go attaches it there. */
  const DOCK_EDGE = 28;
  let docking = $state(false);
  let movedOrb = false;

  function onDragDown(e: PointerEvent): void {
    if (e.button !== 0 || root === null) return;
    const box = root.getBoundingClientRect();
    movedOrb = false;
    drag = { dx: e.clientX - box.left, dy: e.clientY - box.top, x0: e.clientX, y0: e.clientY, moved: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onDragMove(e: PointerEvent): void {
    if (drag === null || root === null) return;
    if (!drag.moved && Math.hypot(e.clientX - drag.x0, e.clientY - drag.y0) < DRAG_SLOP) return;
    drag.moved = true;
    movedOrb = true;
    const box = root.getBoundingClientRect();
    dragAt = {
      left: Math.min(Math.max(4, e.clientX - drag.dx), window.innerWidth - box.width - 4),
      top: Math.min(Math.max(TOP_EDGE + 4, e.clientY - drag.dy), window.innerHeight - box.height - 4),
    };
    docking = !orb && chatId !== null && e.clientX >= window.innerWidth - DOCK_EDGE;
  }
  function onDragUp(): void {
    const d = drag;
    drag = null;
    if (d === null) return;
    if (!d.moved) return;
    if (docking) {
      docking = false;
      dragAt = null;
      setAssistantAttached(true);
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
    const y = Math.max(TOP_EDGE + 8 - top, Math.min(0, window.innerHeight - 8 - (top + box.height)));
    if (x !== shift.x || y !== shift.y) shift = { x, y };
  }
  $effect(() => {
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
  /** The corner it is pinned by: it grows away from there. */
  const pin = $derived<{ v: "top" | "bottom"; h: "left" | "right" }>(
    dragAt !== null || assistantNear.at !== null
      ? { v: "top", h: "left" }
      : place !== null
        ? { v: place.v, h: place.h }
        : { v: "bottom", h: "left" },
  );
  const origin = $derived(`${pin.v} ${pin.h}`);

  // --- its size: a few fixed steps, so it lands where you expect --------------

  const WIDTHS = [340, 460, 600];
  const HEIGHTS = [240, 400, 560, 720];
  const DIMS_KEY = "chimaera.assistant.size";
  const nearest = (steps: number[], n: number) => steps.reduce((a, b) => (Math.abs(b - n) < Math.abs(a - n) ? b : a));
  function readDims(): { w: number; h: number } {
    try {
      const v = JSON.parse(localStorage.getItem(DIMS_KEY) ?? "null") as { w?: unknown; h?: unknown } | null;
      if (v !== null && typeof v.w === "number" && typeof v.h === "number") {
        return { w: nearest(WIDTHS, v.w), h: nearest(HEIGHTS, v.h) };
      }
    } catch {
      // the default
    }
    return { w: WIDTHS[0], h: HEIGHTS[1] };
  }
  let dims = $state(readDims());
  /** A side or a corner of the card: null on the axis it does not move. */
  type Handle = { v: "top" | "bottom" | null; h: "left" | "right" | null };
  const HANDLES: Handle[] = [
    { v: "top", h: null },
    { v: "bottom", h: null },
    { v: null, h: "left" },
    { v: null, h: "right" },
    { v: "top", h: "left" },
    { v: "top", h: "right" },
    { v: "bottom", h: "left" },
    { v: "bottom", h: "right" },
  ];
  let sizing: { x: number; y: number; w: number; h: number; corner: Handle } | null = null;
  let resizing = $state(false);
  /** Any edge or corner resizes it: the card is first pinned by the side
   *  opposite the one taken, where it stands, so that side stays put (an
   *  axis the handle does not move keeps its pin). */
  function onSizeDown(e: PointerEvent, corner: Handle): void {
    if (e.button !== 0 || root === null) return;
    e.preventDefault();
    const box = root.getBoundingClientRect();
    const h = corner.h === null ? pin.h : corner.h === "left" ? "right" : "left";
    const v = corner.v === null ? pin.v : corner.v === "top" ? "bottom" : "top";
    setAssistantPlace({
      h,
      x: Math.round(h === "right" ? window.innerWidth - box.right : box.left),
      v,
      y: Math.round(v === "bottom" ? window.innerHeight - box.bottom : box.top),
    });
    sizing = { x: e.clientX, y: e.clientY, w: dims.w, h: dims.h, corner };
    resizing = true;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onSizeMove(e: PointerEvent): void {
    if (sizing === null) return;
    const { h, v } = sizing.corner;
    const dx = h === null ? 0 : (e.clientX - sizing.x) * (h === "right" ? 1 : -1);
    const dy = v === null ? 0 : (e.clientY - sizing.y) * (v === "bottom" ? 1 : -1);
    // It jumps from step to step while held (Martin: the snap is the point).
    const next = { w: nearest(WIDTHS, sizing.w + dx), h: nearest(HEIGHTS, sizing.h + dy) };
    if (next.w !== dims.w || next.h !== dims.h) dims = next;
  }
  function onSizeUp(): void {
    if (sizing === null) return;
    sizing = null;
    resizing = false;
    try {
      localStorage.setItem(DIMS_KEY, JSON.stringify(dims));
    } catch {
      // unpersisted
    }
  }

  function disengage(): void {
    engaged = false;
    if (call && !pinned) call.compact = true;
  }
  function expandVoice(): void {
    if (!call) return;
    call.compact = false;
    void tick().then(() => field?.focus({ preventScroll: true }));
  }
  /** The user is with the card: their last press was on it, or the keyboard
   *  is in it. (Not focus alone: a press on one of its buttons does not
   *  take focus in every engine, and must not read as leaving.) */
  let engaged = $state(true);
  $effect(() => {
    const onPress = (e: PointerEvent) => {
      const t = e.target;
      if (root === null || !(t instanceof Element) || !root.contains(t)) {
        disengage();
        return;
      }
      // Picking it up by its header moves it; it is not coming back to it.
      if (t.closest(".head") !== null && t.closest("button") === null) return;
      engaged = true;
    };
    document.addEventListener("pointerdown", onPress, true);
    return () => document.removeEventListener("pointerdown", onPress, true);
  });
  $effect(() => {
    if (!call || pinned || orb) return;
    window.addEventListener("blur", disengage);
    return () => window.removeEventListener("blur", disengage);
  });
  const settled = $derived(!call && pinned && !engaged && !handing && !running && !waiting && !resizing);
  /** Nothing asked yet (and, where a conversation exists, it has loaded to
   *  say so): the card says what kai is, with two things to ask. */
  const empty = $derived(
    !call && question === null && error === null && !failed && !needsYou && !creating && !settled &&
      (cfg === null || (chat?.store.liveEpoch ?? 0) > 0),
  );
  let body = $state<HTMLDivElement | null>(null);
  const captions = $derived(call !== null && (!!call.question || !!call.answer || question === null));
  // Follow streaming words unless the reader has scrolled back.
  $effect.pre(() => {
    const el = body;
    if (!captions || !el) return;
    void call?.question;
    void call?.answer;
    if (el.scrollHeight - el.clientHeight - el.scrollTop < 24) {
      void tick().then(() => { el.scrollTop = el.scrollHeight; });
    }
  });
  const hasBody = $derived(call !== null || empty || question !== null || error !== null || failed || needsYou);
</script>

{#if docking}<div class="dock" aria-hidden="true"></div>{/if}
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="chi"
  class:orb
  class:docking
  class:leaving
  class:dragging={dragAt !== null}
  class:settled
  class:resizing
  onfocusin={(e) => {
    // The card itself takes focus when its header is pressed (to move it).
    if (e.target !== root) engaged = true;
  }}
  onfocusout={(e) => {
    const to = e.relatedTarget;
    // The keyboard went to something else on the page (not just away).
    if (to instanceof Node && root !== null && !root.contains(to)) disengage();
  }}
  bind:this={root}
  style="{where};transform-origin:{origin};--chi-w:{dims.w}px;--chi-h:{dims.h}px;translate:{dragAt !== null ? '0 0' : `${shift.x}px ${shift.y}px`}"
  role="dialog"
  aria-label="kai, the workspace assistant"
  tabindex="-1"
  onpointerdowncapture={onCardPress}
>
  {#if orb && call}
    <div class="voice" class:reverse={pin.h === "right"} class:muted={call.muted} class:talking={call.speaking}
      class:hearing={call.hearing} class:thinking={call.ready && !call.paused && !call.speaking && !call.hearing && (call.thinking || running)}>
      <button type="button" class="bubble" title={call.status + " · Expand kai"}
        aria-label={`Expand kai · ${call.status}`} aria-expanded="false"
        onpointerdown={onDragDown} onpointermove={onDragMove}
        onpointerup={onDragUp}
        onpointercancel={onDragUp}
        onclick={(e) => { if (e.detail === 0 || !movedOrb) expandVoice(); }}>
        <span class="glyph" aria-hidden="true">χ</span>
        {#if call.muted}
          <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m3 3 10 10M6 4a2 2 0 0 1 4 0v3M3 7a5 5 0 0 0 7 4M8 12v2" /></svg>
        {:else}
          <span class="pulse" aria-hidden="true"><VoiceWave active={call} /></span>
        {/if}
      </button>
      <!-- These controls reach beyond the dialog's box over native panes. -->
      <div class="tools" data-overlay><VoiceTools active={call} compact /></div>
    </div>
  {:else}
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
    <span class="title"
      ><span class="name">kai</span>{#if !call && keyHint("mastermind") !== ""}<span class="chord" aria-hidden="true">{keyHint("mastermind")}</span
        >{/if}</span
    >
    <span class="grow"></span>
    {#if call}
      <VoiceTools active={call} />
    {/if}
    <button
      type="button"
      class="act"
      class:on={pinned}
      title={pinned ? "Unpin" : "Pin"}
      aria-label="Keep kai floating"
      aria-pressed={pinned}
      onclick={togglePin}
    >
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 4h6l-1 6 3 3H7l3-3zM12 13v7" /></svg>
    </button>
    {#if !call}
      <button type="button" class="act" title="More" aria-label="More" aria-haspopup="menu" onclick={openMenu}>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 12h.01M12 12h.01M18 12h.01" /></svg>
      </button>
    {/if}
    {#if chatId !== null}
      <button
        type="button"
        class="act"
        title="Expand"
        aria-label="Dock kai as a side pane"
        onclick={() => setAssistantAttached(true)}
      >
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14 4h6v6M10 20H4v-6M20 4l-7 7M4 20l7-7" /></svg>
      </button>
    {/if}
    <button type="button" class="act" title={call ? "Close kai and stop voice" : `Close${keyHintSuffix("mastermind")}`} aria-label="Close kai" onclick={() => leave(true)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12" /></svg>
    </button>
  </div>

    <!-- Always there, opened by what it holds: one eased height, the same
         timing as every other change of the card's size. -->
    <div class="reveal" class:open={hasBody}><div class="clip">
    <div class="body quiet-scrollbar" bind:this={body} class:captions aria-live="polite">
      {#if call && captions}
        {#if call.question}<div class="q">{call.question.trim()}</div>{/if}
        {#if call.answer.trim()}<div class="a">{call.answer.trim()}</div>
        {:else if !call.question || call.thinking}<div class="quiet">{call.status}</div>{/if}
      {:else if empty}
        <KaiEmpty starters={referenced === null} onAsk={(words) => void ask(words, context(), false)} />
      {:else if briefing}
        <div class="quiet">Writing a brief for a new session…</div>
      {:else}
        {#if question !== null}<div class="q">{question}</div>{/if}
        {#if answer !== ""}
          <div class="a"><Markdown text={answer} streaming={running} visible {onOpenPath} /></div>
        {:else if question !== null && (running || waiting) && error === null}
          <div class="quiet">{creating ? "Starting…" : "Thinking…"}</div>
        {/if}
      {/if}
      {#if needsYou && chatId !== null}
        <button type="button" class="line" onclick={() => setAssistantAttached(true)}>It needs your OK to go on. Open it</button>
      {:else if failed && cfg !== null}
        <button type="button" class="line" onclick={() => setAssistantAttached(true)}>It couldn’t start. See why</button>
      {/if}
      {#if error !== null}<div class="err">{error}</div>{/if}
    </div>
    {#if !call && answer !== "" && !briefing && !running && !waiting}
      <!-- The way out sits on the answer it continues from: over its
           corner, never a row of its own. -->
      <button
        type="button"
        class="onward"
        class:open={handing}
        bind:this={onward}
        data-thread-host="chi"
        title="Continue in a new session"
        aria-label="Continue in a new session"
        aria-haspopup="dialog"
        aria-expanded={handing}
        onclick={() => (handing = !handing)}
      >
        <ThreadGlyph size={13} />
      </button>
    {/if}
    </div></div>

  <div class="ask">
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
        {#if referenced === null && seeing !== ""}
          <!-- No selection: what it is looking at with you, said quietly
               in the same place a reference would be. -->
          <span class="ref seeing" title="chi sees what you have open and your agents">
            {#if now.focus?.kind === "file"}<FileIcon path={now.focus.path} size={13} />
            {:else if now.focus?.kind === "folder"}<FolderIcon size={13} />
            {:else if now.focus?.kind === "session"}<SessionGlyph kind={now.focus.session} agentKind={now.focus.agentKind} size={12} />{/if}
            <span class="ref-text">{seeing}</span>
          </span>
        {/if}
        <textarea
          bind:this={field}
          bind:value={draft}
          rows="1"
          placeholder="Ask kai"
          aria-label="Ask kai"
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
    {#if !call && hostCanDictate()}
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
    {#if !call && !dictation.active && canTalk()}
      <button type="button" class="act converse" disabled={waiting || running || needsYou}
        title="Talk to kai" aria-label="Talk to kai"
        onclick={() => startCall()}>
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <path d="M3 10v4M7.5 6v12M12 3v18M16.5 8v8M21 10v4" />
        </svg>
      </button>
    {/if}
  </div>
  {#if dictation.error !== null}
    <div class="err foot">{dictation.error}</div>
  {/if}
  <!-- Every edge and corner drags it to the next size; only the cursor
       says so, and only there. -->
  {#each HANDLES as handle (`${handle.v}${handle.h}`)}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="size {handle.v === 'top' ? 't' : handle.v === 'bottom' ? 'b' : ''} {handle.h === 'left' ? 'l' : handle.h === 'right' ? 'r' : ''}"
      class:edge={handle.v === null || handle.h === null}
      onpointerdown={(e) => onSizeDown(e, handle)}
      onpointermove={onSizeMove}
      onpointerup={onSizeUp}
      onpointercancel={onSizeUp}
    ></div>
  {/each}
  {/if}
</div>
<!-- Outside the card: the card clips, and its translate would re-anchor a fixed child. -->
{#if handing && onward !== null}
  <NewThreadPopover
    draft=""
    chatAgent=""
    host="chi"
    anchor={onward}
    startLabel="Start session"
    initial={{ agent: getAgentDefault().agent, context: true }}
    onStart={(first) => spinOff(first)}
    onClose={() => (handing = false)}
  />
{/if}

<style>
  .chi {
    position: fixed;
    z-index: 60;
    /* Its width is its own (one of a few steps), never its place's: moving
       it never resizes it. Size changes ease; moves do not. */
    width: min(var(--chi-w, 340px), calc(100vw - 16px));
    --chi-ease: 0.28s cubic-bezier(0.25, 0.9, 0.3, 1);
    transition: width var(--chi-ease);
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
    animation: chi-open 0.2s cubic-bezier(0.2, 0.8, 0.2, 1);
  }
  .chi.orb {
    /* Never interpolate the card's width through a pill on collapse. */
    width: 50px;
    height: 50px;
    transition: none;
    border-radius: 50%;
    overflow: visible;
    background: var(--bg);
    border-color: color-mix(in srgb, var(--accent) 36%, var(--edge));
  }
  .voice {
    position: relative;
    display: flex;
    align-items: center;
    height: 100%;
    border-radius: 50%;
  }
  .voice.reverse { flex-direction: row-reverse; }
  /* Keep both layers circular even while the speaking shadow fades. */
  .voice.talking { box-shadow: 0 0 0 4px color-mix(in srgb, var(--accent) 17%, transparent); }
  .voice.thinking::before {
    content: "";
    position: absolute;
    inset: -3px;
    border-radius: inherit;
    pointer-events: none;
    border: 1px solid color-mix(in srgb, var(--accent) 24%, transparent);
  }
  .bubble {
    display: grid; place-items: center; border: none; cursor: pointer;
    appearance: none;
    width: 100%; height: 100%; flex: none; border-radius: 50%; position: relative;
    padding: 0 0 11px; touch-action: none; user-select: none;
    -webkit-tap-highlight-color: transparent;
    background: radial-gradient(ellipse at top, color-mix(in srgb, var(--accent) 18%, transparent), transparent);
  }
  .bubble:active { cursor: grabbing; }
  .bubble .glyph { margin: 0; font-size: 26px; }
  .bubble svg, .pulse { position: absolute; bottom: 7px; color: var(--accent-text); }
  .bubble svg { width: 18px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linejoin: round; stroke-linecap: round; }
  .muted .glyph, .muted .bubble svg { color: var(--muted); }
  .muted .bubble svg { width: 14px; bottom: 2px; }
  .tools {
    display: flex; align-items: center; gap: 2px; padding: 4px;
    margin-inline: 5px;
    position: relative;
    border-radius: 22px; background: var(--bg); border: 1px solid var(--edge);
    box-shadow: var(--overlay-shadow); opacity: 0; pointer-events: none;
    transition: opacity .15s ease;
  }
  .tools::before { content: ""; position: absolute; inset: 0 -7px; z-index: -1; }
  .voice:hover .tools, .voice:has(:focus-visible) .tools { opacity: 1; pointer-events: auto; }
  .dragging .voice .tools { opacity: 0; pointer-events: none; }
  .bubble:focus-visible { outline: none; box-shadow: inset 0 0 0 2px var(--focus-ring); }
  @keyframes kai-wait {
    0%, 100% { transform: scale(1); opacity: 0; }
    50% { transform: scale(1.07); opacity: 1; }
  }
  @media (prefers-reduced-motion: no-preference) {
    .voice { transition: box-shadow .2s ease; }
    .voice.thinking::before { animation: kai-wait 2.4s ease-in-out infinite; }
    :global(html.app-hidden) .voice.thinking::before { animation-play-state: paused; }
  }
  /* Where it will attach when let go at the window's right edge. */
  .dock {
    position: fixed;
    z-index: 59;
    top: 0;
    right: 0;
    bottom: 0;
    width: min(360px, 40vw);
    border-left: 2px solid var(--accent);
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    pointer-events: none;
  }
  .chi.docking {
    opacity: 0.7;
  }
  .size {
    position: absolute;
    width: 10px;
    height: 10px;
    z-index: 1;
    touch-action: none;
  }
  /* The sides: a thin strip between the corners. */
  .size.edge.t,
  .size.edge.b {
    left: 10px;
    right: 10px;
    width: auto;
    height: 6px;
    cursor: ns-resize;
  }
  .size.edge.l,
  .size.edge.r {
    top: 10px;
    bottom: 10px;
    width: 6px;
    height: auto;
    cursor: ew-resize;
  }
  .size.t {
    top: 0;
  }
  .size.b {
    bottom: 0;
  }
  .size.l {
    left: 0;
  }
  .size.r {
    right: 0;
  }
  .size.t.r,
  .size.b.l {
    cursor: nesw-resize;
  }
  .size.t.l,
  .size.b.r {
    cursor: nwse-resize;
  }
  @media (prefers-reduced-motion: reduce) {
    .chi,
    .reveal,
    .body {
      transition: none;
    }
  }
  /* (No animation switch while dragging: turning it back on at the drop
     would replay the opening and make the card bounce.) */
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
  .glyph.busy {
    animation: chi-think 2.4s ease-in-out infinite;
  }
  .name {
    font-family: var(--name-font);
    font-size: var(--text-sm);
    color: var(--muted);
  }
  /* One line of text: the chord sits on the name's baseline. */
  .title {
    display: inline-flex;
    align-items: baseline;
    line-height: 1;
  }
  .chord {
    margin-left: 6px;
    font-family: var(--name-font);
    font-size: var(--text-xs, 11px);
    color: var(--muted);
    opacity: 0.6;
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
  .act:hover:not(:disabled) {
    color: var(--fg);
    background: var(--row-hover);
  }
  .act:disabled {
    opacity: 0.4;
    cursor: default;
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
  .act.converse {
    border-radius: 50%;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent-text);
  }
  .act.converse:hover:not(:disabled) { background: color-mix(in srgb, var(--accent) 22%, transparent); }
  .converse svg { stroke-width: 2.35; }
  .mic.on,
  .act.on {
    color: var(--accent-text);
  }
  .body {
    flex: 1 1 auto;
    min-height: 0;
    max-height: min(var(--chi-h, 400px), calc(100vh - 170px));
    transition: max-height var(--chi-ease);
    overflow-y: auto;
    padding: 2px 12px 8px;
    border-bottom: 1px solid var(--edge);
  }
  .reveal {
    display: grid;
    grid-template-rows: 0fr;
    transition: grid-template-rows var(--chi-ease);
  }
  .reveal.open {
    grid-template-rows: 1fr;
  }
  .clip {
    position: relative;
    min-height: 0;
    overflow: hidden;
    display: flex;
    flex-direction: column;
  }
  /* Left alone it draws in: narrower, and a few lines of the exchange. */
  .chi.settled {
    width: min(300px, calc(100vw - 16px));
  }
  .chi.settled .q {
    -webkit-line-clamp: 1;
    line-clamp: 1;
  }
  .chi.settled .body {
    max-height: 84px;
    overflow: hidden;
    -webkit-mask-image: linear-gradient(#000 50%, transparent);
    mask-image: linear-gradient(#000 50%, transparent);
  }
  /* What was asked reads as a sent message, as in any chat here: to the
     right, in the user's bubble. */
  .q {
    width: fit-content;
    max-width: 88%;
    margin: 4px 0 8px auto;
    padding: 5px 11px;
    border-radius: 13px;
    background: color-mix(in srgb, var(--fg) 6%, transparent);
    color: var(--fg);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .captions .q { display: block; }
  .captions .a { white-space: pre-wrap; }
  .a {
    font-size: var(--text-md);
    overflow-wrap: anywhere;
  }
  .onward {
    appearance: none;
    position: absolute;
    right: 8px;
    bottom: 7px;
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    padding: 0;
    border: 1px solid var(--edge);
    border-radius: 6px;
    background: var(--overlay-bg, var(--bg));
    color: var(--muted);
    cursor: pointer;
    opacity: 0;
    transition: opacity 0.12s;
  }
  .chi:hover .onward,
  .onward:focus-visible,
  .onward.open {
    opacity: 1;
  }
  .chi.settled .onward {
    display: none;
  }
  .onward:hover,
  .onward.open {
    color: var(--fg);
  }
  .onward:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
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
  .ref.seeing {
    gap: 5px;
    padding: 1px 0;
    background: none;
    color: var(--muted);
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
  @keyframes chi-open {
    from {
      opacity: 0;
      transform: scale(0.98);
    }
  }
  /* Dismissed, it is gone at once: a quick fade from where it opened (an
     exit as long as the entrance felt slow). */
  :global(::highlight(chi-reference)) {
    background-color: color-mix(in srgb, var(--accent) 22%, transparent);
  }
  .chi.leaving {
    animation: chi-leave 0.07s ease-out forwards;
    pointer-events: none;
  }
  @keyframes chi-leave {
    to {
      opacity: 0;
      transform: scale(0.98);
    }
  }
  @keyframes chi-think {
    50% {
      opacity: 0.68;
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
