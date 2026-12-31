<script lang="ts">
  import { customModelSelection, modelChoice } from "./modelPicker";
  import { agentProductName } from "../shared/agentNames";
  import { onDestroy, setContext, tick, untrack, type Snippet } from "svelte";
  import { runCommandKey, type RunShell, type RunTarget } from "./runCommand";
  import {
    closeThreadSuggestion,
    displayName,
    forkSession,
    isMastermind,
    rewindSession,
    renameSession,
    sendToParent,
    switchSessionView,
    type Session,
  } from "../workspace/sessions";
  import ThreadSuggestionCard from "./ThreadSuggestionCard.svelte";
  import type { ThreadStart } from "./threadOptions";
  import { fsValidate } from "../previews/files";
  import { openPath, type OpenPathOptions, type PathKind } from "../shared/openPath";
  import type { LinkContext } from "../shared/fileRef";
  import {
    chatLinkContext,
    groupByBases,
    PathResolver,
    resolveAndOpen,
    resolveScope,
    type ValidateAnswer,
  } from "./paths";
  import { agentCatalog, listAgents } from "../workspace/launcher";
  import { getSignIn, needsSignIn } from "../workspace/agentSignIn";
  import { chatSendBlocked } from "./sendBlocked";
  import AgentSignInCard from "../workspace/AgentSignInCard.svelte";
  import LimitCard from "./LimitCard.svelte";
  import { canSwitchAccount, limitNotice } from "./limitCard";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import BranchChip from "../shared/BranchChip.svelte";
  import { openBranchChanges } from "../workspace/git";
  import { insertIntoComposer, registerFollow } from "./composerBus";
  import {
    acquireChat,
    releaseChat,
    saveChatScroll,
    chatScroll,
    chatTurnStart,
    chatRenderWindow,
    saveChatRenderWindow,
    chatFollowedVersion,
    saveChatFollowedVersion,
  } from "./chatPool";
  import { dismiss } from "../shared/dismiss";
  import { formatElapsedSeconds, messageTimestampRefreshIn } from "../shared/time";
  import { formatTokenCount } from "../shared/format";
  import ChatHeader from "./ChatHeader.svelte";
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import {
    hasConfirmedNoPrompt,
    isNoPromptMode,
    markConfirmedNoPrompt,
    nextCycledMode,
    noPromptWarning,
  } from "./modeGuard";
  import ChatFind from "./ChatFind.svelte";
  import { legacyCapabilities } from "./capabilities";
  import Markdown from "./Markdown.svelte";
  import type { TerminalOption } from "./terminalMentions";
  import UserText from "./UserText.svelte";
  import ThoughtRow from "./ThoughtRow.svelte";
  import ToolGroup from "./ToolGroup.svelte";
  import { isLive, type TurnTail } from "./toolLabels";
  import { statusWordShown } from "./statusWord";
  import FinishedRow from "./FinishedRow.svelte";
  import AgentMessageCards from "./AgentMessageCards.svelte";
  import { isAgentOrigin, parseAgentText } from "./agentMessages";
  import ActivityFold from "./ActivityFold.svelte";
  import CompactActivity from "./CompactActivity.svelte";
  import {
    compactActivitySpans,
    FINISHED_FOLD_MIN,
    foldSpans,
    type CompactStep,
  } from "./activityFold";
  import FinishedFold from "./FinishedFold.svelte";
  import { effortScale } from "./effortScale";
  import { backgroundKind } from "./backgroundKinds";
  import {
    STOP_CONFIRM_MS,
    actionReach,
    actionVerb,
    agentRowName,
    armedKey,
    confirmHint,
    pressStep,
    type ActionContext,
    type ConfirmControl,
    type ConfirmVia,
  } from "./stopConfirm";
  import AgentsTray from "./AgentsTray.svelte";
  import BackgroundTray from "./BackgroundTray.svelte";
  import AheadCard from "./AheadCard.svelte";
  import WorkStrip from "./WorkStrip.svelte";
  import { workParts, foldWork } from "./workStrip";
  import { goalLive, jobPeriodMs, type GoalInfo, type ScheduledJob, type ScheduledWakeup } from "./ahead";
  import SubagentBanner from "./SubagentBanner.svelte";
  import { SubagentSocket } from "./subagentSocket.svelte";
  import { subagentChatId, subagentModel, subagentRunning } from "./subagentView";
  import ArtifactGallery from "./ArtifactGallery.svelte";
  import { EmbedResolver } from "./embeds";
  import { splitPageMessage } from "../shared/pageMessage";
  import { parseThreadContext } from "./threadContext";
  import { askAssistant, assistantNear, assistantUi } from "../assistant/assistantState.svelte";
  import { parseAssistantMessage } from "../assistant/context";
  import { HoverTargets } from "./hoverTargets";
  import { isMissing, rawUrl, resolveFile, resolveTargets } from "../shared/embed/embed";
  import { HoverPreviews } from "../previews/doc/hoverController.svelte";
  import PermissionCard from "./PermissionCard.svelte";
  import ElicitationCard from "./ElicitationCard.svelte";
  import type { PendingElicitation } from "./elicitation";
  import PlanApprovalCard from "./PlanApprovalCard.svelte";
  import PlanCard from "./PlanCard.svelte";
  import OpenCard from "./OpenCard.svelte";
  import OpenTurnBlock from "./OpenTurnBlock.svelte";
  import { openMarkerUids, TRIMMED_REASON, type OpenItem } from "./openItems";
  import { openItemReveal } from "./openReveal.svelte";
  import { planShows } from "./planCard";
  import { openSettingsAt } from "../settings/jump";
  import { chimaeraMcpSettingId } from "../settings/schema";
  import { ACCOUNT_USAGE_IN_CHAT, getAgentUsage, type AgentUsage } from "../settings/agentUsage";
  import WakeRequestBar from "./WakeRequestBar.svelte";
  import { commsStore, wakeRequestFor } from "../workspace/comms.svelte";
  import QuestionCard from "./QuestionCard.svelte";
  import UsagePanel from "./UsagePanel.svelte";
  import McpPanel from "./McpPanel.svelte";
  import ConnectionDialog from "../plugins/ConnectionDialog.svelte";
  let authServer = $state<string | null>(null);
  import RewindDialog from "./RewindDialog.svelte";
  import AttachmentStrip from "./AttachmentStrip.svelte";
  import ForkDialog from "./ForkDialog.svelte";
  import AgentMessageMeta from "./AgentMessageMeta.svelte";
  import Composer from "./Composer.svelte";
  import { hookNotice } from "./hookNotice";
  import HookRow from "./HookRow.svelte";
  import FailureRow from "./FailureRow.svelte";
  import { TURN_FAILED_LEAD } from "./failureText";
  import SameFileNotice from "../workspace/SameFileNotice.svelte";
  import SandboxSetupConfirm from "../workspace/SandboxSetupConfirm.svelte";
  import {
    agentSandbox, codexChatNotice, ensureAgentSandbox, loadAgentSandbox, modeSandboxNote, sandboxFor, setupRunning,
  } from "../workspace/agentSandbox";
  import ModsWorkbench from "./ModsWorkbench.svelte";
  import ModSite from "./ModSite.svelte";
  import { modsFor } from "./mods.svelte";
  import type { NativeComposer } from "./nativeComposer";
  import { pageVisible } from "../shared/visibility";
  import { liveClock } from "../shared/liveClock.svelte";
  import { sameFile } from "../workspace/sameFile.svelte";
  import { activeSelection, clearSelection, setSelection } from "../shared/reference";
  import SelectionReply from "./SelectionReply.svelte";
  import ReplyMarks from "./ReplyMarks.svelte";
  import UserFold from "./UserFold.svelte";
  import { findPassageBlock, publishQuotes, type DraftQuote } from "./replyMarks";
  import { insertReplyTags, openItemTag, quoteTag } from "./replyTags";
  import { get } from "svelte/store";
  import { skillBlocksForText, type ComposerCommand } from "./composer";
  import { imageToAttachment, type ImageAttachment } from "./images";
  import type {
    BackgroundTask,
    ChatBlock,
    CheckpointRef,
    EditedSend,
    PendingPermission,
    PendingQuestion,
    PendingSend,
    PlanEntry,
  } from "./store.svelte";
  import {
    advanceTailWindow,
    autoPageEarlier,
    followAfterScroll,
    keepInReach,
    pageAround,
    pageEarlier,
    pageLater,
    PREFETCH_VIEWPORTS,
    prefetchPage,
    restoreVirtualWindow,
    restoreWindow,
    spacerNeedsRebalance,
    spacerTarget,
    spacerZeroForTailFill,
    tailWindow,
    trimShift,
    type PagePlan,
  } from "./transcriptWindow";
  import { measureShift, rowsInReach, selectAnchor, type ReadingAnchor } from "./readingAnchor";
  import { HistoryWeights, tailWeights, unfoldedFrom, weightAt } from "./heightModel";
  import { activeTheme, flushSettings, getSetting, setSetting, threadsEnabled } from "../settings/store.svelte";
  import { hostCanDictate, voiceProblem } from "./voice.svelte";
  import { keyHint } from "../shared/keybindings";
  import { basename } from "../shared/paths";
  import { SvelteSet } from "svelte/reactivity";

  import type { Caption, VoiceCaptions } from "../assistant/voiceCall.svelte";
  interface Props {
    /** Optional workspace assistant voice action, separate from dictation. */
    onTalk?: () => void;
    voiceExchange?: VoiceCaptions | null;
    session: Session;
    focused: boolean;
    /** Whether this retained view is the pane's visible tab. Distinct from
     *  focus: an unfocused split is still visible and should keep animating. */
    visible?: boolean;
    /** Workspace terminals for @term: mention grants. */
    terminals?: TerminalOption[];
    onOpenTerminal?: (id: string) => void;
    /** No header row (agent, model, mode, effort): the host shows the
     *  conversation alone and offers those elsewhere (chi). */
    bare?: boolean;
    /** What the pane shows of this session in the header: its
     *  links and its changed files (the layout owns both). */
    headerContext?: Snippet;
    /** Open a file path in an adjacent pane (the workbench path-click flow). */
    onOpenFile?: (path: string) => void;
    /** Kind-aware open: files → viewer pane, dirs → the Finder. A fallback:
     *  path links open through the workbench opener (`shared/openPath.ts`)
     *  whenever App has registered one. */
    onOpenPath?: (path: string, kind: "file" | "dir") => void;
    /** Focus the newly-created session while the source remains alive. */
    onForked?: (session: Session) => void;
    /** Show one of this session's SUBAGENTS instead of the session itself:
     *  its own conversation, read-only, under a header that says whose
     *  subagent it is. `session` stays the parent (the chat that started it). */
    subagent?: {
      /** The agent's own handle for the subagent (`SubagentInfo.agentId`). */
      agentId: string;
      /** What the parent called it. */
      title: string;
      /** The parent chat, as the rail names it. */
      parentName: string;
      onOpenParent?: () => void;
    };
    /** Open one of this chat's subagents as a view of its own. */
    onOpenSubagent?: (agentId: string, title: string, newSplit: boolean) => void;
    /** Type a shell block from the transcript into this chat's terminal
     *  and run it (the block's Run button; `runCommand.ts`). `lang` is the
     *  block's fence language, checked against the receiving terminal. */
    onRunCommand?: (command: string, lang: string) => void;
    /** The shell that Run is expected to type into, null when not known:
     *  which fences get a Run button (`runCommand.ts` `isShellFence`). */
    runShell?: () => RunShell;
    /** Start a thread of this chat (a conversation under it): a suggestion
     *  card's Start thread, or the composer's New thread. */
    onStartThread?: (first: ThreadStart) => void;
    /** Open the running thread with this origin; false when none runs. */
    onOpenThread?: (origin: string) => boolean;
  }

  let {
    session,
    focused,
    onTalk,
    voiceExchange = null,
    bare = false,
    visible = true,
    terminals = [],
    onOpenTerminal,
    headerContext,
    onOpenFile,
    onOpenPath,
    onForked,
    subagent,
    onOpenSubagent,
    onRunCommand,
    runShell,
    onStartThread,
    onOpenThread,
  }: Props = $props();

  // Every Markdown in this transcript reads it; set once, at init, and
  // forwarding through `onRunCommand` keeps it current with the prop. The
  // shell is derived here, once per chat: each block's Run buttons follow
  // it, and re-check only when the flavor itself changes.
  const runShellNow = $derived(runShell?.() ?? null);
  if (untrack(() => onRunCommand) !== undefined) {
    setContext<RunTarget>(runCommandKey, {
      run: (command, lang) => onRunCommand?.(command, lang),
      shell: () => runShellNow,
    });
  }

  // The component is keyed on session id by its parent: one instance per
  // retained pane layer. Ordinary tab switches keep that tree (and its bounded
  // transcript window) mounted; if the pane live set evicts it or a pane
  // move remounts it, the session-keyed pool still reuses the warm store and
  // open socket instead of re-fetching the journal. Release keeps them warm;
  // the pool disposes them when the session ends or toggles to a PTY.
  // A subagent view pools under its own key (never the parent's: the two are
  // different conversations), and is read-only throughout.
  // svelte-ignore state_referenced_locally
  const chatId =
    subagent === undefined
      ? session.id
      : subagentChatId({ parentId: session.id, agentId: subagent.agentId });
  // svelte-ignore state_referenced_locally
  const readOnly = subagent !== undefined;
  const { store, socket } = acquireChat(chatId);
  const threadsOn = $derived(threadsEnabled());
  /** This chat's thread actions: on, writable, and still running. */
  const threadActions = $derived(threadsOn && !readOnly && store.exited === null);
  const mods = modsFor(socket.nativeUi);
  let composerApi = $state<NativeComposer>();
  let modDockWidth = $state(0);
  onDestroy(() => releaseChat(chatId));
  // The parent chat says whether the subagent is still working and which
  // model serves it; the reader already holds it, this is one more hold.
  // svelte-ignore state_referenced_locally
  const parentStore = readOnly ? acquireChat(session.id).store : null;
  // svelte-ignore state_referenced_locally
  if (readOnly) onDestroy(() => releaseChat(session.id));
  const subagentState = $derived.by(() => {
    if (subagent === undefined || parentStore === null) return null;
    const known = parentStore.connected && !parentStore.hydrating;
    let agentType: string | null = null;
    for (const info of parentStore.subagents.values()) {
      if (info.agentId === subagent.agentId) agentType = info.agentType ?? agentType;
    }
    return {
      running: known ? subagentRunning(parentStore, subagent.agentId) : null,
      model:
        subagentModel(parentStore, subagent.agentId) ??
        (socket instanceof SubagentSocket ? socket.model : null),
      agentType,
      problem: socket instanceof SubagentSocket ? socket.problem : null,
    };
  });
  // The reader works only while this view is on screen.
  $effect(() => {
    if (!(socket instanceof SubagentSocket)) return;
    socket.setWatched(visible);
    return () => socket.setWatched(false);
  });
  onDestroy(() => {
    if (followFrame !== null) cancelAnimationFrame(followFrame);
    if (prefetchFrame !== null) cancelAnimationFrame(prefetchFrame);
    if (idleTimer !== null) clearTimeout(idleTimer);
    if (idleFrame !== null) cancelAnimationFrame(idleFrame);
  });
  onDestroy(() => prosePaths.dispose());
  onDestroy(() => proseEmbeds.dispose());

  // Curated model choices for this agent's picker (daemon-cached catalog).
  let models = $state<{ id: string; label: string }[]>([]);
  // svelte-ignore state_referenced_locally
  const agentKind = session.agent_kind ?? session.name ?? "agent";
  const capabilities = $derived(store.capabilities ?? legacyCapabilities(agentKind));
  const supports = (command: string) => capabilities.commands.includes(command);
  /** Product name for the identity chip. Prefer the daemon catalog's own name;
   *  fall back to a built-in map until it resolves (a workspace can mix agents,
   *  so the surface always says WHICH one this is). */
  let agentCatalogName = $state<string | null>(null);
  let forkAgents = $state<{ id: string; name: string }[]>([]);
  const agentName = $derived(
    agentCatalogName ??
      agentProductName(agentKind),
  );
  // Signed out, per the CLI's own status: the chat shows its sign-in card
  // instead of a doomed start or the raw startup error, and starts itself
  // once the login lands. A startup failure re-asks the daemon once (the
  // catalog's verdict can predate a sign-out); a successful start with a
  // stale "signed out" re-asks too, so the launcher row comes right.
  const catalogAgent = $derived($agentCatalog.find((a) => a.id === agentKind) ?? null);
  // The agent's command sandbox on this host. Only a Windows daemon reports
  // one; elsewhere every value below is empty and nothing is drawn.
  const sandboxRow = $derived(sandboxFor($agentSandbox, agentKind));
  const sandboxNote = $derived(modeSandboxNote(agentKind, sandboxRow, $agentSandbox?.os === "windows"));
  let sandboxNoticeDismissed = $state(false);
  let sandboxAsk = $state(false);
  const sandboxNotice = $derived(
    readOnly || agentKind !== "codex" || sandboxNoticeDismissed ? null : codexChatNotice(sandboxRow),
  );
  $effect(() => {
    if (visible && !readOnly) untrack(ensureAgentSandbox);
  });
  // A setup started here or in Settings waits on the administrator prompt:
  // a shown Codex chat follows it (the daemon answers from memory meanwhile).
  $effect(() => {
    if (agentKind !== "codex" || !visible || !$pageVisible || !setupRunning($agentSandbox)) return;
    const timer = setInterval(() => void loadAgentSandbox(), 2000);
    return () => clearInterval(timer);
  });
  const signInNeeded = $derived(!readOnly && needsSignIn(catalogAgent));
  // The newest error the agent reported that reads like a missing login: a
  // process that started signed out (codex's app-server does) fails only at
  // its first turn, so the status is re-asked on it.
  const authShapedError = $derived.by(() => {
    for (let i = store.blocks.length - 1; i >= 0 && i >= store.blocks.length - 12; i--) {
      const b = store.blocks[i];
      if (b.kind === "notice" && b.signIn === true) return `${b.uid}`;
    }
    return null;
  });
  let signInAsked: string | null = null;
  $effect(() => {
    const failure = store.fatalError;
    if (readOnly || catalogAgent === null || !catalogAgent.installed) return;
    const stale = (failure !== null && catalogAgent.signedIn !== false)
      || (authShapedError !== null && !store.running && catalogAgent.signedIn !== false)
      || (store.initialized && authShapedError === null && catalogAgent.signedIn === false);
    const key = failure ?? authShapedError ?? (store.initialized ? "init" : null);
    if (!stale || key === null || signInAsked === key) return;
    signInAsked = key;
    void getSignIn(agentKind, true).catch(() => {});
  });
  /** A live, idle chat whose CLI says it is signed out: the card sits at the
   *  transcript's tail; signing in relaunches the chat in place, resuming
   *  the conversation. */
  const liveSignIn = $derived(signInNeeded && store.initialized && store.exited === null && store.fatalError === null && !store.running && !store.degraded);
  /** A chat that has not started yet while its CLI says signed out: the
   *  one case the composer closes, so the first turn isn't a 401. A live
   *  chat keeps its composer — the verdict may be stale, or the login may
   *  have landed outside the app — and the card offers Check again. */
  const preflightSignIn = $derived(signInNeeded && !store.initialized && store.exited === null && store.fatalError === null && !readOnly);
  /** `/login` typed here, or Sign in from Chat options: the card runs in
   *  any state — whatever the catalog thinks of the login (a switch of
   *  account, a limit on this one, a stale login), mid-turn, or in a chat
   *  that has ended — and the daemon relaunches the chat once it lands. */
  let signInRequested = $state(false);
  /** The agent says the account's limit is reached (its own telemetry, not
   *  an error's words), in a chat whose sign-in can put another account in
   *  place: one quiet line at the transcript's tail says what was hit and
   *  when it resets, with a link to that sign-in beside it (waiting is the
   *  default; the link is never a call to action). The daemon starts the
   *  chat again on the login that lands, keeping the conversation and the
   *  draft. */
  const limitReached = $derived(!readOnly && store.rateLimit?.limitReached === true && canSwitchAccount(catalogAgent));
  const limitClock = liveClock(() => visible && limitReached);
  /** The limit a landed sign-in answered: the old process's, still in the
   *  store until the daemon's relaunch replaces it (at once, or when a
   *  running turn ends). A new report from the agent is a new object. */
  let limitAnswered = $state.raw<object | null>(null);
  const limitCard = $derived(limitReached && visible && store.rateLimit !== limitAnswered ? limitNotice(store.rateLimit, limitClock.ms) : null);
  void listAgents().then((agents) => {
    const info = agents.find((a) => a.id === agentKind);
    models = info?.models ?? [];
    agentCatalogName = info?.name ?? null;
    forkAgents = agents
      .filter((agent) => agent.installed && !agent.outdated && agent.chatCapable && agent.forkCapable)
      .map((agent) => ({ id: agent.id, name: agent.name }));
  });
  const availableForkAgents = $derived(
    forkAgents.length > 0 ? forkAgents : [{ id: agentKind, name: agentName }],
  );

  let transcriptEl = $state<HTMLElement | null>(null);
  let columnEl = $state<HTMLElement | null>(null);
  let spacerEl = $state<HTMLElement | null>(null);
  let laterSpacerEl = $state<HTMLElement | null>(null);
  let historySentinelEl = $state<HTMLElement | null>(null);
  let laterSentinelEl = $state<HTMLElement | null>(null);
  const canAutoLoadHistory = typeof IntersectionObserver !== "undefined";
  // Seed scroll intent from the pool so a remount restores the reading
  // position instead of snapping to the bottom.
  // svelte-ignore state_referenced_locally
  let atBottom = $state(chatScroll(chatId).atBottom);
  let menu = $state<"model" | "mode" | "effort" | "mcp" | "remote" | "activity" | "options" | "usage" | null>(null);

  // --- bounded transcript DOM ------------------------------------------------
  // The reducer/socket always fold the complete bounded journal so background
  // work and dashboard truth remain live. The expensive DOM is a separate,
  // bottom-anchored window: historical Markdown/artifacts mount only when the
  // reader asks for older context. A hidden retained chat freezes this plain
  // snapshot, so incoming work updates the store without re-rendering a tab no
  // one can see; activation reconciles one bounded page in a single paint.
  // svelte-ignore state_referenced_locally
  const savedRenderWindow = chatRenderWindow(chatId);
  /** Raw array shell: visible rows are the reducer's reactive block proxies,
   *  so a streamed text delta updates only that Markdown row. Hidden/paged
   *  views swap this once for plain data. Deep-cloning the whole 192-row page
   *  per token is exactly the multi-chat scaling failure this boundary avoids. */
  let renderBlocks = $state.raw<ChatBlock[]>([]);
  let renderStart = $state(0);
  let renderEnd = $state(0);
  let renderReady = $state(false);
  let renderedVersion = $state(-1);
  // Plain (non-reactive) bookkeeping, like rendersLive: only ever read
  // inside the windowing effect's untracked body or handlers.
  /** store.structuralVersion at the last range write. "Did the row set
   *  change" keys on this, never on lengths: at cap append+trim nets the
   *  length out, and a retracted-then-reappended tail nets even the virtual
   *  total out, while the rows are new either way. */
  let renderedStructural = -1;
  /** store.trimmedCount at the last range write. A trim front-splices the
   *  array under this view's absolute range; the delta says how far to shift
   *  renderStart/renderEnd so they keep naming the same rows. */
  let renderedTrim = 0;
  /** store.epoch at the last range write. A journal reset restarts the trim
   *  numbering — ranges are discarded across generations, never shifted. */
  let renderedEpoch = store.epoch;
  /** False while a setRangeAnchored scroll correction is scheduled but not
   *  applied. A hide in the same frame cancels the tick (anchorRevision
   *  bump); activation must then reconcile instead of early-outing on top of
   *  an uncorrected scroll position. */
  let anchorSettled = true;
  // svelte-ignore state_referenced_locally
  let followedVersion = $state(chatFollowedVersion(chatId) ?? -1);
  /** A non-empty draft: a Mod never takes focus from it. Following is the
   *  reader's position alone — typing at the bottom keeps the live edge in
   *  view (maintainer, 2026-10-15); only scrolling up leaves it. */
  let composerEngaged = $state(false);
  /** An explicit history page is stable. Ordinary scrolling inside a tail page
   *  keeps streaming until retaining the reader would exceed the DOM cap.
   *  Reactive for the template only (the windowing effect reads it
   *  untracked): a row appended to a tail window lags renderEnd by one flush,
   *  and reading that lag as "newer rows omitted" tore the live chrome out
   *  and back in — a layout forced in between shrank the transcript under a
   *  pinned reader, and WebKit's scrollTop clamp there read as scrolling up. */
  let tracksTail = $state(false);
  const atLiveEdge = $derived(tracksTail || renderEnd >= store.blocks.length);
  let rendersLive = false;
  let wasVisible = false;
  let pagingTranscript = false;
  const hasDeferredActivity = $derived(
    followedVersion !== store.transcriptVersion || !atLiveEdge,
  );

  function markFollowed(version = store.transcriptVersion): void {
    followedVersion = version;
    saveChatFollowedVersion(chatId, version);
  }

  let anchorRevision = 0;

  /** Persist the current window into the pool in trim-stable virtual
   *  coordinates, stamped with the transcript generation — a trim or journal
   *  reset while the view is unmounted then can't leave the cursor naming
   *  the wrong rows (stale ones are discarded at restore). */
  function saveWindowVirtual(start: number, end: number, tail: boolean): void {
    const trimmed = store.trimmedCount;
    saveChatRenderWindow(chatId, start + trimmed, end + trimmed, tail, store.epoch);
  }

  function setRange(
    start: number,
    end: number,
    options: { live: boolean; tail: boolean },
  ): void {
    const total = store.blocks.length;
    const safeEnd = Math.max(0, Math.min(end, total));
    const safeStart = Math.max(0, Math.min(start, safeEnd));
    renderStart = safeStart;
    renderEnd = safeEnd;
    if (safeEnd >= total) setLater(0, true);
    const source = store.blocks.slice(safeStart, safeEnd);
    renderBlocks = options.live ? source : $state.snapshot(source);
    rendersLive = options.live;
    tracksTail = options.tail;
    renderedVersion = store.transcriptVersion;
    renderedStructural = store.structuralVersion;
    renderedTrim = store.trimmedCount;
    renderedEpoch = store.epoch;
    renderReady = true;
    anchorRevision += 1;
    // A fresh range write supersedes any still-unapplied anchor correction.
    anchorSettled = true;
    saveWindowVirtual(safeStart, safeEnd, tracksTail);
  }

  function setTail(live = true): void {
    const range = tailWindow(store.blocks.length);
    setRange(range.start, range.end, { live, tail: true });
  }

  /** Break every reactive block link exactly once when a retained tab hides.
   *  Its DOM and local controls survive, while background events do no hidden
   *  Markdown parsing, grouping, or transcript layout. */
  function freezeRenderedRange(): void {
    if (!renderReady || !rendersLive) return;
    renderBlocks = $state.snapshot(renderBlocks);
    rendersLive = false;
    // The snapshot captured every in-place mutation the live proxies had
    // delivered, but no structural change beyond the range — advance the
    // version stamp only when none occurred, so the activation early-out can
    // never skip rows this freeze did not capture. renderedTrim likewise stays
    // at its last range write (the range was not shifted here); activation
    // shifts by the missed delta.
    if (store.structuralVersion === renderedStructural) {
      renderedVersion = store.transcriptVersion;
    }
    anchorRevision += 1;
  }

  /** The anchored row's CURRENT absolute index, resolved by uid identity
   *  against the rendered slice (immune to stale DOM labels after a trim
   *  shift); the parsed label is the fallback for a row already dropped. */
  function anchorArrayIndex(anchor: ReadingAnchor): number | null {
    if (anchor.uid !== null) {
      const offset = renderBlocks.findIndex((b) => b.uid === anchor.uid);
      if (offset !== -1) return renderStart + offset;
    }
    return anchor.index;
  }

  function canDiscardBefore(start: number): boolean {
    if (start <= renderStart) return true;
    const anchor =
      transcriptEl === null || columnEl === null ? null : selectAnchor(transcriptEl, columnEl);
    if (anchor === null) return false;
    const index = anchorArrayIndex(anchor);
    return index !== null && index >= start;
  }

  // --- reading position -----------------------------------------------------
  // A reader who scrolled away from the tail keeps the text under them fixed
  // through every layout change above it — a page mounted or trimmed, a
  // preview decoding, a fold regrouping. The shift is measured on the row at
  // the viewport's top edge (readingAnchor.ts) and absorbed by the history
  // spacer ahead of the column, NOT by rewriting scrollTop: WebKit has no
  // native scroll anchoring, and its scrolling thread snaps a mid-fling
  // scrollTop write back for a frame or two (why transcriptWindow.ts owns the
  // spacer policy). The spacer is only resized — with one compensating write —
  // at scroll idle or where the follow writer already owns the position.
  /** Spacer height in px, written straight to the element: absorption runs
   *  inside scroll/resize callbacks and must land before this frame paints.
   *  Negative when an estimate fell short (rendered as a negative margin). */
  let spacerPx = 0;
  /** The row the reader is on while not following the tail. */
  let readingAnchor: ReadingAnchor | null = null;
  /** Direction of travel, so prefetch only pages the way the reader goes. */
  let lastScrollTop = 0;
  let scrollDirection: -1 | 1 = -1;
  let idleTimer: ReturnType<typeof setTimeout> | null = null;
  let idleFrame: number | null = null;
  let prefetchFrame: number | null = null;
  /** No scroll event for this long means no gesture or momentum is in flight. */
  const SCROLL_IDLE_MS = 160;

  function setSpacer(px: number): void {
    spacerPx = Math.round(px);
    if (spacerEl === null) return;
    spacerEl.style.height = `${Math.max(0, spacerPx)}px`;
    spacerEl.style.marginBottom = `${Math.min(0, spacerPx)}px`;
  }

  /** The history spacer's twin below the window: room for the unmounted
   *  LATER rows of a reader paging through history. Without it the scroll
   *  height swung by a page at every write (the scrollbar thumb resized and
   *  jumped against the reader's direction) and the track's bottom meant
   *  "the rendered end", not the conversation's. Everything it changes is
   *  below the reader, so it is resized freely — never below the viewport's
   *  bottom, where shrinking would clamp scrollTop. Zero at the live edge,
   *  unconditionally (`force`): room past the newest row would break
   *  following, and a reader looking into it belongs at the end anyway. */
  let laterPx = 0;

  function setLater(px: number, force = false): void {
    const el = transcriptEl;
    let next = Math.max(0, Math.round(px));
    if (next === laterPx) return;
    if (el !== null && next < laterPx && !force) {
      const room = el.scrollHeight - el.scrollTop - el.clientHeight;
      next = Math.max(next, laterPx - Math.max(0, room));
    }
    laterPx = next;
    if (laterSpacerEl !== null) laterSpacerEl.style.height = `${laterPx}px`;
  }

  /** After a range write, give the later spacer whatever the scroll height
   *  changed by since `before`: the reader's rows are held by the history
   *  spacer, so the change is below them, and the thumb then moves only when
   *  the reader scrolls. A window that reaches the live edge has nothing
   *  unmounted below it. */
  function settleLater(before: number): void {
    const el = transcriptEl;
    if (el === null) return;
    if (renderEnd >= store.blocks.length) setLater(0, true);
    // Never below the model of what is still unmounted: a running total
    // that undershot (figures weigh more than their estimate) ran out with
    // pages to go, the reader met the scroll range's end early, and the last
    // page then moved the end — and the thumb — thousands of px away.
    else setLater(Math.max(laterPx - (el.scrollHeight - before), laterTarget()));
  }

  /** The later spacer's modelled size: the unmounted rows after the window
   *  at the mounted window's px per unit. */
  function laterTarget(): number {
    if (renderEnd >= store.blocks.length) return 0;
    return spacerTarget(tailWeights(store.blocks, renderEnd, charsPerLine()).total, historyPxPerWeight());
  }

  /** Persist the reading position relative to the rendered rows — the spacer
   *  is re-derived on remount, so an absolute scrollTop would drift. */
  function saveReadingPosition(bottom: boolean): void {
    const el = transcriptEl;
    if (el === null) return;
    saveChatScroll(chatId, Math.max(0, el.scrollTop - spacerPx), bottom);
  }

  function pinReadingAnchor(): void {
    readingAnchor =
      transcriptEl === null || columnEl === null ? null : selectAnchor(transcriptEl, columnEl);
  }

  /** Give back any shift of the anchored row through the spacer — never a
   *  scroll write, which a gesture in flight would snap back. */
  function holdReadingAnchor(): number {
    const el = transcriptEl;
    const column = columnEl;
    if (el === null || column === null || readingAnchor === null) return 0;
    const measured = measureShift(readingAnchor, column);
    if (measured === null) {
      pinReadingAnchor();
      return 0;
    }
    readingAnchor = measured.anchor;
    if (Math.abs(measured.shift) < 1) return 0;
    setSpacer(spacerPx - measured.shift);
    return measured.shift;
  }

  /** Modelled weight of the unmounted history (heightModel.ts), and the px
   *  one unit of it renders at, calibrated on the mounted window. */
  const historyWeights = new HistoryWeights();

  function charsPerLine(): number {
    const width = columnEl?.clientWidth ?? 0;
    return width > 0 ? width / (chatFontSize * 0.55) : 80;
  }

  function historyGeneration(): string {
    return `${store.epoch}|${store.trimmedCount}`;
  }

  /** Rendered px per model unit across the mounted window, clamped so one
   *  odd window (an expanded tool card, a gallery) cannot skew it wildly. */
  function windowPxPerWeight(): number {
    const column = columnEl;
    const nominal = chatFontSize * chatLineHeight;
    if (column === null) return nominal;
    const children = column.children;
    let first: HTMLElement | null = null;
    let last: HTMLElement | null = null;
    for (let i = 0; i < children.length && first === null; i++) {
      if (children[i].hasAttribute("data-block-uid")) first = children[i] as HTMLElement;
    }
    for (let i = children.length - 1; i >= 0 && last === null; i--) {
      if (children[i].hasAttribute("data-block-uid")) last = children[i] as HTMLElement;
    }
    const cpl = charsPerLine();
    let weight = 0;
    // Bounded by the live array: a reset or tail splice can shrink it before
    // the windowing effect repairs renderEnd.
    const end = Math.min(renderEnd, store.blocks.length);
    // The window's trailing run is unfolded in detailed mode; in compact mode
    // live activity folds too, so only trailing finished lines remain unfolded.
    const settledEnd = unfoldedFrom(store.blocks, renderStart, end, compactActivity);
    for (let i = renderStart; i < end; i++) {
      weight += weightAt(store.blocks, i, cpl, i < settledEnd);
    }
    if (first === null || last === null || weight <= 0) return nominal;
    const measured = (last.offsetTop + last.offsetHeight - first.offsetTop) / weight;
    return Math.min(nominal * 2.5, Math.max(nominal * 0.4, measured));
  }

  /** What the history pages mounted above the reader really measured (the
   *  anchor shift each one caused) against what the model weighed them at:
   *  a steadier scale for the rest of the history than the one window on
   *  screen, which the live tail skews (its turn is unfolded, its cards
   *  large). Keyed like the weights, so a trim, reset or reflow restarts it. */
  let paged = { key: "", px: 0, weight: 0 };

  function pagedKey(): string {
    return `${historyGeneration()}|${Math.round(charsPerLine())}`;
  }

  function notePagedHeight(weight: number, px: number): void {
    const key = pagedKey();
    if (paged.key !== key) paged = { key, px: 0, weight: 0 };
    if (weight <= 0 || px <= 0) return;
    paged.px += px;
    paged.weight += weight;
  }

  /** Px per model unit for the unmounted history: the paged measurements
   *  once there are a few screens of them, else the mounted window. */
  function historyPxPerWeight(): number {
    const nominal = chatFontSize * chatLineHeight;
    if (paged.key !== pagedKey() || paged.weight < 60) return windowPxPerWeight();
    return Math.min(nominal * 2.5, Math.max(nominal * 0.4, paged.px / paged.weight));
  }

  /** The window start + history generation the spacer was last sized for;
   *  the bottom-follow writer re-sizes only when it moved (it runs per
   *  streamed frame, and sizing walks the window's text). */
  let spacerSizedFor = "";

  /** Resize the spacer to its target with one compensating scroll write.
   *  Only called where no gesture can be in flight (scroll idle) or where a
   *  scroll write happens anyway (the bottom-follow writer, a restore). */
  function rebalanceSpacer(onlyIfMoved = false): void {
    const el = transcriptEl;
    const column = columnEl;
    if (el === null || column === null) return;
    const sizedFor = `${renderStart}|${historyGeneration()}`;
    if (onlyIfMoved && sizedFor === spacerSizedFor) return;
    spacerSizedFor = sizedFor;
    // The follow writer runs at the live edge, where the later spacer is
    // already gone; only an idle or restore pass re-models it.
    if (!onlyIfMoved) {
      const later = laterTarget();
      if (spacerNeedsRebalance(laterPx, later)) setLater(later);
    }
    // A followed tail shorter than the viewport is still filling from the
    // sentinel only while `autoPageEarlier` can grow it; once a folded
    // tool-heavy tail reaches `TRANSCRIPT_WINDOW` with earlier history above,
    // zeroing the spacer would leave zero scrollable room to scroll up.
    const target =
      spacerZeroForTailFill({ start: renderStart, end: renderEnd }, store.blocks.length, atBottom) &&
      column.offsetHeight < el.clientHeight
        ? 0
        : spacerTarget(
            historyWeights.upTo(store.blocks, renderStart, charsPerLine(), historyGeneration()),
            historyPxPerWeight(),
          );
    if (!spacerNeedsRebalance(spacerPx, target)) return;
    // Read the offset BEFORE the spacer changes: shrinking it can leave the
    // old offset past the new maximum, the engine clamps it, and a relative
    // `+=` would then apply the shift on top of the clamp (a reader deep in
    // a short window was thrown thousands of px).
    const top = el.scrollTop;
    const delta = target - spacerPx;
    setSpacer(target);
    el.scrollTop = top + delta;
    lastScrollTop = el.scrollTop;
  }

  function scheduleScrollIdle(): void {
    if (idleTimer !== null) clearTimeout(idleTimer);
    if (idleFrame !== null) cancelAnimationFrame(idleFrame);
    idleFrame = null;
    idleTimer = setTimeout(() => {
      idleTimer = null;
      // After a long task this timer can run ahead of the scroll events
      // queued behind it, mid-fling: one rendering update delivers them
      // first, and any of them re-arms the wait instead.
      idleFrame = requestAnimationFrame(() => {
        idleFrame = null;
        if (!visible || pagingTranscript || store.hydrating) return;
        rebalanceSpacer();
        if (!atBottom) pinReadingAnchor();
        saveReadingPosition(atBottom);
      });
    }, SCROLL_IDLE_MS);
  }

  $effect(() => {
    if (visible) return;
    untrack(() => {
      if (idleTimer !== null) clearTimeout(idleTimer);
      if (idleFrame !== null) cancelAnimationFrame(idleFrame);
      idleTimer = null;
      idleFrame = null;
    });
  });

  // A re-hydrating transcript (a journal reset) shows only its loading line;
  // room held for the old history would push that line out of view. The
  // re-mounted tail sizes the spacer afresh.
  $effect(() => {
    if (!store.hydrating) return;
    untrack(() => {
      setSpacer(0);
      setLater(0, true);
      spacerSizedFor = "";
      readingAnchor = null;
    });
  });

  /** Mount the next page in the reader's direction of travel once it is
   *  within reach, so a fling never stops dead at the rendered edge. */
  function maybePrefetch(): void {
    const el = transcriptEl;
    const column = columnEl;
    if (el === null || column === null || atBottom || pagingTranscript) return;
    if (!visible || store.hydrating) return;
    const view = el.getBoundingClientRect();
    const rows = column.getBoundingClientRect();
    if (farJump(el, view, rows)) return;
    const next = prefetchPage(
      { above: view.top - rows.top, below: rows.bottom - view.bottom, viewport: el.clientHeight },
      { start: renderStart, end: renderEnd },
      store.blocks.length,
      scrollDirection,
    );
    if (next === "earlier") revealEarlier();
    else if (next === "later") revealLater();
  }

  /** The mounted rows a page write must keep: those within one viewport past
   *  the prefetch reach, so a direction change can't page straight back
   *  either (transcriptWindow.ts `keepInReach`). */
  function rowsNearReader(): { start: number; end: number } | null {
    const el = transcriptEl;
    const column = columnEl;
    if (el === null || column === null) return null;
    return rowsInReach(el, column, el.clientHeight * (PREFETCH_VIEWPORTS + 1));
  }

  /** The viewport landed deep inside the spacer (a scrollbar drag): mount the
   *  page the modelled history puts there instead of paging toward it. The
   *  reader sees only blank space, so moving the spacer to put that page
   *  under them moves nothing they could be reading. */
  function farJump(el: HTMLElement, view: DOMRect, rows: DOMRect): boolean {
    const reach = el.clientHeight * PREFETCH_VIEWPORTS;
    const total = store.blocks.length;
    let index: number;
    /** A drag to the very end of the track means the conversation's end —
     *  not the last page's first rows at the viewport's top, which left a
     *  figure-heavy tail screens short of the bottom. */
    let toEnd = false;
    if (renderStart > 0 && spacerPx > 0 && rows.top - view.bottom >= reach) {
      const earlier = historyWeights.upTo(store.blocks, renderStart, charsPerLine(), historyGeneration());
      // Map by the spacer's own proportion, not the model's px scale: it has
      // absorbed real page heights since it was sized, and its two ends must
      // still mean block 0 and the window's first block.
      const spacerTop = rows.top - spacerPx;
      const fraction = Math.min(1, Math.max(0, (view.top - spacerTop) / spacerPx));
      index = Math.min(renderStart - 1, historyWeights.indexAt(fraction * earlier));
    } else if (renderEnd < total && laterPx > 0 && view.top - rows.bottom >= reach) {
      // The same below: the later spacer's ends mean the window's end and
      // the live edge.
      const later = tailWeights(store.blocks, renderEnd, charsPerLine());
      const fraction = Math.min(1, Math.max(0, (view.top - rows.bottom) / laterPx));
      index = Math.min(total - 1, later.at(fraction * later.total));
      toEnd = el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
    } else {
      return false;
    }
    const height = el.scrollHeight;
    pagingTranscript = true;
    if (toEnd) {
      setTail();
    } else {
      const page = pageAround(index, total);
      setRange(page.start, page.end, { live: false, tail: false });
    }
    void tick().then(() => {
      const column = columnEl;
      const current = transcriptEl;
      if (column !== null && current !== null && toEnd) {
        // The end on the viewport's bottom, by the space above it (no scroll
        // write under a dragged thumb); the reader is following again.
        settleLater(height);
        setSpacer(spacerPx + current.scrollTop + current.clientHeight - current.scrollHeight);
        atBottom = true;
        markFollowed();
      } else if (column !== null && current !== null) {
        const row = Array.from(column.children).find((child) => {
          const start = Number(child.getAttribute("data-block-index"));
          const end = Number(child.getAttribute("data-block-end") ?? start);
          return child.hasAttribute("data-block-index") && start <= index && end >= index;
        });
        if (row !== undefined) {
          const offset = row.getBoundingClientRect().top - current.getBoundingClientRect().top;
          setSpacer(spacerPx - offset);
        }
        settleLater(height);
      }
      pinReadingAnchor();
      afterPaging();
    });
    return true;
  }

  /** The latest setRangeAnchored height hold; only it releases the column. */
  let columnHeightHold = 0;

  /** Replace a range while keeping the row under the reader where it is. */
  function setRangeAnchored(
    start: number,
    end: number,
    options: { live: boolean; tail: boolean },
    onHeld?: (shift: number) => void,
  ): void {
    // Settle any shift still pending, then pin the row at the viewport.
    holdReadingAnchor();
    pinReadingAnchor();
    // Rows discarded above the reader shorten the content until the hold
    // grows the spacer back, and the hold's own measuring is a layout: WebKit
    // clamps scrollTop at any layout where the content is momentarily too
    // short, and mid-gesture that clamp fights its scrolling thread for a few
    // frames. The column keeps its height until the hold has run.
    const column = columnEl;
    const hold = ++columnHeightHold;
    if (column !== null) column.style.minHeight = `${column.offsetHeight}px`;
    const height = transcriptEl?.scrollHeight ?? 0;
    setRange(start, end, options);
    const revision = anchorRevision;
    anchorSettled = false;
    void tick().then(() => {
      // A cancelled hold (a freeze bumped the revision before this ran)
      // leaves anchorSettled false, so the next activation reconciles instead
      // of early-outing on an unabsorbed shift.
      const current = revision === anchorRevision;
      const shift = current ? holdReadingAnchor() : 0;
      if (column !== null && hold === columnHeightHold) column.style.minHeight = "";
      if (current) {
        onHeld?.(shift);
        settleLater(height);
        anchorSettled = true;
        saveReadingPosition(false);
      }
    });
  }

  // Hidden views freeze once. Visible tail rows point at the reducer's live
  // proxies, so in-place chunks need no range replacement; only structural
  // appends swap the small raw array. Activation catches up behind the saved
  // anchor but never discards it merely because a large hidden backlog arrived.
  $effect(() => {
    if (!visible) {
      untrack(() => {
        freezeRenderedRange();
        wasVisible = false;
      });
      return;
    }
    const activating = !wasVisible;
    if (store.hydrating) return;
    // Marked only once a reconcile actually runs: a thaw during rehydration
    // must not burn `activating` before the post-hydration pass can use it.
    wasVisible = true;
    const total = store.blocks.length;
    const version = store.transcriptVersion;
    const trimmed = store.trimmedCount;
    const following = atBottom;
    untrack(() => {
      const structural = store.structuralVersion;
      if (renderReady && store.epoch !== renderedEpoch) {
        // The journal was reset and the transcript rebuilt: this range (and
        // any trim delta against it) is dead-coordinate data from another
        // generation. Discard to the live tail — never shift across epochs.
        setTail();
        if (!atBottom) atBottom = true;
        queueBottomScroll(true);
        return;
      }
      // Cap trims splice the array's front out from under this absolute
      // range; shift with them — and drop the same rows from the rendered
      // slice (frozen snapshots included) — so range, rows, and index labels
      // keep agreeing. Same-epoch only, where trimmedCount is monotonic.
      const trimDelta = trimmed - renderedTrim;
      if (trimDelta > 0 && renderReady) {
        const shifted = trimShift({ start: renderStart, end: renderEnd }, trimDelta);
        if (shifted === null) {
          // Every rendered row was trimmed away under this view — the mounted
          // mirror of a stale saved cursor: fall back to the live tail.
          setTail();
          if (!atBottom) atBottom = true;
          queueBottomScroll(true);
          return;
        }
        renderStart = shifted.window.start;
        renderEnd = shifted.window.end;
        if (shifted.lost > 0) renderBlocks = renderBlocks.slice(shifted.lost);
      }
      renderedTrim = trimmed;
      if (!renderReady) {
        // Saved cursors are virtual and generation-stamped. One that predates
        // a journal reset, or whose rows were all trimmed away, is discarded
        // together with its scroll position — an arbitrary reading offset
        // must not land on the tail we fall back to.
        const saved =
          savedRenderWindow === null || savedRenderWindow.epoch !== store.epoch
            ? null
            : restoreVirtualWindow(savedRenderWindow, trimmed, total);
        if (!atBottom && savedRenderWindow !== null && saved !== null) {
          setRange(saved.start, saved.end, {
            live: savedRenderWindow.tail,
            tail: savedRenderWindow.tail,
          });
        } else {
          if (!atBottom && savedRenderWindow !== null) {
            saveChatScroll(chatId, 0, true);
            atBottom = true;
          }
          setTail();
        }
        if (followedVersion < 0 || followedVersion > version) markFollowed(version);
      } else if (renderStart >= total || renderEnd > total) {
        // A rewind/compaction can invalidate an absolute historical range.
        const repaired = restoreWindow({ start: renderStart, end: renderEnd }, total);
        setRangeAnchored(repaired.start, repaired.end, {
          live: tracksTail,
          tail: tracksTail,
        });
      } else if (activating) {
        if (!tracksTail) {
          if (!anchorSettled) {
            // The pending hold died with a freeze; the anchor it pinned is
            // still the pre-change one, so absorb the shift now.
            anchorSettled = true;
            holdReadingAnchor();
            saveReadingPosition(false);
          }
          return;
        }
        if (version === renderedVersion && structural === renderedStructural && anchorSettled) {
          // Nothing arrived while hidden: the frozen page is already exact, so
          // skip the slice/rebuild entirely. Rows stay inert snapshots until
          // the next event or a bottom-reach rebinds live proxies (both call
          // setRange), so a quiet tab switch costs no transcript work. Still
          // settle the unread stamp: an in-place chunk landing in the same
          // flush as the hide is IN the snapshot but was never marked
          // followed, and nothing after this would heal the phantom chip.
          if (following) markFollowed(version);
          return;
        }
        const next = advanceTailWindow({ start: renderStart, end: renderEnd }, total);
        if (following) {
          setRange(next.start, next.end, { live: true, tail: true });
          markFollowed(version);
        } else if (canDiscardBefore(next.start)) {
          setRangeAnchored(next.start, next.end, { live: true, tail: true });
        } else {
          // Rebind the saved page for normal in-place streaming, but do not
          // throw its visible row away merely to fit a large hidden backlog.
          setRangeAnchored(renderStart, Math.min(renderEnd, total), {
            live: true,
            tail: false,
          });
        }
      } else if (
        tracksTail &&
        (version !== renderedVersion || structural !== renderedStructural)
      ) {
        const next = advanceTailWindow({ start: renderStart, end: renderEnd }, total);
        if (structural === renderedStructural) {
          // In-place chunk growth: the row set is unchanged. The live proxy
          // already delivered it to its row — unless an early-out activation
          // left the rows frozen; rebind them now.
          if (!rendersLive) {
            setRange(renderStart, renderEnd, { live: true, tail: true });
          } else {
            renderedVersion = version;
          }
          if (following) markFollowed(version);
        } else if (following) {
          setRange(next.start, next.end, { live: true, tail: true });
          markFollowed(version);
        } else if (canDiscardBefore(next.start)) {
          setRangeAnchored(next.start, next.end, { live: true, tail: true });
        } else {
          // The bounded tail is full and the row to discard is still visible:
          // preserve the page and make the deferred gap explicit.
          freezeRenderedRange();
          tracksTail = false;
          saveWindowVirtual(renderStart, renderEnd, false);
        }
      }
    });
  });

  /** Model picker: the agent's own catalog (claude initialize.models /
   *  codex model/list) beats the daemon's curated list. */
  const modelChoices = $derived(store.modelCatalogReceived ? store.models : models);
  const allowCustomModel = $derived(supports("set_model") && capabilities.custom_model);
  /** The catalog row for the live model. Ids come in three spellings:
   *  picker values ("opus[1m]"), catalog resolvedModel
   *  ("claude-opus-4-8[1m]"), and the BARE api id assistant messages report
   *  ("claude-opus-4-8") — match all three, preferring named entries over
   *  "Default (recommended)" (both resolve to the same model). While the real
   *  model is not yet known (store.model === null, before init/ready resolves)
   *  this is undefined so the header shows a neutral loading chip — NOT a
   *  concrete "default" that would flash the wrong name (slow on remote). */
  const currentModel = $derived(modelChoice(store.models, store.model));
  /** Only the active model's reported metadata establishes effort support. */
  const effortChoices = $derived(effortScale(currentModel?.efforts ?? []));
  /** Agent read-back is the only displayed truth. Both drivers emit an
   *  effort_state after applying a selection. */
  const effortShown = $derived(store.effort);
  const hasEffort = $derived(supports("set_effort") && effortChoices.length > 0);
  /** Ultracode: session-scoped xhigh + standing workflow orchestration —
   *  offered when the live model supports xhigh (the extension's gate). */
  const hasUltracode = $derived(
    supports("set_ultracode") && (currentModel?.efforts.includes("xhigh") ?? false),
  );

  // The chat scale is deliberately local: every child uses the shared
  // --text-* tokens, so overriding them on this root covers prose, composer,
  // tool cards, trays, dialogs, and the dashboard's embedded Mastermind chat
  // without making terminal/editor content follow an interface preference.
  const chatFontSize = $derived(getSetting("chat.fontSize"));
  const chatLineHeight = $derived(getSetting("chat.lineHeight"));
  const chatContentWidth = $derived(getSetting("chat.contentWidth"));
  const activityView = $derived(getSetting("chat.activityView"));
  const compactActivity = $derived(activityView !== "detailed");
  function pickActivityView(view: "compact" | "summary" | "detailed") {
    setSetting("chat.activityView", view);
  }
  const chatFontFamily = $derived(
    getSetting("chat.fontFamily").trim() || "var(--ui-font)",
  );

  /** When the reader last did something that scrolls. WebKit dispatches the
   *  wheel (momentum included), pointer (the scrollbar too), touch, or key
   *  input ahead of the scroll it causes; a scroll chained to one stays the
   *  reader's, so a track-click animation or fling tail outlives the input. */
  let scrollIntentAt = -Infinity;
  const SCROLL_INTENT_MS = 300;
  function noteScrollIntent(): void {
    scrollIntentAt = performance.now();
  }
  /** A decelerating fling keeps sending momentum wheel events after its
   *  per-frame move rounds to nothing, so scroll events stop while WebKit's
   *  scrolling thread still owns the position — an idle rebalance's scroll
   *  write then was snapped back, landing the reader thousands of px away in
   *  a spacer. Wheel input keeps a pending idle waiting until it stops. */
  function cancelFollow(): void {
    forceFollow = false;
    if (followFrame !== null) {
      cancelAnimationFrame(followFrame);
      followFrame = null;
    }
  }

  function onWheel(e: WheelEvent): void {
    noteScrollIntent();
    if (idleTimer !== null || idleFrame !== null) scheduleScrollIdle();
    const el = transcriptEl;
    if (
      e.deltaY < 0 &&
      el !== null &&
      renderStart > 0 &&
      !pagingTranscript &&
      !store.hydrating &&
      (el.scrollTop <= 0 || el.scrollHeight - el.clientHeight < 48)
    ) {
      // Pushing upward when no scrollable room exists above the mounted window
      // (e.g. a folded tool-heavy tail before spacer rebalance) still pages
      // into earlier history instead of dead-ending at the bottom.
      atBottom = false;
      cancelFollow();
      revealEarlier();
      return;
    }
    // Pushing against the top produces wheel input but no scroll event.
    if (!atBottom) holdTopEdge();
  }
  // Passive by hand: Svelte attaches `onwheel` non-passive, which would pull
  // WebKit's wheel scrolling off its scrolling thread.
  $effect(() => {
    const el = transcriptEl;
    if (el === null) return;
    el.addEventListener("wheel", onWheel, { passive: true });
    return () => el.removeEventListener("wheel", onWheel);
  });

  const TURN_SETTLE_HOLD_MS = 600;
  let scrollWasRunning = false;
  let turnSettledUntil = 0;
  $effect(() => {
    const r = store.running;
    if (scrollWasRunning && !r) turnSettledUntil = performance.now() + TURN_SETTLE_HOLD_MS;
    scrollWasRunning = r;
  });

  function onScroll() {
    const el = transcriptEl;
    if (el === null) return;
    // A parked view has no reader. Its scroller still moves — a turn ending
    // while hidden drops the status row, and WebKit clamps the offset — and
    // against a frozen range with rows waiting that read as leaving the live
    // edge: the chat reopened short of its newest row, no longer following.
    if (!visible) {
      lastScrollTop = el.scrollTop;
      return;
    }
    const top = el.scrollTop;
    const moved = top !== lastScrollTop;
    const up = top < lastScrollTop;
    if (moved) scrollDirection = up ? -1 : 1;
    lastScrollTop = top;
    const now = performance.now();
    const byReader = now - scrollIntentAt < SCROLL_INTENT_MS;
    // Only a real move carries the reader's gesture on: the follow writer's
    // own (non-moving) echoes must not keep a stale intent alive all stream.
    if (byReader && moved) scrollIntentAt = now;
    const distanceFromEnd = el.scrollHeight - top - el.clientHeight;
    // A pinned follower leaves the live edge on any deliberate upward scroll
    // by the reader, but holds against late WebKit follow echoes and streaming
    // layout shrinks the reader did not cause.
    const verdict = followAfterScroll({
      atBottom,
      atLiveEdge: renderEnd >= store.blocks.length,
      distanceFromEnd,
      top,
      moved,
      up,
      byReader,
      running: store.running || now < turnSettledUntil,
      hasEarlier: renderStart > 0,
    });
    const held = verdict.held;
    atBottom = verdict.atBottom;
    if (!atBottom && up && byReader) cancelFollow();
    if (held && atBottom) queueBottomScroll();
    if (atBottom) {
      // Reaching the actual live edge is an explicit resume signal even after
      // paging history: keep the current range, rebind its live proxies, and
      // let future rows append normally.
      readingAnchor = null;
      if (!tracksTail || !rendersLive) {
        setRange(renderStart, renderEnd, { live: true, tail: true });
      }
      markFollowed();
    } else {
      // A shift that landed between frames (a preview decoding above the
      // reader) is absorbed before the anchor moves to the new top row.
      holdReadingAnchor();
      pinReadingAnchor();
      holdTopEdge();
      maybePrefetch();
    }
    // Persist into the pool so the next remount restores this position.
    saveReadingPosition(atBottom);
    scheduleScrollIdle();
  }

  // Every source of bottom-following funnels through one coalesced writer.
  // Stream events, Markdown reveals, image sizing, and composer layout used to
  // schedule competing tick/scroll cycles, which visibly bounced the pane.
  let followAfterTick = false;
  let followFrame: number | null = null;
  let forceFollow = false;
  function queueBottomScroll(force = false): void {
    forceFollow ||= force;
    if (followAfterTick || followFrame !== null) return;
    followAfterTick = true;
    void tick().then(() => {
      followAfterTick = false;
      const forced = forceFollow;
      forceFollow = false;
      if (!visible || (!forced && !atBottom)) return;
      followFrame = requestAnimationFrame(() => {
        followFrame = null;
        const el = transcriptEl;
        if (el === null || (!forced && !atBottom)) return;
        // This writer owns the position anyway, so it keeps the spacer sized
        // for the reader's first scroll up into history.
        rebalanceSpacer(true);
        el.scrollTop = el.scrollHeight;
        lastScrollTop = el.scrollTop;
        readingAnchor = null;
        markFollowed();
        saveReadingPosition(true);
      });
    });
  }

  function scrollToBottom() {
    if (!store.hydrating) setTail();
    atBottom = true;
    queueBottomScroll(true);
  }

  function applyEarlierPage(plan: PagePlan, preserveTail: boolean) {
    const el = transcriptEl;
    if (el === null || pagingTranscript || renderStart === 0 || store.hydrating) return;
    pagingTranscript = true;
    if (preserveTail) {
      setRange(plan.settled.start, plan.settled.end, { live: true, tail: true });
      atBottom = true;
      queueBottomScroll();
    } else {
      atBottom = false;
      const settled = keepInReach(plan, rowsNearReader());
      // Prepending to a window that still ends at the live edge is scrolling
      // within the tail, not paging away from it: keep it live until the cap
      // drops the newest page (then it is an explicit history page).
      const keepsTail = tracksTail && settled.end >= store.blocks.length;
      const cpl = charsPerLine();
      const generation = historyGeneration();
      const weight =
        historyWeights.upTo(store.blocks, renderStart, cpl, generation) -
        historyWeights.upTo(store.blocks, settled.start, cpl, generation);
      setRangeAnchored(
        settled.start,
        settled.end,
        { live: keepsTail, tail: keepsTail },
        (shift) => notePagedHeight(weight, shift),
      );
    }
    void tick().then(afterPaging);
  }

  /** Once the window holds the first row, whatever the spacer still holds
   *  is the estimate's leftover: blank above the first message. It shrinks as
   *  fast as the reader scrolls into it, so the first message stops at the
   *  viewport's top like any document's start instead of sliding down into
   *  screens of nothing (only an idle rebalance used to remove it, and a
   *  reader who never paused dragged straight into it). Only the space above
   *  them changes — never the scroll offset — so this is safe mid-gesture. A
   *  negative spacer (rows pulled past the scroll origin) is given back once
   *  the reader is pushing against the top. */
  function holdTopEdge(): void {
    const el = transcriptEl;
    const column = columnEl;
    if (el === null || column === null || renderStart !== 0 || spacerPx === 0) return;
    const top = el.scrollTop;
    if (spacerPx < 0) {
      if (top > 0) return;
      setSpacer(0);
    } else {
      const columnTop = column.getBoundingClientRect().top - el.getBoundingClientRect().top + top;
      const blankFrom = columnTop - spacerPx;
      const keep = Math.max(0, top - blankFrom);
      if (keep >= spacerPx) return;
      setSpacer(keep);
    }
    pinReadingAnchor();
  }

  /** A page landed: keep going while the reader is still within reach of an
   *  edge (a fast fling, or a scrollbar drag into the spacer), and let the
   *  spacer settle once scrolling stops. */
  function afterPaging(): void {
    pagingTranscript = false;
    holdTopEdge();
    // One page per frame: a chain of microtask pages would render the whole
    // run in one blocking task.
    if (prefetchFrame === null) {
      prefetchFrame = requestAnimationFrame(() => {
        prefetchFrame = null;
        maybePrefetch();
      });
    }
    scheduleScrollIdle();
  }

  async function revealFindMessage(uid: number): Promise<HTMLElement | null> {
    const index = store.blocks.findIndex((block) => block.uid === uid);
    if (index < 0 || !visible || transcriptEl === null) return null;
    // A folded message of the user's own opens: what is looked for may be
    // under the fold.
    if (store.blocks[index].kind === "user") unfoldedUsers.add(uid);
    atBottom = false;
    // A jump is newer intent than a follow still queued (a first mount's
    // land-at-bottom is forced, so it would ignore `atBottom` and undo this).
    forceFollow = false;
    if (followFrame !== null) {
      cancelAnimationFrame(followFrame);
      followFrame = null;
    }
    pagingTranscript = true;
    const page = pageAround(index, store.blocks.length);
    const tail = page.end >= store.blocks.length;
    setRange(page.start, page.end, { live: tail, tail });
    await tick();
    if (!visible) { pagingTranscript = false; return null; }
    const row = columnEl?.querySelector<HTMLElement>(`[data-block-uid="${uid}"]`) ?? null;
    if (row !== null && transcriptEl !== null) {
      transcriptEl.scrollTop += row.getBoundingClientRect().top - transcriptEl.getBoundingClientRect().top - 24;
      pinReadingAnchor();
    }
    afterPaging();
    return row;
  }

  /** Put `el` in the middle of the visible transcript (as far as the
   *  transcript can scroll), as a jump to an open item lands: the line is
   *  where the eye is, not at an edge under the pinned cards. */
  function centerInTranscript(el: HTMLElement): void {
    if (transcriptEl === null) return;
    const view = transcriptEl.getBoundingClientRect();
    const box = el.getBoundingClientRect();
    transcriptEl.scrollTop += box.top + box.height / 2 - (view.top + view.height / 2);
    pinReadingAnchor();
  }

  function revealEarlier() {
    applyEarlierPage(
      pageEarlier({ start: renderStart, end: renderEnd }, store.blocks.length),
      false,
    );
  }

  function revealLater() {
    const total = store.blocks.length;
    if (
      transcriptEl === null ||
      pagingTranscript ||
      renderEnd >= total ||
      store.hydrating
    ) {
      return;
    }
    pagingTranscript = true;
    const plan = pageLater({ start: renderStart, end: renderEnd }, total);
    const settled = keepInReach(plan, rowsNearReader());
    const reachesTail = settled.end >= total;
    setRangeAnchored(settled.start, settled.end, {
      live: reachesTail,
      tail: reachesTail,
    });
    void tick().then(afterPaging);
  }

  // Earlier pages should feel like ordinary transcript scrolling, not a
  // pagination workflow. The sentinel also fills a tall/empty viewport where
  // no scroll event can fire. Keep the button below only as a compatibility
  // fallback for a browser without IntersectionObserver.
  $effect(() => {
    const root = transcriptEl;
    const sentinel = historySentinelEl;
    const hasEarlier = renderStart > 0;
    if (
      !canAutoLoadHistory ||
      !visible ||
      !hasEarlier ||
      store.hydrating ||
      root === null ||
      sentinel === null
    ) {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries.some((entry) => entry.isIntersecting)) return;
        const plan = autoPageEarlier(
          { start: renderStart, end: renderEnd },
          store.blocks.length,
          atBottom,
        );
        if (plan !== null) applyEarlierPage(plan, plan.preserveTail);
      },
      { root, rootMargin: "96px 0px 0px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  });

  // The forward twin: scroll-driven prefetch (maybePrefetch) usually mounts
  // the next page long before the reader gets here, but a window that already
  // ends inside the viewport produces no scroll event to drive it. Re-created
  // per page (it reads renderEnd), so a sentinel still in view keeps paging;
  // `hasLaterRows` is derived so a live turn's appends don't rebuild it.
  const hasLaterRows = $derived(!atLiveEdge);
  $effect(() => {
    const root = transcriptEl;
    const sentinel = laterSentinelEl;
    void renderEnd;
    if (
      !canAutoLoadHistory ||
      !visible ||
      !hasLaterRows ||
      store.hydrating ||
      root === null ||
      sentinel === null
    ) {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) revealLater();
      },
      { root, rootMargin: "0px 0px 96px" },
    );
    observer.observe(sentinel);
    return () => observer.disconnect();
  });

  // On (re)mount, restore the saved reading position ONCE: bottom-pinned
  // sessions stick to the bottom, otherwise jump back to where the user was
  // reading. Guarded so it never re-fires mid-stream and fights the autoscroll.
  let didRestore = false;
  /** The restore below has landed: an open-item reveal waits for it, or a
   *  first mount's land-at-bottom overrides the line it just scrolled to. */
  let restored = $state(false);
  $effect(() => {
    const el = transcriptEl;
    if (el === null || didRestore || store.hydrating || !renderReady) return;
    didRestore = true;
    const saved = chatScroll(chatId);
    void tick().then(() => {
      restored = true;
      if (transcriptEl === null) return;
      if (saved.atBottom) {
        scrollToBottom();
        return;
      }
      // The saved offset is relative to the rendered rows (see
      // saveReadingPosition); size the spacer first, then land past it.
      rebalanceSpacer();
      transcriptEl.scrollTop = spacerPx + saved.scrollTop;
      lastScrollTop = transcriptEl.scrollTop;
      pinReadingAnchor();
    });
  });

  // --- transcript fork -------------------------------------------------------
  // An assistant action branches AFTER its row. A user action edits by
  // branching BEFORE its row and restoring the prompt as an unsent draft.
  // Same-agent choices upgrade to native only when that exact preceding
  // boundary is representable by the vendor.
  let forkIntent = $state<null | {
    throughSeq: number;
    nativeAt: string | null;
    beforeUserId: string | null;
    draft: string | null;
    applying: boolean;
  }>(null);

  type ConversationBlock = Extract<ChatBlock, { kind: "user" | "message" }>;

  function previousConversationBlock(blockIndex: number): ConversationBlock | null {
    // #105 renders immutable snapshots of a bounded window, so object identity
    // does not match the reducer's source array. The render item retains the
    // absolute source index specifically for boundary-sensitive actions.
    for (let i = blockIndex - 1; i >= 0; i--) {
      const previous = store.blocks[i];
      if (previous.kind === "user" || previous.kind === "message") return previous;
    }
    return null;
  }

  function askFork(block: ChatBlock, blockIndex: number) {
    if (block.kind === "user") {
      // Editing a sent prompt is a branch BEFORE that prompt: preserve the
      // source, copy only its preceding history, and restore the text as an
      // unsent draft in the destination composer.
      const previous = previousConversationBlock(blockIndex);
      const beforeUserId = block.checkpoint?.id ?? block.id;
      forkIntent = {
        // Old/imported journals can lack a user id entirely. They cannot use
        // the daemon's exact before-user resolver, so fall back to the latest
        // preceding conversation row rather than duplicating the prompt.
        throughSeq: beforeUserId === null ? (previous?.forkSeq ?? 0) : block.forkSeq,
        nativeAt:
          agentKind === "claude"
            ? (block.checkpoint?.preceding ?? null)
            : agentKind === "codex" && previous?.kind === "message" && previous.nativeTurnComplete
              ? previous.turnId
              : null,
        beforeUserId,
        draft: block.text,
        applying: false,
      };
    } else if (block.kind === "message") {
      forkIntent = {
        throughSeq: block.forkSeq,
        nativeAt:
          agentKind === "codex" && block.nativeTurnComplete ? block.turnId : null,
        beforeUserId: null,
        draft: null,
        applying: false,
      };
    }
  }

  function confirmFork(destination: string) {
    const intent = forkIntent;
    if (intent === null || intent.applying) return;
    forkIntent = { ...intent, applying: true };
    void forkSession(
      session.id,
      intent.throughSeq,
      destination,
      intent.nativeAt,
      intent.beforeUserId,
    )
      .then((forked) => {
        forkIntent = null;
        if (intent.draft !== null) insertIntoComposer(forked.id, intent.draft);
        onForked?.(forked);
      })
      .catch((error: unknown) => {
        forkIntent = null;
        store.notice(`fork failed: ${String(error)}`, "error");
      });
  }

  // Stick to the bottom while new content streams, unless the reader scrolled
  // up. `lastSeq` catches in-place chunk/tool updates; every request is
  // coalesced by queueBottomScroll above.
  $effect(() => {
    void store.blocks.length;
    void store.pending.length;
    void store.elicitations.length;
    void store.lastSeq;
    if (!visible || store.hydrating || !renderReady || !atBottom) return;
    queueBottomScroll();
  });

  // Artifact images/tables can resolve after the transcript page mounted, and
  // a pinned work tray or the composer can change the transcript's viewport
  // height without changing its content. Observe both surfaces so the same
  // coalesced scroll owner keeps the live edge anchored. A reader who scrolled
  // up keeps the row under them instead: resize callbacks run after layout and
  // before paint, so a preview decoding above them is absorbed by the spacer
  // in the frame it lands (the column is observed, the spacer beside it is
  // not, so absorbing never re-triggers this observer).
  $effect(() => {
    const column = columnEl;
    const transcript = transcriptEl;
    if (
      !visible ||
      column === null ||
      transcript === null ||
      typeof ResizeObserver === "undefined"
    ) {
      return;
    }
    let viewportHeight = transcript.clientHeight;
    const observer = new ResizeObserver(() => {
      const height = transcript.clientHeight;
      const shrunk = viewportHeight - height;
      viewportHeight = height;
      if (atBottom) {
        if (shrunk > 0) {
          // The composer grew a line (or a tray opened): keep the bottom edge
          // in this frame, before paint, so the newest line never dips behind
          // the composer for the frame the follow writer below waits out.
          transcript.scrollTop += shrunk;
          lastScrollTop = transcript.scrollTop;
        }
        queueBottomScroll();
      } else if (readingAnchor === null) {
        pinReadingAnchor();
      } else {
        holdReadingAnchor();
      }
    });
    observer.observe(column);
    observer.observe(transcript);
    return () => observer.disconnect();
  });

  /** The images a message shows only as a count: all of them when none has
   *  a saved copy (old journals, Remote Control), else the ones whose save
   *  failed. Empty when every picture is shown. */
  function unsavedImages(m: { attachments: number; attachmentPaths: string[] }): string {
    const n = m.attachments - m.attachmentPaths.length;
    if (n <= 0) return "";
    const noun = `image${n > 1 ? "s" : ""}`;
    return m.attachmentPaths.length > 0 ? `+${n} ${noun}` : `${n} ${noun}`;
  }

  /** `afterTurn`: hold it until the running turn ends (`send_after_turn`)
   *  instead of having the agent read it at its next step. Idle, the daemon
   *  treats both as an ordinary send. */
  function sendMessage(text: string, images: ImageAttachment[], afterTurn: boolean): boolean {
    if (images.length > 0 && !capabilities.image_input) {
      store.notice(`${agentName} does not support images in this chat. Your draft is kept.`, "error");
      return false;
    }
    // Never a blank block: an agent reads one as a message that came through
    // empty (the daemon strips them too, and refuses a send with nothing).
    const blocks: Record<string, unknown>[] = [];
    if (text.trim().length > 0) blocks.push({ type: "text", text });
    // Codex exposes skills through `skills/list`; an exact `/skill-name`
    // token keeps the user's original prose AND adds the app-server's native
    // skill input block. Claude catalog entries have no skill_path and keep
    // riding its own slash-command text path.
    blocks.push(...skillBlocksForText(text, composerCommands));
    for (const img of images) {
      if (img.data.length === 0) continue;
      blocks.push({ type: "image", media_type: img.media_type, data: img.data });
    }
    if (blocks.length === 0) return false;
    if (!socket.send({ type: afterTurn ? "send_after_turn" : "send", blocks })) return false;
    // A sleeping chat holds the message for the process it now starts; it
    // shows as sent meanwhile.
    store.holdSleepSend(text, blocks.filter((b) => b.type === "image").length, session.asleep === true);
    store.markWakeAsked();
    return true;
  }

  /** At most one `wake` this often while the chat is awake: there it only
   *  counts as activity, so the chat is not put to sleep under the user. */
  const WAKE_EVERY_MS = 30_000;
  let lastWakeAt = 0;
  /** The user is writing: a sleeping chat starts its process now, so it is
   *  ready by the time they send. Once per sleep. */
  function wakeForTyping(): void {
    const now = Date.now();
    if (store.asleep ? store.resuming : now - lastWakeAt < WAKE_EVERY_MS) return;
    if (!socket.send({ type: "wake" })) return;
    lastWakeAt = now;
    store.markWakeAsked();
  }

  /** A thread's reply, sent to the conversation it was started from. The
   *  daemon's refusal (the parent is not running) is a transcript notice;
   *  rethrown so the button does not read "sent". */
  const isThread = $derived(typeof session.parent === "string" && session.parent !== "");
  async function replyToParent(text: string): Promise<void> {
    try {
      await sendToParent(session.id, text);
    } catch (e) {
      store.notice(`not sent to the parent conversation: ${e instanceof Error ? e.message : String(e)}`, "error");
      throw e;
    }
  }

  /** Suggestions already answered "Do it here": the card loses the button
   *  once the message is out, so a failed close can't send it twice. */
  const doneHere = new SvelteSet<string>();
  /** A suggested thread done in this conversation instead: a plain message
   *  naming it (by its prompt's first line when it has no title), then the
   *  suggestion is closed. */
  async function doSuggestionHere(id: string, title: string, prompt: string): Promise<void> {
    if (doneHere.has(id)) return;
    let what = title.trim();
    if (what === "") {
      const line = prompt.trim().split("\n", 1)[0]?.trim() ?? "";
      what = line.length > 80 ? `${line.slice(0, 79).trimEnd()}…` : line;
    }
    if (!onSubmit(what === "" ? "Do it here." : `Do it here: ${what}`, [])) {
      store.notice("message not sent — reconnecting", "error");
      throw new Error("not sent");
    }
    doneHere.add(id);
    await closeSuggestion(id, "here");
  }
  async function closeSuggestion(id: string, state: "dismissed" | "here"): Promise<void> {
    try {
      await closeThreadSuggestion(session.id, id, state);
    } catch (e) {
      store.notice(`suggestion not updated: ${e instanceof Error ? e.message : String(e)}`, "error");
      throw e;
    }
  }

  // A send made outside the composer (the Mastermind panel's one-click
  // prompts) follows exactly like onSubmit below.
  $effect(() =>
    registerFollow(chatId, () => {
      atBottom = true;
      queueBottomScroll(true);
    }),
  );

  function onSubmit(text: string, images: ImageAttachment[], afterTurn = false): boolean {
    // The daemon owns delivery semantics so reconnect/replay stay exact: a
    // mid-turn send waits in the pending stack until the agent reads it at
    // its next step (or, `afterTurn`, until the turn ends). Returns false
    // when the socket isn't open so the composer keeps the draft.
    const accepted = sendMessage(text, images, afterTurn);
    if (accepted) {
      voiceExchange?.clearCaptions();
      // Submission is stronger intent than merely clearing a draft: the user
      // expects to see the delivered/queued bubble and the reply it starts.
      atBottom = true;
      queueBottomScroll(true);
    }
    return accepted;
  }

  /** One never-lose-a-click path for every interactive AgentCommand. A closed
   *  socket cannot queue locally (replay would make that ambiguous), so keep
   *  the authoritative UI state unchanged and tell the user to retry. */
  function sendCommand(command: Record<string, unknown>, failure: string): boolean {
    // A subagent view sends nothing, and that is not a failure to report.
    if (readOnly) return false;
    if (socket.send(command)) return true;
    store.notice(`not connected — ${failure}, try again in a moment`, "error");
    return false;
  }

  /** The row an approval is about. Reads the transcript's version so a row
   *  that lands after its request (the id index is a plain Map) is picked up. */
  function approvalTool(toolCallId: string | null) {
    void store.transcriptVersion;
    return toolCallId !== null ? store.toolBlock(toolCallId) : null;
  }

  function decide(requestId: string, optionId: string, destination?: string, feedback?: string) {
    // Never lose a decision to a closed socket: the card stays answerable
    // (no resolved event will arrive), so say why nothing happened.
    sendCommand(
      {
        type: "permission",
        request_id: requestId,
        option_id: optionId,
        ...(destination !== undefined ? { destination } : {}),
        ...(feedback !== undefined ? { feedback } : {}),
      },
      "decision not sent",
    );
  }

  function answer(requestId: string, answers: Record<string, string[]>): boolean {
    return sendCommand({ type: "answer", request_id: requestId, answers }, "answer not sent");
  }

  /** Every action that interrupts the turn asks once when it would also end
   *  background subagents or workflows, whatever control started it (stopConfirm.ts:
   *  `actionReach` counts only what that action ends). Each control carries
   *  its key as `data-stop-control`. */
  let armed = $state.raw<{ control: ConfirmControl; via: ConfirmVia; act: () => void } | null>(null);
  // A closure: `agentBusy` and `goalClearStops` are declared further down.
  const actionContext = $derived.by<ActionContext>(() => ({
    lanes: store.backgroundTasks,
    busy: agentBusy,
    running: store.running,
    goalClearStops,
  }));
  /** The armed question as each surface draws it; null when nothing waits
   *  or its cause is gone. */
  const armedConfirm = $derived.by(() => {
    if (armed === null || readOnly) return null;
    const text = actionReach(armed.control, actionContext);
    if (text === null) return null;
    const hint = confirmHint(actionVerb(armed.control), armed.via);
    return { control: armed.control, text, how: hint.how, spoken: `${text}. ${hint.spoken}` };
  });
  const confirmFor = (control: ConfirmControl) =>
    armedConfirm !== null && armedConfirm.control === control ? armedConfirm : null;
  const stopConfirm = $derived(confirmFor("stop"));
  const goalConfirm = $derived(confirmFor("goal"));

  /** A press of an asking control: the first press only asks (inline, above
   *  that control) when its action would end more than the turn; the second
   *  press of the same control, or Esc, does it. */
  function press(control: ConfirmControl, via: ConfirmVia, act: () => void) {
    const reach = readOnly ? null : actionReach(control, actionContext);
    const step = pressStep(armed?.control ?? null, control, reach);
    armed = step === "arm" ? { control, via, act } : null;
    if (step === "act") act();
  }
  /** The goal question moved to the other Clear: a fresh object, so the
   *  hint names this press's gesture and the timeout starts over. */
  function reaskGoal(via: ConfirmVia) {
    if (armed?.control === "goal") armed = { ...armed, via };
  }
  /** Run whatever action is waiting (Esc on an armed Stop, from anywhere in
   *  this chat). */
  function confirmArmed() {
    const act = armed?.act;
    armed = null;
    act?.();
  }
  function sendInterrupt() {
    sendCommand({ type: "interrupt" }, "stop not sent");
  }

  /** Esc or the Stop button. With Clear goal waiting, Esc — the composer's
   *  own included — cancels it: Esc is the stop key, never a yes to a
   *  different question. */
  function interrupt(via: ConfirmVia = "pointer") {
    if (armed !== null && armed.control !== "stop" && via === "esc") {
      armed = null;
      return;
    }
    press("stop", via, sendInterrupt);
  }
  // The question lapses with its cause: the turn ended on its own, the work
  // it named finished, or the chat was hidden.
  $effect(() => {
    if (armed !== null && (armedConfirm === null || !visible)) untrack(() => (armed = null));
  });
  // While armed: Esc anywhere in this chat confirms a Stop (focus may sit
  // in the transcript or on the control that asked) and cancels any other
  // action; any other key, a press outside
  // that control and its note, or the timeout lets it go. Bubble phase, so a
  // popover, menu or card that handles Esc first keeps winning.
  $effect(() => {
    if (armed === null) return;
    const control = armed.control;
    const root = chatEl;
    const timer = setTimeout(() => (armed = null), STOP_CONFIRM_MS);
    const pressedControl = (t: EventTarget | null) =>
      t instanceof Element ? (t.closest("[data-stop-control]")?.getAttribute("data-stop-control") ?? null) : null;
    const onKey = (e: KeyboardEvent) => {
      if (armed === null) return;
      // WebKit leaves focus on <body> after a click on a button, so a key
      // with no focused element counts as the chat's (the user just pressed
      // a control here); focus elsewhere in the app dismisses.
      const unfocused = e.target === document.body || e.target === document.documentElement;
      const inChat = unfocused || (root !== null && e.target instanceof Node && root.contains(e.target));
      const act = armedKey(e, inChat, pressedControl(e.target) === control, control === "stop");
      if (act === "confirm") {
        e.preventDefault();
        confirmArmed();
      } else if (act === "hold") e.preventDefault();
      else if (act === "dismiss") armed = null;
    };
    // A press on another asking control lets this one go; its own click
    // then asks afresh.
    const onDown = (e: PointerEvent) => {
      if (pressedControl(e.target) !== control) armed = null;
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("pointerdown", onDown, true);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("pointerdown", onDown, true);
    };
  });

  // Stop/background ride the same never-lose-a-click contract as decide():
  // a send into a closed socket says why nothing happened.
  function stopTask(id: string) {
    sendCommand({ type: "stop_task", task_id: id }, "stop not sent");
  }
  function backgroundTool(id: string) {
    sendCommand({ type: "background_tool", tool_call_id: id }, "background request not sent");
  }

  /** A waiting message's words: a page's without its lead, a thread's
   *  without the parent's context (its name when it has no words). */
  function pendingText(send: { text: string; origin: string | null }): string {
    if (send.origin === "page") return splitPageMessage(send.text)?.body ?? send.text;
    if (send.origin !== "thread") return send.text;
    const context = parseThreadContext(send.text);
    if (context === null) return send.text;
    return context.body !== "" ? context.body : context.name !== "" ? `Context from ${context.name}` : "Context";
  }

  /** Pull back a still-queued message before the agent consumes it. The store
   *  removes it on the resulting `user_message_update{cancelled}` (deterministic
   *  from the wire, so replay agrees). Respect the closed-socket rule: if it
   *  can't send, the message stays queued and the user can retry. */
  function cancelQueued(id: string) {
    sendCommand({ type: "cancel_queued", id }, "couldn't cancel");
  }

  /** Stop the running turn so every waiting message is read right away.
   *  Each agent acts on the whole stack whichever message the command names
   *  (Claude's send-now, Codex's re-drive, ACP's one prompt), so the stack
   *  has one control and it names the oldest message meant for the next
   *  step — or, with only after-turn ones waiting, the oldest of those,
   *  which then runs next. Bubbles stay until the daemon resolves them
   *  `sent`, so a disconnect or a no-op never lies about delivery. */
  function deliverWaitingNow(sends: PendingSend[]) {
    const waiting = sends.filter((s) => s.state === "queued");
    // The user's own message first: naming another agent's message would
    // make it the user's delivery (Codex re-drives it instead of returning
    // it to that agent's inbox).
    const own = waiting.filter((s) => !isAgentOrigin(s.origin));
    const target =
      own.find((s) => !s.afterTurn) ??
      waiting.find((s) => !s.afterTurn) ??
      own[0] ??
      waiting[0];
    if (target !== undefined) sendCommand({ type: "send_now", id: target.id }, "couldn't send now");
  }

  /** Take waiting messages back to the composer to edit them: each is
   *  withdrawn (`cancel_queued`), and its words return once the agent
   *  confirms (`cancelled`). One the agent read first stays sent, and
   *  nothing comes back for it. */
  function editQueued(ids: string[]) {
    if (ids.length === 0) return;
    store.requestEdit(ids, quoteOwner);
    for (const id of ids) {
      if (!sendCommand({ type: "cancel_queued", id }, "couldn't take it back")) {
        store.forgetEdit(ids);
        return;
      }
    }
  }

  /** ↑ in an empty composer: every message of the user's still waiting. */
  function recallWaiting(): boolean {
    const ids = store.pendingSends
      .filter((s) => s.state === "queued" && !isAgentOrigin(s.origin))
      .map((s) => s.id);
    editQueued(ids);
    return ids.length > 0;
  }

  $effect(() => {
    if (store.edited.length === 0) return;
    const back = untrack(() => store.takeEdited(quoteOwner));
    if (back.length > 0) void restoreEdited(back);
  });
  // Closed before the agent confirmed a withdrawal: any view of this chat
  // (or the next one mounted) takes the words back, so they are never lost.
  onDestroy(() => store.releaseEdits(quoteOwner));

  /** Words first, as one draft in the order sent; then the pictures, from
   *  the daemon's saved copies. */
  async function restoreEdited(back: EditedSend[]) {
    const text = back
      .map((b) => b.text)
      .filter((t) => t.trim() !== "")
      .join("\n\n");
    if (text !== "") insertIntoComposer(session.id, text, "block", quoteOwner);
    for (const path of back.flatMap((b) => b.attachmentPaths)) {
      const hit = await resolveFile(path);
      const url = hit !== null && !isMissing(hit) ? rawUrl(hit) : null;
      if (url === null) continue;
      try {
        const image = await imageToAttachment(await (await fetch(url)).blob());
        if (image !== null) insertIntoComposer(session.id, "", "block", quoteOwner, image);
      } catch {
        // The picture is gone or unreadable: the words still came back.
      }
    }
  }

  /** Dialog-only slash commands get native UI here instead of the CLI's
   *  "isn't available in this environment" dead end. Arguments resolve
   *  directly ("/effort high", "/model opus"); bare commands open pickers. */
  function onSlash(name: string, args = ""): boolean {
    if (["model", "mode", "effort"].includes(name) && store.pendingModel !== null) {
      store.notice("Wait for the model change to finish.", "info");
      return true;
    }
    const arg = args.trim().toLowerCase();
    switch (name) {
      case "voice": {
        // Chimaera's /voice shows or hides the composer's mic — the chat's
        // voice mode, the same for every agent, dictated through Claude's
        // speech service. Claude Code's own modes (hold / tap — push-to-talk
        // on Space) are a terminal's; here they just mean "on".
        const on = arg === "on" || arg === "hold" || arg === "tap";
        if (arg !== "" && !on && arg !== "off") {
          store.notice(`Unknown option “${args.trim()}” — use on or off.`, "info");
          return true;
        }
        // Bare /voice turns it off only when the mic is actually there: where
        // it's hidden (no login on this host), /voice says why instead.
        if (arg === "off" || (arg === "" && getSetting("chat.voice") && hostCanDictate())) {
          setSetting("chat.voice", false);
          store.notice("Voice dictation off.", "info");
          return true;
        }
        void enableVoice();
        return true;
      }
      case "rename": {
        // The agent CLIs can't rename their own thread from here (claude
        // punts, codex has no such command) — but chimaera owns the session
        // name. Pin it, so the tab, rail, and recents all follow. Case is
        // preserved (not the lowercased `arg`).
        const next = args.trim();
        if (next.length === 0) {
          store.notice("usage: /rename <new name>", "info");
          return true;
        }
        void renameSession(session.id, next)
          .then(() => store.notice(`renamed to “${next}”`, "info"))
          .catch((e: unknown) => store.notice(`rename failed: ${String(e)}`, "error"));
        return true;
      }
      case "model": {
        if (!supports("set_model")) return false;
        const hit = modelChoices.find(
          (m) => m.id.toLowerCase() === arg || m.label.toLowerCase() === arg,
        );
        if (arg.length > 0 && hit !== undefined) {
          return pickModel(hit.id);
        }
        // "Auto review" reads like a model to humans but is a Codex approval
        // mode. Accept the common slip without silently opening the wrong
        // menu, while teaching the canonical command for next time.
        const modeHit = store.modes.find(
          (m) => m.id.toLowerCase() === arg || m.label.toLowerCase() === arg,
        );
        if (arg.length > 0 && modeHit !== undefined) {
          store.notice(`“${args.trim()}” is a mode — switching it (use /mode next time)`, "info");
          return pickMode(modeHit.id);
        }
        if (args.trim().length > 0 && allowCustomModel) {
          const selection = customModelSelection(args);
          if (selection.id !== null) return pickModel(selection.id);
          store.notice(selection.error, "error");
          return true;
        }
        menu = "model";
        return true;
      }
      case "mode": {
        const hit = store.modes.find(
          (m) => m.id.toLowerCase() === arg || m.label.toLowerCase() === arg,
        );
        if (arg.length > 0 && hit !== undefined) {
          return pickMode(hit.id);
        } else if (store.modes.length > 0) {
          menu = "mode";
        } else {
          return false;
        }
        return true;
      }
      case "remote-control":
      case "rc": {
        // Claude's own /remote-control|/rc is a client-side toggle in every
        // official host; here too. "on"/"off" pin the direction, bare toggles.
        const live =
          store.remoteControl !== null && store.remoteControl.state !== "error";
        const enable = arg === "on" ? true : arg === "off" ? false : !live;
        if (enable && agentKind === "claude" && !store.remoteControlAvailable) {
          store.notice("Remote Control is not offered on this deployment", "info");
          return true;
        }
        setRemoteControl(enable);
        return true;
      }
      case "usage":
      case "cost":
        // Answered by a usage_report event (plan-limit windows — the honest
        // signal on subscription plans; dollars are not shown). Codex reads
        // the same data from account/read.
        if (!supports("get_usage")) return false;
        return sendCommand({ type: "get_usage" }, "usage request not sent");
      case "goal": {
        // Codex's own `/goal [<objective>|clear|edit|pause|resume]`, on its
        // thread-goal RPCs. Claude's `/goal` is its own command and rides
        // its catalog to the CLI.
        if (!supports("set_goal")) return false;
        const rest = args.trim();
        if (arg === "clear") return sendCommand({ type: "clear_goal" }, "goal change not sent");
        if (arg === "pause") return sendCommand({ type: "pause_goal" }, "goal change not sent");
        if (arg === "resume") return sendCommand({ type: "resume_goal" }, "goal change not sent");
        if (arg === "edit" || rest === "") {
          if (goalLive(store.goal) && composerApi !== undefined) {
            // Codex's `/goal edit`: the objective back in the composer to
            // change. After the composer clears the handled slash.
            const text = `/goal ${store.goal.objective}`;
            void tick().then(() => composerApi?.nativeFill(text, "replace"));
            return true;
          }
          store.notice("Usage: /goal [<objective>|clear|edit|pause|resume]", "info");
          return true;
        }
        return sendCommand({ type: "set_goal", objective: rest }, "goal not sent");
      }
      case "compact":
        // Codex has no slash catalog; thread/compact/start is the native
        // path (the compaction turn's notice confirms completion). Claude's
        // own /compact rides its catalog — fall through to the CLI send.
        if (!supports("compact")) return false;
        if (!sendCommand({ type: "compact" }, "compact request not sent")) return false;
        return true;
      case "mcp":
        if (supports("get_mcp")) {
          if (!sendCommand({ type: "get_mcp" }, "MCP request not sent")) return false;
          store.mcpServers = null;
          menu = "mcp";
          return true;
        }
        return false;
      case "effort":
        if (!hasEffort) return false;
        if (arg.length > 0 && effortChoices.includes(arg)) {
          return pickEffort(arg);
        } else {
          menu = "effort";
        }
        return true;
      case "ultracode":
        if (!hasUltracode) return false;
        if (arg === "on" || arg === "off") {
          return setUltracode(arg === "on");
        } else {
          return toggleUltracode();
        }
      case "login":
        // /login in any chat is the in-app sign-in: the card at the
        // transcript's tail runs the CLI's own login under the daemon (the
        // `-p` / app-server processes can't run it themselves, and sent to
        // the model it is a billed prompt) and the chat relaunches in place
        // once the login lands. Claude's native /login still lives in its
        // terminal view (the pane-bar toggle) for anyone who prefers it.
        if (readOnly) return false;
        signInRequested = true;
        // Never a prompt to the model, even before the catalog answers.
        if (catalogAgent === null) void listAgents(true).catch(() => {});
        return true;
      default:
        return false;
    }
  }

  /** Turn dictation on — after the checks /voice makes in Claude Code: a
   *  login the speech service takes (on the daemon's host) and a microphone
   *  this window may use (its permission prompt comes now, not mid-word). */
  async function enableVoice() {
    const problem = await voiceProblem();
    if (problem !== null) {
      store.notice(problem, "error");
      return;
    }
    setSetting("chat.voice", true);
    const chord = keyHint("dictate");
    store.notice(`Voice dictation on — click the mic${chord ? ` or press ${chord}` : ""} to talk.`, "info");
  }

  /** Words dictation should favor: where this chat works, and who it's with. */
  const voiceTerms = $derived.by(() => {
    const ctx = linkContext();
    const base = (p: string | null | undefined) => (p ? basename(p) : "");
    return ["Chimaera", "Claude", "Codex", base(ctx.root), base(ctx.cwd)].filter(
      (t) => t.length > 0,
    );
  });

  function setUltracode(enabled: boolean): boolean {
    return sendCommand({ type: "set_ultracode", enabled }, "ultracode change not sent");
  }

  function toggleUltracode(): boolean {
    return setUltracode(!store.ultracode);
  }

  /** This chat's auto-compact, beside its context window: offered only
   *  where the agent can switch it per session and has said where it
   *  stands (Claude's flag layer; Codex has no switch). */
  const autoCompactShown = $derived(
    !readOnly && supports("set_auto_compact") && store.autoCompact !== null ? store.autoCompact : null,
  );
  function setAutoCompact(enabled: boolean): void {
    sendCommand({ type: "set_auto_compact", enabled }, "auto-compact change not sent");
  }

  /** Where this chat's relative references resolve: App's context for the
   *  session (live cwd, spawn cwd, workspace root — the terminal's answer
   *  too), else what the session row itself knows. */
  function linkContext(): LinkContext {
    return (
      chatLinkContext(session.id) ?? {
        cwd: session.cwd_current ?? session.cwd,
        spawnCwd: session.cwd,
        root: null,
        workspaceId: session.workspace_id ?? null,
      }
    );
  }

  /** Every path candidate in this chat (prose, code spans, links, user
   *  messages, tool locations) resolves through one batched, cached
   *  resolver: one request per base ladder per batch, the workspace id
   *  enabling the daemon's unique-basename / path-suffix fallbacks. */
  async function validateProse(candidates: string[]): Promise<ValidateAnswer> {
    const ctx = linkContext();
    const answer: Required<ValidateAnswer> = { valid: {}, ambiguous: {}, unchecked: [] };
    const groups = groupByBases(candidates, ctx);
    const results = await Promise.allSettled(
      groups.map((g) => fsValidate(g.candidates, g.bases[0], ctx.workspaceId, g.bases.slice(1))),
    );
    if (results.length > 0 && results.every((r) => r.status === "rejected")) {
      throw (results[0] as PromiseRejectedResult).reason;
    }
    results.forEach((r, i) => {
      if (r.status === "rejected") {
        answer.unchecked.push(...groups[i].candidates);
        return;
      }
      Object.assign(answer.valid, r.value.valid);
      Object.assign(answer.ambiguous, r.value.ambiguous);
      answer.unchecked.push(...r.value.unchecked);
    });
    return answer;
  }
  // The scope reads the session and workspace untracked: a template that
  // peeks must not re-render on every session update, only on answers.
  const prosePaths = new PathResolver(validateProse, {
    root: () => linkContext().root,
    scope: (c) => untrack(() => resolveScope(linkContext(), c)),
  });
  /** Files the chat shows as embed cards (prose `![](…)`, the turn
   *  gallery's shell-written files) resolve against the same directories,
   *  strictly: an embed names one file. */
  const proseEmbeds = new EmbedResolver(
    () => untrack(() => linkContext()),
    () => untrack(() => session.id),
  );
  /** What the transcript's path links and document chips preview on a
   *  rest (the document view's hover preview, over the transcript). */
  const hoverTargets = new HoverTargets();
  let chatEl = $state<HTMLElement | null>(null);
  let hoverPreviews: HoverPreviews | null = null;
  $effect(() => {
    const root = transcriptEl;
    const layer = chatEl;
    if (root === null || layer === null) return;
    const h = new HoverPreviews({
      root,
      layer: () => layer,
      docPath: () => "",
      mode: () => "reading",
      text: () => null,
      links: () => {
        const ctx = untrack(() => linkContext());
        return { wsRoot: ctx.root, workspaceId: ctx.workspaceId };
      },
      // Asked fresh, not through proseEmbeds (whose hits stand 30 s): a
      // preview shows the file as it is now, and the agent may just have
      // rewritten it. The chat's targets are absolute paths.
      ask: (ref) =>
        resolveTargets([ref.target], "/").then(
          (r) => r[ref.target] ?? null,
          () => null,
        ),
      theme: () => untrack(() => activeTheme().kind),
      fontSize: () => untrack(() => chatFontSize),
      targetOf: (el) => hoverTargets.targetOf(el),
      anchors: false,
      standalone: true,
    });
    hoverPreviews = h;
    return () => {
      h.destroy();
      if (hoverPreviews === h) hoverPreviews = null;
    };
  });
  // A hidden tab keeps its DOM: a preview must not outlive the view.
  $effect(() => {
    if (!visible) hoverPreviews?.hide();
  });

  // A turn end is when files the agent mentioned have come to exist: drop
  // the misses so the renderers holding them ask again.
  let wasRunning = false;
  $effect(() => {
    const running = store.running;
    if (wasRunning && !running) prosePaths.expireMisses();
    wasRunning = running;
  });

  /** Open a resolved path through the workbench opener (shared/openPath.ts):
   *  files at their line, Cmd/Ctrl-click in a split, dirs in the Finder. */
  function openProsePath(path: string, kind: PathKind, opts: OpenPathOptions = {}) {
    if (openPath(path, kind, opts)) return;
    if (onOpenPath !== undefined) onOpenPath(path, kind);
    else if (kind === "file") onOpenFile?.(path);
  }

  /** A path from structured data (a tool location, an artifact tile) that
   *  may be relative: resolve it against the session first. */
  function openLocation(path: string) {
    void resolveAndOpen(prosePaths, path, openProsePath, { at: { x: 0, y: 0 } });
  }

  /** The composer's palette: chimaera-native pickers first (they don't
   *  exist in the CLI's -p catalog), then the CLI's own commands. */
  const composerCommands = $derived.by((): ComposerCommand[] => {
    const native: ComposerCommand[] = [];
    native.push({ name: "rename", description: "rename this session — chimaera" });
    if (supports("set_model")) native.push({
      name: "model",
      description: `switch model — chimaera picker`,
      options: modelChoices.map((model) => ({
        value: model.id,
        label: model.label,
        description:
          "description" in model && typeof model.description === "string"
            ? model.description
            : model.id,
      })),
    });
    if (supports("set_mode") && store.modes.length > 0) {
      native.push({
        name: "mode",
        description: "permission mode — chimaera picker",
        options: store.modes.map((mode) => ({ value: mode.id, label: mode.label })),
      });
    }
    if (hasEffort) {
      native.push({
        name: "effort",
        description: `reasoning effort (${effortChoices.join("/")}) — chimaera picker`,
        options: effortChoices.map((choice) => ({ value: choice, label: choice })),
      });
    }
    if (hasUltracode) {
      native.push({
        name: "ultracode",
        description: "toggle ultracode (on/off) — session only",
        options: [
          { value: "on", label: "On" },
          { value: "off", label: "Off" },
        ],
      });
    }
    if (supports("get_usage")) native.push({ name: "usage", description: "plan usage limits — chimaera panel" });
    native.push({
      name: "voice",
      description: "voice dictation: show or hide the mic (on/off) — Claude's speech service",
      options: [
        { value: "on", label: "on", description: "the mic button dictates into the message" },
        { value: "off", label: "off", description: "hide the mic" },
      ],
    });
    if (agentKind === "claude" && store.remoteControlAvailable) {
      native.push({
        name: "remote-control",
        description: "take this session with you — Claude app / claude.ai/code",
      });
    }
    if (supports("get_mcp")) native.push({ name: "mcp", description: "MCP servers — chimaera panel" });
    if (!readOnly) {
      native.push({ name: "login", description: `sign in to ${agentName} — in the app` });
    }
    if (supports("compact")) {
      native.push({ name: "compact", description: "compact conversation context" });
    }
    if (supports("set_goal")) {
      native.push({
        name: "goal",
        description: "set a goal Codex keeps working toward (clear, edit, pause, resume)",
      });
    }
    const nativeNames = new Set(native.map((n) => n.name.toLowerCase()));
    return [
      ...native,
      ...store.slashCommands.filter((c) => !nativeNames.has(c.name.toLowerCase())),
    ];
  });

  // --- checkpoint rewind ------------------------------------------------------
  // Claude: click "rewind" on a user message → dry-run report (rewind_files) →
  // confirm dialog → restore files → optionally fork the conversation there.
  // Codex: no file restore exists — the dialog is a plain confirmation and the
  // rewind is conversation-only (the daemon rolls the thread back in place).
  // The intent flag keeps replayed RewindResult events from reopening UI.
  const conversationOnlyRewind = agentKind !== "claude";
  let rewindIntent = $state<null | {
    id: string;
    preceding: string | null;
    fork: boolean;
    stage: "dry" | "confirm" | "applying";
    fromReply?: boolean;
    compacted?: boolean;
  }>(null);
  const rewindReport = $derived(
    rewindIntent !== null && store.rewind?.userMessageId === rewindIntent.id
      ? store.rewind
      : null,
  );

  function askRewind(checkpoint: CheckpointRef, fromReply = false) {
    store.rewind = null;
    if (conversationOnlyRewind) {
      rewindIntent = { id: checkpoint.id, preceding: checkpoint.preceding, fork: true, stage: "confirm", fromReply };
    } else {
      // Claude resumes only what follows its latest compaction: a checkpoint
      // from before one can still restore files, not the conversation.
      const compacted = checkpoint.seq !== undefined && checkpoint.seq < store.lastCompactionSeq;
      rewindIntent = {
        id: checkpoint.id,
        preceding: checkpoint.preceding,
        fork: false,
        stage: "dry",
        fromReply,
        compacted,
      };
      if (
        !sendCommand(
          { type: "rewind", user_message_id: checkpoint.id, dry_run: true },
          "rewind check not sent",
        )
      ) {
        // Do not leave the dialog forever in its loading state. The user can
        // retry the rewind button once the socket is ready.
        rewindIntent = null;
      }
    }
  }

  function confirmRewind(fork: boolean) {
    if (rewindIntent === null) return;
    if (conversationOnlyRewind) {
      const preceding = rewindIntent.preceding;
      if (preceding === null) {
        rewindIntent = null;
        return;
      }
      rewindIntent = { ...rewindIntent, stage: "applying" };
      void rewindSession(session.id, preceding)
        .then(() => {
          rewindIntent = null;
        })
        .catch((e: unknown) => {
          rewindIntent = null;
          store.notice(`rewind failed: ${String(e)}`, "error");
      });
      return;
    }
    const intent = rewindIntent;
    if (
      !sendCommand(
        { type: "rewind", user_message_id: intent.id, dry_run: false },
        "rewind request not sent",
      )
    ) {
      return;
    }
    rewindIntent = { ...intent, fork, stage: "applying" };
    store.rewind = null;
  }

  // The apply answer arrived: finish (and fork the conversation if asked).
  $effect(() => {
    const intent = rewindIntent;
    const report = rewindReport;
    if (intent === null || report === null || intent.stage !== "applying") return;
    rewindIntent = null;
    if (!report.applied) {
      store.notice(report.error ?? "rewind failed", "error");
      return;
    }
    if (intent.fork && intent.preceding !== null) {
      void rewindSession(session.id, intent.preceding).catch((e: unknown) => {
        store.notice(`fork failed: ${String(e)}`, "error");
      });
    } else {
      store.notice("files restored to checkpoint", "info");
    }
  });

  function pickModel(id: string): boolean {
    if (store.pendingModel !== null) return false;
    if (!sendCommand({ type: "set_model", model_id: id }, "model change not sent")) return false;
    store.markModelPending(id);
    menu = null;
    return true;
  }

  /** Remote Control on/off. The bare name sent is this session's DISPLAY
   *  name (what the rail shows — `session.name` is the agent kind for chat
   *  rows); the driver spells the claude.ai row `chimaera · <name>`. */
  function setRemoteControl(enabled: boolean): boolean {
    return sendCommand(
      {
        type: "set_remote_control",
        enabled,
        ...(enabled ? { name: displayName(session) } : {}),
      },
      "remote control request not sent",
    );
  }

  let pendingBypassMode = $state<string | null>(null);

  function applyMode(id: string): boolean {
    if (store.pendingModel !== null) return false;
    if (!sendCommand({ type: "set_mode", mode_id: id }, "mode change not sent")) return false;
    menu = null;
    return true;
  }

  function pickMode(id: string): boolean {
    if (store.pendingModel !== null) return false;
    if (mastermindNeedsMcp && isNoPromptMode(id)) return false;
    if (isNoPromptMode(id) && store.currentMode !== id && !hasConfirmedNoPrompt(agentKind)) {
      menu = null;
      pendingBypassMode = id;
      return true;
    }
    return applyMode(id);
  }

  function confirmBypassMode() {
    const id = pendingBypassMode;
    pendingBypassMode = null;
    if (!id) return;
    markConfirmedNoPrompt(agentKind);
    applyMode(id);
  }

  /** Shift+Tab from the composer advances to the next permission mode, wrapping
   *  round — skipping no-prompt modes so cycling never drops permission checks
   *  by accident. When already in Full access, Shift+Tab steps back out. */
  function cycleMode() {
    const next = nextCycledMode(store.modes, store.currentMode);
    if (next !== null) applyMode(next);
  }

  function pickEffort(id: string): boolean {
    if (store.pendingModel !== null) return false;
    if (!sendCommand({ type: "set_effort", effort_id: id }, "effort change not sent")) return false;
    menu = null;
    return true;
  }

  const EFFORT_HINT: Record<string, string> = {
    claude: "reasoning effort — applies immediately, this session only",
    codex: "reasoning effort — saved to this thread for the next message",
  };

  /** Extended-thinking toggle (claude). ON by default — chimaera's chat is a
   *  workbench for real coding work, where the reasoning pass earns its keep;
   *  Chat options shows an explicit on/off beside the toggle. The preference lives in
   *  the pooled store, not here, so a tab remount keeps it. */
  const hasThinking = $derived(supports("set_thinking"));
  /** Effective thinking state: the user's explicit choice, or ON by default
   *  (the reasoning pass earns its keep in a coding workbench). `null` in the
   *  store means "unchosen" — so a toggle-off (a real `false`) is never
   *  mistaken for the default and re-forced on. */
  const thinkingOn = $derived(store.thinkingEnabled ?? true);
  function toggleThinking() {
    const next = !thinkingOn;
    store.setThinking(next);
    if (!sendCommand({ type: "set_thinking", enabled: next }, "thinking change not sent")) {
      // Keep the user's preference, but mark it unsynchronized so the push
      // effect retries it once the next connection has caught up.
      store.markThinkingPending();
    }
  }
  // Push the effective preference to the live driver, once per driver process.
  // It pushes whatever the user's effective choice IS (never forces a value),
  // so it can't override a toggle-off; `thinkingPushed` is reset on each `init`
  // (a fresh process defaults thinking OFF) so a respawn/resume/view-toggle
  // re-syncs, and is marked only once the send actually leaves so an
  // undelivered push retries instead of stranding the chip out of sync.
  $effect(() => {
    // Only once replay reaches the head: a fork's copied history carries the
    // source agent's controls, and pushing on them mid-replay reached an
    // agent without the switch as "does not support that chat control".
    if (!hasThinking || !store.caughtUp || store.thinkingPushed) return;
    if (socket.send({ type: "set_thinking", enabled: thinkingOn })) {
      store.markThinkingPushed();
    }
  });

  const modeLabel = $derived(
    store.modes.find((m) => m.id === store.currentMode)?.label ?? store.currentMode,
  );
  /** A subagent's model as the picker would label it; an id the catalog
   *  does not list stays intact, in the agent's own words. */
  const modelName = (id: string): string => modelChoice(modelChoices, id)?.label ?? id;
  /** Unlisted IDs stay intact: namespaces and punctuation can identify a provider. */
  const modelLabel = $derived.by(() => {
    if (store.pendingModel !== null) {
      const pending = modelChoices.find((m) => m.id === store.pendingModel);
      return `${pending?.label ?? store.pendingModel} · applying…`;
    }
    if (currentModel !== undefined) return currentModel.label;
    const m = store.model;
    if (m === null) {
      // Catalog order is not the user's configured model. In particular a
      // failed handshake must never claim the first curated model is active.
      return store.initialized ? "agent default" : null;
    }
    const choice = modelChoices.find((c) => c.id === m);
    if (choice !== undefined) return choice.label;
    return m;
  });

  /** Live status line under the transcript: what the agent is doing NOW —
   *  the agent's own phrase when it offers one (claude `task_summary`,
   *  "Counting files"), else the phase: starting → thinking / writing /
   *  running tools → working (between steps). */
  const agentBusy = $derived(store.running || store.compacting);
  /** The usage popover's Compact: the same path as typing `/compact` (Codex's
   *  native command, else the agent's own slash command — Claude's, or one an
   *  ACP agent lists, such as `agy acp`'s), offered while idle;
   *  `DISABLE_COMPACT` switches /compact off along with auto-compact. */
  const canCompact = $derived(
    !readOnly &&
      !agentBusy &&
      store.contextPct !== null &&
      (agentKind === "claude" ||
        supports("compact") ||
        store.slashCommands.some((c) => c.name === "compact")) &&
      store.autoCompactDisabledBy !== "DISABLE_COMPACT",
  );
  function compactNow(): void {
    menu = null;
    if (!onSlash("compact")) onSubmit("/compact", []);
  }
  function openAgentSettings(): void {
    menu = null;
    openSettingsAt("Agents");
  }

  /** The account's limits from Agent settings' live read, for an agent whose
   *  chat stream reports none (Antigravity). Asked while the chat shows and
   *  idles — again after each turn — and the daemon answers from its minute
   *  cache. */
  let accountUsage = $state<AgentUsage | null>(null);
  let accountUsageReading = false;
  $effect(() => {
    if (!visible || !$pageVisible || readOnly || agentBusy) return;
    if (store.rateLimit !== null || !ACCOUNT_USAGE_IN_CHAT.has(agentKind)) return;
    untrack(() => {
      if (accountUsageReading) return;
      accountUsageReading = true;
      getAgentUsage(agentKind)
        .then((read) => {
          if (read.error === null) accountUsage = read;
        })
        .catch(() => {})
        .finally(() => {
          accountUsageReading = false;
        });
    });
  });

  const activityLabel = $derived.by(() => {
    if (store.compacting) return "Compacting context";
    if (store.activityLine !== null) return store.activityLine;
    const a = store.activity;
    if (a === null) return "Working";
    switch (a.kind) {
      case "thinking":
        return "Thinking";
      case "writing":
        return "Writing";
      case "tool":
        return "Running tools";
      default:
        return a.detail === "starting" ? "Starting" : "Working";
    }
  });
  /** The exact phase detail for the tooltip (a tool title, a thinking-token
   *  estimate) — the line itself stays short. */
  const activityDetail = $derived.by(() => {
    const a = store.activity;
    if (a === null || a.detail === "" || a.detail === "starting") return undefined;
    return a.kind === "thinking" ? `thinking · ${a.detail}` : a.detail;
  });
  /** Output tokens generated this turn ("12.3k tokens", "2.3M tokens" —
   *  the drivers' `fmt_tokens` spelling); hidden until the agent reports any. */
  const turnTokensLabel = $derived.by(() => {
    const n = store.turnTokens;
    return n > 0 ? `${formatTokenCount(n)} tokens` : null;
  });
  /** Work running beside the turn: live subagents plus the background set
   *  (commands, monitors, backgrounded agents; housekeeping excluded). A
   *  backgrounded agent's launch row completed at launch, so it is counted
   *  once — by the set. */
  const runningTasks = $derived.by(() => {
    // A foreground agent moved to the background (Ctrl-B) is still its live
    // row AND now an agent lane — count it once.
    const rows = new Set(store.activeAgents.map((a) => agentRowName(a.title)));
    const lanes = store.backgroundTasks.filter(
      (t) => !t.ambient && !(backgroundKind(t) === "agent" && rows.has(t.description)),
    );
    return store.activeAgents.length + lanes.length;
  });

  // Elapsed-turn timer: a quiet counter that surfaces once a turn passes 5s and
  // ticks on the workbench's shared 1 Hz clock. The START is held in the chat
  // pool (per session, epoch ms), so switching away mid-turn and back keeps
  // counting from the real turn start instead of resetting — and a client
  // clock never leaks into replay. The clock runs for this view only while
  // the turn runs and the view is shown: a retained background chat keeps its
  // transcript DOM, but a counter the user cannot see must not wake the main
  // thread every second (re-entering re-reads the time before painting).
  let turnStart = $state<number | null>(null);
  $effect(() => {
    turnStart = chatTurnStart(chatId, agentBusy, Date.now());
  });
  const turnClock = liveClock(() => turnStart !== null && visible);
  const turnElapsedMs = $derived(turnStart === null ? 0 : Math.max(0, turnClock.ms - turnStart));
  /** Upward elapsed for the live status row (shared ladder: "7s", "1m 04s",
   *  "1h 02m 03s") — how long the running turn has been going, from its
   *  first second. */
  const turnElapsedLabel = $derived.by(() => {
    const total = Math.floor(turnElapsedMs / 1000);
    if (total < 1) return null;
    return formatElapsedSeconds(total);
  });
  /** A completed turn's duration for the turn-end badge. Sub-minute keeps one
   *  decimal ("2.4s"); a minute or more switches to the shared ladder so a
   *  long turn never renders as a raw "2664.6s". */
  function formatDurationMs(ms: number): string {
    const totalSec = ms / 1000;
    if (totalSec < 60) return `${totalSec.toFixed(1)}s`;
    return formatElapsedSeconds(Math.floor(totalSec));
  }

  /** A turn nobody typed, said by what started it. */
  function wakeLabel(block: Extract<ChatBlock, { kind: "wake" }>): string {
    const label = block.label;
    switch (block.cause) {
      case "monitor":
        return `Woke on a monitor event${label !== null ? ` · “${label}”` : ""}`;
      case "background":
        return "Woke on background work";
      case "wakeup":
        return `Woke up${label !== null ? ` · ${label}` : ""}`;
      case "job":
        return `Woke on schedule${label !== null ? ` · “${label}”` : ""}`;
      case "goal":
        return "Continuing toward the goal";
      default:
        return "Resumed on its own";
    }
  }

  type ActiveAgent = Extract<ChatBlock, { kind: "tool" }>;

  /** Live auxiliary surfaces are deliberately distinct from transcript rows.
   *  While visible they keep the reducer's proxies, so progress updates land
   *  immediately. On a retained hidden tab they become one plain snapshot:
   *  no hidden plan-row, task-dot, permission, or queued-message churn, while
   *  the keyed components stay mounted and keep local open/input state. */
  // Maintained incrementally by the reducer (audit B2): the old derived here
  // re-filtered EVERY block through its Svelte proxy on each structural/tool
  // event — O(blocks) per event just to keep a usually-empty tray current.
  const liveActiveAgents = $derived(store.activeAgents);
  let pinnedAgents = $state.raw<ActiveAgent[]>([]);
  let pinnedBackgroundTasks = $state.raw<BackgroundTask[]>([]);
  let pinnedPlan = $state.raw<PlanEntry[]>([]);
  let pinnedPlanTouched = $state(false);
  let pinnedPermissions = $state.raw<PendingPermission[]>([]);
  let pinnedQuestions = $state.raw<PendingQuestion[]>([]);
  let pinnedElicitations = $state.raw<PendingElicitation[]>([]);
  let pinnedSends = $state.raw<PendingSend[]>([]);
  let pinnedWakeup = $state.raw<ScheduledWakeup | null>(null);
  let pinnedJobs = $state.raw<ScheduledJob[]>([]);
  let pinnedGoal = $state.raw<GoalInfo | null>(null);
  let pinnedOpen = $state.raw<OpenItem[]>([]);
  $effect(() => {
    if (!visible) {
      untrack(() => {
        pinnedOpen = $state.snapshot(store.openItems);
        pinnedWakeup = $state.snapshot(store.wakeup);
        pinnedJobs = $state.snapshot(store.jobs);
        pinnedGoal = $state.snapshot(store.goal);
        pinnedAgents = $state.snapshot(liveActiveAgents);
        pinnedBackgroundTasks = $state.snapshot(store.backgroundTasks);
        pinnedPlan = $state.snapshot(store.plan);
        pinnedPlanTouched = store.planTouched;
        pinnedPermissions = $state.snapshot(store.pending);
        pinnedQuestions = $state.snapshot(store.questions);
        pinnedElicitations = $state.snapshot(store.elicitations);
        pinnedSends = $state.snapshot(store.pendingSends);
      });
      return;
    }
    pinnedAgents = liveActiveAgents;
    pinnedBackgroundTasks = store.backgroundTasks;
    pinnedPlan = store.plan;
    pinnedPlanTouched = store.planTouched;
    pinnedPermissions = store.pending;
    pinnedQuestions = store.questions;
    pinnedElicitations = store.elicitations;
    pinnedSends = store.pendingSends;
    pinnedWakeup = store.wakeup;
    pinnedJobs = store.jobs;
    pinnedGoal = store.goal;
    pinnedOpen = store.openItems;
  });
  /** What resumes this agent on its own — nothing does in a dead process. */
  const aheadGoal = $derived(store.exited === null && goalLive(pinnedGoal) ? pinnedGoal : null);
  const aheadWakeup = $derived(store.exited === null ? pinnedWakeup : null);
  const aheadJobs = $derived(store.exited === null ? pinnedJobs : []);
  const aheadScheduled = $derived.by(() => {
    let at: number | null = aheadWakeup?.atMs ?? null;
    let from = aheadWakeup?.scheduledAtMs ?? 0;
    for (const job of aheadJobs) {
      if (job.nextAtMs !== null && (at === null || job.nextAtMs < at)) {
        at = job.nextAtMs;
        from = job.nextAtMs - jobPeriodMs(job.cron);
      }
    }
    return { count: (aheadWakeup !== null ? 1 : 0) + aheadJobs.length, at, from };
  });
  /** The agent's open items: none in a dead chat. */
  const openShown = $derived(store.exited === null ? pinnedOpen : []);
  /** Each item's first and latest transcript line, re-read only when such
   *  lines are added or trimmed (not on every chunk). */
  const openMarkers = $derived.by(() => {
    void store.openMarkerVersion;
    void store.trimmedCount;
    const items = openShown;
    return untrack(() => openMarkerUids(store.blocks, items));
  });
  const openReveal = openItemReveal({
    sessionId: () => (readOnly ? null : session.id),
    shown: () => visible && transcriptEl !== null,
    hydrating: () => store.hydrating || !restored,
    markers: () => openMarkers,
    trimmed: () => store.trimmedCount > 0,
    // Raised (or, for "latest", changed) by the turn still running: no
    // block yet, so the live end.
    pending: (id, which) => {
      const item = openShown.find((i) => i.id === id);
      return item !== undefined && inRunningTurn(item, which);
    },
    toEnd: scrollToBottom,
    reveal: revealFindMessage,
    center: centerInTranscript,
    notice: (text) => store.notice(text, "info"),
  });
  /** Why a link into the transcript cannot go: its turn's block was
   *  trimmed, or never written here (raised before this journal). While
   *  the turn that raised it runs, the link goes to the live end. */
  function inRunningTurn(item: OpenItem, which: "first" | "latest"): boolean {
    const since = store.turnStartMs;
    return since > 0 && (which === "first" ? item.raisedMs : item.updatedMs) >= since - 1_000;
  }
  function openJumpReason(item: OpenItem, which: "first" | "latest"): string | null {
    if (openMarkers.get(item.id)?.[which] !== undefined || inRunningTurn(item, which)) return null;
    return store.trimmedCount > 0 ? TRIMMED_REASON : "Raised before this chat's history here.";
  }
  /** A turn-end block's Reply: what the item is NOW — still open (its
   *  current pick), or settled with a decision (what the agent went with).
   *  One the agent dropped has no Reply (`turnItemReplyable`). */
  // The same item, not just the same id: an id the agent reused for a new
  // question (a new raise stamp) is a different item, and this block's
  // item is gone.
  // A record without a raise stamp is matched by its question instead.
  const sameItem = (a: { id: string; raisedMs: number; question: string }, b: { id: string; raisedMs: number; question: string }) =>
    a.id === b.id && (a.raisedMs > 0 && b.raisedMs > 0 ? a.raisedMs === b.raisedMs : a.question === b.question);
  function turnItemNow(item: OpenItem): { question: string; pick: string; settled?: "decided" } | null {
    const current = store.openItems.find((i) => sameItem(i, item));
    if (current !== undefined) return current;
    const settled = store.openSettled.get(item.id);
    return settled !== undefined && sameItem(settled, item)
      ? { question: settled.question, pick: settled.pick, settled: "decided" }
      : null;
  }
  /** Reply to every item of a turn-end block that can still be answered,
   *  each as it is now, in the block's order. */
  function replyToTurnItems(items: OpenItem[]): void {
    replyToOpen(items.map(turnItemNow).filter((i) => i !== null));
  }
  function turnItemReplyable(item: OpenItem): boolean {
    const settled = store.openSettled.get(item.id);
    return store.openItems.some((i) => sameItem(i, item)) || (settled !== undefined && sameItem(settled, item));
  }
  /** "N more still open from earlier" opens the pinned Open card. */
  let openShowRequest = $state(0);
  /** Reply to open items: each item's tag on a new line of this view's
   *  draft, the caret after the first (`replyTags.ts`). */
  function replyToOpen(items: { question: string; pick: string; settled?: "decided" | "dropped" }[]) {
    insertReplyTags(session.id, items.map(openItemTag), { view: quoteOwner });
  }
  /** Live while visible: it has to flip in the same render as `agentBusy`
   *  (both change at `turn_started`), or a retiring card unfolds for a frame
   *  and its outro freezes it that way. The snapshot while hidden. */
  const planTouched = $derived(visible ? store.planTouched : pinnedPlanTouched);
  const showPlan = $derived(planShows(pinnedPlan, planTouched));
  /** Kinds of work pinned above the composer at once. Three or more fold
   *  into one strip; it unfolds only when one kind is left, so the stack
   *  doesn't flip back and forth as subagents come and go. */
  const pinnedWork = $derived(workParts({
    goal: aheadGoal !== null,
    plan: showPlan,
    open: openShown.length > 0,
    agents: pinnedAgents.length > 0,
    background: pinnedBackgroundTasks.length > 0,
    schedule: aheadScheduled.count > 0,
  }));
  let workFolded = $state(false);
  $effect(() => {
    const parts = pinnedWork;
    untrack(() => {
      workFolded = foldWork(parts, workFolded);
    });
  });
  /** Claude stops a loop only when asked (its own `/loop` says so); the
   *  message shows in the transcript like any other. */
  const canAskClaude = $derived(!readOnly && agentKind === "claude" && store.exited === null);
  function askAgent(text: string) {
    if (!sendMessage(text, [], false)) store.notice("message not sent — reconnecting", "error");
  }
  const stopLoop = $derived(canAskClaude ? () => askAgent("Stop the loop.") : undefined);
  /** Antigravity stops everything it scheduled when it is stopped, free of a
   *  turn: right for the only job of an idle chat. Otherwise it is asked, by
   *  the job's prompt (its own task id never reaches the chat). */
  const canCancelAgy = $derived(!readOnly && agentKind === "agy" && store.exited === null);
  const agyStopsJob = $derived(canCancelAgy && !agentBusy && store.jobs.length === 1);
  function cancelAgyJob(id: string) {
    if (agyStopsJob) {
      sendCommand({ type: "interrupt" }, "stop not sent");
      return;
    }
    const job = store.jobs.find((j) => j.id === id);
    if (job) askAgent(`Cancel the scheduled task "${job.prompt}" (${job.schedule}).`);
  }
  const cancelJob = $derived(
    canAskClaude
      ? (id: string) => askAgent(`Cancel scheduled job ${id}.`)
      : canCancelAgy
        ? cancelAgyJob
        : undefined,
  );
  const goalPause = $derived(
    !readOnly && supports("pause_goal") ? () => sendCommand({ type: "pause_goal" }, "goal change not sent") : undefined,
  );
  const goalResume = $derived(
    !readOnly && supports("resume_goal") ? () => sendCommand({ type: "resume_goal" }, "goal change not sent") : undefined,
  );
  /** Claude's goal is a Stop hook: while its turn runs, the turn cannot end
   *  until the goal is met, so a queued `/goal clear` would never be read.
   *  Stop the turn first (the goal survives an interrupt), then clear it. */
  let clearGoalAfterStop = $state(false);
  function clearClaudeGoalNow() {
    if (!store.running) {
      askAgent("/goal clear");
      return;
    }
    // An interrupt drops what is queued behind it: send once the turn ends.
    if (sendCommand({ type: "interrupt" }, "stop not sent")) clearGoalAfterStop = true;
  }
  /** The interrupt is a Stop, so it asks first like one. */
  function clearClaudeGoal(via: "key" | "pointer" = "pointer") {
    press("goal", via, clearClaudeGoalNow);
  }
  $effect(() => {
    if (clearGoalAfterStop && !store.running) {
      untrack(() => {
        clearGoalAfterStop = false;
        askAgent("/goal clear");
      });
    }
  });
  /** Claude's Clear goal is a Stop while the turn runs (codex's own
   *  `clear_goal` lets the turn finish). */
  const goalClearStops = $derived(!readOnly && !supports("clear_goal") && canAskClaude);
  const goalClear = $derived(
    readOnly
      ? undefined
      : supports("clear_goal")
        ? (_via: "key" | "pointer") => sendCommand({ type: "clear_goal" }, "goal change not sent")
        : canAskClaude
          ? clearClaudeGoal
          : undefined,
  );
  /** Another agent's message waiting on the user to wake this one (rare,
   *  and read from the workspace's comms store, so it is not frozen with
   *  the pinned cards while hidden). */
  const wakeRequest = $derived(readOnly ? null : wakeRequestFor(session.id));
  const wakeFailure = $derived(
    readOnly ? null : (commsStore.wakeFailures.find((f) => f.request.to_sid === session.id) ?? null),
  );

  const jumpLabel = $derived(
    followedVersion !== store.transcriptVersion
      ? "jump to newest — new activity"
      : pinnedPermissions.length > 0
        ? "jump to newest — permission needed"
        : "jump to newest",
  );

  /** Render list for the bounded page: consecutive tool blocks coalesce into
   *  one ToolGroup, a settled run of activity rows folds above whatever row
   *  followed it, and a settled run of finished-work lines folds on its
   *  own (activityFold.ts). Visible tail rows are live proxies;
   *  hidden/history rows are inert snapshots. Every item carries its absolute
   *  source index for scroll anchoring and boundary-sensitive actions. */
  type RowItem =
    | {
        t: "group";
        key: string;
        index: number;
        endIndex: number;
        tools: Extract<ChatBlock, { kind: "tool" }>[];
        /** The turn's later calls, where a retry clears this group's failure. */
        tail: TurnTail;
      }
    | { t: "single"; key: string; index: number; block: ChatBlock };
  /** The rows an activity fold absorbs. Finished-work lines never join it:
   *  they are results (and a woken turn's only stated cause), so they settle
   *  the run above them the way a reply does, and fold only among themselves
   *  (`finished-fold`). */
  type ActivityRow =
    | Extract<RowItem, { t: "group" }>
    | { t: "single"; key: string; index: number; block: Extract<ChatBlock, { kind: "thought" }> };
  type RenderItem =
    | RowItem
    | {
        t: "fold";
        key: string;
        index: number;
        endIndex: number;
        uid: number;
        items: ActivityRow[];
        tools: Extract<ChatBlock, { kind: "tool" }>[];
        tail: TurnTail | undefined;
        thoughts: number;
      }
    | {
        /** A compact structured activity run (live or settled). */
        t: "compact";
        key: string;
        index: number;
        endIndex: number;
        uid: number;
        steps: CompactStep[];
        toolBlocks: Map<string, Extract<ChatBlock, { kind: "tool" }>>;
        tail: TurnTail | undefined;
        trailing: boolean;
      }
    | {
        /** A settled run of finished-work lines (activityFold.ts). */
        t: "finished-fold";
        key: string;
        index: number;
        endIndex: number;
        uid: number;
        items: FinishedItem[];
      };
  type FinishedItem = { t: "single"; key: string; index: number; block: Extract<ChatBlock, { kind: "finished" }> };
  const isFinishedItem = (item: RowItem): item is FinishedItem =>
    item.t === "single" && item.block.kind === "finished";
  const isActivityRow = (item: RowItem): item is ActivityRow =>
    item.t === "group" || item.block.kind === "thought";
  const renderItems = $derived.by((): RenderItem[] => {
    const items: RowItem[] = [];
    let group: Extract<RowItem, { t: "group" }> | null = null;
    // One shared array per turn; each group reads it from its own end on.
    let turnTools: Extract<ChatBlock, { kind: "tool" }>[] = [];
    renderBlocks.forEach((block, i) => {
      const originalIndex = renderStart + i;
      // A message the agent read mid-turn joined that turn: a retry after it
      // still clears a failure before it.
      if (
        ((block.kind === "user" || (block.kind === "agent_message" && block.via === "send")) &&
          block.midTurn !== true) ||
        block.kind === "wake" ||
        block.kind === "turn_end"
      )
        turnTools = [];
      // Every user block in `blocks` is delivered — queued/undelivered sends
      // live in the pending transcript tail (`store.pendingSends`), never
      // here — so they all render inline in transcript order.
      if (block.kind === "tool") {
        if (group === null) {
          group = {
            t: "group",
            key: `g-${block.id}`,
            index: originalIndex,
            endIndex: originalIndex,
            tools: [],
            tail: { tools: turnTools, from: 0 },
          };
          items.push(group);
        }
        group.tools.push(block);
        turnTools.push(block);
        group.tail.from = turnTools.length;
        group.endIndex = originalIndex;
      } else {
        group = null;
        // Keyed by the store's stable uid, never the array index: at cap every
        // append front-splices the array, and index keys would remount the
        // whole window (a full marked+KaTeX+DOMPurify pass per row) on the
        // next range write.
        items.push({ t: "single", key: `b-${block.uid}`, index: originalIndex, block });
      }
    });
    // Finished-work lines never join an activity fold, but a long settled
    // run of them folds on its own. The two kinds of run never overlap.
    const finishedSpans = foldSpans(items, isFinishedItem, FINISHED_FOLD_MIN);
    if (compactActivity) {
      const compactSpans = compactActivitySpans(items, isActivityRow);
      if (compactSpans.length === 0 && finishedSpans.length === 0) return items;
      const finishedAt = new Set(finishedSpans.map(([start]) => start));
      const compactByStart = new Map(compactSpans.map((s) => [s.start, s]));
      const allSpans: [number, number][] = [
        ...compactSpans.map((s): [number, number] => [s.start, s.end]),
        ...finishedSpans,
      ].sort((a, b) => a[0] - b[0]);
      const folded: RenderItem[] = [];
      let at = 0;
      for (const [start, end] of allSpans) {
        folded.push(...items.slice(at, start));
        if (finishedAt.has(start)) {
          const run = items.slice(start, end).filter(isFinishedItem);
          folded.push({
            t: "finished-fold",
            key: `ff-${items[end].key}`,
            index: run[0].index,
            endIndex: run[run.length - 1].index,
            uid: run[0].block.uid,
            items: run,
          });
          at = end;
          continue;
        }
        const span = compactByStart.get(start)!;
        const run = items.slice(start, end).filter(isActivityRow);
        const first = run[0];
        const last = run[run.length - 1];
        const firstUid = first.t === "group" ? first.tools[0].uid : first.block.uid;
        const steps: CompactStep[] = [];
        const toolBlocks = new Map<string, Extract<ChatBlock, { kind: "tool" }>>();
        for (const row of run) {
          if (row.t === "single") {
            steps.push({
              kind: "thought",
              uid: row.block.uid,
              text: row.block.text,
              startedAtMs: row.block.startedAtMs,
              endedAtMs: row.block.endedAtMs,
            });
          } else {
            for (const tool of row.tools) {
              steps.push({ kind: "tool", uid: tool.uid, tool });
              toolBlocks.set(tool.id, tool);
            }
          }
        }
        // Key by the run's first block uid so live → settled transitions stay
        // one component instance (preserving open state). If a very long run's
        // true start scrolled past the 192-block window (`start === 0 && renderStart > 0`),
        // anchor to the closer (or `"c-tail"`) so advancing `renderStart` never
        // remounts the block on every new step.
        const clippedStart = start === 0 && renderStart > 0;
        const key = clippedStart
          ? span.trailing
            ? "c-tail"
            : `c-end-${items[end].key}`
          : `c-${firstUid}`;
        folded.push({
          t: "compact",
          key,
          index: first.index,
          endIndex: last.t === "group" ? last.endIndex : last.index,
          uid: firstUid,
          steps,
          toolBlocks,
          tail: run.reduce<TurnTail | undefined>((tail, item) => (item.t === "group" ? item.tail : tail), undefined),
          trailing: span.trailing,
        });
        at = end;
      }
      folded.push(...items.slice(at));
      return folded;
    }
    // Detailed mode: whatever follows a run settles it — a reply, a finished
    // line, a permission decision, a message sent mid-turn. Only the trailing
    // run is live work.
    const spans = foldSpans(items, isActivityRow).filter(([, end]) => {
      // A row can land while the run's last calls still run: a permission
      // decision (as its command starts), a message read mid-turn, a peer's
      // note. The run stays open until those calls end, so nothing hides
      // work in progress. Any call of the group counts — in a parallel
      // batch the approved one is often not the last. A reply or a finished
      // line settles the run regardless: what outlives those is background
      // work, which the fold's live dot shows.
      const closer = items[end];
      const last = items[end - 1];
      const settles =
        closer.t !== "single" || closer.block.kind === "message" || closer.block.kind === "finished";
      return settles || !(last.t === "group" && last.tools.some(isLive));
    });
    if (spans.length === 0 && finishedSpans.length === 0) return items;
    const finishedAt = new Set(finishedSpans.map(([start]) => start));
    const allSpans = [...spans, ...finishedSpans].sort((a, b) => a[0] - b[0]);
    const folded: RenderItem[] = [];
    let at = 0;
    for (const [start, end] of allSpans) {
      folded.push(...items.slice(at, start));
      if (finishedAt.has(start)) {
        const run = items.slice(start, end).filter(isFinishedItem);
        folded.push({
          t: "finished-fold",
          key: `ff-${items[end].key}`,
          index: run[0].index,
          endIndex: run[run.length - 1].index,
          uid: run[0].block.uid,
          items: run,
        });
        at = end;
        continue;
      }
      // Every row in a span is an activity row; the filter only narrows.
      const run = items.slice(start, end).filter(isActivityRow);
      const first = run[0];
      const last = run[run.length - 1];
      const fold: Extract<RenderItem, { t: "fold" }> = {
        t: "fold",
        // Keyed by the row that settled it: the run's own first row can
        // change under a page trim or a history prepend, the closer cannot.
        key: `f-${items[end].key}`,
        index: first.index,
        endIndex: last.t === "group" ? last.endIndex : last.index,
        uid: first.t === "group" ? first.tools[0].uid : first.block.uid,
        items: run,
        tools: run.flatMap((item) => (item.t === "group" ? item.tools : [])),
        tail: run.reduce<TurnTail | undefined>((tail, item) => (item.t === "group" ? item.tail : tail), undefined),
        thoughts: run.filter((item) => item.t === "single").length,
      };
      folded.push(fold);
      at = end;
    }
    folded.push(...items.slice(at));
    return folded;
  });

  // Keep local captions beside the work they prompted. Folds may absorb a
  // block, so place each line before the next visible row or at the live tail.
  const voiceRows = $derived.by(() => {
    if (!voiceExchange?.lines.length) return null;
    const rows = new Map<number, Caption[]>();
    let i = 0;
    for (const line of voiceExchange.lines) {
      const at = line.before - store.trimmedCount;
      if (at < renderStart || at > renderEnd) continue;
      while (i < renderItems.length && renderItems[i].index < at) i++;
      if (i === renderItems.length && renderEnd < store.blocks.length) continue;
      const key = renderItems[i]?.index ?? -1;
      const list = rows.get(key) ?? [];
      list.push(line);
      rows.set(key, list);
    }
    return rows;
  });
  /** The newest rows are on screen: the window holds the live tail and the
   *  reader is at the bottom. */
  const tailInView = $derived(atBottom && renderEnd >= store.blocks.length);
  /** A running call's line is mounted in the open trailing run (not folded,
   *  not scrolled away), so it already says what is running. */
  const liveToolLineInView = $derived.by(() => {
    if (!tailInView) return false;
    for (let i = renderItems.length - 1; i >= 0; i--) {
      const item = renderItems[i];
      if (item.t === "group") {
        if (item.tools.some(isLive)) return true;
        continue;
      }
      if (item.t === "single" && item.block.kind === "thought") continue;
      return false;
    }
    return false;
  });
  /** A live compact activity block sits at the tail, in view. */
  const liveCompactInView = $derived.by(() => {
    if (!compactActivity || !tailInView || !store.running) return false;
    const last = renderItems[renderItems.length - 1];
    return last?.t === "compact" && last.trailing;
  });
  /** The status row drops a phase word only where a row in view already
   *  says it (statusWord.ts); the word stays for the screen reader. */
  const activityShown = $derived(
    statusWordShown({
      compacting: store.compacting,
      activityLine: store.activityLine,
      activity: store.activity,
      running: store.running,
      newest: store.blocks[store.blocks.length - 1],
      tailInView,
      liveToolLineInView,
      liveCompactInView,
    }),
  );

  /** A finished turn's duration and output tokens, kept out of the page
   *  (the live elapsed on the status line is the number that matters while
   *  it runs) and offered on the closing message's time and usage tooltips
   *  instead. Keyed by uid. */
  const turnStats = $derived.by(() => {
    const byMessage = new Map<number, { duration: string | null; tokens: string | null }>();
    renderBlocks.forEach((block, i) => {
      if (block.kind !== "turn_end" || i === 0) return;
      const prev = renderBlocks[i - 1];
      if (prev.kind !== "message") return;
      const n = block.outputTokens;
      byMessage.set(prev.uid, {
        duration: block.durationMs >= 100 ? formatDurationMs(block.durationMs) : null,
        tokens: n > 0 ? `${formatTokenCount(n)} tokens` : null,
      });
    });
    return byMessage;
  });

  /** Where "rewind to here" on a reply goes: the checkpoint of the next
   *  message you sent after it (rewinding to before that message keeps this
   *  reply and drops what followed). One backward pass over the mounted
   *  window; a reply whose next message lies past the window offers none
   *  until that page mounts. Codex rewinds whole turns from a preceding
   *  anchor, so it needs one. */
  const rewindPoints = $derived.by(() => {
    const byMessage = new Map<number, CheckpointRef>();
    let next: CheckpointRef | null = null;
    for (let i = renderBlocks.length - 1; i >= 0; i--) {
      const block = renderBlocks[i];
      if (block.kind === "user") {
        next =
          block.checkpoint !== null && (agentKind === "claude" || block.checkpoint.preceding !== null)
            ? block.checkpoint
            : null;
      } else if (block.kind === "message" && next !== null) {
        byMessage.set(block.uid, next);
      }
    }
    return byMessage;
  });

  /** Identity of the last block (the streaming reveal keys off it). Queued
   *  sends render from their own pending tail, not `blocks`, so this is
   *  simply the delivered-block tail. Compared by UID, not index: a frozen
   *  hidden row keeps its live counterpart's uid, so the check stays true for
   *  exactly the still-streaming tail while the tab is hidden (the freeze
   *  contract) and can never alias a different row after trims shift
   *  indices. */
  const lastInlineUid = $derived(
    store.blocks.length > 0 ? store.blocks[store.blocks.length - 1].uid : -1,
  );

  /** One precise wall-clock timer for every assistant timestamp in this view.
   *  Each row reports its next label boundary; scheduling the earliest avoids
   *  a timer per message and leaves old transcripts idle between midnights. */
  let messageTimeNowMs = $state(Date.now());
  const messageTimestamps = $derived(
    visible
      ? renderBlocks.flatMap((block) => (block.kind === "message" ? [block.sentAtMs] : []))
      : [],
  );
  $effect(() => {
    if (messageTimestamps.length === 0) return;
    const refreshIn = messageTimestamps.reduce<number | null>((soonest, timestampMs) => {
      const next = messageTimestampRefreshIn(timestampMs, messageTimeNowMs);
      if (next === null) return soonest;
      return soonest === null ? next : Math.min(soonest, next);
    }, null);
    if (refreshIn === null) return;
    const timer = setTimeout(() => {
      messageTimeNowMs = Date.now();
    }, refreshIn);
    return () => clearTimeout(timer);
  });

  // --- context bridge: replying to a passage of this transcript ------------
  // A selection here is published like a file view's; the reply box at it
  // (`SelectionReply`) or the reference chord puts its quote tag in THIS
  // view's composer. The box floats on the chat root, not in the column: the
  // reading anchor binary-searches the column's children as a vertical
  // stack, which a floating child would break. A chat that can't take a
  // message offers no box.
  const quoteOwner = {};
  /** Nothing to type into (and so nothing to quote into): a read-only
   *  subagent view, or a session that ended, degraded or failed. */
  const composerDisabled = $derived(chatSendBlocked(store, { readOnly, signInNeeded }));
  const incompatibleRuntime = $derived(/GLIBC_[\d.]+[^\n]*not found/.test(store.fatalError ?? ""));
  const enterpriseMcpConflict = $derived(agentKind === "claude" &&
    store.fatalError?.includes("You cannot dynamically configure MCP servers when an enterprise MCP config is present") === true);
  const requiredChimaeraMcpFailed = $derived(agentKind === "codex" &&
    /required MCP servers failed to initialize:\s*chimaera:/i.test(store.fatalError ?? ""));
  const mcpSetting = chimaeraMcpSettingId(agentKind);
  const mastermindNeedsMcp = $derived(isMastermind(session));
  /** The reply box's side question: the passage and the words go to the
   *  workspace assistant, this chat untouched. */
  function askAside(passage: string, typed: string, from?: Element): void {
    const name = displayName(session);
    askAssistant(typed, { where: `agent ${name} (${session.id})`, text: passage, label: name });
    const box = from?.getBoundingClientRect();
    if (box !== undefined && !assistantUi.attached) assistantNear.at = { x: box.left, y: box.bottom + 8 };
  }
  let mcpRetrying = $state(false);
  let mcpRetryError = $state<string | null>(null);

  async function retryWithoutChimaeraMcp(): Promise<void> {
    if (mcpSetting === null || mastermindNeedsMcp) return;
    mcpRetrying = true;
    mcpRetryError = null;
    try {
      setSetting(mcpSetting, "off");
      if (!(await flushSettings())) {
        mcpRetryError = "Couldn’t save the setting. Try again.";
        return;
      }
      await switchSessionView(session.id, "chat");
    } catch (error) {
      mcpRetryError = error instanceof Error ? error.message : "Couldn’t restart the chat.";
    } finally {
      mcpRetrying = false;
    }
  }

  /** The selection reply box's selection, published for the reference
   *  chord (App quotes it into this view's draft as a tag). A drag fires
   *  this per tick: publish only a change. */
  function publishQuote(text: string | null): void {
    if (text === null) {
      clearSelection(quoteOwner);
      return;
    }
    const current = get(activeSelection);
    if (current?.kind !== "chat" || current.view !== quoteOwner || current.text !== text) {
      setSelection(quoteOwner, { kind: "chat", sessionId: session.id, text, view: quoteOwner });
    }
  }
  /** A reply typed at a selection: the passage's tag and the words, on a
   *  new line of this view's draft. */
  function replyToPassage(passage: string, typed: string, range: Range): void {
    const tag = quoteTag(passage);
    if (tag === null) return;
    marksApi?.add(tag.whole, range);
    insertReplyTags(session.id, [{ ...tag, from: session.id }], { trailing: typed, view: quoteOwner });
  }

  // --- a reply's passages: marked while drafted, led back to once sent ----
  let marksApi = $state<ReplyMarks>();
  /** What the draft's quote tags stand for, as the composer tells it; null
   *  until it has. */
  let draftQuotes = $state.raw<DraftQuote[] | null>(null);
  // Told to the window: each passage is marked in the transcript it was
  // selected in, which for kai's docked composer is another chat's.
  $effect(() => {
    const quotes = composerDisabled ? null : draftQuotes;
    if (quotes === null) return;
    publishQuotes(quoteOwner, { session: session.id, quotes });
    return () => publishQuotes(quoteOwner, null);
  });
  /** The user's own long messages the reader unfolded (`UserFold`), kept
   *  here so a row the window unmounts comes back as it was left. */
  const unfoldedUsers = new SvelteSet<number>();
  function setUnfolded(uid: number, open: boolean): void {
    if (open) {
      unfoldedUsers.add(uid);
      return;
    }
    // Folding from the end of a long message takes most of it away above
    // the control just pressed: keep that control where it was on screen.
    const control = () => columnEl?.querySelector<HTMLElement>(`[data-block-uid="${uid}"] .fold-toggle`) ?? null;
    const was = control()?.getBoundingClientRect().top;
    unfoldedUsers.delete(uid);
    if (was === undefined) return;
    void tick().then(() => {
      const now = control()?.getBoundingClientRect().top;
      if (now === undefined || transcriptEl === null || Math.abs(now - was) < 1) return;
      transcriptEl.scrollTop += now - was;
      pinReadingAnchor();
    });
  }

  /** A sent quote tag's way back: bring the passage it quotes into view and
   *  mark it for a moment. `before`: where the reply stands in the
   *  conversation (the passage came earlier). A passage that is gone
   *  (rewound, compacted) leaves the tag doing nothing. */
  async function leadBack(passage: string, before: number): Promise<void> {
    const words = passage.replace(/…\s*$/, "");
    const uid = findPassageBlock(store.blocks, words, before);
    if (uid === null) return;
    const row = await revealFindMessage(uid);
    if (row === null) return;
    const range = marksApi?.flash(row, words) ?? null;
    let last: DOMRect | null = null;
    if (range !== null) for (const rect of range.getClientRects()) if (rect.width > 0) last = rect;
    if (last === null || transcriptEl === null) return;
    // Only when the passage sits outside the view the row's jump left.
    const view = transcriptEl.getBoundingClientRect();
    if (last.top >= view.top + 24 && last.bottom <= view.bottom - 24) return;
    transcriptEl.scrollTop += last.top + last.height / 2 - (view.top + view.height / 2);
    pinReadingAnchor();
  }
</script>

<!-- The outside-dismiss action closes any open header menu / the /mcp panel on
     an outside pointerdown or Escape; `.menu-host` marks the surfaces that must
     stay open (the chips live in ChatHeader, the panel is a sibling overlay). -->
<div
  class="chat"
  bind:this={chatEl}
  class:focused
  class:visible
  class:read-only={readOnly}
  style:--chat-font-size={`${chatFontSize}px`}
  style:--chat-line-height={chatLineHeight}
  style:--chat-measure={`${chatContentWidth}px`}
  style:--chat-font-family={chatFontFamily}
  style:padding-right={agentKind === "claude" && store.exited === null && !readOnly ? `${modDockWidth}px` : undefined}
  use:dismiss={{
    enabled: menu !== null,
    onDismiss: () => (menu = null),
    keepOpenWithin: ".menu-host",
  }}
>
  {#if subagent !== undefined}
  <SubagentBanner
    {agentKind}
    title={subagent.title}
    parentName={subagent.parentName}
    model={subagentState?.model ?? null}
    {modelName}
    agentType={subagentState?.agentType ?? null}
    running={subagentState?.running ?? null}
    onOpenParent={subagent.onOpenParent}
  />
  {:else if !bare}
  <ChatHeader
    {store}
    {agentKind}
    {agentName}
    mods={agentKind === "claude" ? mods : undefined}
    {visible}
    bind:menu
    {allowCustomModel}
    canPickModel={supports("set_model") && (modelChoices.length > 0 || allowCustomModel) && store.connected && store.exited === null && store.fatalError === null && store.pendingModel === null}
    canPickMode={supports("set_mode")}
    hideNoPromptMode={mastermindNeedsMcp}
    {modelChoices}
    {modelLabel}
    {modeLabel}
    {hasEffort}
    {effortChoices}
    {effortShown}
    effortHint={EFFORT_HINT[agentKind] ?? "reasoning effort"}
    {hasUltracode}
    {hasThinking}
    thinking={thinkingOn}
    {activityView}
    onPickModel={pickModel}
    onPickMode={pickMode}
    onPickEffort={pickEffort}
    onToggleUltracode={toggleUltracode}
    onToggleThinking={toggleThinking}
    onPickActivityView={pickActivityView}
    onSetRemoteControl={setRemoteControl}
    {sandboxNote}
    onSetUpSandbox={readOnly || sandboxRow?.setup == null ? undefined : () => (sandboxAsk = true)}
    onCompact={canCompact ? compactNow : undefined}
    autoCompact={autoCompactShown}
    autoCompactDisabledBy={store.autoCompactDisabledBy}
    onSetAutoCompact={setAutoCompact}
    onOpenSettings={readOnly ? undefined : openAgentSettings}
    onSignIn={readOnly || !catalogAgent?.signIn ? undefined : () => (signInRequested = true)}
    accountLimits={accountUsage?.rows}
    accountLimitReached={accountUsage?.limitReached}
    context={headerContext}
  />
  {/if}

  <ChatFind target={chatEl} blocks={() => store.blocks} revision={store.transcriptVersion} {visible}
    trimmed={store.trimmedCount > 0} reveal={revealFindMessage} />

  <!-- Focusable so keyboard scrolling works in WKWebView (Safari never
       auto-focuses scrollers); role="log" announces new agent output. The
       input listeners only note that the reader is scrolling (onScroll). -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="transcript"
    role="log"
    aria-label="conversation"
    tabindex="0"
    bind:this={transcriptEl}
    onscroll={onScroll}
    ontouchmove={noteScrollIntent}
    onpointerdown={noteScrollIntent}
    onkeydown={noteScrollIntent}
  >
    <!-- Room for earlier history ahead of the rendered window: it absorbs
         every height change above a scrolled-up reader (see "reading
         position" in the script). Height is written directly, never bound. -->
    <div class="history-spacer" bind:this={spacerEl} aria-hidden="true"></div>
    <!-- One real reading column (the Claude Desktop measure): agent prose
         fills it from the left, user bubbles right-align inside it. -->
    <div class="column" bind:this={columnEl}>
    {#if store.hydrating}
      <div class="empty hydrate" aria-live="polite">
        <SessionGlyph kind="agent" {agentKind} size={18} state="alive" />
        <span>loading recent conversation…</span>
      </div>
    {:else}
    {#if readOnly}
      {#if store.blocks.length === 0}
        <div class="empty" role="status">
          <SessionGlyph kind="agent" {agentKind} size={18} />
          <span>{subagentState?.problem ?? (store.initialized ? "this subagent has not done anything yet" : "loading this subagent's conversation…")}</span>
        </div>
      {/if}
    {:else if signInNeeded && !store.initialized && catalogAgent !== null}
      <!-- Known signed out before the driver even answers: the card now, the
           startup failure (if one lands) folds into it below. -->
      <div class="empty" role="status">
        <SessionGlyph kind="agent" {agentKind} size={18} />
        <!-- The one card while the chat waits on a login: Chat options →
             Sign in restarts it here (keyed) instead of queueing a second
             card that would start another login once this one lands. -->
        {#key signInRequested}
          <AgentSignInCard agent={catalogAgent} workspaceId={session.workspace_id ?? null} sessionId={session.id} framed autostart={signInRequested} onSignedIn={() => { signInRequested = false; void getSignIn(agentKind, true).catch(() => {}); }} />
        {/key}
      </div>
    {:else if !voiceExchange && store.exited === null && !store.fatalError && (!store.initialized || store.blocks.length === 0)}
      <div class="empty" role="status">
        <SessionGlyph kind="agent" {agentKind} size={18} />
        <span>{!store.connected ? `connecting to ${agentName}…` : store.initialized ? (liveSignIn ? `${agentName} is waiting for a sign-in` : `${agentName} is ready`) : `starting ${agentName}…`}</span>
        {#if store.connected && !store.initialized && store.startupDetail}
          <span class="startup-detail">{store.startupDetail}</span>
        {/if}
      </div>
    {/if}
    {#if renderStart > 0}
      {#if canAutoLoadHistory}
        <span class="history-sentinel" bind:this={historySentinelEl} aria-hidden="true"></span>
      {:else}
        <button
          class="history-more"
          title="Automatic history loading is unavailable in this browser"
          onclick={revealEarlier}
        >
          ↑ show {renderStart.toLocaleString()} earlier conversation item{renderStart === 1 ? "" : "s"}
        </button>
      {/if}
    {/if}
    {#snippet sentImages(paths: string[])}
      <div class="sent-images">
        <AttachmentStrip
          {paths}
          onOpen={(path, e) => openProsePath(path, "file", { split: e.metaKey || e.ctrlKey })}
        />
      </div>
    {/snippet}
    {#snippet activityRow(item: ActivityRow)}
      {#if item.t === "group"}
        <ToolGroup
          tools={item.tools}
          tail={item.tail}
          sourceIndex={item.index}
          sourceEnd={item.endIndex}
          sourceUid={item.tools[0]?.uid}
          {visible}
          clockSkewMs={store.clockSkewMs}
          onOpenPath={openProsePath}
          resolvePaths={prosePaths}
          onBackground={!readOnly && supports("background_tool") ? backgroundTool : undefined}
          onStopTask={!readOnly && supports("stop_task") ? stopTask : undefined}
          subagents={store.subagents}
          {modelName}
          {onOpenSubagent}
          mods={agentKind === "claude" ? mods : undefined}
        />
      {:else}
        <ThoughtRow
          text={item.block.text}
          live={store.running && item.block.uid === lastInlineUid}
          startedAtMs={item.block.startedAtMs}
          endedAtMs={item.block.endedAtMs}
          clockSkewMs={store.clockSkewMs}
          {visible}
          onOpenPath={openProsePath}
          resolvePaths={prosePaths}
          embeds={proseEmbeds}
          {hoverTargets}
          sourceIndex={item.index}
          sourceUid={item.block.uid}
        />
      {/if}
    {/snippet}
    {#snippet finishedRow(block: Extract<ChatBlock, { kind: "finished" }>, index: number)}
      {@const finishedAgent = block.rowId !== null ? store.subagents.get(block.rowId)?.agentId : null}
      <FinishedRow
        {block}
        {visible}
        onOpenFile={openLocation}
        onOpenSubagent={finishedAgent != null && onOpenSubagent !== undefined
          ? (newSplit) => onOpenSubagent?.(finishedAgent, block.title, newSplit)
          : undefined}
        onOpenPath={openProsePath}
        resolvePaths={prosePaths}
        embeds={proseEmbeds}
        {hoverTargets}
        sourceIndex={index}
        sourceUid={block.uid}
      />
    {/snippet}
    {#snippet spoken(lines: Caption[] | undefined)}
      {#each lines ?? [] as line}
        {#if line.speaker === "user"}
          <div class="msg user spoken"><div class="bubble">{line.text.trim()}</div></div>
        {:else}
          <div class="msg agent spoken">{line.text.trim()}</div>
        {/if}
      {/each}
    {/snippet}
    {#each renderItems as item (item.key)}
      {@render spoken(voiceRows?.get(item.index))}
      {#if item.t === "compact"}
        {@const liveTail = item.trailing && store.running && atLiveEdge && visible}
        <CompactActivity
          steps={item.steps}
          toolBlocks={item.toolBlocks}
          tail={item.tail}
          live={liveTail}
          {lastInlineUid}
          activityLine={liveTail ? store.activityLine : null}
          activityKind={liveTail ? (store.activity?.kind ?? null) : null}
          activityDetail={liveTail ? (store.activity?.detail ?? null) : null}
          whisperMode={activityView === "summary" ? "summary" : "strict"}
          {visible}
          clockSkewMs={store.clockSkewMs}
          sourceIndex={item.index}
          sourceEnd={item.endIndex}
          sourceUid={item.uid}
          onOpenPath={openProsePath}
          resolvePaths={prosePaths}
          embeds={proseEmbeds}
          {hoverTargets}
          onBackground={!readOnly && supports("background_tool") ? backgroundTool : undefined}
          onStopTask={!readOnly && supports("stop_task") ? stopTask : undefined}
          subagents={store.subagents}
          {modelName}
          {onOpenSubagent}
          mods={agentKind === "claude" ? mods : undefined}
        />
      {:else if item.t === "fold"}
        <ActivityFold
          tools={item.tools}
          tail={item.tail}
          thoughts={item.thoughts}
          steps={item.items.length}
          {visible}
          clockSkewMs={store.clockSkewMs}
          sourceIndex={item.index}
          sourceEnd={item.endIndex}
          sourceUid={item.uid}
        >
          {#each item.items as row (row.key)}
            {@render activityRow(row)}
          {/each}
        </ActivityFold>
      {:else if item.t === "finished-fold"}
        <FinishedFold
          rows={item.items.map((row) => row.block)}
          {visible}
          sourceIndex={item.index}
          sourceEnd={item.endIndex}
          sourceUid={item.uid}
        >
          {#each item.items as row (row.key)}
            {@render finishedRow(row.block, row.index)}
          {/each}
        </FinishedFold>
      {:else if isActivityRow(item)}
        {@render activityRow(item)}
      {:else if item.block.kind === "user"}
        {@const block = item.block}
        <!-- Only delivered (sent) user messages render inline; queued/dropped
             ones live in the pending tail below. -->
        {@const pictureOnly = block.text.length === 0 && block.attachmentPaths.length > 0}
        <!-- A click in a page the agent embedded sent this (origin `page`):
             the user's words, the page as a tag under the bubble. -->
        {@const pageSent = block.origin === "page" ? splitPageMessage(block.text) : null}
        <!-- A thread started with context (origin `thread`, written by the
             daemon): the parent's lines behind one closed line, as plain
             text, then the user's own words, if any. -->
        {@const threadContext = block.origin === "thread" ? parseThreadContext(block.text) : null}
        <!-- The assistant's own chat: what the window showed rides ahead of
             every question (`assistant/context.ts`); show the words. -->
        {@const asideSent = mastermindNeedsMcp ? parseAssistantMessage(block.text) : null}
        {@const shownText = pageSent?.body ?? threadContext?.body ?? asideSent?.body ?? block.text}
        <div class="msg user" data-block-index={item.index} data-block-uid={block.uid}>
          {#if threadContext !== null}
            <details class="thread-context">
              <summary>{threadContext.name !== "" ? `Context from ${threadContext.name}` : "Context"}</summary>
              <div class="context-lines">{threadContext.lines.join("\n")}</div>
            </details>
          {/if}
          {#if block.attachmentPaths.length > 0 && !pictureOnly}
            {@render sentImages(block.attachmentPaths)}
          {/if}
          {#if threadContext === null || threadContext.body !== ""}
          <div class="bubble-row">
            <!-- chi is spun off with a brief (the assistant area), never
                 forked or rewound: it is not a line of work of its own. -->
            {#if !mastermindNeedsMcp}
            <button
              class="message-action fork-btn"
              title={threadsOn
                ? "fork into a new thread from here (this conversation keeps running)"
                : "fork from this message into a new session (source keeps running)"}
              aria-label={threadsOn ? "fork into a new thread from this message" : "fork from this message into a new session"}
              onclick={() => askFork(block, item.index)}
            >
              ⑂
            </button>
            <!-- Codex rewinds whole turns from a preceding anchor, so its
                 first message (nothing precedes it) offers no button; claude
                 can still restore files there. -->
            {#if block.checkpoint !== null && (agentKind === "claude" || block.checkpoint.preceding !== null)}
              <button
                class="message-action rewind-btn"
                title={agentKind === "claude"
                  ? "rewind to before this message (restores files; optionally forks the conversation)"
                  : "rewind the conversation to before this message"}
                onclick={() => askRewind(block.checkpoint!)}
              >
                ↺
              </button>
            {/if}
            {/if}
            {#if pictureOnly}
              {@render sentImages(block.attachmentPaths)}
            {:else}
              <div class="bubble">
                {#if agentKind === "claude" && block.checkpoint?.id}
                  <ModSite {mods} component="UserMessage" instanceId={block.checkpoint.id} active={visible && $pageVisible} props={{ text: shownText, origin: { kind: block.origin ? "unclassified" : "composer" }, isExpanded: true }}>
                    {#snippet children(draw)}<UserFold bind:open={() => unfoldedUsers.has(block.uid), (open) => setUnfolded(block.uid, open)}><UserText {terminals} {onOpenTerminal} text={typeof draw.text === "string" ? draw.text : shownText} onOpenPath={openProsePath} resolvePaths={prosePaths} openQuestions={store.openQuestions} onQuote={(passage) => void leadBack(passage, item.index)} /></UserFold>{/snippet}
                  </ModSite>
                {:else}<UserFold bind:open={() => unfoldedUsers.has(block.uid), (open) => setUnfolded(block.uid, open)}><UserText {terminals} {onOpenTerminal} text={shownText} onOpenPath={openProsePath} resolvePaths={prosePaths} openQuestions={store.openQuestions} onQuote={(passage) => void leadBack(passage, item.index)} /></UserFold>{/if}
              </div>
            {/if}
          </div>
          {/if}
          {#if unsavedImages(block) !== "" || block.origin === "remote" || block.origin === "restart" || block.origin === "relaunch" || block.origin === "worker" || pageSent !== null}
            <span class="bubble-meta">
              {#if pageSent !== null}
                <span class="origin auto" title={pageSent.title !== "" ? `sent with your click in the page “${pageSent.title}”` : "sent with your click in a page"}>{pageSent.title !== "" ? `from ${pageSent.title}` : "from a page"}</span>
              {:else if block.origin === "remote"}
                <span class="origin" title="sent from a Remote Control client (the Claude app or claude.ai/code)">via Remote Control</span>
              {:else if block.origin === "restart"}
                <span class="origin auto" title="chimaera sent this itself: the daemon restarted while this chat had work running, so it asked the resumed agent to pick that work back up (setting: Pick Up Interrupted Work After a Restart)">sent by chimaera after a restart</span>
              {:else if block.origin === "relaunch"}
                <span class="origin auto" title="chimaera sent this itself: a setting needed the agent to start again, which ended the tasks it had scheduled (setting: Pick Up Interrupted Work After a Restart)">sent by chimaera after a relaunch</span>
              {:else if block.origin === "worker"}
                <span class="origin auto" title="a worker in this workspace sent this to kai (before agent communication); chimaera delivered it because kai acts on its own (auto)">from a worker</span>
              {/if}
              {#if unsavedImages(block) !== ""}
                <span class="attach">{unsavedImages(block)}</span>
              {/if}
            </span>
          {/if}
        </div>
      {:else if item.block.kind === "agent_message"}
        <!-- Other agents' messages: a card each, sender and vendor named;
             never a fork or rewind point. -->
        <AgentMessageCards
          messages={item.block.messages}
          caption={item.block.caption}
          text={item.block.text}
          mastermind={item.block.mastermind}
          {visible}
          onOpenPath={openProsePath}
          resolvePaths={prosePaths}
          embeds={proseEmbeds}
          {hoverTargets}
          sourceIndex={item.index}
          sourceUid={item.block.uid}
        />
      {:else if item.block.kind === "message"}
        {@const message = item.block}
        {@const turn = turnStats.get(item.block.uid)}
        {@const rewindTo = rewindPoints.get(item.block.uid)}
        <div
          class="msg agent"
          class:streaming={store.running && item.block.uid === lastInlineUid}
          data-block-index={item.index}
          data-block-uid={item.block.uid}
        >
          <!-- streaming is TURN state (this row is the streaming tail);
               visibility rides separately so hiding a tab mid-stream freezes
               the live segment DOM in place instead of paying a synchronous
               whole-message canonical parse at tab-switch-away, and thaw
               resumes the reveal cursor instead of re-animating the row. -->
          {#snippet assistantProse(text: string)}
          <Markdown
            {text}
            streaming={store.running && item.block.uid === lastInlineUid}
            {visible}
            onOpenPath={openProsePath}
            resolvePaths={prosePaths}
            embeds={proseEmbeds}
            {hoverTargets}
            onReveal={() => {
              if (visible && atBottom) queueBottomScroll();
            }}
          />
          {/snippet}
          {#if agentKind === "claude" && item.block.nativeMessageId}
            <ModSite {mods} component="AssistantMessage" instanceId={item.block.nativeMessageId} active={visible && $pageVisible} props={{ text: item.block.text, isFirstOfReply: item.block.nativeFirstOfReply === true }}>
              {#snippet children(draw)}{@render assistantProse(typeof draw.text === "string" ? draw.text : message.text)}{/snippet}
            </ModSite>
          {:else}{@render assistantProse(item.block.text)}{/if}
          <AgentMessageMeta
            text={item.block.text}
            sentAtMs={item.block.sentAtMs}
            nowMs={messageTimeNowMs}
            onFork={readOnly || mastermindNeedsMcp ? undefined : () => askFork(item.block, item.index)}
            onRewind={readOnly || mastermindNeedsMcp || rewindTo === undefined ? undefined : () => askRewind(rewindTo, true)}
            rewindTitle={agentKind === "claude"
              ? "rewind to here (restores files; optionally forks the conversation)"
              : "rewind the conversation to here"}
            turnTokens={turn?.tokens ?? null}
            turnDuration={turn?.duration ?? null}
            threads={threadsOn}
            onSendToParent={threadActions && isThread ? () => replyToParent(message.text) : undefined}
          />
        </div>
      {:else if item.block.kind === "question"}
        <!-- The transcript's memory of an ask: invisible while the pending
             overlay below is the answerable card, a quiet question+answer
             card once resolved (replay rebuilds the same). -->
        {#if item.block.resolved}
          <div class="source-block" data-block-index={item.index} data-block-uid={item.block.uid}>
            <QuestionCard
              request={{ requestId: item.block.id, questions: item.block.questions, expiresAtMs: null }}
              answered={item.block.answers}
              {visible}
            />
          </div>
        {/if}
      {:else if item.block.kind === "finished"}
        {@render finishedRow(item.block, item.index)}
      {:else if item.block.kind === "wake" && item.block.cause === "self" && voiceRows?.has(item.index)}
        <!-- The spoken prompt already explains this turn. -->
      {:else if item.block.kind === "wake"}
        <!-- One line, the agent's own words; a long one opens on click. -->
        <button
          type="button"
          class="wake activity"
          data-block-index={item.index}
          data-block-uid={item.block.uid}
          title={item.block.schedule ?? undefined}
          onclick={(e) => e.currentTarget.toggleAttribute("data-open")}
        >
          {#if item.block.cause === "goal"}
            <svg class="goal-glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"
              ><circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.4" /><circle
                cx="8"
                cy="8"
                r="2.1"
                fill="currentColor"
              /></svg
            >
          {:else}
            <svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"
              ><path
                d="M13 8a5 5 0 1 1-1.5-3.55M13 3v2.5h-2.5"
                fill="none"
                stroke="currentColor"
                stroke-width="1.4"
                stroke-linecap="round"
                stroke-linejoin="round"
              /></svg
            >
          {/if}
          <span class="wake-text">{wakeLabel(item.block)}</span>
        </button>
      {:else if item.block.kind === "goal"}
        <button
          type="button"
          class="wake activity goal-line {item.block.tone}"
          data-block-index={item.index}
          data-block-uid={item.block.uid}
          title={item.block.title ?? undefined}
          onclick={(e) => e.currentTarget.toggleAttribute("data-open")}
        >
          <svg class="goal-glyph" viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"
            ><circle cx="8" cy="8" r="5.6" fill="none" stroke="currentColor" stroke-width="1.4" /><circle
              cx="8"
              cy="8"
              r="2.1"
              fill="currentColor"
            /></svg
          >
          <span class="wake-text"
            ><span class="goal-label">{item.block.label}</span
            >{#if item.block.detail !== null}<span class="goal-detail">{" · "}{item.block.detail}</span>{/if}</span
          >
        </button>
      {:else if item.block.kind === "thread_suggestion"}
        {#if threadsOn}
          {@const suggestion = item.block}
          <ThreadSuggestionCard
            block={suggestion}
            sourceIndex={item.index}
            chatAgent={agentKind}
            onStart={threadActions ? onStartThread : undefined}
            onHere={threadActions && !doneHere.has(suggestion.id)
              ? () => doSuggestionHere(suggestion.id, suggestion.title, suggestion.prompt)
              : undefined}
            onDismiss={threadActions ? () => closeSuggestion(suggestion.id, "dismissed") : undefined}
            {onOpenThread}
          />
        {/if}
      {:else if item.block.kind === "open_turn"}
        <OpenTurnBlock
          block={item.block}
          sourceIndex={item.index}
          onReply={composerDisabled ? null : replyToTurnItems}
          canReply={turnItemReplyable}
          onShowOpen={openShown.length > 0 ? () => (openShowRequest += 1) : null}
        />
      {:else if item.block.kind === "notice"}
        {@const hook = item.block.tone === "info" ? hookNotice(item.block.text) : null}
        {#if hook}
          <HookRow said={hook} sourceIndex={item.index} sourceUid={item.block.uid} />
        {:else if item.block.signIn === true}
          <!-- A login's refusal: the sign-in card while one is needed, a
               quiet line once it isn't (the raw text never returns). -->
          {#if !signInNeeded}
            <div class="notice" data-block-index={item.index} data-block-uid={item.block.uid}>{agentName} needed a sign-in</div>
          {/if}
        {:else if item.block.text !== store.fatalError}
        <!-- The failure a fatal banner is showing is not repeated as a line. -->
        {#if item.block.tone === "error"}
          <!-- A failed turn leads with what ended; any other error line is
               its own words. Both: a mark, a short headline, the raw text a
               click away. -->
          <FailureRow
            lead={item.block.reason !== undefined ? TURN_FAILED_LEAD : null}
            text={item.block.reason ?? item.block.text}
            sourceIndex={item.index}
            sourceUid={item.block.uid}
          />
        {:else}
        <div
          class="notice"
          class:stop={item.block.stop === true}
          data-block-index={item.index}
          data-block-uid={item.block.uid}
          >{#if item.block.stop === true}<span class="stop-mark" aria-hidden="true"></span>{/if}{item.block.text}</div
        >
        {/if}
        {/if}
      {:else if item.block.kind === "turn_end"}
        {@const block = item.block}
        <div class="source-block" data-block-index={item.index} data-block-uid={item.block.uid}>
          <!-- What the turn wrote, as one chip line after the closing prose. -->
          {#if block.artifacts.length > 0 || block.mentioned.length > 0}
            <ArtifactGallery
              paths={block.artifacts}
              mentioned={block.mentioned}
              covered={block.covered}
              startedAtMs={block.startedAtMs}
              endedAtMs={block.endedAtMs}
              resolver={proseEmbeds}
              onOpenPath={openProsePath}
              {hoverTargets}
            />
          {/if}

        </div>
      {:else if item.block.kind === "usage"}
        <div class="source-block" data-block-index={item.index} data-block-uid={item.block.uid}>
          <UsagePanel windows={item.block.windows} />
        </div>
      {/if}
    {/each}

    {#if !atLiveEdge}
      {#if canAutoLoadHistory}
        <span class="history-sentinel" bind:this={laterSentinelEl} aria-hidden="true"></span>
      {:else}
        <button
          class="history-more history-later"
          title="Automatic history loading is unavailable in this browser"
          onclick={revealLater}
        >
          ↓ show {Math.min(64, store.blocks.length - renderEnd).toLocaleString()} later conversation item{Math.min(64, store.blocks.length - renderEnd) === 1 ? "" : "s"}
        </button>
      {/if}
    {/if}

    <!-- Live-tail chrome must never be spliced directly after a historical
         page with newer transcript rows omitted in between. Page forward or
         jump first, so chronology remains visually honest. -->
    {#if !visible || atLiveEdge}
    <!-- Sent to a sleeping chat: drawn as the delivered message its echo
         replaces in place once the woken process reads it; after a failed
         wake, as an undelivered send. -->
    {#each store.sleepSends as send (send.key)}
      <div class="msg user" class:pending-msg={send.dropped} class:dropped={send.dropped}>
        {#if send.text.length > 0}
          <div class="bubble-row">
            <div class="bubble">
              <UserFold>
                <UserText {terminals} {onOpenTerminal}
                  text={send.text}
                  onOpenPath={openProsePath}
                  resolvePaths={prosePaths}
                  openQuestions={store.openQuestions}
                />
              </UserFold>
            </div>
          </div>
        {/if}
        {#if send.dropped}
          <span class="delivery dropped">not delivered</span>
        {/if}
        {#if send.attachments > 0}
          <span class="bubble-meta">
            <span class="attach">{unsavedImages({ attachments: send.attachments, attachmentPaths: [] })}</span>
          </span>
        {/if}
      </div>
    {/each}
    {#each pinnedPermissions as request (request.requestId)}
      {#if request.plan !== null}
        <PlanApprovalCard
          {request}
          {visible}
          onDecide={(opt, feedback) => decide(request.requestId, opt, undefined, feedback)}
          onOpenPath={openProsePath}
          resolvePaths={prosePaths}
        />
      {:else}
        <PermissionCard
          {request}
          tool={approvalTool(request.toolCallId)}
          pathLabel={(path) => prosePaths?.label(path) ?? path}
          onOpenPath={(path, e) => openProsePath(path, "file", { split: e.metaKey || e.ctrlKey })}
          canFeedback={supports("permission_feedback")}
          canChooseDestination={supports("permission_destination")}
          {visible}
          onDecide={(opt, dest, feedback) => decide(request.requestId, opt, dest, feedback)}
        />
      {/if}
    {/each}

    {#each pinnedQuestions as request (request.requestId)}
      <QuestionCard
        {request}
        {visible}
        epoch={store.liveEpoch}
        onAnswer={(answers) => answer(request.requestId, answers)}
        onOpenPath={(path, e) => openProsePath(path, "file", { split: e.metaKey || e.ctrlKey })}
      />
    {/each}

    {#each pinnedElicitations as request (request.requestId)}
      <ElicitationCard {request} {visible} onRespond={(action, content) => sendCommand({type: "elicitation", request_id: request.requestId, action, content}, "MCP response not sent")} />
    {/each}

    {#if agentBusy && pinnedPermissions.length === 0 && pinnedQuestions.length === 0 && pinnedElicitations.length === 0}
      <div class="status-row" aria-live={visible ? "polite" : "off"}>
        <span class="status-spark">
          <SessionGlyph kind="agent" {agentKind} size={12} state="alive" />
        </span>
        {#if turnElapsedLabel !== null && !readOnly}
          <span class="status-elapsed">{turnElapsedLabel}</span>
        {/if}
        {#if turnTokensLabel !== null}
          <span class="status-part" title="output tokens this turn">{turnTokensLabel}</span>
        {/if}
        {#if runningTasks > 0}
          <span class="status-part">{runningTasks} running task{runningTasks === 1 ? "" : "s"}</span>
        {/if}
        {#if agentKind === "claude"}
          <ModSite {mods} component="Spinner" instanceId="spinner" active={visible && $pageVisible} props={{ word: activityLabel, message: null, suffix: "…", mode: store.activity?.kind === "thinking" ? "thinking" : store.activity?.kind === "writing" ? "responding" : store.activity?.kind === "tool" ? "tool-use" : "requesting" }}>
            {#snippet children(draw)}{#if typeof draw.message === "string"}<span class="status-label" title={activityDetail}>{draw.message}</span>{:else if activityShown}<span class="status-label" title={activityDetail}>{typeof draw.word === "string" ? draw.word : activityLabel}</span>{:else}<span class="sr-only">{activityLabel}</span>{/if}{/snippet}
          </ModSite>
        {:else if activityShown}<span class="status-label" title={activityDetail}>{activityLabel}</span>
        {:else}<span class="sr-only">{activityLabel}</span>{/if}
        {#if store.compacting}
          <span class="compaction-progress" role="progressbar" aria-label="Compacting conversation">
            <span></span>
          </span>
        {/if}
      </div>
    {:else if store.resuming}
      <!-- A sleeping chat's process starting: the thinking line's place, the
           transcript untouched. -->
      <div class="status-row" aria-live={visible ? "polite" : "off"}>
        <span class="status-spark">
          <SessionGlyph kind="agent" {agentKind} size={12} state="alive" />
        </span>
        <span class="status-label">{store.startupDetail ?? "Resuming…"}</span>
      </div>
    {/if}

    {#if limitCard !== null && !signInRequested && !liveSignIn}
      <div class="limit-line">
        <LimitCard notice={limitCard} {agentName} onSignIn={() => (signInRequested = true)} />
      </div>
    {/if}
    {#if (liveSignIn || (signInRequested && !(signInNeeded && !store.initialized))) && catalogAgent !== null}
      <div class="live-signin">
        <!-- The daemon relaunches a chat that waited on the login (and the
             one /login was typed in); the card only refreshes the verdict. -->
        <AgentSignInCard agent={catalogAgent} workspaceId={session.workspace_id ?? null} sessionId={session.id} framed autostart={signInRequested} onSignedIn={() => {
          signInRequested = false;
          limitAnswered = store.rateLimit;
          void getSignIn(agentKind, true).catch(() => {});
          // The daemon never interrupts a turn for a login: it relaunches
          // this chat when the turn ends (`relaunch_after_turn`).
          if (store.running) store.notice(`Signed in — ${agentName} switches to it when this turn ends.`, "info");
        }} onDismiss={signInRequested ? () => { signInRequested = false; } : undefined} />
      </div>
    {/if}
    {#if store.fatalError !== null && mcpSetting !== null && (enterpriseMcpConflict || requiredChimaeraMcpFailed)}
      <div class="notice error runtime-error">
        <strong>{enterpriseMcpConflict ? "Claude Code requires your organization’s MCP configuration" : "Codex couldn’t start the required Chimaera MCP server"}</strong>
        {#if mastermindNeedsMcp}
          <p>kai needs Chimaera’s MCP tools. Restore access to them, or reset kai and choose another provider.</p>
        {:else}
          <p>Retry with Chimaera’s MCP tools turned off for {agentName} on this host. The agent still uses its own MCP configuration.</p>
        {/if}
        {#if !readOnly}
          <div class="mcp-recovery-actions">
            {#if !mastermindNeedsMcp}
              <button class="mcp-settings-action" disabled={mcpRetrying} onclick={retryWithoutChimaeraMcp}>
                {mcpRetrying ? "Retrying…" : getSetting(mcpSetting) === "off" ? "Retry chat" : "Turn off and retry"}
              </button>
            {/if}
            <button class="mcp-settings-action" class:quiet={!mastermindNeedsMcp} onclick={() => openSettingsAt(mcpSetting)}>Open MCP settings</button>
          </div>
          {#if mcpRetryError}<p role="alert">{mcpRetryError}</p>{/if}
        {/if}
        <details><summary>Startup details</summary><pre>{store.fatalError}</pre></details>
      </div>
    {:else if store.fatalError !== null && signInNeeded}
      <!-- The startup failed because the CLI is signed out: the card is the
           whole story, the raw error stays in the journal. -->
    {:else if store.fatalError !== null && incompatibleRuntime}
      <div class="notice error runtime-error">
        <strong>This agent can't start on this host</strong>
        <p>This agent runtime needs newer Linux system libraries than this host provides. Use a compatible host or configure a compatible runtime in Settings → Agents. Reinstalling the same package will not fix this.</p>
        <details><summary>Startup details</summary><pre>{store.fatalError}</pre></details>
      </div>
    {:else if store.fatalError !== null}
      <FailureRow text={store.fatalError} />
    {/if}
    {#if store.degraded}
      <div class="notice">continued in terminal — this pane will switch</div>
    {:else if store.exited !== null && store.fatalError === null}
      <!-- A fatal startup error already says the driver is gone. -->
      <div class="notice">
        agent exited{store.exited.status !== null ? ` (status ${store.exited.status})` : ""}
      </div>
    {/if}

    {@render spoken(voiceRows?.get(-1))}

    <!-- Pending sends are part of the scrollable reading surface, but remain
         OUT of `blocks` until the agent reads them: a waiting send must not
         splice the agent's current response. Keeping the stack at the
         transcript tail makes waiting text inspectable without pinning it to
         (and crowding) the composer. When the agent reads it — at its next
         step, mid-turn, or after the turn for an after-turn send — it leaves
         this stack and enters `blocks` right there. Send now interrupts the
         turn so every waiting message is read at once — one control for the
         whole stack, since every agent acts on all of it; a Stop preserves
         them; ✎ (or ↑ in an empty composer) takes one back to edit; ✕
         cancels one. Dropped sends remain visible as "not delivered" until
         dismissed, with replay-safe state owned by the daemon. -->
    {#if pinnedSends.length > 0}
      {@const waiting = pinnedSends.filter((s) => s.state === "queued").length}
      <div
        class="pending"
        aria-label="messages waiting for the agent"
        aria-live={visible ? "polite" : "off"}
      >
        {#each pinnedSends as send (send.id)}
          {@const pictureOnly = send.text.length === 0 && send.attachmentPaths.length > 0}
          {#if isAgentOrigin(send.origin)}
            <!-- Another agent's message steered in (Codex): it waits for the
                 agent's next step like a queued send; one that misses its
                 turn stays in the agent's inbox. -->
            {@const parsed = parseAgentText(send.text)}
            <AgentMessageCards
              messages={parsed.messages}
              caption={parsed.caption}
              text={send.text}
              mastermind={send.origin === "mastermind"}
              state={send.state}
              onDismiss={() => cancelQueued(send.id)}
              {visible}
              onOpenPath={openProsePath}
              resolvePaths={prosePaths}
              embeds={proseEmbeds}
              {hoverTargets}
            />
          {:else}
          <div class="msg user pending-msg" class:dropped={send.state === "dropped"}>
            {#if send.attachmentPaths.length > 0 && !pictureOnly}
              {@render sentImages(send.attachmentPaths)}
            {/if}
            <div class="bubble-row">
              {#if pictureOnly}
                {@render sentImages(send.attachmentPaths)}
              {:else}
                <div class="bubble">
                  <UserFold>
                    <UserText {terminals} {onOpenTerminal}
                      text={pendingText(send)}
                      onOpenPath={openProsePath}
                      resolvePaths={prosePaths}
                      openQuestions={store.openQuestions}
                      onQuote={(passage) => void leadBack(passage, store.blocks.length)}
                    />
                  </UserFold>
                </div>
              {/if}
              {#if send.state === "queued" && !readOnly && supports("cancel_queued")}
                <button
                  class="edit-btn"
                  title="edit (↑ in an empty composer takes back every waiting message)"
                  aria-label="edit waiting message"
                  onclick={() => editQueued([send.id])}
                >
                  <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
                    <path
                      d="M10.8 2.2a1.5 1.5 0 0 1 2.1 0l.9.9a1.5 1.5 0 0 1 0 2.1L6 13H3v-3z"
                      fill="none"
                      stroke="currentColor"
                      stroke-width="1.4"
                      stroke-linejoin="round"
                    />
                  </svg>
                </button>
              {/if}
              <button
                class="cancel-btn"
                title={send.state === "dropped"
                  ? "dismiss (this message was never delivered)"
                  : "cancel this message (remove it before the agent reads it)"}
                aria-label={send.state === "dropped"
                  ? "dismiss undelivered message"
                  : "cancel waiting message"}
                onclick={() => cancelQueued(send.id)}
              >
                ✕
              </button>
            </div>
            <span class="delivery" class:dropped={send.state === "dropped"}>
              {send.state === "dropped"
                ? "not delivered"
                : send.afterTurn
                  ? "after this turn"
                  : "next step"}
            </span>
            {#if unsavedImages(send) !== ""}
              <span class="attach">{unsavedImages(send)}</span>
            {/if}
          </div>
          {/if}
        {/each}
        {#if waiting > 0 && store.running && !readOnly}
          <div class="pending-actions">
            <button
              class="send-now-btn"
              title={waiting > 1
                ? `stop the current turn and send the ${waiting} waiting messages now`
                : "stop the current turn and send it now"}
              aria-label="send now (stops the current turn)"
              onclick={() => deliverWaitingNow(pinnedSends)}
            >Send now</button>
          </div>
        {/if}
      </div>
    {/if}
    {/if}

    {#if hasDeferredActivity || !atBottom}
      <button
        class="jump"
        title={jumpLabel}
        aria-label={jumpLabel}
        onclick={scrollToBottom}
      >
        <span aria-hidden="true">↓</span>
      </button>
    {/if}
    {/if}
    </div>
    <!-- Room for the later rows past a history page (the spacer's twin). -->
    <div class="later-spacer" bind:this={laterSpacerEl} aria-hidden="true"></div>
  </div>

  {#if visible && !composerDisabled}
    <!-- Floats on the chat root, never in .column (the reading anchor). -->
    <SelectionReply column={columnEl} scroller={transcriptEl} host={chatEl} onSelection={publishQuote} onReply={replyToPassage} onSide={assistantUi.offerSelection && !mastermindNeedsMcp ? askAside : undefined} />
  {/if}

  <!-- The draft's quoted passages, marked; a sent quote's brief mark. -->
  <ReplyMarks
    bind:this={marksApi}
    sessionId={session.id}
    column={columnEl}
    ready={draftQuotes !== null}
    blocks={() => store.blocks}
  />

  {#snippet agentsTray(embedded: boolean, shown = true)}
    <AgentsTray
      agents={pinnedAgents}
      subagents={store.subagents}
      {modelName}
      visible={visible && shown}
      {embedded}
      onOpen={onOpenSubagent}
      onStop={!readOnly && supports("stop_task") ? stopTask : undefined}
    />
  {/snippet}
  {#snippet backgroundTray(embedded: boolean, shown = true)}
    <!-- Background work (backgrounded Bash / workflows) — stopTask sends the
         native task key the wire gave us; the driver passes it through. -->
    <BackgroundTray
      tasks={pinnedBackgroundTasks}
      {modelName}
      visible={visible && shown}
      {embedded}
      onOpen={onOpenSubagent}
      onStop={!readOnly && supports("stop_task") ? stopTask : undefined}
    />
  {/snippet}
  {#snippet aheadCard(part: "all" | "goal" | "schedule", embedded: boolean, shown = true)}
    <AheadCard
      wakeup={aheadWakeup}
      jobs={aheadJobs}
      goal={aheadGoal}
      running={agentBusy}
      visible={visible && shown}
      {part}
      {embedded}
      onStopLoop={stopLoop}
      onCancelJob={cancelJob}
      cancelHint={agyStopsJob ? "Stops this scheduled task" : undefined}
      claudeJobs={agentKind === "claude"}
      onGoalPause={goalPause}
      onGoalResume={goalResume}
      onGoalClear={goalClear}
      {goalConfirm}
      onGoalAskMoved={reaskGoal}
    />
  {/snippet}

  {#snippet planCard(embedded: boolean, shown = true)}
    <PlanCard
      entries={pinnedPlan}
      running={agentBusy && planTouched}
      doing={store.activity?.kind === "tool" ? store.activity.detail : null}
      visible={visible && shown}
      {embedded}
    />
  {/snippet}

  {#snippet openCard(embedded: boolean, shown = true)}
    <OpenCard
      items={openShown}
      visible={visible && shown}
      {embedded}
      {readOnly}
      onReply={(item) => replyToOpen([item])}
      onReplyAll={replyToOpen}
      onJump={(item, which) => openReveal.jump({ openItem: item.id, which })}
      jumpDisabledReason={openJumpReason}
      hasBlock={(item) => openMarkers.get(item.id)?.latest !== undefined}
      showRequest={openShowRequest}
    />
  {/snippet}

  {#if workFolded && pinnedWork.length >= 2}
    <!-- Three or more kinds of work at once fold into one line. -->
    <WorkStrip
      parts={pinnedWork}
      plan={pinnedPlan}
      planRunning={agentBusy && planTouched}
      agents={pinnedAgents}
      tasks={pinnedBackgroundTasks}
      goal={aheadGoal}
      open={openShown}
      openRequest={openShowRequest}
      scheduled={aheadScheduled}
      {visible}
    >
      {#snippet agentRows(shown: boolean)}{@render agentsTray(true, shown)}{/snippet}
      {#snippet backgroundRows(shown: boolean)}{@render backgroundTray(true, shown)}{/snippet}
      {#snippet goalRows(shown: boolean)}{@render aheadCard("goal", true, shown)}{/snippet}
      {#snippet scheduleRows(shown: boolean)}{@render aheadCard("schedule", true, shown)}{/snippet}
      {#snippet planRows(shown: boolean)}{@render planCard(true, shown)}{/snippet}
      {#snippet openRows(shown: boolean)}{@render openCard(true, shown)}{/snippet}
    </WorkStrip>
  {:else}
    {#if pinnedAgents.length > 0}
      {@render agentsTray(false)}
    {/if}
    {#if pinnedBackgroundTasks.length > 0}
      {@render backgroundTray(false)}
    {/if}
    {#if aheadGoal !== null || aheadScheduled.count > 0}
      {@render aheadCard("all", false)}
    {/if}
    <!-- Directly above Tasks, so the task list stays nearest the composer. -->
    {#if openShown.length > 0}
      {@render openCard(false)}
    {/if}
    {#if showPlan}
      {@render planCard(false)}
    {/if}
  {/if}

  {#if wakeRequest !== null || wakeFailure !== null}
    <!-- Another agent's message waits for the user's OK to wake this one:
         asked here, where the user is looking, not only in Needs you. -->
    <WakeRequestBar request={wakeRequest} failure={wakeFailure} {visible} />
  {/if}

  {#if rewindIntent !== null}
    <RewindDialog
      intent={rewindIntent}
      report={rewindReport}
      conversationOnly={conversationOnlyRewind}
      onCancel={() => (rewindIntent = null)}
      onConfirm={confirmRewind}
      {onOpenFile}
    />
  {/if}

  {#if forkIntent !== null}
    <ForkDialog
      agents={availableForkAgents}
      sourceAgent={agentKind}
      nativeAt={forkIntent.nativeAt}
      restoreDraft={forkIntent.draft !== null}
      applying={forkIntent.applying}
      threads={threadsOn}
      onCancel={() => (forkIntent = null)}
      onConfirm={confirmFork}
    />
  {/if}

  {#if authServer !== null && session.workspace_id && agentKind === "claude"}
    <ConnectionDialog wsId={session.workspace_id} agent="claude" name={authServer} {visible}
      onClose={() => { authServer = null; sendCommand({type: "get_mcp"}, "MCP refresh not sent"); }}
      onConnected={() => { if (authServer) sendCommand({type: "reconnect_mcp", server: authServer}, "reconnect not sent"); }} />
  {/if}

  {#if menu === "mcp"}
    <McpPanel
      servers={store.mcpServers}
      onReconnect={(server) => sendCommand({ type: "reconnect_mcp", server }, "reconnect not sent")}
      onAuthenticate={session.workspace_id && agentKind === "claude" ? (server) => { authServer = server; menu = null; } : undefined}
      onToggleEnabled={(server, enabled) =>
        sendCommand({ type: "set_mcp_enabled", server, enabled }, "MCP change not sent")}
    />
  {/if}

  {#if store.promptSuggestion !== null && !agentBusy}
    <div class="suggestion-row">
      <button
        class="suggestion"
        title="suggested next prompt — click to use"
        onclick={() => {
          const text = store.promptSuggestion;
          store.promptSuggestion = null;
          if (text !== null) insertIntoComposer(session.id, text);
        }}
      >
        <span class="suggestion-mark">↳</span>
        <span class="suggestion-text">{store.promptSuggestion}</span>
      </button>
      <button
        class="suggestion-x"
        aria-label="dismiss suggestion"
        onclick={() => (store.promptSuggestion = null)}>×</button
      >
    </div>
  {/if}

  {#if agentKind === "claude" && store.exited === null && !readOnly}
    <ModsWorkbench transport={socket.nativeUi} host={chatEl} onDockWidth={(width) => (modDockWidth = width)} {visible} {focused} running={agentBusy} hasSurvey={store.questions.length > 0 || store.elicitations.length > 0} composer={composerApi} canEdit={!composerDisabled && store.pending.length === 0 && store.questions.length === 0 && store.elicitations.length === 0 && rewindIntent === null && forkIntent === null} canFocus={focused && !composerEngaged && !agentBusy && store.pending.length === 0 && store.questions.length === 0 && store.elicitations.length === 0 && rewindIntent === null && forkIntent === null} />
  {/if}

  <!-- The question an interrupting action asks (Esc or Stop, Clear goal),
       announced politely in the same words as its note. Mounted
       throughout, so it is read when it appears. -->
  <span class="sr-only" role="status" aria-live="polite">{armedConfirm?.spoken ?? ""}</span>

  {#if pendingBypassMode !== null}
    {@const warning = noPromptWarning(agentName, pendingBypassMode, agentBusy)}
    <ConfirmDialog
      title={warning.title}
      body={warning.body}
      confirmLabel={warning.confirmLabel}
      danger={true}
      onConfirm={confirmBypassMode}
      onCancel={() => (pendingBypassMode = null)}
    />
  {/if}

  {#if !readOnly}
  {#snippet branchContext()}
    {#if session.git}
      <BranchChip git={session.git} onOpen={() => session.git && openBranchChanges(session.git)} />
    {/if}
  {/snippet}
  {#snippet fileNotice()}
    {#if sandboxNotice !== null}
      <span class="sandbox-notice" role="status">
        <span class="sandbox-text">{sandboxNotice}</span>
        {#if !sandboxRow?.setup?.running}
          <button class="sandbox-act" onclick={() => (sandboxAsk = true)}>Set up</button>
          <button class="sandbox-act dismiss" aria-label="Dismiss the sandbox notice" title="Dismiss" onclick={() => (sandboxNoticeDismissed = true)}>✕</button>
        {/if}
      </span>
    {/if}
    <SameFileNotice sessionId={session.id} {visible} />
  {/snippet}
  <Composer
    {onTalk}
    voiceActive={voiceExchange !== null}
    bind:this={composerApi}
    onNativeEdit={agentKind === "claude" && mods.attached ? (request) => socket.nativeUi.request(request) : undefined}
    sessionId={session.id}
    imageInput={capabilities.image_input}
    onRecallWaiting={supports("cancel_queued") ? recallWaiting : undefined}
    view={quoteOwner}
    running={agentBusy}
    disabled={composerDisabled}
    disabledHint={preflightSignIn ? `sign in to ${agentName} first` : null}
    slashCommands={composerCommands}
    workspaceId={session.workspace_id ?? null}
    {terminals}
    context={session.git && !mastermindNeedsMcp ? branchContext : undefined}
    contextEnd={sameFile.notesFor(session.id).length > 0 || sandboxNotice !== null ? fileNotice : undefined}
    {focused}
    {visible}
    {onSubmit}
    {voiceTerms}
    onDraftState={(active) => (composerEngaged = active)}
    onIntent={wakeForTyping}
    onQuoteTags={(quotes) => (draftQuotes = quotes)}
    onInterrupt={interrupt}
    {stopConfirm}
    onCycleMode={cycleMode}
    {onSlash}
    newThread={threadActions && onStartThread
      ? { chatAgent: agentKind, chatModel: currentModel?.label ?? null, onStart: onStartThread }
      : null}
  />
  {/if}
</div>

{#if sandboxAsk && sandboxRow !== null}
  <SandboxSetupConfirm row={sandboxRow} name={agentName} onClose={() => (sandboxAsk = false)} />
{/if}

<style>
  /* A Codex chat on Windows without its sandbox: one quiet warn line in the
     composer's context row, with the setup and a dismiss. */
  .sandbox-notice {
    display: inline-flex;
    align-items: baseline;
    gap: 8px;
    min-width: 0;
    max-width: 100%;
    font-size: var(--text-xs);
    color: var(--warn);
  }
  .sandbox-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .sandbox-act {
    flex: none;
    appearance: none;
    border: 0;
    padding: 0;
    background: none;
    font: inherit;
    color: var(--accent);
    cursor: pointer;
  }
  .sandbox-act:hover { text-decoration: underline; text-underline-offset: 2px; }
  .sandbox-act.dismiss { color: var(--muted); }
  .sandbox-act:focus-visible { outline: 2px solid var(--focus-ring); outline-offset: 1px; border-radius: 2px; }
  .chat {
    box-sizing: border-box;
    position: relative; /* anchors the rewind dialog + /mcp panel overlays */
    height: 100%;
    display: flex;
    flex-direction: column;
    min-height: 0;
    background: var(--term-bg);
    color: var(--fg);
    font-family: var(--chat-font-family);
    --text-xs: max(9px, calc(var(--chat-font-size) - 2px));
    --text-sm: max(10px, calc(var(--chat-font-size) - 1px));
    --text-md: var(--chat-font-size);
    /* The transcript's column IS the Reading Width setting (--chat-measure):
       a min() with 48em here once made every value above 48em a no-op. The
       default is 48em of the default text (~100 characters); the document
       views use the same width (previews/MarkdownView). */
    --chat-column: var(--chat-measure);
    --text-lg: calc(var(--chat-font-size) + 2px);
  }
  .chat:not(.visible) .status-spark,
  .chat:not(.visible) .status-label,
  .chat:not(.visible) .compaction-progress > span {
    animation: none;
  }
  .transcript {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    /* The reading anchor + history spacer are the one anchoring mechanism on
       every engine; Chromium's native anchoring would correct the same shift
       a second time. */
    overflow-anchor: none;
    scrollbar-width: thin;
    scrollbar-color: color-mix(in srgb, var(--fg) 22%, transparent) transparent;
    padding: 14px 18px;
    display: flex;
    flex-direction: column;
  }
  /* The pane clips at its padding box and the transcript fills it edge to
     edge — the global outside ring (app.css) would be cut on three sides, so
     paint it inside. */
  .transcript:focus-visible {
    outline-offset: -2px;
  }
  /* One real column element, not per-child margin tricks (a block's own
     margin shorthand silently defeated those). It GROWS with content
     (flex-basis auto, no shrink), so children with overflow!=visible
     (tool cards, zero automatic min-size) are never squeezed by an
     overflowing transcript — and it fills the viewport when short, so
     .empty can center in it. */
  .column {
    --row-gap: 3px;
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    gap: var(--row-gap);
    width: 100%;
    max-width: var(--chat-column);
    margin: 0 auto;
  }
  /* Activity lines (tool runs, thoughts, finished work, wakes) are the
     margin notes to the prose: one quieter tone, clustered tight, with a
     little air where prose begins and ends so messages stay the page's
     voice. */
  .column {
    --activity-fg: var(--muted);
  }
  .column > :global(.activity + .activity) {
    margin-top: -2px;
  }
  /* Below prose the message's hover rail already holds the space; above
     it, a cluster ends with a breath. */
  .column > :global(.activity + .msg.agent) {
    margin-top: 5px;
  }
  /* Blocks size to content and never absorb shrink: a tool card
     (overflow:hidden → zero automatic min-size) would otherwise collapse to
     its borders in a tall transcript. Agent prose and cards stretch to the
     column width (default align); user bubbles opt out via align-self. */
  .column > :global(*) {
    flex: none;
  }
  .source-block {
    display: flex;
    flex-direction: column;
    gap: 3px;
    width: 100%;
  }
  /* The composer and its satellites share the column; their 18px side
     padding rides OUTSIDE the measure so text edges line up with it. */
  .chat > :global(.composer),
  .chat > .suggestion-row {
    width: 100%;
    max-width: calc(var(--chat-column) + 36px);
    margin-left: auto;
    margin-right: auto;
    box-sizing: border-box;
    --composer-pad-x: 18px;
    padding-left: var(--composer-pad-x);
    padding-right: var(--composer-pad-x);
  }
  /* No full-width rule under a centered column — the input's own border
     is the boundary (the Claude Desktop treatment). */
  .chat > :global(.composer) {
    border-top: none;
    /* Room for the card's shadow to fall before the pane's edge. */
    padding-bottom: 14px;
  }
  /* The pinned cards (subagents, background, plan) keep their borders on
     the column's text edges and stack 6px apart. */
  .chat > :global(.plan-card),
  .chat > :global(.open-card),
  .chat > :global(.ahead.pinned-card),
  .chat > :global(.strip),
  .chat > :global(.tray),
  .chat > :global(.wake-card) {
    width: calc(100% - 36px);
    max-width: var(--chat-column);
    margin: 6px auto;
    box-sizing: border-box;
  }
  .chat > :global(:is(.tray, .plan-card, .open-card, .wake-card, .ahead, .strip) + :is(.tray, .plan-card, .open-card, .wake-card, .ahead, .strip)) {
    margin-top: 0;
  }
  .startup-detail {
    font-size: var(--text-sm);
    color: var(--muted);
  }
  .empty {
    margin: auto;
    color: var(--muted);
    font-size: var(--text-sm);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
  }
  .history-more {
    align-self: center;
    margin: 2px 0 10px;
    padding: 3px 10px;
    border: 1px solid color-mix(in srgb, var(--edge) 72%, transparent);
    border-radius: 999px;
    background: color-mix(in srgb, var(--fg) 3%, transparent);
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
  }
  .history-more:hover {
    color: var(--fg);
    border-color: color-mix(in srgb, var(--accent) 48%, var(--edge));
  }
  .history-sentinel {
    width: 100%;
    height: 1px;
    pointer-events: none;
  }
  .history-spacer,
  .later-spacer {
    flex: none;
    height: 0;
  }
  .history-later {
    margin-top: 10px;
  }
  .msg {
    word-break: break-word;
    line-height: var(--chat-line-height);
    font-size: var(--text-md);
    animation: rise 0.15s ease; /* @keyframes rise lives in app.css */
  }
  @media (prefers-reduced-motion: reduce) {
    .msg {
      animation: none;
    }
  }
  /* User messages: quiet bubbles RIGHT-ALIGNED inside the column, agent
     prose plain from the left — the Claude Desktop shape. Longhand
     margins only: a shorthand here once zeroed the column's centering. */
  .msg.user {
    align-self: flex-end;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    max-width: min(85%, 40rem);
    /* A new turn starts here: the gap above a question is the widest in the
       transcript, so turns separate at a glance while scrolling. */
    margin-top: 22px;
    margin-bottom: 8px;
  }
  .msg.user .bubble {
    background: color-mix(in srgb, var(--fg) 6%, transparent);
    border-radius: 18px;
    padding: 9px 16px;
    max-width: 100%;
  }
  .attach {
    color: var(--muted);
    font-size: var(--text-sm);
    margin-top: 2px;
  }
  /* The message's pictures sit above its bubble, on the user's side. */
  .sent-images {
    max-width: 100%;
    margin-bottom: 6px;
  }
  .bubble-row > .sent-images {
    margin-bottom: 0;
  }
  .pending-msg .sent-images {
    opacity: 0.55;
  }
  .bubble-meta {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  /* A thread's context from its parent: one muted line above the user's
     words, opening to the quoted lines as plain text. */
  .thread-context {
    max-width: 100%;
    margin-bottom: 6px;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .thread-context summary {
    display: flex;
    align-items: center;
    gap: 6px;
    width: fit-content;
    margin-left: auto;
    cursor: pointer;
    user-select: none;
    list-style: none;
  }
  .thread-context summary::-webkit-details-marker {
    display: none;
  }
  /* The app's quiet chevron, not the browser's triangle. */
  .thread-context summary::after {
    content: "";
    width: 5px;
    height: 5px;
    margin-right: 2px;
    border-right: 1.3px solid currentColor;
    border-bottom: 1.3px solid currentColor;
    opacity: 0.55;
    transform: rotate(-45deg);
    transition: transform 0.12s ease;
  }
  .thread-context[open] summary::after {
    transform: translateY(-2px) rotate(45deg);
  }
  .thread-context summary:hover,
  .thread-context[open] summary {
    color: var(--fg);
  }
  .thread-context summary:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 3px;
  }
  .context-lines {
    margin-top: 6px;
    padding: 7px 10px;
    max-height: 16em;
    overflow-y: auto;
    border-left: 2px solid var(--edge);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    line-height: 1.5;
  }
  /* A message that arrived through the agent's Remote Control bridge (phone /
     claude.ai): a quiet accent tag under the bubble — same pill language as
     the header chip, so the two read as one feature. */
  .origin {
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--accent);
    border: 1px solid color-mix(in srgb, var(--accent) 40%, var(--edge));
    border-radius: 999px;
    padding: 0 6px;
    line-height: 1.5;
  }
  /* The daemon's own message (a restart pick-up), not a feature: muted, so
     it reads as provenance rather than as another chip to act on. */
  .origin.auto {
    color: var(--muted);
    border-color: var(--edge);
  }
  /* Undelivered messages occupy the transcript tail, not fixed composer
     chrome. The transcript's own scrollbar can therefore move a large queue
     out of the way while the pending state remains visible at the live end. */
  .pending {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-top: 8px;
    padding-bottom: 10px;
  }
  /* A pending bubble is half-present — not in the conversation yet (waiting
     for the agent's next step, or for the turn to end). Reuses .msg.user's
     right-alignment so the queued→sent transition is visually continuous:
     the same bubble un-fades and moves up into the transcript on delivery.
     Tighter margins than an inline turn (the stack sets its own gap). */
  .pending-msg {
    margin-top: 0;
    margin-bottom: 0;
  }
  .pending-msg .bubble {
    opacity: 0.55;
    /* Outline, not border: follows the radius with zero layout shift. */
    outline: 1px dashed color-mix(in srgb, var(--fg) 30%, transparent);
    outline-offset: -1px;
  }
  /* Dropped (e.g. the agent process died before delivery): the text stays
     readable — no strikethrough — so it can be copied and re-sent by hand. */
  .pending-msg.dropped .bubble {
    outline-style: solid;
    outline-color: color-mix(in srgb, var(--err) 45%, transparent);
  }
  .send-now-btn {
    flex: none;
    background: none;
    border: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
    padding: 3px 4px;
    border-radius: 6px;
    transition:
      color 0.12s ease,
      background 0.12s ease;
  }
  .send-now-btn:hover,
  .send-now-btn:focus-visible {
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 9%, transparent);
  }
  .delivery {
    color: var(--muted);
    font-size: var(--text-xs);
    margin-top: 2px;
  }
  .delivery.dropped {
    color: var(--err);
  }
  .msg.agent {
    position: relative;
    /* A reply stops short of the column's right edge, where the user's
       bubbles end: the two voices never share a right margin, and a long
       line reads shorter than the bubble above it (the desktop apps' 92%). */
    padding: 2px 8% 2px 0;
  }
  /* On pointer devices the action cluster floats at the message's bottom
     right, over the gap below it (AgentMessageMeta), and takes no space; a
     closing paragraph keeps no bottom margin, so a reply ends where its last
     line does. */
  .msg.agent > :global(.md > p:last-child) {
    margin-bottom: 0;
  }
  /* Touch: nothing hovers, so the cluster is shown inline — it follows the
     last word and takes a line of its own only when that line is full, with
     no row reserved under every message. The markdown shell is
     layout-neutral (its children lay out here; inherited type still applies)
     and a closing paragraph goes inline; any other closing block (list,
     table, code) keeps its box, and the cluster starts flush below it. */
  @media (hover: none) {
    .msg.agent > :global(.md) {
      display: contents;
    }
    .msg.agent > :global(.md > p:last-child) {
      display: inline;
    }
    .msg.agent:not(:has(> :global(.md > p:last-child))) :global(.agent-message-meta) {
      margin-left: 0;
    }
  }
  /* While a message streams the cluster has nothing to act on. */
  .msg.agent.streaming :global(.agent-message-meta) {
    display: none;
  }
  .notice {
    color: var(--muted);
    font-size: var(--text-sm);
    text-align: center;
    padding: 6px 0;
  }
  .live-signin {
    padding: 12px 0 4px;
  }
  .limit-line {
    padding: 6px 0;
  }
  .notice.error {
    color: var(--err);
  }
  /* A turn the user stopped: where the work ends, in the rows' own voice —
     at their edge with a stop mark, not a word adrift mid-column. */
  .notice.stop {
    display: flex;
    align-items: center;
    gap: 7px;
    text-align: left;
    padding: 4px 0;
  }
  .stop-mark {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 2px;
    background: color-mix(in srgb, var(--muted) 80%, transparent);
  }
  .runtime-error {
    max-width: 64ch;
    margin: 24px auto 8px;
    padding: 16px 20px;
    border: 1px solid var(--edge);
    border-radius: 10px;
    text-align: left;
  }
  .runtime-error p {
    color: var(--fg);
    margin: 8px 0 12px;
  }
  .mcp-recovery-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-bottom: 10px;
  }
  .mcp-settings-action {
    width: fit-content;
    padding: 4px 10px;
    border: 1px solid var(--edge);
    border-radius: 6px;
    background: var(--bg);
    color: var(--fg);
    font: inherit;
    cursor: pointer;
  }
  .mcp-settings-action.quiet {
    background: transparent;
    border-color: transparent;
    color: var(--muted);
  }
  .mcp-settings-action:hover:enabled {
    background: var(--row-hover);
  }
  .mcp-settings-action:disabled {
    color: var(--muted);
    cursor: wait;
  }
  .mcp-settings-action:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
  }
  .runtime-error details {
    color: var(--muted);
  }
  .runtime-error summary {
    cursor: pointer;
  }
  .runtime-error pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--text-xs);
  }
  /* "✳ 9m 43s · 12.3k tokens · 1 running task · Running tools…" — every
     part journal-derived (turn start, turn_tokens, the live sets, the phase),
     separated by quiet middots so the line reads as one sentence. */
  .status-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 6px;
    padding: 8px 0 2px;
    color: var(--muted);
    font-size: var(--text-sm);
  }
  /* A turn the agent started itself: a quiet marker above its reply. */
  .wake {
    display: flex;
    align-items: baseline;
    gap: 6px;
    width: 100%;
    min-width: 0;
    padding: 2px 0;
    border: none;
    background: none;
    font: inherit;
    text-align: left;
    color: var(--activity-fg, var(--muted));
    font-size: var(--text-xs);
    line-height: 1.4;
    cursor: default;
  }
  .wake > svg {
    flex: none;
    align-self: center;
  }
  /* One line until opened: a reason or a check can run to a paragraph. */
  .wake-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wake:global([data-open]) .wake-text {
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .goal-line.done .goal-glyph {
    color: var(--accent);
  }
  .goal-line.warn .goal-glyph {
    color: var(--warn);
  }
  .goal-label {
    color: color-mix(in srgb, var(--activity-fg, var(--muted)) 70%, var(--fg));
  }
  .status-part {
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .status-row > :is(.status-elapsed, .status-part) + :is(.status-part, .status-label)::before {
    content: "·";
    margin-right: 6px;
    color: color-mix(in srgb, var(--muted) 60%, transparent);
  }
  .status-spark {
    display: inline-flex;
    animation: spark-pulse 1.6s ease-in-out infinite;
  }
  .status-label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    animation: label-pulse 1.6s ease-in-out infinite;
  }
  /* Hidden document: nobody sees the shimmer — stop burning frames for the
     length of an agent turn (the html.app-hidden contract; see app.css). */
  :global(html.app-hidden) .status-spark,
  :global(html.app-hidden) .status-label,
  :global(html.app-hidden) .compaction-progress > span {
    animation-play-state: paused;
  }
  /* Ellipsis that breathes with the spark, without layout shift. */
  .status-label::after {
    content: "…";
  }
  /* Elapsed counter: a still, muted number beside the pulsing label (only
     appears past 5s). No animation — reduced-motion safe by construction. */
  .status-elapsed {
    font-variant-numeric: tabular-nums;
    color: color-mix(in srgb, var(--muted) 80%, transparent);
  }
  /* Compaction has no honest percentage on either agent wire. Show a bounded
     indeterminate track instead of inventing one; start/completion still come
     from journaled protocol events, so reconnect never resets the truth. */
  .compaction-progress {
    position: relative;
    width: clamp(48px, 12vw, 112px);
    height: 2px;
    overflow: hidden;
    border-radius: 999px;
    background: color-mix(in srgb, var(--edge) 65%, transparent);
  }
  .compaction-progress > span {
    position: absolute;
    inset-block: 0;
    width: 42%;
    border-radius: inherit;
    background: var(--accent);
    animation: compact-sweep 1.35s ease-in-out infinite;
  }
  @keyframes compact-sweep {
    from {
      transform: translateX(-110%);
    }
    to {
      transform: translateX(340%);
    }
  }
  @keyframes spark-pulse {
    0%,
    100% {
      opacity: 1;
      transform: scale(1);
    }
    50% {
      opacity: 0.45;
      transform: scale(0.88);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .status-spark,
    .status-label,
    .compaction-progress > span {
      animation: none;
    }
    .compaction-progress > span {
      inset-inline-start: 29%;
    }
  }
  .bubble-row {
    display: flex;
    align-items: center;
    gap: 6px;
    max-width: 100%;
  }
  /* A subagent's conversation is read-only: nothing to fork or rewind. */
  .chat.read-only .message-action {
    display: none;
  }
  .message-action {
    background: none;
    border: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-md);
    cursor: pointer;
    padding: 0 2px;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }
  .msg.user:hover .message-action,
  .message-action:focus-visible {
    opacity: 1;
  }
  .message-action:hover {
    color: var(--accent);
  }
  /* The ✕ on a queued bubble: pull it back before the agent sees it. Quiet by
     default (mirrors .rewind-btn), reveals on hover/focus of the pending row,
     and warms to --err on hover since it discards. */
  .cancel-btn {
    background: none;
    border: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-sm);
    line-height: 1;
    cursor: pointer;
    padding: 0 2px;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }
  .pending-msg:hover .cancel-btn,
  .cancel-btn:focus-visible {
    opacity: 1;
  }
  .cancel-btn:hover {
    color: var(--err);
  }
  /* ✎ on a waiting bubble: take it back to the composer. Same quiet reveal
     as ✕ (opacity only, so hovering never moves the row). */
  .edit-btn {
    display: inline-flex;
    align-items: center;
    background: none;
    border: none;
    color: var(--muted);
    cursor: pointer;
    padding: 0 2px;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }
  .pending-msg:hover .edit-btn,
  .edit-btn:focus-visible {
    opacity: 1;
  }
  .edit-btn:hover {
    color: var(--accent);
  }
  @media (hover: none) {
    .edit-btn,
    .cancel-btn {
      opacity: 1;
    }
  }
  /* The stack's one Send now, under its last bubble on the user's side. */
  .pending-actions {
    display: flex;
    justify-content: flex-end;
  }
  .suggestion-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px 10px 0;
    animation: rise 0.15s ease; /* @keyframes rise lives in app.css */
  }
  .suggestion {
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
    min-width: 0;
    background: none;
    border: 1px dashed color-mix(in srgb, var(--accent) 40%, var(--edge));
    border-radius: 999px;
    padding: 2px 12px;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-sm);
    cursor: pointer;
    transition:
      color 0.12s ease,
      border-color 0.12s ease;
  }
  .suggestion:hover {
    color: var(--fg);
    border-color: var(--accent);
  }
  .suggestion-mark {
    color: var(--accent);
    flex: none;
  }
  .suggestion-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .suggestion-x {
    background: none;
    border: none;
    color: var(--muted);
    cursor: pointer;
    padding: 0 4px;
    font-size: var(--text-md);
    flex: none;
  }
  .suggestion-x:hover {
    color: var(--fg);
  }
  .jump {
    position: sticky;
    bottom: 8px;
    align-self: center;
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    /* No net height in the column (its own plus the column's gap): it
       appears and goes as the reader leaves and reaches the bottom, and a
       row coming and going there clamped scrollTop — a snap on every
       arrival at the live edge. */
    margin-top: calc(-28px - var(--row-gap));
    padding: 0;
    font: inherit;
    font-size: var(--text-md);
    line-height: 1;
    /* A real control over the text it floats on: a small raised disc, not a
       bare glyph the words show through. */
    color: var(--muted);
    background: var(--overlay-bg);
    border: 1px solid var(--edge);
    border-radius: 999px;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.1);
    cursor: pointer;
    transition:
      color 0.12s ease,
      transform 0.12s ease;
  }
  .jump:hover,
  .jump:focus-visible {
    color: var(--fg);
  }
  .jump:hover {
    transform: translateY(1px);
  }
  .jump:focus-visible {
    outline: 1px solid var(--focus-ring);
    outline-offset: 2px;
  }
</style>
