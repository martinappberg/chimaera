# web-ui/src/lib/assistant — the workspace assistant

Orientation for coding agents. This area owns the floating side chat: a puck and a card over the workbench that ask the workspace's Mastermind session, with what the window shows sent along automatically. What it does, feature by feature: [docs/features/assistant.md](../../../../docs/features/assistant.md).

## File map

| File | What it owns |
|---|---|
| `Assistant.svelte` | The surface (lazy-loaded by `App.svelte`): the draggable puck, the card (header, latest exchange through `chat/Markdown.svelte`, the growing field), the first-use `putMastermind` and the queued first send, the mic (`chat/voice.svelte.ts` `Dictation`) and the spoken reply (`speechSynthesis`), the Claude/Codex switch, "open as a pane". It holds the chat through `chat/chatPool` (`acquireChat` / `releaseChat`), never a socket of its own. |
| `assistantState.svelte.ts` | Window state and the ways in: `assistantUi` (form `hidden` / `puck` / `card`, place, the waiting ask, the focus tick), `summonAssistant` (the ⌘J chord), `askAssistant(words, about?)` (the reply box's side question), `setAssistantContextProvider` (the app registers `assistantSnapshot`). Form in `sessionStorage`, place in `localStorage`. |
| `context.ts` | Pure: `composeAssistantMessage` (the `[workspace context…] … [end of context]` block, then the words) and `parseAssistantMessage` (the words back, for the transcript fold in `chat/ChatView.svelte`). Tested in `context.test.ts`. |

## Invariants

- **It never opens or takes the keyboard by itself.** Only the chord, a click, or `askAssistant` open the card; a reply while it is put away sets the puck's dot (the app's unread mark, passed in as `attention`) and nothing more. Escape returns focus to whatever had it.
- **The selection is captured before the field takes focus.** Focusing the field ends the document selection, so the card snapshots on pointer-down (capture phase) and on a summon; the puck's pointer-down calls `preventDefault` for the same reason. A sent question spends the held selection.
- **The context block is the daemon's contract too.** `launcher::MASTERMIND_SYSTEM_PROMPT` names the block's opening words; change `context.ts`'s head and the prompt together.
- **No client-side queue beyond the first send.** One set of blocks waits for the session to exist and connect; after that `socket.send` returning `false` is shown as an error, never retried silently.
- **Agent output is untrusted**: the answer renders through `chat/Markdown.svelte` only. The spoken reply strips markup and is capped.
- **The session is the Mastermind's.** Names in code stay `mastermind` (`keys.mastermind`, `mastermind.enabled`, `putMastermind`, `isMastermind`); do not fork a second binding. The old `dashboard/MastermindPanel.svelte` and `MastermindDock.svelte` are kept unmounted.
