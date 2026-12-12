<script lang="ts">
  import { tick, untrack, type Snippet } from "svelte";
  import { paneTabHasKeyboardFocus } from "../shared/tabNavigation";
  import { fsQuickOpen, type QuickOpenEntry } from "../previews/files";
  import { parentName } from "../shared/paths";
  import FileIcon from "../shared/FileIcon.svelte";
  import FolderIcon from "../shared/FolderIcon.svelte";
  import { composeAgentPathReference } from "../shared/reference";
  import {
    composerHeightForContent,
    isPureInsertion,
    type ManualComposerHeight,
  } from "./composerHeight";
  import AttachmentStrip from "./AttachmentStrip.svelte";
  import ComposerMentions from "./ComposerMentions.svelte";
  import { composerInputKey, composerKey, decorationRuns, fillComposerDraft, type NativeComposerKey } from "./nativeComposer";
  import { uiStyle, type UiRecord } from "./nativeUi";
  import ImagePreview from "./ImagePreview.svelte";
  import { registerComposer } from "./composerBus";
  import {
    attachmentSrc,
    imageToAttachment,
    IMAGE_MAX_ATTACHMENTS,
    type ImageAttachment,
  } from "./images";
  import { flushDraft, loadDraft, saveDraft, saveDraftLive } from "./drafts";
  import { getSetting, setSetting } from "../settings/store.svelte";
  import { contextMenu, type ContextMenuEntry } from "../shared/contextMenu.svelte";
  import { keyHintSuffix, matchAction } from "../shared/keybindings";
  import { displayChord, matchChord, type ParsedChord } from "../shared/keys";
  import { Dictation, dictationParts, hostCanDictate, joinParts } from "./voice.svelte";
  import { CaptureError, listMicrophones } from "./voiceCapture";
  import VoiceMeter from "./VoiceMeter.svelte";
  import StopNote from "./StopNote.svelte";
  import NewThreadPopover from "./NewThreadPopover.svelte";
  import ThreadGlyph from "./ThreadGlyph.svelte";
  import type { ThreadStart } from "./threadOptions";
  import { clickVia, type ConfirmVia } from "./stopConfirm";
  import { uploadChips } from "./uploadChips";
  import {
    collapseUploadMentions,
    draftTags,
    expandUploadMentions,
    renameTags,
    tokenSpans,
    type UploadTokens,
  } from "./uploadTokens";
  import { adoptTags, replyTagKind, tagLines } from "./replyTags";
  import {
    draftWithInsert,
    slashChoices as choicesForSlash,
    slashContextAt,
    type ComposerCommand,
    type SlashChoice,
  } from "./composer";

  import { collapseTerminalMentions, terminalDescription, terminalLabel, type TerminalOption } from "./terminalMentions";
  import TerminalIcon from "../shared/TerminalIcon.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import {
    agentLabel,
    agentMatches,
    agentReference,
    agentStatus,
    collapseAgentMentions,
    mentionableAgents,
    mentionChoices,
    type AgentOption,
  } from "./agentMentions";
  import { termReference } from "../workspace/agentLinks";

  interface Props {
    /** Optional workspace assistant voice action, separate from dictation. */
    onTalk?: () => void;
    voiceActive?: boolean;
    /** Registers this composer for workbench insert flows (references,
     *  provenance tags) when set. */
    sessionId: string | null;
    /** The mounting view's token, so an insert meant for this view (a quote
     *  of its own transcript) finds it when the chat is mounted twice. */
    view?: object;
    running: boolean;
    disabled: boolean;
    /** Why the composer is closed, when not "chat ended" (a sign-in first). */
    disabledHint?: string | null;
    slashCommands: ComposerCommand[];
    /** Quick-open scope for @-mentions; null disables them. */
    workspaceId: string | null;
    /** Live workspace terminals; sending a mention grants access through
     *  the daemon's protocol-input resolver. */
    terminals: TerminalOption[];
    context?: Snippet;
    contextEnd?: Snippet;
    focused: boolean;
    /** False while the owning retained chat tab is hidden. The draft remains
     *  mounted, but invisible running chrome must stay still. */
    visible?: boolean;
    /** Returns whether the message was accepted (false during reconnect, so
     *  the composer keeps the draft instead of losing it). `afterTurn`: the
     *  after-this-turn chord sent it — hold it until the running turn ends
     *  rather than have the agent read it at its next step. */
    onSubmit(text: string, images: ImageAttachment[], afterTurn?: boolean): boolean;
    /** Esc, or the Stop button pressed by keyboard or pointer. The host
     *  decides whether this stops or first asks (`stopConfirm`); with
     *  another action waiting for its second press, Esc confirms that one. */
    onInterrupt(via: ConfirmVia): void;
    /** A Stop waiting for its second press: what else it ends, and the
     *  hint in the words of the first press's gesture. */
    stopConfirm?: { text: string; how: string } | null;
    /** Shift+Tab: advance to the next permission mode (agent-TUI parity). */
    onCycleMode(): void;
    /** Intercept a dialog-only slash command with native UI. True = handled. */
    onSlash(name: string, args?: string): boolean;
    /** Non-empty draft/attachment state. The transcript uses this to suspend
     *  live-following while the user is actively composing. */
    onDraftState(active: boolean): void;
    /** The quoted passages the draft's reply tags stand for (each tag's
     *  whole text, and the session it was selected in when known), told on
     *  mount and at every change: each stays marked in its transcript
     *  while its tag is here (`ReplyMarks.svelte`). */
    onQuoteTags?: (quotes: { whole: string; from?: string }[]) => void;
    /** Words dictation should favor (project and agent names). */
    voiceTerms?: string[];
    imageInput?: boolean;
    onNativeEdit?: (request: UiRecord) => Promise<UiRecord>;
    /** ↑ in an empty composer: take the waiting messages back to edit them
     *  (the agents' own clients do the same). True = there were some. */
    onRecallWaiting?: () => boolean;
    /** The "New thread" button and its card; absent when threads are off or
     *  the chat cannot start one. `chatAgent` is this chat's own agent. */
    newThread?: { chatAgent: string; chatModel?: string | null; onStart: (first: ThreadStart) => void } | null;
    /** The user is writing: the draft gained text (a keystroke, a paste,
     *  dictation, an insert) or a picture. Never focus alone: the composer
     *  takes focus on a pane switch. Called on every change; the host
     *  throttles. */
    onIntent?: () => void;
  }

  let {
    sessionId,
    view,
    running,
    disabled,
    disabledHint = null,
    slashCommands,
    workspaceId,
    terminals,
    context,
    contextEnd,
    focused,
    visible = true,
    onSubmit,
    onInterrupt,
    stopConfirm = null,
    onCycleMode,
    onSlash,
    onDraftState,
    onQuoteTags,
    onTalk,
    voiceActive = false,
    voiceTerms = [],
    imageInput = true,
    onNativeEdit,
    onRecallWaiting,
    newThread = null,
    onIntent,
  }: Props = $props();

  const uid = $props.id();
  /** One line of the default text inside the card's padding (the CSS
   *  `min-height` of the textarea). */
  const COMPOSER_MIN_HEIGHT = 42;
  const COMPOSER_MAX_HEIGHT = 352;

  // The parent keys ChatView (and so this composer) per session — one
  // instance, one session. The bounded pane live-set can still evict/remount
  // it, so the draft must live in the session-keyed module store, not here.
  // svelte-ignore state_referenced_locally
  const savedDraft = sessionId !== null ? loadDraft(sessionId) : { text: "", images: [] };
  /** Uploaded files and picked terminals read as names in the sentence
   *  and edit as one unit (`uploadTokens.ts`, `uploadChips.ts`);
   *  the whole mention goes back into every text that leaves the composer —
   *  the send, a copy, and the saved draft. */
  const uploadTokens: UploadTokens = new Map();
  // A saved draft keeps its reply tags short, their pairs beside it.
  adoptTags(savedDraft.tags ?? [], uploadTokens);
  /** Where each quoted passage was selected (a tag's whole text to its
   *  source session), kept beside the tokens and saved with the draft. */
  const tagSources = new Map<string, string>();
  for (const tag of savedDraft.tags ?? []) if (tag.from !== undefined) tagSources.set(tag.whole, tag.from);
  /** The draft's tags as they are saved: each pair, with its source. */
  function savedTags(): { short: string; whole: string; from?: string }[] {
    return draftTags(draft, uploadTokens).map((t) => {
      const from = tagSources.get(t.whole);
      return from !== undefined ? { ...t, from } : t;
    });
  }
  function collapseMentions(text: string, context = ""): string {
    const files = collapseUploadMentions(text, uploadTokens, context);
    const shells = collapseTerminalMentions(files, terminals, uploadTokens, context);
    return collapseAgentMentions(shells, $mentionableAgents, uploadTokens, context);
  }
  /** The other live agents of this workspace: who `@agent:` can name. */
  const agentChoices = $derived(mentionChoices($mentionableAgents, sessionId, workspaceId));
  let draft = $state(collapseMentions(savedDraft.text));
  let images = $state<ImageAttachment[]>(savedDraft.images.slice(0, IMAGE_MAX_ATTACHMENTS));
  let attachmentError = $state<string | null>(null);

  /** The attachment shown large (ImagePreview), by index. */
  let previewing = $state<number | null>(null);

  function removeImage(index: number): void {
    images = images.filter((_, j) => j !== index);
    attachmentError = null;
  }

  /** Back to typing where the preview was opened from. */
  function closePreview(): void {
    previewing = null;
    el?.focus();
  }

  function addImage(image: ImageAttachment): boolean {
    if (!imageInput) {
      attachmentError = "this agent does not support images in chat";
      return false;
    }
    if (images.length >= IMAGE_MAX_ATTACHMENTS) {
      attachmentError = `maximum ${IMAGE_MAX_ATTACHMENTS} images per message`;
      return false;
    }
    images.push(image);
    attachmentError = null;
    return true;
  }

  // Live-typing persistence: keeps the in-memory draft map synchronous while
  // debouncing sessionStorage writes off the keystroke path, flushing on unmount.
  $effect(() => persistDraft(false));
  $effect(() => () => {
    if (sessionId !== null) flushDraft(sessionId);
  });
  function persistDraft(immediate = true): void {
    const text = expandUploadMentions(draft, uploadTokens, true);
    const imgs = $state.snapshot(images);
    if (sessionId === null) return;
    const tags = savedTags();
    if (immediate) saveDraft(sessionId, text, imgs, tags);
    else saveDraftLive(sessionId, text, imgs, tags);
  }
  // The passages the draft quotes. A send, a deleted tag and a cleared draft
  // all end here, so the transcript's marks never outlive their tags.
  let toldQuotes: string | null = null;
  $effect(() => {
    if (onQuoteTags === undefined) return;
    const quotes = savedTags()
      .filter((t) => replyTagKind(t.short) === "quote")
      .map((t) => (t.from !== undefined ? { whole: t.whole, from: t.from } : { whole: t.whole }));
    const key = quotes.map((q) => `${q.from ?? ""}\u0001${q.whole}`).join("\u0000");
    if (key === toldQuotes) return;
    toldQuotes = key;
    onQuoteTags(quotes);
  });
  let el = $state<HTMLTextAreaElement | null>(null);
  /** The New thread card, open with the draft it was opened on. */
  let threadDraft = $state<string | null>(null);
  const threadShown = $derived(newThread !== null && !disabled);
  function toggleThread(): void {
    threadDraft = threadDraft === null ? expandUploadMentions(draft, uploadTokens).trim() : null;
  }
  function closeThread(reason: "outside" | "escape"): void {
    threadDraft = null;
    if (reason === "escape") queueMicrotask(() => el?.focus());
  }
  function startThread(first: ThreadStart, fromDraft: boolean): void {
    newThread?.onStart(first);
    threadDraft = null;
    if (fromDraft) clearSubmittedDraft();
    queueMicrotask(() => el?.focus());
  }
  // Threads switched off, or the chat ended, with the card open.
  $effect(() => {
    if (!threadShown) threadDraft = null;
  });
  let nativeSuggestion = $state("");
  let nativeDecorations = $state<unknown>([]);
  let decoratedMirror = $state<HTMLDivElement | null>(null);
  let nativeRevision = 0;
  let lastNativeText: string | null = null;
  let nativeTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingNativeKey: NativeComposerKey | undefined;
  let nativeComposing = false;
  const decoratedRuns = $derived(decorationRuns(draft, nativeDecorations));
  const hasNativeDecorations = $derived(Array.isArray(nativeDecorations) && nativeDecorations.length > 0);
  export function nativeRead(): { text: string; cursor: number } { return { text: draft, cursor: el?.selectionStart ?? caret }; }
  export function nativeFill(text: string, mode: string, decorations?: unknown): boolean {
    if (!el || disabled || !visible || spoken !== null || nativeComposing || text.length > 64_000) return false;
    const next = fillComposerDraft(draft, text, mode, el.selectionStart, el.selectionEnd, decorations);
    if (!next) return false;
    draft = next.text; caret = next.cursor; nativeDecorations = next.decorations;
    nativeSuggestion = "";
    // Even an identical-text fill supersedes a pending person's edit response.
    editNative("app", true);
    const revision = nativeRevision;
    void tick().then(() => { if (revision === nativeRevision && draft === next.text) el?.setSelectionRange(next.cursor, next.cursor); });
    return true;
  }
  export function nativeSuggest(text: string): boolean {
    if (disabled || !visible || running || draft.length || images.length || text.length > 64_000) return false;
    nativeSuggestion = text; return true;
  }
  function editNative(by: "person" | "app", preserveDecorations = false, key?: NativeComposerKey): void {
    const revision = ++nativeRevision;
    if (nativeTimer) { clearTimeout(nativeTimer); nativeTimer = null; }
    // A fresh [] is a new value every keystroke: dependents would re-run.
    if (!preserveDecorations && !(Array.isArray(nativeDecorations) && nativeDecorations.length === 0)) nativeDecorations = [];
    if (!onNativeEdit || !visible || disabled || nativeComposing) return;
    const text = draft, cursor = by === "app" ? caret : el?.selectionStart ?? caret;
    const selectionEnd = el?.selectionEnd ?? cursor;
    lastNativeText = text;
    nativeTimer = setTimeout(() => {
      nativeTimer = null;
      // The prop can go away while the timer waits (the chat's mods detach).
      const edit = onNativeEdit;
      if (!edit) return;
      void edit({ subtype: "ui_prompt_edit", text, cursor, by, ...(key ? { key } : {}) }).then((result) => {
        // App edits only synchronize Claude's previous-box state. Its ack has
        // no decoration runs and must not erase the fill the app just painted.
        if (by === "app") return;
        if (revision !== nativeRevision || draft !== text || result.superseded || typeof result.text !== "string") return;
        // Arrows and selection change the person's intent without editing the
        // draft. An old hook must not put their caret back where it used to be.
        if (el && (el.selectionStart !== cursor || el.selectionEnd !== selectionEnd)) return;
        if (result.text.length > 64_000) return;
        lastNativeText = result.text; draft = result.text;
        caret = Math.max(0, Math.min(draft.length, Number(result.cursor) || 0));
        const nextDec = result.decorations ?? [];
        const bothEmpty = Array.isArray(nextDec) && nextDec.length === 0 && Array.isArray(nativeDecorations) && nativeDecorations.length === 0;
        if (!bothEmpty) nativeDecorations = nextDec;
        void tick().then(() => { if (el && document.activeElement === el) el.setSelectionRange(caret, caret); });
      }).catch(() => {});
    }, by === "person" ? 35 : 0);
  }
  $effect(() => { const text = draft; if (onNativeEdit && visible) untrack(() => { if (text !== lastNativeText) editNative("app"); }); });
  $effect(() => () => { if (nativeTimer) clearTimeout(nativeTimer); ++nativeRevision; });
  $effect(() => { if (draft.length || running) nativeSuggestion = ""; });
  // svelte-ignore state_referenced_locally
  let caret = $state(draft.length);
  let paneHeight = $state(0);
  /** Null follows content; an object remembers the height chosen with the
   *  top-edge grip and how much content it held at that moment. */
  let manualHeight = $state<ManualComposerHeight | null>(null);
  let currentHeight = $state(COMPOSER_MIN_HEIGHT);
  let resizing = $state(false);
  let resizeStartY = 0;
  let resizeStartHeight = 0;
  let resizeStartContentHeight = 0;
  let resizeMoved = false;
  let selected = $state(0);
  let fileMatches = $state<QuickOpenEntry[]>([]);
  /** The @token the current matches were computed FOR (position + text) —
   *  pick-time caret state is unreliable once a popover button takes focus. */
  let fileToken = $state<{ start: number; text: string } | null>(null);
  let quickOpenTimer: ReturnType<typeof setTimeout> | null = null;

  $effect(() => {
    onDraftState(draft.trim().length > 0 || images.length > 0 || resizing);
  });

  // Writing, however it lands: the restored draft at mount and a clear
  // after a send are not. The mount's values are the baseline on purpose.
  // svelte-ignore state_referenced_locally
  let seenDraft = draft;
  // svelte-ignore state_referenced_locally
  let seenImages = images.length;
  $effect(() => {
    const text = draft;
    const pictures = images.length;
    const wrote = (text !== seenDraft && text.trim() !== "") || pictures > seenImages;
    seenDraft = text;
    seenImages = pictures;
    if (wrote) untrack(() => onIntent?.());
  });

  $effect(() => {
    if (focused && !paneTabHasKeyboardFocus()) el?.focus();
  });

  // Workbench splits resize without changing the browser viewport. Observe
  // the owning chat pane so both auto and manual heights stay inside the live
  // reading area; disconnect on remount/unmount per the runes teardown rule.
  $effect(() => {
    const t = el;
    if (t === null) return;
    const pane = t.closest<HTMLElement>(".chat");
    if (pane === null) return;
    const measure = () => (paneHeight = pane.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(pane);
    return () => observer.disconnect();
  });

  function maxComposerHeight(): number {
    // A composer should help with a long prompt without swallowing the chat.
    // Measure the pane rather than the window because workbench splits can be
    // much shorter than the app viewport.
    const measuredHeight =
      paneHeight || el?.closest<HTMLElement>(".chat")?.clientHeight || window.innerHeight;
    return Math.max(
      COMPOSER_MIN_HEIGHT,
      Math.min(COMPOSER_MAX_HEIGHT, Math.floor(measuredHeight * 0.42)),
    );
  }

  function clampComposerHeight(height: number): number {
    return Math.max(COMPOSER_MIN_HEIGHT, Math.min(maxComposerHeight(), height));
  }

  /** Off-flow twin of the textarea, so measuring never collapses the live
   *  field: a forced layout with the composer collapsed grows the transcript,
   *  which clamps a bottom-pinned reader's scrollTop, and restoring the height
   *  then hid the newest lines behind the composer on every keystroke. */
  let measurer: HTMLTextAreaElement | null = null;
  $effect(() => () => {
    measurer?.remove();
    measurer = null;
  });

  /** Measure the content independently of the current inline height. */
  function naturalComposerHeight(t: HTMLTextAreaElement): number {
    const host = t.parentElement;
    if (host === null) return COMPOSER_MIN_HEIGHT;
    if (measurer === null || measurer.parentElement !== host) {
      measurer?.remove();
      // A shallow clone keeps the scoped class, so padding, font and wrapping match.
      measurer = t.cloneNode(false) as HTMLTextAreaElement;
      measurer.removeAttribute("id");
      measurer.removeAttribute("role");
      measurer.removeAttribute("data-pane-arrows");
      measurer.setAttribute("aria-hidden", "true");
      measurer.tabIndex = -1;
      measurer.inert = true;
      Object.assign(measurer.style, {
        position: "absolute",
        visibility: "hidden",
        pointerEvents: "none",
        top: "0",
        left: "0",
        zIndex: "-1",
      });
      host.appendChild(measurer);
    }
    // Voice, dictation and mod state change the padding after the clone is made.
    // Written only when they differ: the twin is a positioned layer, and in
    // WebKit any style change on one re-walks the page's compositing layers
    // (`updateCompositingLayersAfterStyleChange`), a cost that grows with
    // every long transcript the window holds.
    if (measurer.className !== t.className) measurer.className = t.className;
    if (measurer.placeholder !== t.placeholder) measurer.placeholder = t.placeholder;
    const width = `${t.offsetWidth}px`;
    if (measurer.style.width !== width) measurer.style.width = width;
    if (measurer.style.height !== "auto") measurer.style.height = "auto";
    measurer.value = t.value;
    // +2: 1px border × 2, box-sizing is border-box.
    return measurer.scrollHeight + 2;
  }

  function chooseComposerHeight(height: number | null, contentHeight?: number) {
    manualHeight =
      height === null
        ? null
        : {
            height: clampComposerHeight(height),
            contentHeight:
              contentHeight ??
              (el === null ? COMPOSER_MIN_HEIGHT : naturalComposerHeight(el)),
          };
  }

  /** Every successfully consumed draft returns the next input to content-fit,
   *  whether it became an agent turn or a native slash-command action. */
  function clearSubmittedDraft() {
    draft = "";
    caret = 0;
    chooseComposerHeight(null);
  }

  // Autosize from rendered height, not "\n" count — soft-wrapped pastes
  // grow the box too. A manual resize reserves (or contracts) space without
  // locking the box: further content growth still expands it to the pane cap.
  //
  // Per keystroke this is one layout and no style write: text inserted into
  // a non-empty draft, with nothing removed, can only grow it, so while it
  // still fits the box keeps its height, and once it overflows the live
  // field's own scrollHeight is the content height. The twin measures only
  // what can shrink the content or change the fit — a deletion, a
  // replacement (even a longer one: pasting one line over four), a new
  // width, cap or grip height — and the placeholder's height (an empty draft).
  let sizedFor: { text: string; chosen: ManualComposerHeight | null; max: number; width: number } | null = null;
  $effect(() => {
    const text = draft;
    const t = el;
    if (t === null) {
      sizedFor = null;
      return;
    }
    const chosen = manualHeight;
    const max = maxComposerHeight();
    const width = t.clientWidth;
    const last = sizedFor;
    const grew =
      last !== null &&
      last.text.length > 0 &&
      last.chosen === chosen &&
      last.max === max &&
      last.width === width &&
      isPureInsertion(last.text, text);
    sizedFor = { text, chosen, max, width };
    let contentHeight: number;
    if (grew) {
      if (t.scrollHeight <= t.clientHeight) return;
      contentHeight = t.scrollHeight + 2;
    } else {
      contentHeight = naturalComposerHeight(t);
    }
    const height = `${composerHeightForContent(contentHeight, chosen, COMPOSER_MIN_HEIGHT, max)}px`;
    if (t.style.height === height && last !== null) return;
    t.style.height = height;
    currentHeight = t.getBoundingClientRect().height;
  });

  /** The grip rides the text area's top edge. Dragging upward increases the
   *  height, matching the bottom-anchored composer; pointer capture avoids
   *  document listeners and keeps the drag alive outside the narrow handle. */
  function startResize(e: PointerEvent) {
    if (e.button !== 0 || el === null) return;
    e.preventDefault();
    resizeStartY = e.clientY;
    resizeStartHeight = el.getBoundingClientRect().height;
    resizeStartContentHeight = naturalComposerHeight(el);
    resizeMoved = false;
    resizing = true;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function moveResize(e: PointerEvent) {
    if (!resizing) return;
    if (Math.abs(resizeStartY - e.clientY) > 2) resizeMoved = true;
    chooseComposerHeight(
      resizeStartHeight + resizeStartY - e.clientY,
      resizeStartContentHeight,
    );
  }

  function endResize(e: PointerEvent) {
    if (!resizing) return;
    resizing = false;
    const handle = e.currentTarget as HTMLElement;
    if (handle.hasPointerCapture(e.pointerId)) handle.releasePointerCapture(e.pointerId);
  }

  /** A click is the discoverable companion to the precision drag: expand an
   *  auto-sized draft to the pane cap, or return a manually sized box to fit.
   *  Pointerup also emits click after a drag, so consume that synthetic click
   *  without undoing the height the user just chose. */
  function toggleComposerHeight() {
    if (resizeMoved) {
      resizeMoved = false;
      return;
    }
    chooseComposerHeight(manualHeight === null ? maxComposerHeight() : null);
  }

  function resizeWithKeyboard(e: KeyboardEvent) {
    if (el === null) return;
    if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const delta = e.key === "ArrowUp" ? 24 : -24;
      chooseComposerHeight(el.getBoundingClientRect().height + delta);
    } else if (e.key === "Home") {
      e.preventDefault();
      chooseComposerHeight(null);
    }
  }

  // Workbench insert flows (selection references, provenance tags, quoted
  // passages) land in the draft exactly like they would type into a PTY's
  // input — appended, never submitted. An image riding along (a region
  // reference's crop, an OS drop) joins the attachment strip like a pasted
  // screenshot, in this same composer as its words.
  $effect(() => {
    if (sessionId === null) return;
    return registerComposer(
      sessionId,
      (inserted, placement, image, extra) => {
        if (image !== undefined) addImage(image);
        if (inserted !== "") {
          // Reply tags: the short forms this composer gives them; lines built
          // from those, or only the tag spans of a carried draft renamed.
          const tags = extra?.tags ?? [];
          for (const tag of tags) if (tag.from !== undefined) tagSources.set(tag.whole, tag.from);
          const finals = adoptTags(tags, uploadTokens);
          const tagged = extra?.build !== undefined ? tagLines(finals, extra.build.trailing) : renameTags(inserted, tags, finals);
          const text = collapseMentions(tagged, draft);
          draft = draftWithInsert(draft, text, placement);
          // After the first line's words (a reply tag's answer), else the end.
          const firstLine = text.indexOf("\n");
          focusAt(extra?.caret === "firstLine" && firstLine >= 0 ? draft.length - text.length + firstLine : draft.length);
        } else {
          el?.focus();
        }
        // Saved now, not at the next effect run: the gesture that inserts
        // often re-tiles the window in the same task (linking a terminal
        // reveals it beside this chat), which remounts this composer before
        // its effects run. The next composer reads the saved draft, and the
        // reference just delivered was missing from it.
        persistDraft();
      },
      view,
    );
  });

  // --- voice dictation ------------------------------------------------------------
  // The mic button IS voice mode in chat: click to talk, click again when done
  // (Enter: stop and send; Esc: discard), or the Dictate chord while this
  // composer has focus. Typing is never taken over — the hold-Space
  // push-to-talk is a terminal's answer to having no buttons, and stays with
  // the agents' own TUIs. Right-click picks the microphone.
  //
  // The words stream INTO the draft at the caret as they're heard, so a long
  // dictation fills (and grows) the box like typing would. While it runs the
  // textarea is read-only with its text transparent, and `ghost` — a mirror
  // with the textarea's exact box, font and wrapping — draws the same text:
  // the user's own in full, settled words slightly dimmed, forming words
  // dimmer. Stopping just drops the mirror; Esc restores the draft as it was.
  const dictation = new Dictation();
  const voiceOn = $derived(!voiceActive && getSetting("chat.voice") && !disabled && hostCanDictate());
  const talkShown = $derived(onTalk !== undefined && !disabled && !dictation.active && !threadShown);
  /** The draft around a dictation in progress, split where it started. */
  let dictating = $state<{ original: string; before: string; after: string } | null>(null);
  let ghost = $state<HTMLDivElement | null>(null);
  const spoken = $derived(
    dictating === null
      ? null
      : dictationParts(dictating.before, dictating.after, dictation.finals, dictation.interim),
  );
  /** Right padding for the stop button, send button and waveform. */
  const DICTATING_PAD = 100;

  // The draft follows the words. Reads the transcript, writes only `draft`.
  $effect(() => {
    if (spoken === null) return;
    draft = joinParts(spoken);
    void tick().then(followDictation);
  });

  /** Keep the newest words in view, the mirror scrolled with the textarea,
   *  and its padding matched to the textarea's (a classic scrollbar takes
   *  width from the text box). */
  function followDictation() {
    const t = el;
    const g = ghost;
    if (t === null || g === null) return;
    if (dictating !== null && dictating.after === "") t.scrollTop = t.scrollHeight;
    const scrollbar = Math.max(0, t.offsetWidth - t.clientWidth - 2);
    g.style.paddingRight = `${DICTATING_PAD + scrollbar}px`;
    g.scrollTop = t.scrollTop;
  }

  async function startDictation() {
    // An unfocused textarea's selection is wherever it was last left (0 for
    // a restored draft): words then go at the end, like picking up a thought.
    const focused = el !== null && document.activeElement === el;
    const start = focused ? el!.selectionStart : draft.length;
    const end = focused ? el!.selectionEnd : start;
    dictating = { original: draft, before: draft.slice(0, start), after: draft.slice(end) };
    if (!(await dictation.start({ keyterms: voiceTerms }))) restoreDraft();
  }

  /** The words are final: they stay in the draft as ordinary text. */
  function settleDictation() {
    const d = dictating;
    if (d === null) return;
    const parts = dictationParts(d.before, d.after, dictation.finals, "");
    draft = joinParts(parts);
    dictating = null;
    placeCaret(parts.before.length + parts.finals.length);
  }

  /** Discard: the draft exactly as it was before the mic opened. */
  function restoreDraft() {
    const d = dictating;
    if (d === null) return;
    dictating = null;
    draft = d.original;
    placeCaret(d.before.length);
  }

  /** The caret after dictation — focused only when the composer still has
   *  focus: a recording that ends in a hidden tab, or while the user works in
   *  another pane, must not pull focus back here. */
  function placeCaret(position: number) {
    if (el !== null && document.activeElement === el) focusAt(position);
    else caret = position;
  }

  /** Stop and keep the words — then send, for Enter (or the after-turn
   *  chord, which keeps its meaning through the stop). */
  async function finishDictation(send: boolean, afterTurn = false) {
    const text = await dictation.finish();
    settleDictation();
    if (send && text !== null && text.length > 0) {
      await tick();
      submit(afterTurn);
    }
  }

  function cancelDictation() {
    restoreDraft();
    dictation.cancel();
  }

  function toggleDictation() {
    if (!dictation.active) void startDictation();
    else if (dictation.state !== "finishing") void finishDictation(false);
  }

  /** Dictation's keys: the Dictate chord, and while recording Esc (discard)
   *  and Enter (stop and send). True = consumed. */
  function voiceKey(e: KeyboardEvent): boolean {
    if (voiceOn && matchAction(e)?.id === "dictate") {
      e.preventDefault();
      toggleDictation();
      return true;
    }
    if (!dictation.active) return false;
    if (e.key === "Escape") {
      e.preventDefault();
      cancelDictation();
      return true;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      // The after-turn chord keeps its meaning through the stop.
      const afterTurn = matchChord(e, AFTER_TURN_CHORD) !== null && matchAction(e) === null;
      if (dictation.state !== "finishing") void finishDictation(true, afterTurn);
      return true;
    }
    return false;
  }

  /** Right-click the mic: this machine's microphones, the chosen one checked. */
  async function openMicMenu(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
    const { clientX: x, clientY: y } = e;
    const chosen = getSetting("chat.voiceMicrophone");
    const pick = (name: string) => () => setSetting("chat.voiceMicrophone", name);
    let entries: ContextMenuEntry[];
    try {
      const mics = await listMicrophones();
      entries = [
        { label: "System default", checked: chosen === "", onSelect: pick("") },
        ...(mics.length > 0 ? (["separator"] as const) : []),
        ...mics.map((m) => ({ label: m.label, checked: m.label === chosen, onSelect: pick(m.label) })),
      ];
      if (chosen !== "" && !mics.some((m) => m.label === chosen)) {
        entries.push({
          label: `${chosen} (not connected)`,
          checked: true,
          disabled: true,
          hint: "dictation uses the system default until it's back",
          onSelect: () => {},
        });
      }
    } catch (err) {
      entries = [
        {
          label: err instanceof CaptureError ? err.message : `Couldn't list microphones: ${String(err)}`,
          disabled: true,
          onSelect: () => {},
        },
      ];
    }
    contextMenu.openAtPoint(x, y, entries);
  }

  // A hidden tab keeps what was said: finish into the draft. Untracked, so the
  // state change this makes doesn't re-run the effect.
  $effect(() => {
    if (visible && !disabled) return;
    untrack(() => {
      if (dictation.active && dictation.state !== "finishing") void finishDictation(false);
    });
  });

  // A recording that ended on its own (the relay failed, the length cap)
  // keeps what was settled.
  $effect(() => {
    if (dictation.active || dictating === null) return;
    untrack(settleDictation);
  });

  // An unmounted composer can't take the words: stop and release the mic.
  $effect(() => () => dictation.cancel());

  $effect(() => {
    if (dictation.error === null || dictation.active) return;
    const timer = setTimeout(() => dictation.clearError(), 8000);
    return () => clearTimeout(timer);
  });

  /** Escape-dismissed slash token text — suppresses the popover for exactly
   *  that token so Escape closes it without clearing a mid-draft message;
   *  typing on (the token text changes) brings it back. */
  let slashDismissed = $state<string | null>(null);

  /** The token under the caret matching `re` — group 1 is the leading boundary,
   *  group 2 the token itself. Shared core of the `/`-command and `@`-mention
   *  scanners. Read from the PRE-focus caret (a popover click steals
   *  selectionStart), so both popovers survive a mouse pick. */
  function caretToken(re: RegExp): { start: number; text: string } | null {
    const at = Math.max(0, Math.min(caret, draft.length));
    const match = re.exec(draft.slice(0, at));
    if (match === null) return null;
    return { start: at - match[2].length, text: match[2] };
  }

  /** Slash discovery follows the live caret, not just draft mutations: moving
   *  back into an existing inline token should reopen its completion menu. */
  const slashContext = $derived.by(() => {
    void draft;
    void caret;
    return slashContextAt(draft, caret, slashCommands);
  });
  const slashMatches = $derived.by(() => {
    const context = slashContext;
    if (context === null || slashKey(context) === slashDismissed) return [];
    return choicesForSlash(context, slashCommands);
  });
  function slashKey(context: NonNullable<typeof slashContext>): string {
    return `${context.kind}:${context.start}:${context.text}`;
  }
  // Forget an Escape-dismissal once its token is edited away (the draft cleared
  // or sent, or the token changed) — otherwise re-typing the same command later
  // stays suppressed for the rest of the session. Settles: after the reset the
  // guard is false.
  $effect(() => {
    if (
      slashDismissed !== null &&
      (slashContext === null || slashKey(slashContext) !== slashDismissed)
    ) {
      slashDismissed = null;
    }
  });

  /** The @token under the caret, if any (mention autocomplete). ":" admits
   *  @term:NAME (linked-terminal grants) alongside file paths. A dropped
   *  file's short form is already a finished mention: nothing to complete. */
  function atToken(): { start: number; text: string } | null {
    if (tokenSpans(draft, uploadTokens).some((s) => s.end === caret)) return null;
    return caretToken(/(^|\s)(@[\w./:-]*)$/);
  }

  // Debounced quick-open lookup for the @token.
  $effect(() => {
    void draft;
    const token = atToken();
    if (token === null || token.text.length < 2 || workspaceId === null) {
      // Most keystrokes land here: a fresh [] would re-run the popover's
      // dependents every time. Untracked: this effect must not re-run when
      // a lookup it started answers.
      untrack(() => {
        if (fileToken !== null) fileToken = null;
        if (fileMatches.length > 0) fileMatches = [];
      });
      return;
    }
    fileToken = token;
    // @term: and @agent: tokens complete against the workspace's sessions,
    // not files.
    if (isSessionToken(token.text, "term") || isSessionToken(token.text, "agent")) {
      fileMatches = [];
      return;
    }
    if (quickOpenTimer !== null) clearTimeout(quickOpenTimer);
    quickOpenTimer = setTimeout(() => {
      // dirs=true: @-mentions tag folders too, exactly like the agent TUIs.
      void fsQuickOpen(workspaceId, token.text.slice(1), 8, true)
        .then((entries) => {
          // The draft may have moved on while the request flew.
          if (fileToken?.text === token.text) fileMatches = entries;
        })
        .catch(() => (fileMatches = []));
    }, 150);
    // Cancel a pending lookup on teardown (keystroke or unmount) so it can't
    // fire a stray request and write state after the component is destroyed.
    return () => {
      if (quickOpenTimer !== null) {
        clearTimeout(quickOpenTimer);
        quickOpenTimer = null;
      }
    };
  });

  /** `@term` / `@term:…`, `@agent` / `@agent:…`: a session picker's token. */
  function isSessionToken(text: string, kind: "term" | "agent"): boolean {
    return text === `@${kind}` || text.startsWith(`@${kind}:`);
  }

  /** @agent: mentions — another agent of this workspace, by id. */
  const agentRows = $derived.by(() => {
    const token = fileToken;
    if (token === null || !isSessionToken(token.text, "agent")) return [];
    return agentMatches(agentChoices, token.text.slice("@agent:".length));
  });

  /** @term: mentions — Chimaera's linked-terminal grants. */
  const termMatches = $derived.by(() => {
    const token = fileToken;
    if (token === null || !isSessionToken(token.text, "term")) return [];
    const q = token.text.slice(6).toLowerCase();
    return terminals.filter((t) => `${t.name} ${t.id} ${t.cwd ?? ""}`.toLowerCase().includes(q))
      .toSorted((a, b) => Number(b.linkedAgentId === sessionId) - Number(a.linkedAgentId === sessionId)).slice(0, 8);
  });

  const popover = $derived(
    slashMatches.length > 0
      ? "slash"
      : fileToken !== null && isSessionToken(fileToken.text, "term")
        ? "term"
        : fileToken !== null && isSessionToken(fileToken.text, "agent")
          ? "agent"
          : fileMatches.length > 0
          ? "file"
          : null,
  );
  // Reset the highlighted row whenever the popover kind OR its contents change
  // (a narrowing match list can leave `selected` past the end, and Enter would
  // then index undefined).
  $effect(() => {
    void popover;
    void slashMatches.length;
    void termMatches.length;
    void agentRows.length;
    void fileMatches.length;
    selected = 0;
  });

  let terminalPopover = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const menu = terminalPopover;
    if (!menu || (popover !== "term" && popover !== "agent") || !visible) return;
    const row = menu.querySelector<HTMLElement>(`[id="${uid}-opt-${selected}"]`);
    if (!row) return;
    if (row.offsetTop < menu.scrollTop) menu.scrollTop = row.offsetTop;
    else if (row.offsetTop + row.offsetHeight > menu.scrollTop + menu.clientHeight) {
      menu.scrollTop = row.offsetTop + row.offsetHeight - menu.clientHeight;
    }
  });

  function focusAt(position: number) {
    caret = position;
    void tick().then(() => {
      el?.focus();
      el?.setSelectionRange(position, position);
    });
  }

  function pickSlash(choice: SlashChoice) {
    const context = slashContext;
    // A slash that IS the whole draft takes the command path: dialog-only
    // commands open native UI (onSlash), the rest complete in place. Argument
    // choices execute too when the slash is the whole draft; inline choices
    // remain prompt text and leave the surrounding message intact.
    const end = context === null ? 0 : context.start + context.text.length;
    const commandStart = context?.kind === "argument" ? context.commandStart : context?.start;
    const wholeDraft =
      context !== null && commandStart === 0 && draft.slice(end).trim() === "";
    if (wholeDraft && onSlash(choice.command.name, choice.option?.value)) {
      clearSubmittedDraft();
      return;
    }
    const replacement =
      choice.option === undefined ? `/${choice.command.name} ` : `${choice.option.value} `;
    if (context === null) {
      draft = replacement;
      focusAt(replacement.length);
    } else {
      draft = `${draft.slice(0, context.start)}${replacement}${draft.slice(end)}`;
      focusAt(context.start + replacement.length);
    }
    slashDismissed = null;
  }

  function pickFile(entry: QuickOpenEntry) {
    // Directories mention with a trailing slash (the TUI's own convention —
    // it also reads unambiguously as "this folder" in the prompt); a spaced
    // path takes claude's quoted form, like a drag-to-reference drop.
    const rel = entry.kind === "dir" ? `${entry.rel}/` : entry.rel;
    const mention = composeAgentPathReference(rel);
    // A workspace file written exactly like a dropped file's short form
    // (`@data.csv` beside a dropped data.csv) would be taken for the drop:
    // name it from the workspace root instead.
    replaceToken(uploadTokens.has(mention.trim()) ? composeAgentPathReference(`./${rel}`) : mention);
  }

  function pickTerm(t: TerminalOption) {
    // The draft without the query being replaced, so nothing the query
    // itself spells can read as the short form already being in the draft
    // (which makes the pick take the longer, id-suffixed one).
    const token = fileToken;
    const rest = token === null ? draft : draft.slice(0, token.start) + draft.slice(token.start + token.text.length);
    replaceToken(`${collapseMentions(termReference(t.id), rest)} `);
  }

  function pickAgent(a: AgentOption) {
    const token = fileToken;
    const rest = token === null ? draft : draft.slice(0, token.start) + draft.slice(token.start + token.text.length);
    replaceToken(`${collapseMentions(agentReference(a.id), rest)} `);
  }

  function replaceToken(replacement: string) {
    const token = fileToken;
    if (token === null) return;
    draft = `${draft.slice(0, token.start)}${replacement}${draft.slice(
      token.start + token.text.length,
    )}`;
    fileToken = null;
    fileMatches = [];
    focusAt(token.start + replacement.length);
  }

  function trackCaret() {
    if (el !== null) caret = el.selectionStart;
  }

  function submit(afterTurn = false) {
    // The send button mid-dictation means "stop and send": the words settle
    // first (finishDictation then calls back here).
    if (dictating !== null) {
      if (dictation.state !== "finishing") void finishDictation(true, afterTurn);
      return;
    }
    const text = expandUploadMentions(draft, uploadTokens).trim();
    if (text.length === 0 && images.length === 0) return;
    // Dialog-only slash commands get native UI, not a dead-end CLI reply;
    // arguments ride along ("/effort high"). Unhandled names fall through
    // to the CLI as ordinary prompt text.
    if (text.startsWith("/")) {
      const [name, ...rest] = text.slice(1).split(/\s+/);
      if (onSlash(name, rest.join(" "))) {
        clearSubmittedDraft();
        return;
      }
    }
    // Only clear the draft if the send was actually accepted — during a
    // reconnect window the socket is not OPEN and the message would otherwise
    // vanish silently.
    if (onSubmit(text, images, afterTurn)) {
      clearSubmittedDraft();
      images = [];
    }
  }

  // Send after this turn: ⌥↩ / Alt+Enter — concrete modifiers, not the
  // rebindable `Mod` (the Codex desktop app's ⇧⌘↩ is Zoom Pane here). No
  // default action uses it under any base modifier; one the user binds to
  // it wins (App's capture-phase handler takes it first), and then the
  // chord is neither matched nor advertised.
  const AFTER_TURN_KEYS = "Alt+Enter";
  const AFTER_TURN_CHORD: ParsedChord = {
    meta: false,
    ctrl: false,
    alt: true,
    shift: false,
    key: "Enter",
  };
  /** The chord's label while it is ours ("" while an app action owns it).
   *  matchAction reads the live keys.* settings, so a rebind updates it. */
  const afterTurnHint = $derived(
    matchAction(
      new KeyboardEvent("keydown", {
        key: "Enter",
        code: "Enter",
        altKey: AFTER_TURN_CHORD.alt,
      }),
    ) === null
      ? displayChord(AFTER_TURN_KEYS, "auto")
      : "",
  );

  function onKeydown(e: KeyboardEvent) {
    pendingNativeKey = composerKey(e);
    // IME composition: Enter/arrows select a conversion candidate, not a chat
    // action. WebKit (the Tauri shell's WKWebView) fires the committing Enter
    // after compositionend with isComposing=false but keyCode 229 — check both.
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "Tab" && !e.shiftKey && nativeSuggestion && !draft.length && !running) {
      e.preventDefault(); nativeFill(nativeSuggestion, "replace"); return;
    }
    if (voiceKey(e)) return;
    if (popover !== null) {
      const items =
        popover === "slash"
          ? slashMatches.length
          : popover === "term"
            ? termMatches.length
            : popover === "agent"
              ? agentRows.length
            : fileMatches.length;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        if (items > 0) selected = (selected + (e.key === "ArrowDown" ? 1 : items - 1)) % items;
        return;
      }
      // Nothing to pick from an agent picker (no other agent here, or none
      // matching): the key is the composer's, so `@agent` typed as a word
      // still sends.
      const pickable = !(popover === "agent" && items === 0);
      if (pickable && (e.key === "Tab" || e.key === "Enter")) {
        e.preventDefault();
        if (items === 0) return;
        if (popover === "slash") pickSlash(slashMatches[selected]);
        else if (popover === "term") pickTerm(termMatches[selected]);
        else if (popover === "agent") pickAgent(agentRows[selected]);
        else pickFile(fileMatches[selected]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        if (popover === "slash") {
          // Dismiss the popover in place (never wipe a mid-draft message); a
          // whole-draft "/cmd" still clears, matching the old quick-escape.
          if (
            slashContext?.kind === "command" &&
            slashContext.start === 0 &&
            draft.trim() === slashContext.text
          ) {
            draft = "";
            caret = 0;
          } else {
            slashDismissed = slashContext === null ? null : slashKey(slashContext);
          }
        } else {
          fileMatches = [];
          fileToken = null;
        }
        return;
      }
    }
    // Shift+Tab cycles the permission mode, mirroring the agent TUIs. Only
    // reached with no popover open (there Tab accepts a completion). No-op
    // when the agent exposes no modes.
    if (e.key === "Tab" && e.shiftKey) {
      e.preventDefault();
      onCycleMode();
      return;
    }
    if (
      e.key === "ArrowUp" &&
      !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey &&
      draft.length === 0 &&
      images.length === 0 &&
      onRecallWaiting?.() === true
    ) {
      e.preventDefault();
      return;
    }
    // Also only reached with no popover open — there Enter, with or without
    // modifiers, accepts a completion.
    if (matchChord(e, AFTER_TURN_CHORD) !== null && matchAction(e) === null) {
      e.preventDefault();
      submit(true);
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      submit();
    } else if (e.key === "Escape" && running) {
      e.preventDefault();
      // A held Esc auto-repeats: the repeat must not answer the question
      // its own first press just asked.
      if (!e.repeat) onInterrupt("esc");
    }
  }

  async function onPaste(e: ClipboardEvent) {
    const items = [...(e.clipboardData?.items ?? [])].filter((i) =>
      i.type.startsWith("image/"),
    );
    if (items.length === 0) return;
    e.preventDefault();
    for (const item of items) {
      const file = item.getAsFile();
      if (file === null) continue;
      // Unreadable/oversized clipboard images resolve null: nothing to attach.
      const attachment = await imageToAttachment(file);
      if (attachment !== null && !addImage(attachment)) break;
    }
  }
</script>

<!-- `data-drop-band`: the pane's "@ reference" / "link to agent" band grows
     to hold all of this (layout/dnd.ts `paneBandFraction`).
     `data-chat-session`: which chat a file shown above belongs to, for its
     "Reference in chat" (shared/fileHandle.ts `referenceScope`). -->
<div class="composer" class:visible data-drop-band data-chat-session={disabled ? undefined : (sessionId ?? undefined)}>
  <!-- A Stop that would also end subagents or workflows asks once, here by
       the stop control: a press outside, any other key, or the timeout lets
       it go (ChatView owns the state and the polite announcement). -->
  {#if stopConfirm !== null}
    <StopNote
      text={stopConfirm.text}
      how={stopConfirm.how}
      control="stop"
      onConfirm={() => onInterrupt("pointer")}
    />
  {/if}
  {#if popover === "slash"}
    <div class="overlay-surface pop" id="{uid}-pop" role="listbox" aria-label="slash commands">
      {#each slashMatches as choice, i (choice.key)}
        <button
          class="overlay-row pop-row"
          class:sel={i === selected}
          id={`${uid}-opt-${i}`}
          role="option"
          aria-selected={i === selected}
          title={choice.description}
          onclick={() => pickSlash(choice)}
        >
          <span class="pop-ptr" aria-hidden="true">❯</span>
          <span class="pop-name">{choice.label}</span>
          {#if choice.description}
            <span class="pop-desc">{choice.description}</span>
          {/if}
        </button>
      {/each}
    </div>
  {:else if popover === "term"}
    <div class="overlay-surface pop terminal-pop quiet-scrollbar" bind:this={terminalPopover} id="{uid}-pop" role="listbox" aria-label="terminals">
      <div class="terminal-picker-heading">Use a live terminal <span>Access is granted when you send</span></div>
      {#if termMatches.length === 0}<div class="terminal-empty">No matching terminals. Try a name or directory.</div>{/if}
      {#each termMatches as t, i (t.id)}
        <button
          class="overlay-row pop-row"
          class:sel={i === selected}
          id={`${uid}-opt-${i}`}
          role="option"
          aria-selected={i === selected}
          onclick={() => pickTerm(t)}
        >
          <span class="pop-ptr" aria-hidden="true">❯</span>
          <TerminalIcon size={16} />
          <span class="terminal-choice">
            <span class="terminal-choice-top"><span>{terminalLabel(t, terminals)}</span><span class="terminal-state">{terminalDescription(t, sessionId)}</span></span>
            <span class="terminal-cwd" title={t.cwd}>{t.cwd ?? t.id}</span>
          </span>
        </button>
      {/each}
    </div>
  {:else if popover === "agent"}
    <!-- Another agent of this workspace, named by id in what is sent (the
         agents' own tools address each other by it). -->
    <div class="overlay-surface pop terminal-pop quiet-scrollbar" bind:this={terminalPopover} id="{uid}-pop" role="listbox" aria-label="agents">
      <div class="terminal-picker-heading">Reference an agent</div>
      {#if agentRows.length === 0}<div class="terminal-empty">{agentChoices.length === 0 ? "No other agents in this workspace." : "No matching agents."}</div>{/if}
      {#each agentRows as a, i (a.id)}
        <button
          class="overlay-row pop-row"
          class:sel={i === selected}
          id={`${uid}-opt-${i}`}
          role="option"
          aria-selected={i === selected}
          onclick={() => pickAgent(a)}
        >
          <span class="pop-ptr" aria-hidden="true">❯</span>
          <SessionGlyph kind="agent" agentKind={a.agentKind} size={16} />
          <span class="terminal-choice">
            <span class="terminal-choice-top"><span>{agentLabel(a, $mentionableAgents)}</span>{#if $agentStatus.get(a.id)}<span class="terminal-state">{$agentStatus.get(a.id)}</span>{/if}</span>
          </span>
        </button>
      {/each}
    </div>
  {:else if popover === "file"}
    <div class="overlay-surface pop" id="{uid}-pop" role="listbox" aria-label="files and folders">
      {#each fileMatches as entry, i (entry.path)}
        <button
          class="overlay-row pop-row"
          class:sel={i === selected}
          id={`${uid}-opt-${i}`}
          role="option"
          aria-selected={i === selected}
          title="@{entry.rel}{entry.kind === 'dir' ? '/' : ''}"
          onclick={() => pickFile(entry)}
        >
          <span class="pop-ptr" aria-hidden="true">❯</span>
          <span class="pop-icon">
            {#if entry.kind === "dir"}
              <FolderIcon size={14} />
            {:else}
              <FileIcon path={entry.path} size={14} />
            {/if}
          </span>
          <span class="pop-name">{entry.name}{entry.kind === "dir" ? "/" : ""}</span>
          <span class="pop-desc">{parentName(entry.rel)}</span>
        </button>
      {/each}
    </div>
  {/if}

  {#if context || contextEnd}
    <div class="context-row">
      {#if context}<div class="context-start">{@render context()}</div>{/if}
      {#if contextEnd}<div class="context-end">{@render contextEnd()}</div>{/if}
    </div>
  {/if}
  {#if images.length > 0}
    <div class="attachments">
      <AttachmentStrip drafts={images} onRemove={removeImage} onPreview={(i) => (previewing = i)} />
    </div>
  {/if}
  {#if previewing !== null && images[previewing] !== undefined}
    {@const shown = images[previewing]}
    {@const index = previewing}
    <ImagePreview
      src={attachmentSrc(shown)}
      label={shown.label}
      {visible}
      onClose={closePreview}
      onRemove={() => {
        removeImage(index);
        closePreview();
      }}
    />
  {/if}
  {#if attachmentError !== null}
    <div class="attachment-error" role="status">{attachmentError}</div>
  {/if}
  {#if !dictation.active && dictation.error !== null}
    <div class="attachment-error" role="status">{dictation.error}</div>
  {/if}

  {#if threadDraft !== null && newThread !== null}
    <NewThreadPopover
      draft={threadDraft}
      chatAgent={newThread.chatAgent}
      chatModel={newThread.chatModel}
      host={uid}
      onStart={startThread}
      onClose={closeThread}
    />
  {/if}
  <div class="input-row">
    <button
      type="button"
      class="resize-handle"
      class:resizing
      aria-label={`resize message composer, ${Math.round(currentHeight)} pixels high`}
      title="drag to resize · click to expand or fit content"
      onpointerdown={startResize}
      onpointermove={moveResize}
      onpointerup={endResize}
      onpointercancel={endResize}
      onkeydown={resizeWithKeyboard}
      onclick={toggleComposerHeight}
    ></button>
    <ComposerMentions text={draft} tokens={uploadTokens} field={el} quiet={popover !== null} />
    <textarea
      bind:this={el}
      bind:value={draft}
      data-pane-arrows
      {@attach uploadChips(uploadTokens, trackCaret, collapseMentions)}
      onkeydown={onKeydown}
      onkeyup={() => { trackCaret(); pendingNativeKey = undefined; }}
      onselect={trackCaret}
      onblur={() => (pendingNativeKey = undefined)}
      oncompositionstart={() => {
        nativeComposing = true; pendingNativeKey = undefined;
        // A hook must never rewrite the browser's unfinished IME candidate.
        editNative("person");
      }}
      oncompositionend={(event) => {
        nativeComposing = false; pendingNativeKey = undefined;
        draft = event.currentTarget.value; trackCaret(); editNative("person");
      }}
      oninput={(event) => {
        const key = composerInputKey(pendingNativeKey, event instanceof InputEvent ? event : {}, nativeTimer !== null);
        pendingNativeKey = undefined;
        draft = event.currentTarget.value; trackCaret(); editNative("person", false, key);
      }}
      onpaste={onPaste}
      onscroll={() => {
        if (ghost !== null && el !== null) ghost.scrollTop = el.scrollTop;
        if (decoratedMirror !== null && el !== null) decoratedMirror.scrollTop = el.scrollTop;
      }}
      autocomplete="off"
      role="combobox"
      aria-expanded={popover !== null}
      aria-controls="{uid}-pop"
      aria-autocomplete="list"
      aria-activedescendant={popover !== null && (popover !== "term" || termMatches.length > 0) && (popover !== "agent" || agentRows.length > 0) ? `${uid}-opt-${selected}` : undefined}
      class:voice={voiceOn}
      class:thread={(threadShown && spoken === null) || talkShown}
      class:dictating={spoken !== null}
      class:mod-decorated={hasNativeDecorations && spoken === null}
      readonly={spoken !== null}
      placeholder={disabled
        ? (disabledHint ?? "chat ended")
        : spoken !== null
          ? dictation.state === "starting"
            ? "Starting the mic…"
            : "Listening…"
          : running
            ? afterTurnHint !== ""
              ? `add to this turn… · ${afterTurnHint} after it ends`
              : "add to this turn…"
            : nativeSuggestion ? `${nativeSuggestion} (Tab to accept)` : "Message the agent… · / commands · @ files"}
      rows={1}
      {disabled}
      class="quiet-scrollbar"
    ></textarea>
    {#if hasNativeDecorations && spoken === null}
      <div class="ghost mod-decoration" bind:this={decoratedMirror} aria-hidden="true">{#each decoratedRuns as run, index (index)}<span style={uiStyle(run.props, "Text")}>{run.text}</span>{/each}&#8203;</div>
    {/if}
    {#if spoken !== null}
      <div class="ghost" bind:this={ghost} aria-hidden="true">{spoken.before}<span class="g-final"
          >{spoken.finals}</span
        >{spoken.gap}<span class="g-interim">{spoken.interim}</span>{spoken.after}&#8203;</div>
      <span class="meter-slot">
        <VoiceMeter
          levels={dictation.levels}
          listening={dictation.state === "listening"}
          device={dictation.device}
        />
      </span>
    {/if}
    {#if threadShown && spoken === null}
      <button
        type="button"
        class="thread-btn"
        class:beside-mic={voiceOn}
        class:open={threadDraft !== null}
        data-thread-host={uid}
        aria-label="start a thread"
        aria-haspopup="dialog"
        aria-expanded={threadDraft !== null}
        title="start a thread: a side conversation under this one"
        onmousedown={(e) => e.preventDefault()}
        onclick={toggleThread}
      >
        <ThreadGlyph size={13} />
      </button>
    {/if}
    {#if talkShown}
      <button type="button" class="mic talk" class:beside-mic={voiceOn} title="Talk to kai" aria-label="Talk to kai"
        disabled={running} onmousedown={(e) => e.preventDefault()} onclick={onTalk}>
        <svg width="15" height="15" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-linecap="round" stroke-width="2.35">
          <path d="M3 10v4M7.5 6v12M12 3v18M16.5 8v8M21 10v4" />
        </svg>
      </button>
    {/if}
    {#if voiceOn}
      <button
        type="button"
        class="mic"
        class:live={dictation.active}
        aria-pressed={dictation.active}
        aria-label={dictation.active ? "insert the dictated words" : "dictate"}
        title={dictation.active
          ? "Insert — Enter sends, Esc discards"
          : `Dictate${keyHintSuffix("dictate")} — right-click to choose the microphone`}
        disabled={dictation.state === "finishing"}
        onmousedown={(e) => e.preventDefault()}
        onclick={toggleDictation}
        oncontextmenu={openMicMenu}
      >
        {#if dictation.active}
          <!-- Recording: the button is "done" — a stop square, like the
               send button's stop while an agent runs. -->
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
            <rect x="4" y="4" width="8" height="8" rx="1.5" fill="currentColor" />
          </svg>
        {:else}
          <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
            <rect x="5.5" y="1.75" width="5" height="8" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.5" />
            <path
              d="M3.5 7.5a4.5 4.5 0 0 0 9 0M8 12v2.25"
              fill="none"
              stroke="currentColor"
              stroke-width="1.5"
              stroke-linecap="round"
            />
          </svg>
        {/if}
      </button>
    {/if}
    <!-- The action button morphs with the turn: send when idle, stop while the
         agent works. Enter-to-send and Esc-to-stop keep working unchanged;
         mousedown is swallowed so a click never steals the textarea's focus
         (the popovers' pick-time caret logic is focus-fragile). Send is
         hidden when the chat takes no message, matching the disabled
         textarea; Stop is the chat's only stop button, so it shows whenever
         the agent works. -->
    {#if running}
      <button
        class="action stop"
        class:armed={stopConfirm !== null}
        data-stop-control="stop"
        aria-label="interrupt the agent"
        title="interrupt the agent (Esc)"
        onmousedown={(e) => e.preventDefault()}
        onclick={(e) => onInterrupt(clickVia(e))}
      >
        <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
          <rect x="4" y="4" width="8" height="8" rx="1.5" fill="currentColor" />
        </svg>
      </button>
    {:else if !disabled}
      <button
        class="action send"
        aria-label="send message"
        title="send message (Enter)"
        disabled={draft.trim().length === 0 && images.length === 0}
        onmousedown={(e) => e.preventDefault()}
        onclick={() => submit()}
      >
        <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true">
          <path
            d="M8 12.5v-9M4.5 7 8 3.5 11.5 7"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      </button>
    {/if}
  </div>
</div>

<style>
  .terminal-pop {
    max-height: min(360px, 45vh);
    overflow-y: auto;
  }
  .terminal-picker-heading {
    padding: 8px 10px;
    font-size: var(--text-xs);
    color: var(--fg);
  }
  .terminal-picker-heading span {
    display: block;
    margin-top: 3px;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .terminal-empty {
    padding: 10px;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .context-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    margin-bottom: 6px;
  }
  .context-start,
  .context-end {
    display: flex;
    min-width: 0;
    flex: 0 1 auto;
  }
  .context-end {
    margin-left: auto;
  }
  .terminal-choice {
    display: flex;
    flex: 1;
    min-width: 0;
    flex-direction: column;
    gap: 3px;
    text-align: left;
  }
  .terminal-choice-top {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 4px 12px;
  }
  .terminal-state {
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .terminal-cwd {
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .composer {
    position: relative;
    flex: none;
    border-top: 1px solid var(--edge);
    padding: 8px 10px;
    /* The stop note's edge is the input's edge (the side padding). */
    --stop-note-right: var(--composer-pad-x, 10px);
    --stop-note-max: calc(100% - 2 * var(--composer-pad-x, 10px));
  }
  /* .overlay-surface / .overlay-row (surface + button reset + hover) live in
     app.css; .pop and .pop-row add only this popover's position and layout. */
  .pop {
    bottom: 100%;
    left: 10px;
    right: 10px;
    margin-bottom: 6px;
    z-index: 10;
    border-radius: 12px;
  }
  .pop-row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  /* Higher specificity than the shared .overlay-row:hover, so the keyboard
     highlight (.sel) wins even on a hovered selected row. */
  .pop-row.sel {
    background: var(--row-active);
  }
  /* The selected row also leads with a pointer, so the choice reads
     without colour. The slot is always reserved: rows never shift. */
  .pop-ptr {
    flex: none;
    width: 0.9em;
    margin-right: -2px;
    color: var(--accent);
    font-size: 0.85em;
    visibility: hidden;
  }
  .pop-row.sel .pop-ptr {
    visibility: visible;
  }
  .pop-icon {
    flex: none;
    display: inline-flex;
    align-items: center;
  }
  .pop-name {
    font-family: var(--mono, monospace);
    flex: none;
  }
  .pop-desc {
    color: var(--muted);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .attachments {
    padding-bottom: 8px;
  }
  .attachment-error {
    color: var(--warn);
    font-size: var(--text-xs);
    margin: 0 4px 4px;
  }
  /* flex: kills the inline-block baseline gap under the textarea, so the
     bottom-anchored action button measures from the real input edge. */
  .input-row {
    position: relative;
    display: flex;
    /* The mention highlights sit under the textarea (which paints no fill
       of its own): their layer goes negative inside this row, above the
       row's card fill and not under the page. */
    isolation: isolate;
    /* The card: a raised sheet with soft corners, the one surface in the
       pane that is the user's. The fill and shadow live here, the border on
       the textarea, so the field's box (and every mirror of it) is unchanged. */
    border-radius: var(--composer-radius);
    background: var(--overlay-bg);
    box-shadow:
      0 1px 2px rgba(0, 0, 0, 0.04),
      0 4px 18px rgba(0, 0, 0, 0.06);
  }
  /* A top-edge grip is the natural geometry for a bottom-anchored composer:
     dragging up makes room, while click toggles expanded/content-fit.
     The line only appears on approach/focus, keeping the idle input quiet. */
  .resize-handle {
    position: absolute;
    z-index: 2;
    top: -5px;
    left: 24px;
    right: 24px;
    height: 10px;
    display: flex;
    align-items: center;
    justify-content: center;
    cursor: ns-resize;
    touch-action: none;
    padding: 0;
    border: none;
    background: none;
    outline: none;
  }
  .resize-handle::after {
    content: "";
    width: 34px;
    height: 2px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--edge) 65%, transparent);
    transition:
      background-color 0.12s ease,
      width 0.12s ease;
  }
  .resize-handle:hover::after,
  .resize-handle:focus-visible::after,
  .resize-handle.resizing::after {
    width: 42px;
    background: color-mix(in srgb, var(--accent) 48%, var(--edge));
  }
  textarea {
    width: 100%;
    resize: none;
    background: none;
    border: 1px solid var(--edge);
    border-radius: var(--composer-radius);
    color: var(--fg);
    font: inherit;
    font-size: var(--text-md);
    line-height: var(--chat-line-height, 1.45);
    padding: 9px 42px 9px 14px; /* right clears the 28px action button */
    min-height: 42px;
    max-height: min(42vh, 22rem);
    overflow-y: auto;
    outline: none;
    box-sizing: border-box;
    transition: border-color 0.12s ease;
  }
  /* Focus warms the edge toward the accent (app.css --focus-edge): the
     field is focused most of the time it is on screen. */
  textarea:focus {
    border-color: var(--focus-edge);
  }
  /* A long draft scrolls on the shared quiet thumb (app.css), not the
     system's wide bar, and its track stops short of the rounded corners and
     of the send and mic buttons that sit on the field's bottom edge. */
  textarea::-webkit-scrollbar-track {
    /* 38 = the 28px action button + 7px below + 3px clear. Physical sides:
       the form WebKit's scrollbar parts are known to take. */
    margin-top: 6px;
    margin-bottom: 38px;
  }
  /* The hint in the empty box: the theme's muted ink, not the browser's
     default grey, so both curated themes hold. */
  textarea::placeholder {
    color: var(--muted);
    opacity: 0.85;
  }
  /* Room for the mic (or the thread button) beside the action button,
     and for both. */
  textarea.voice,
  textarea.thread {
    padding-right: 70px;
  }
  textarea.voice.thread {
    padding-right: 98px;
  }
  /* Dictating: the textarea keeps the text (so its size, wrapping and scroll
     are the real ones) but draws none of it; .ghost draws it instead, with
     the spoken words dimmed. Every box and font property must match. */
  textarea.dictating {
    padding-right: 100px; /* DICTATING_PAD: stop + send + waveform */
    color: transparent;
    caret-color: transparent;
  }
  textarea.mod-decorated { color: transparent; caret-color: var(--fg); }
  .ghost.mod-decoration { padding-right: 42px; }
  textarea.voice ~ .ghost.mod-decoration,
  textarea.thread ~ .ghost.mod-decoration { padding-right: 70px; }
  textarea.voice.thread ~ .ghost.mod-decoration { padding-right: 98px; }
  .ghost {
    position: absolute;
    inset: 0;
    z-index: 1;
    pointer-events: none;
    box-sizing: border-box;
    border: 1px solid transparent;
    padding: 9px 100px 9px 14px;
    font: inherit;
    font-size: var(--text-md);
    line-height: var(--chat-line-height, 1.45);
    color: var(--fg);
    white-space: pre-wrap;
    overflow-wrap: break-word;
    overflow: hidden;
  }
  .g-final {
    color: color-mix(in srgb, var(--fg) 78%, transparent);
  }
  .g-interim {
    color: color-mix(in srgb, var(--fg) 52%, transparent);
  }
  .meter-slot {
    position: absolute;
    right: 71px;
    bottom: 12px;
    z-index: 2;
    display: inline-flex;
    pointer-events: auto;
  }
  textarea:disabled {
    opacity: 0.5;
  }
  /* Bottom-anchored so it stays put while the textarea autosizes upward. */
  .action {
    position: absolute;
    right: 7px;
    bottom: 7px;
    width: 28px;
    height: 28px;
    box-sizing: border-box;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 8px;
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease,
      border-color 0.12s ease;
  }
  /* The workbench's active-accent treatment (.chip.on / UpdateToast .primary):
     tinted, not solid — there is no on-accent token, and the composer is quiet
     chrome. The accent here is the house mark on the card. */
  .send {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border-color: color-mix(in srgb, var(--accent) 55%, var(--edge));
    color: var(--accent);
  }
  .send:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    border-color: var(--accent);
  }
  .send:disabled {
    background: none;
    border-color: color-mix(in srgb, var(--edge) 70%, transparent);
    color: var(--muted);
    opacity: 0.55;
    cursor: default;
  }
  /* Quiet until recording: then it takes the recording red. */
  .mic {
    position: absolute;
    right: 39px;
    bottom: 7px;
    width: 28px;
    height: 28px;
    box-sizing: border-box;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 8px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease,
      border-color 0.12s ease;
  }
  .mic:hover:not(:disabled) {
    color: var(--fg);
    background: var(--row-hover);
  }
  .mic.talk {
    border-radius: 50%;
    color: var(--accent-text);
    background: color-mix(in srgb, var(--accent) 12%, transparent);
  }
  .mic.talk.beside-mic { right: 67px; }
  .mic.live {
    color: var(--err);
    background: color-mix(in srgb, var(--err) 12%, transparent);
    border-color: color-mix(in srgb, var(--err) 45%, var(--edge));
  }
  .mic:disabled {
    cursor: default;
    opacity: 0.6;
  }
  /* Quiet like the mic, left of it when both show. */
  .thread-btn {
    position: absolute;
    right: 39px;
    bottom: 7px;
    width: 28px;
    height: 28px;
    box-sizing: border-box;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 0;
    border: 1px solid transparent;
    border-radius: 8px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .thread-btn.beside-mic {
    right: 67px;
  }
  .thread-btn:hover,
  .thread-btn.open {
    color: var(--fg);
    background: var(--row-hover);
  }
  .thread-btn:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .stop {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border-color: color-mix(in srgb, var(--accent) 55%, var(--edge));
    color: var(--accent);
  }
  /* Faint breathing ring while the agent works — presence, not alarm. A
     STATIC halo on a pseudo-element breathed via opacity: animating
     box-shadow repaints every frame for the whole turn; opacity composites. */
  .stop::after {
    content: "";
    position: absolute;
    inset: -1px;
    border-radius: 9px; /* .action's 8px, outside its 1px border */
    pointer-events: none;
    box-shadow: 0 0 0 4px color-mix(in srgb, var(--accent) 8%, transparent);
    opacity: 0;
    animation: stop-breathe 1.8s ease-in-out infinite;
  }
  .composer:not(.visible) .stop::after {
    animation: none;
  }
  /* Hidden document: nobody sees the breath — stop burning frames (the
     html.app-hidden contract; see app.css). */
  :global(html.app-hidden) .stop::after {
    animation-play-state: paused;
  }
  .stop:hover {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    border-color: var(--accent);
  }
  @keyframes stop-breathe {
    50% {
      opacity: 1;
    }
  }
  /* Waiting for the second press: the stop takes the warning tone, so the
     button the note points at is the one that confirms. */
  .stop.armed {
    color: var(--warn);
    background: color-mix(in srgb, var(--warn) 14%, transparent);
    border-color: color-mix(in srgb, var(--warn) 60%, var(--edge));
  }
  .stop.armed:hover {
    background: color-mix(in srgb, var(--warn) 22%, transparent);
    border-color: var(--warn);
  }
  .stop.armed::after {
    box-shadow: 0 0 0 4px color-mix(in srgb, var(--warn) 14%, transparent);
  }
  @media (prefers-reduced-motion: reduce) {
    .stop::after {
      animation: none;
    }
  }
</style>
