# web-ui/src/lib/chat — the structured chat surface

Orientation for coding agents. This area is the front half of chat mode: the UI for Claude, Codex, Antigravity, Grok and Cursor. Back half: [chimaera-agent](../../../../crates/chimaera-agent/AGENTS.md). Svelte 5 runes; Node 26. Parent map: [AGENTS.md](../../../../AGENTS.md). Rules: [web-ui.md](../../../../.claude/rules/web-ui.md). All detail, by topic: [REFERENCE.md](REFERENCE.md).

## The one flow to hold in your head

```
daemon  ──WS /ws/chat/{id}──▶  chatWs.ts (ChatSocket)
                                   │  auth(last_seq) → ready(head) → batch replay → live ev
                                   ▼
                              store.svelte.ts (ChatStore.apply)   ← the reducer
                                   │  seq-dedupe, folds events into `blocks`
                                   ▼
                              ChatView.svelte  ← renders blocks + composer + overlays
                                   │  user types ─▶ socket.send(AgentCommand)
                                   └──────────────────────────────────────────▶ daemon
```

## File map

| Files ([in full](REFERENCE.md#file-map-in-full)) | What they own |
|---|---|
| `store.svelte.ts` | `ChatStore`: the reducer and all view state. |
| `chatWs.ts`, `cooperativeQueue.ts` | `ChatSocket`: auth, reconnect, gap replay, ordered dispatch. |
| `chatPool.ts`, `chatPoolRegistry.ts` | Warm store and socket per session; the registry App imports. |
| `ChatView.svelte` | The host: transcript window, composer, overlays. |
| `transcriptWindow.ts`, `readingAnchor.ts`, `heightModel.ts` | Window math, reading anchor, row heights. A row that draws shorter than its text (a folded user message, `userFold.ts`; a quote drawn as one tag) is weighed as drawn. |
| `Markdown`, `streamSegments.ts`, `revealLedger.ts`, `tables.ts`, `spacedLinks.ts`, `fileUrls.ts`, `markedExtensions.ts`, `MathText`, `math.ts` | Sanitized prose and math, streamed; a link or embed whose file path has raw spaces still links (`spacedLinks.ts`), and a local `file:` URL is the path it names (`fileUrls.ts`). A file link opens here or beside (⌘/Ctrl-click, a middle click, its right-click menu); the layout decides where ([open beside](../../../../docs/features/workbench.md#splitting-tabs--drag-and-drop)). |
| `ChatHeader`, `ModelPicker`, `EffortPopover`, `capabilities.ts`, `modeGuard.ts` | Header controls from capabilities. `EffortPopover` fits the native labels and stacks the options in narrow windows. The session's links and changed files sit ahead of the usage meter (a snippet the pane fills). `modeGuard.ts` identifies no-prompt ("Full access") modes across all agents, gates first-pick confirmation via `ConfirmDialog`, and keeps `Shift+Tab` cycling from landing in Full access. No stop button: that is the composer's, so nothing here comes or goes with a turn. On a Windows daemon the mode menu tags modes that run commands without a sandbox from `sandboxNote` (`../workspace/agentSandbox.ts` `modeSandboxNote`, which `ChatView` derives and also turns into a Codex chat's notice in the composer's context row). |
| `Composer`, `composer.ts`, `composerHeight.ts`, `composerBus.ts`, `drafts.ts` | Input, slash completion, inserts (saved at the insert: a gesture that also re-tiles the window remounts the composer before its effects run), drafts; its root names the chat (`data-chat-session`) and the pane's reference band (`data-drop-band`); one context row for branch/worktree and notices, only when populated (linked terminals are the header's pills); its action button is send, or stop whenever the agent works (the chat's only stop button); terminal completion opens through `@term`, with no permanent launcher. A keystroke is one layout and no style write: WebKit re-walks every compositing layer on a style change to a positioned element ([why](REFERENCE.md#file-map-in-full)). The agent's slash catalog is kept to 256 rows (`store.svelte.ts`, the daemon's `SLASH_COMMANDS_CAP`); models and modes stay at 64. |
| `stopConfirm.ts` + `StopNote.svelte` | Esc / Stop / Clear goal ask once ("Also stops 2 subagents · Esc again to stop") when that action also ends background subagents or workflows, the line above the control pressed and worded by the real gesture; otherwise they act at once. |
| `agentMentions.ts`, `agentRoster.ts` | `@agent:<session id>`: another agent referenced in a message, a chip in the draft and a tag in every transcript ([feature](../../../../docs/features/agent-communication.md#referencing-an-agent-in-a-message)). `agentRoster.ts` is the leaf App fills. |
| `uploadTokens.ts`, `uploadChips.ts`, `ComposerMentions`, `terminalMentions.ts` | Atomic mention tokens in the draft. A terminal's is `@term:“<label>”` (curly quotes: macOS smart quotes rewrote the straight ones and broke the chip), and a system substitution inside any token is undone. A whole `@"…"` mention (a local drop's real path) is plain text, not a token: `shared/fileRef.ts` reads one whose quote smart quotes curled, and `expandUploadMentions` sends it straight. |
| `voice*.ts`, `VoiceMeter` | Voice dictation. `voiceCapture.ts` also exposes `openMicrophone` for kai. Each consumer stops its own tracks. Only the kai pane supplies `ChatView` with `onTalk` for the composer waveform and `voiceExchange` for private live captions. Position spoken lines by the store’s virtual total, outside the journal. A running handoff must preserve the spoken question. |
| `images.ts`, `AttachmentStrip`, `ImagePreview` | Image attachments and tiles. A sent tile, like a file chip, a mention chip and an embed card, is a `../shared/fileHandle.ts` handle: drag onto the composer, or right-click → Reference in chat ([drops](../../../../docs/features/drag-drop-and-uploads.md#a-file-a-chat-already-shows)). |
| `ToolCallCard`, `ToolGlyph`, `ToolGroup`, `ChangeSize`, `toolLabels.ts`, `toolArgs.ts` | Tool calls, their icons and one-line labels, a run's and an edit's change size, and what an opened row lists. |
| `FailureRow`, `failureText.ts` | A failed turn or error line with a short headline and expandable details. `ChatView` gives Claude’s enterprise MCP startup error and Codex’s required Chimaera MCP failure a recovery card. Ordinary chats save the provider’s opt-out before retrying. A bound Mastermind needs the tools and shows recovery guidance. |
| `DiffView`, `lineDiff.ts` | One file's change as changed lines; shared by edit rows and the approval card. |
| `Activity*`, `CompactActivity`, `activityFold.ts`, `FinishedFold`, `FinishedRow` | Compact/summary live & settled activity timelines (default `compact`) and detailed settled folds (`chat.activityView`). |
| `ThoughtRow`, `thoughtText.ts`, `HookRow`, `hookNotice.ts`, `statusWord.ts` | Thought and hook lines; status word. |
| `AgentsTray`, `BackgroundTray`, `PlanCard`, `AheadCard`, `OpenCard`, `WorkStrip`, `workStrip.ts` | Pinned work cards; one shared inventory folds three or more kinds (tasks and open items among them) into a labelled strip; Running groups background agents and commands behind an activity icon. Idle tasks fold without adding a status label or refresh action; task tools own completion. A recurring job's "ends" date is the agent's own (`ahead.ts` `jobEndsAtMs`: `expires_at_ms`, else 7 days from creation). |
| `subagent*.ts`, `SubagentBanner`, `SubagentChip`, `ModelChip` | A subagent as a read-only chat. |
| `openItems.ts`, `OpenItemRow`, `OpenCard`, `OpenGlyph`, `OpenTurnBlock`, `RecommendedTag`, `openReveal.svelte.ts`, `chatReveal.ts` | An agent's open items (`open_items` level-set with `closed`; [design](../../../../docs/design/dashboard-redesign-plan.md#open-items)): the pure parse, turn summary and prose (`parseOpenItems`, shared with the dashboard), the one-line row both surfaces draw (the pick led by the small "Recommended" tag, `RecommendedTag`, in the host's body type), the card above Tasks (no inner scroll box), the block at the end of a turn's answer ("Left open for you", a decided item's "Went with" line), and the links that scroll to it. `chatReveal.ts` is the leaf the dashboard asks through. |
| `ThreadSuggestionCard`, `ThreadOptions`, `threadOptions.ts`, `NewThreadPopover`, `threadContext.ts`, `ThreadGlyph` | Threads (a conversation started under this one; off with `agents.threads.enabled`, read through `settings/store.svelte.ts` `threadsEnabled`). An agent's suggestion is a `thread_suggestion` block, upserted by id where the first event landed (`started` and `closed` merge in later, never blanking a field): offered with Options, "Do it here" and Start thread (Start session when the agent proposed it as a session of its own, `standalone`, or the user picked that under Options' "Start as"), then a "Started" line that opens it, "Doing it here", or one muted line once dismissed. The composer's thread button opens `NewThreadPopover` (the draft as the first message, cleared once started); the rail's agent-row menu opens the same card beside the row ("New thread…", its `anchor` prop: fixed, top-aligned to the row's right, kept inside the window, `data-overlay`; App loads it on demand, never in the entry). The card opens folded: the first message (one line, growing), a line saying what the thread will be (`threadChoiceLine`: agent, model, worktree, context, said even when unchanged) that unfolds the rows, and Start (⌘/Ctrl-Enter from anywhere in it; a bare Enter while nothing is typed). All share the Agent / Model / Worktree rows (`ThreadOptions`; fallbacks in `threadOptions.ts`); the New thread card alone adds Context (`choice.context`; absent hides the row, as does a session of its own), and they call ChatView's `onStartThread` (the rail's, `LayoutCtrl.startThreadFrom`). A thread started with context opens with a message the daemon wrote (origin `thread`): `threadContext.ts` `parseThreadContext` splits it, and the transcript draws a closed "Context from <name>" line (the quoted lines as plain text) above the user's own words, delivered and queued alike; `heightModel.ts` weighs it the same way. A thread's reply has a send-to-parent action (`AgentMessageMeta` `onSendToParent`). |
| `replyTags.ts`, `SelectionReply`, `ReplyBox` | Replies as tags: `◇ question` and `“passage…` short forms on the composer's one token machinery (`uploadTokens.ts`), expanded on send to quoted lines; the reply box at a transcript selection; the reply box the dashboard mounts (lazily: keep it out of the entry). A sent message is cut back into its tags (`sentTagSegments`): rendering only, the agent got the quoted lines. |
| `ReplyMarks`, `replyMarks.ts`, `replyMarksDom.ts` | A draft's quoted passages stay marked in the transcript (nothing drawn on them); a sent quote tag leads back to its passage ([feature](../../../../docs/features/chat-mode.md#the-transcript)). The draft owns the marks: every composer publishes what its quote tags stand for (`onQuoteTags` → `replyMarks.ts` `publishQuotes`); a tag carries the session its passage is from (`from`), and that session's transcript paints it, whichever composer holds the tag. A mark is a Custom Highlight range, found again by block uid, offset and words after its row remounts; never a wrapper element in a message. A tag in kai's composer marks its passage in the source chat. |
| `AgentMessageCards`, `agentMessages.ts`, `WakeRequestBar` | Other agents' messages and wake requests; a proposed thread's waiting report is the same bar, untinted ([feature](../../../../docs/features/agent-communication.md#a-proposed-threads-report)). |
| `PermissionCard`, `approval.ts`, `QuestionCard`, `PlanApprovalCard`, `Elicitation*` | Answers to the agent; an approval shows its command or diff, read from the tool row it points at. |
| `RewindDialog`, `ForkDialog`, `AgentMessageMeta` | Rewind, fork, message actions. |
| `McpPanel`, `UsagePanel`, `UsageMeter` | `/mcp`, `/usage` and the usage meter (its popover also holds a Claude chat's Auto-compact switch: `store.autoCompact` from the `auto_compact` read-back, `set_auto_compact` capability; `store.autoCompactDisabledBy` disables it, reading Off, "set off by <var>"; `store.contextCompactAt`, the `context_usage` event's `auto_compact_at`, draws a notch on the Context bar and "Auto-compact at N%", hidden while it is off; a Codex chat shows the line without a switch). |
| `LimitCard`, `limitCard.ts` | The transcript-tail line while the agent reports the account's limit as reached (`store.rateLimit.limitReached`): what was hit and when it resets, as a quiet notice with a muted link to the sign-in for another account (never a call to action); only where `canSwitchAccount` (the catalog row's `sign_in` descriptor) holds. A `mode_switch` with `sign_in` drops the old account's limit state. |
| `ArtifactGallery`, `artifacts.ts`, `embeds.ts`, `FileChip`, `ProseChip`, `hoverTargets.ts` | Embeds, written files, hover previews. A `.pptx` slide the prose embeds (`deck.pptx#slide=3`, `#slide=id:257`, `&click=2`) is drawn live, sized by how many stand together (`slideRuns.ts`: one alone as a picture is, two as halves, three or more a strip of thirds; a run still streaming is held at the strip's size and only ever grows, once) ([reference](REFERENCE.md#file-map-in-full)); "Written this turn" leaves out files in a plugin's output folder and the agent CLI's tool results (`keptByMachinery`). |
| `paths.ts`, `linkContext.ts`, `UserText`, `UserFold`, `userFold.ts` | Path links (App registers their context through the `linkContext.ts` leaf); the user-message bubble; the fold of a long one (first lines, "Show more"; the view keeps what was unfolded, and find opens the message it lands in). A page's send (`origin: "page"`) shows the user's words without its `[from the page “…”]` lead (`shared/pageMessage.ts` `splitPageMessage`, delivered and queued alike) and a quiet "from <page>" tag; `EmbedResolver.chat` (`embeds.ts`) tells an HTML card which chat's answer it is in, the one place its page may send. |
| `runCommand.ts`, `runFit.ts` | Run buttons on settled shell fences: which fences, the typed text; App picks the terminal. Fences follow the target terminal's shell flavor (`shared/shell.ts`, `App`'s `runShellFor`; the rule is `runFit.ts`): PowerShell fences run only into PowerShell and `cmd`/`bat` only into cmd.exe, every other shell fence (`bash`, `zsh`, `sh`, `console` …) everywhere; with no live terminal of a known flavor in the workspace a PowerShell or cmd fence has no Run button. The button's flavor is a guess: the fence language rides the run, and `deliverRun` checks it against the receiving terminal's own row just before typing, sending nothing and flashing one message when they do not fit. `ChatView` derives the chat's Run shell once and each settled `Markdown` re-checks its buttons when it changes (`decorateRunTargets` takes back its own button from a fence the shell no longer reads). |
| `ChatFind`, `chatFind.ts`, `quoteSelection.ts` | Find in chat; quote a selection. |
| `nativeUi.ts`, `mods.svelte.ts`, `Mod*.svelte`, `modClient.ts`, `nativeComposer.ts` | [Claude Mods](REFERENCE.md#claude-mods): never journaled or replayed. |

## State owners

| State | Owner | Who mutates |
|---|---|---|
| `blocks`, `pendingSends`, plan, open items, subagents, flags | `ChatStore` | `apply` and store methods only. |
| A thread suggestion's state (`thread_suggestion` block) | `ChatStore` | `apply` only; the card's choices are its own until Start. |
| A reveal request waiting for a chat's view | `chatReveal.ts` | `requestChatReveal`; the view's `openItemReveal` takes it. |
| Which passages are marked for a draft | The composers' drafts (their quote tags), gathered in `replyMarks.ts`'s registry | `Composer` reports them, `ChatView` publishes; `ReplyMarks` only paints. Where each was made: `replyMarks.ts` `sessionAnchors`, in memory. |
| Which long user messages are unfolded | `ChatView` (`unfoldedUsers`) | `UserFold`'s control, find and a quote's way back. |
| Waiting messages taken back to edit (`editing`, `edited`) | `ChatStore` | `requestEdit` / `takeEdited` / `releaseEdits`; only a live `cancelled` returns words, never replay. |
| Socket, resume `lastSeq` | `ChatSocket` | The socket; it feeds the store. |
| Warm entries, scroll cursor | `chatPool.ts` | Acquire; App disposes. |
| Drafts, dictation | `drafts.ts`, `Dictation` | `Composer`; `Dictation`. |

## Invariants / gotchas

- **Render agent output only through `Markdown.svelte`'s sanitizer** ([render](REFERENCE.md#render-and-sanitizer-invariants)).
- **Streaming is never more permissive than settle** ([pipeline](REFERENCE.md#the-streaming-render-pipeline)).
- **Trust the daemon's seq: a gap heals by replay, and fork points are event-backed** ([reducer](REFERENCE.md#reducer-invariants)).
- **A permission decision is recorded on its tool row, not as a transcript line** (`decision` on the block; a line only when no row exists), so approved calls fold as one run.
- **A queued send becomes a block only once read, and agents' messages are cards** ([reducer](REFERENCE.md#reducer-invariants)).
- **The reducer's vocabulary is pinned by daemon-written fixtures.** `net/fixtures/wire/chat-events.json` (every `AgentEvent` variant, written by chimaera-agent's wire test) goes through `ChatStore.apply` in `net/wireFixtures.test.ts`, which expects `store.unhandledEventTypes` to stay empty — a type the reducer ignores on purpose is an explicit `case`, never the `default:`.
- **A sleeping chat looks idle** (`asleep`: the process stopped, the chat open; the composer's `wake` starts it, "Resuming…" in the thinking line meanwhile) — never a badge, an exit or a startup screen ([sleep](REFERENCE.md#session-capabilities)).
- **Never lose a user action to a closed socket; hiding a chat never stops its agent** ([transport](REFERENCE.md#transport-invariants)).
- **Rows key by stable uid, never array index** ([file map](REFERENCE.md#file-map-in-full)).
- **Scroll has one writer; never write `scrollTop` mid-gesture** ([scroll](REFERENCE.md#scroll-invariants)).
- **Keep floating chrome off `.column`** ([quote](REFERENCE.md#copy-and-quote-selection)).
- **`ForkDialog` is pane-local, not a window modal:** no focus trap, so App's chords stay live; Escape anywhere in its pane or a press outside it in its pane cancels, and that Escape never reaches the composer's interrupt ([ui-contracts §3](../../../../docs/agent-guides/ui-contracts.md#3-focus-escape-and-keyboard-navigation)).
- **Never infer controls from the agent's brand** ([capabilities](REFERENCE.md#session-capabilities)).
- **App imports only leaves from here.** App sits in the always-loaded entry, which the build caps at 500 kB (`vite.config.ts`). A registry App fills (`linkContext.ts`, `composerBus.ts`, `chatReveal.ts`) must not live in a module that carries the chat's logic: importing `paths.ts` for one setter cost 8 kB.
- **Mutate `$state` only in store methods, tear down every `$effect` timer, use theme tokens, share chrome instead of re-pasting it per card** ([conventions](REFERENCE.md#runes-and-ui-conventions)).

## Adding to the chat UI

Event: a `ChatStore.apply` case. Command: `socket.send` + `AgentCommand`. Chrome: a new component ([recipe](REFERENCE.md#adding-to-the-chat-ui)).

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/chat
```

Verify live (**verify-app** skill); a fake claude (**chat-mode** skill) gives a hermetic UI check.

## Neighbours

[net](../net/AGENTS.md) · [layout](../layout/AGENTS.md) · [shared](../shared/AGENTS.md) · [settings](../settings/AGENTS.md) · [terminal](../terminal/AGENTS.md). Feature pages: [chat-mode](../../../../docs/features/chat-mode.md), [claude-mods](../../../../docs/features/claude-mods.md), [loops-and-goals](../../../../docs/features/loops-and-goals.md), [agent-communication](../../../../docs/features/agent-communication.md).
