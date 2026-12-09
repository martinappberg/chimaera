# web-ui/src/lib/assistant — the workspace assistant

Orientation for coding agents. This area owns kai (χ), the workspace assistant: a card that rises from the χ in the rail footer, and the side pane it attaches as. Both ask the workspace's Mastermind session, with what the window shows sent along automatically. What it does, feature by feature: [docs/features/assistant.md](../../../../docs/features/assistant.md).

## File map

| File | What it owns |
|---|---|
| `Assistant.svelte` | The floating card (lazy-loaded by `App.svelte`): header (χ, the "…" menu through `shared/contextMenu`, attach, close), latest exchange through `chat/Markdown.svelte`, the growing field, the first-use `putMastermind` and the queued first send, the mic (`chat/voice.svelte.ts` `Dictation`) and the spoken reply (`speechSynthesis`). Home is above the footer glyph (`[data-chi-home]` inside `[data-chi-rail]`, both in `App.svelte`); a drag gives it a place of its own. It holds the chat through `chat/chatPool` (`acquireChat` / `releaseChat`), never a socket of its own. |
| `AssistantPanel.svelte` | kai attached: the window's one right-hand side pane with the full `ChatView`. Never a pane tab. Shell (width, resize edge, overlay under 560 px of stage) and width state from the old Mastermind panel (`dashboard/mastermindPanelState.svelte.ts`). Takes the side question too. |
| `assistantState.svelte.ts` | Window state and the ways in: `assistantUi` (`open`, `attached`, `place` or null for home, the waiting ask, the focus tick, `available`), `summonAssistant` (the ⌘J chord and the χ), `askAssistant(words, about?)` (the reply box's side question), `setAssistantContextProvider` (the app registers `assistantSnapshot`). `open` in `sessionStorage`, `attached` and `place` in `localStorage`. |
| `context.ts` | Pure: `composeAssistantMessage` (the `[workspace context…] … [end of context]` block, then the words) and `parseAssistantMessage` (the words back, for the transcript fold in `chat/ChatView.svelte`). Tested in `context.test.ts`. |

## Invariants

- **It never opens or takes the keyboard by itself.** Only the chord, a click, or `askAssistant` open the card; a reply while it is closed sets the χ's dot (the app's unread mark) and nothing more. Escape returns focus to whatever had it.
- **The selection is captured before the field takes focus.** Focusing the field ends the document selection, so the card snapshots on pointer-down (capture phase) and on a summon; the χ's pointer-down calls `preventDefault` for the same reason. A sent question spends the held selection.
- **The context block is the daemon's contract too.** `launcher::MASTERMIND_SYSTEM_PROMPT` names the block's opening words; change `context.ts`'s head and the prompt together.
- **No client-side queue beyond the first send.** One set of blocks waits for the session to exist and connect; after that `socket.send` returning `false` is shown as an error, never retried silently.
- **Agent output is untrusted**: the answer renders through `chat/Markdown.svelte` only. The spoken reply strips markup and is capped.
- **Sizes are steps.** `dims` snaps to `WIDTHS` × `HEIGHTS` and feeds `--chi-w` / `--chi-h`; any corner resizes: `onSizeDown` first re-pins the card by the opposite corner. Unpinned (the default) a press outside the card calls `leave` (the opening run backwards, then close; `stay` cancels it when that press was a summon or a side question). `settled` (pinned only: keyboard elsewhere, nothing arriving) only clamps the exchange; it never unmounts anything. A press on the header (a move) never changes `engaged`. `dims` also picks the `room` line sent with a question.
- **One card, one width.** The latest exchange and the field; there is no larger mode (the whole conversation is `AssistantPanel`). Options live in the "…" menu; Continue in a new session is the thread mark over the answer's corner (the pane: its header), never by the field (there it read as another way to send); it opens `NewThreadPopover`, mounted outside the card (the card clips, and its `translate` would re-anchor a fixed child). Never give a placement its own width, or dragging resizes the card. `keepIn` translates it back inside the window. A drag held at the right edge (`docking`) attaches it.
- **Continue in a new session** sends `SPIN_OFF_ASK` and, when the answer is in, calls `onSpinOff(brief)`; the pending flag is in memory only, so a reload never starts a session from an old brief. The brief is not shown in kai.
- **Never switch the card's animation off and on** (a drag class with `animation: none` replays the opening at every drop).
- **What kai holds shows as a tag in its field**, never as a quote line, a placeholder or a tint elsewhere. The card follows `activeSelection` while open.
- **The χ beside a reference affordance** goes through `shared/reference.ts` (`chiAvailable`, `requestChi`), so `shared/`, `layout/` and `chat/` never import this area.
- **One home, never a tab.** The χ is one per window, in the rail footer; do not add a second way in to pane chrome. kai is never placed in the layout tree: `linkCtrl.reveal` opens it where it lives.
- **The session is the Mastermind's.** Names in code stay `mastermind` (`keys.mastermind`, `mastermind.enabled`, `putMastermind`, `isMastermind`); do not fork a second binding. The old `dashboard/MastermindPanel.svelte` and `MastermindDock.svelte` are kept unmounted.
- **The handed selection stays marked.** The card keeps a cloned `Range` in `mark` (grabbed wherever `snap` takes a selection; only after `root` is declared, or mounting on a selection throws); the attached pane uses `holdAssistantMark` / `dropAssistantMark` in `assistantState.svelte.ts`. Both register under the `chi-reference` highlight.
- **Names.** The user sees "kai" and the χ glyph. Code identifiers still say `chi` (`requestChi`, `.chi`, `chi-reference`, `data-chi-home`) and the session is the `mastermind` binding; do not show either name in the UI.
