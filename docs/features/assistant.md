# The workspace assistant (side chat)

A small chat that floats over the workbench and knows the workspace: which agents are running and what they are doing, what is open, what the user is looking at and has selected. It answers in a sentence or two, opens the file or session an answer is about, and hands real work to an agent (it can message any agent, start one, or stop a turn). It is the workspace's Mastermind session given a new surface and a new role: an assistant, not a manager. One switch turns the whole feature off.

**Where it lives (shared):** UI `web-ui/src/lib/assistant/` ([map](../../web-ui/src/lib/assistant/AGENTS.md)): `Assistant.svelte` (the puck and the card), `assistantState.svelte.ts` (form, place, the ask bus), `context.ts` (the context block); mounted in `web-ui/src/App.svelte` (`AssistantView`, `assistantSnapshot`, `onAssistantShow`); the reply box `web-ui/src/lib/chat/SelectionReply.svelte` (`onSide`) and the transcript fold in `web-ui/src/lib/chat/ChatView.svelte`. Daemon `crates/chimaera-server/src/launcher.rs` (`MASTERMIND_SYSTEM_PROMPT`, the role), `mcp.rs` (the Mastermind tier, the `show` tool), `ws/frames.rs` (`assistant_show`), `workspaces.rs` (`mastermind_enabled`, default on). Wire: `PUT /api/v1/workspaces/{id}/mastermind` (unchanged), the `/ws/events` frame `{"type":"assistant_show","session_id","workspace_id","path","line","target"}`. The binding, routes, tier and roster filters are the Mastermind's: [dashboard.md](dashboard.md#the-mastermind-panel), [agent-communication.md](agent-communication.md#the-mastermind-inside-it).

## The puck and the card

- **What & when.** In a workspace window, a 36 px round button (the brand mark) floats over the workbench, by default near the bottom-right corner, clear of a chat's send button. A click, or **⌘J** (`keys.mastermind`, labelled "Assistant", rebindable), opens it into a card at the same place: a header, the latest exchange, one field. Quick Open has "Assistant".
- **Three forms** (`assistantState.svelte.ts`, `AssistantForm`): `puck`, `card`, `hidden`. The header's minus or **Escape** puts the card away to the puck and gives the keyboard back to whatever had it; the header's × hides it entirely until ⌘J. ⌘J on an open card puts it away. The form lasts for the tab's life (`sessionStorage`; a card comes back as the puck after a reload), the place across restarts (`localStorage`).
- **Dragging.** The puck and the card's header drag it anywhere in the window. The place is stored as a distance from the nearer edge on each axis, so it keeps its corner when the window resizes. A press that does not move 4 px is a click.
- **Never invasive.** It never opens by itself and never takes the keyboard unasked. A reply that lands while it is put away, or a permission it waits on, lights a dot on the puck (the per-window unread mark) and nothing else. A detached single-pane window has no assistant.
- **The card shows the latest exchange only**: the question (three lines at most) and the answer, rendered by `chat/Markdown.svelte`. The whole conversation is in the pane (below).
- **The field** grows with what is typed up to about seven lines, then scrolls. Enter sends, Shift+Enter is a new line. A faint line under it names what the assistant is told the user is looking at ("notes.md", "align.py · selection").
- **Agent.** The header names the agent (`claude` or `codex`); clicking it switches to the other one, which starts a new conversation. The first question creates the session (`PUT …/mastermind {agent, mode: "auto", theme}`, Claude on the `sonnet` alias) and is sent once the chat connects; nothing runs before that.

## What it knows: automatic context

- **The user manages none of it.** Every question sent from the card starts with a block the app composes (`App.svelte` `assistantSnapshot`, `context.ts` `composeAssistantMessage`): the focused view, the other open views, the agents of the workspace with id and state (working, waiting on the user's approval, idle, errored), and the selection if there is one. The user's words follow after a blank line.
- **Built on reference-in-agent.** The selection is the same one "reference in agent" uses (`shared/reference.ts` `activeSelection`): text in a file with its line range, a viewer locator's words ("p. 3 region", "rows 5–9"), a terminal or chat selection. A selected image or PDF region rides along as an image block. The selection is captured when the card is pressed or summoned, because focusing the field ends it; a sent question spends it. Text is cut at 2000 characters; lists name at most 12 items and say how many more.
- **In the transcript** the block is not shown: the assistant's own chat renders the words after it (`parseAssistantMessage` in `ChatView.svelte`). The role prompt tells the assistant to use the block and never repeat it.
- **Everything else it reads itself** with the Mastermind tier's tools (`workspace_status`, `read_agent`, `read_timeline`, `list_changed_files`) and its ordinary file tools.

## What it does

- **Answer** in two or three sentences (the role prompt, `launcher.rs`).
- **Show.** The `show` tool (`mcp.rs`) takes exactly one of `path` (a file under the workspace root, optional `line`) or `session` (an agent or terminal of the workspace). The daemon checks the target exists and that a window is connected, then broadcasts `assistant_show`; the window on that workspace opens the file at the line (`openPath` with a reveal) or brings the session's tab forward. The session runs in `auto` mode, so the call needs no approval.
- **Hand off.** `message_agent` to any agent, `spawn_agent`, `spawn_terminal`, `interrupt_agent`. The session is always created in `auto` mode: there is no per-capability permission to set. The only control is the feature's switch.

## The side question from the reply box

- **The reply box takes longer replies.** Selecting text in a chat transcript shows the reply button; its box is now a field that grows up to about six lines (Shift+Enter for a new line, Enter adds the reply to the composer as before).
- **⌘Enter (Ctrl+Enter) asks the assistant instead.** The typed words go to the assistant with the passage as the selection and the chat it came from named; nothing lands in that chat's composer, and the card opens with the answer. A bare chord with no words does nothing. The box's enter glyph says so in its tooltip. Not offered in the assistant's own chat or while the feature is off.

## As a pane

- **"Open as a pane"** (the card header) opens the same chat as an ordinary chat tab named "Assistant", which can be split, moved, zoomed or detached like any other, and the card goes back to the puck. The puck still asks the same conversation. Closing the tab changes nothing: the session lives until the workspace unbinds it.
- **Not in the roster.** The session stays out of the rail's agents, the dashboard and the counts (`isMastermind`), as before.

## Voice

- **In.** The card's mic uses the composer's dictation (`chat/voice.svelte.ts` `Dictation`, where the host can dictate): press, speak, press again to ask.
- **Out.** A question asked by voice is answered aloud with the device's speech synthesis (`speechSynthesis`), at most 700 characters, markup stripped; any key or press stops it. A typed question is never read aloud. Neither Claude Code nor Codex offers a voice for a signed-in CLI account today, so the device voice is the only one.

## The switch

- **`mastermind.enabled`** (Settings → Agents → **Assistant**, daemon scope, **default on** since 2026-12-08). Off: no puck, ⌘J passes through, no Quick Open entry, the `keys.mastermind` row is hidden (`settings/gates.ts`), and the daemon retires a bound session exactly as it retired the Mastermind (no tier, never respawned, the binding kept).
- **Needs agent communication.** The tier is `comms::enabled && mastermind_tier()`: with "Agents can see and message each other" off the assistant is off too: the window shows no puck (`App.svelte` `mastermindOn` reads both settings) and the setting's note says so.
- **The old surfaces are unmounted, not deleted**: `dashboard/MastermindPanel.svelte`, `MastermindDock.svelte` and the pane bar's corner icon stay on disk; nothing opens them.

## How to extend it

- A new fact the assistant should know about the window goes in `assistantSnapshot` (`App.svelte`) and one line of `composeContext` (`context.ts`); keep the block short, it rides on every question.
- A new thing it can show is a field on `assistant_show` (`ws/frames.rs`, a fixture case in `ws.rs`, `net/browserWire.ts` `parseAssistantShow`, the expectation in `net/wireFixtures.test.ts`) and a branch in `onAssistantShow`.
- Another way to ask from elsewhere calls `askAssistant(words, about?)` (`assistantState.svelte.ts`).

## Acceptance checks

- `npm --prefix web-ui run test` (`assistant/context.test.ts`, `net/wireFixtures.test.ts` for `assistant_show`, `settings/gates.test.ts`); `cargo test -p chimaera-server mastermind` (default on, the switched-off retirement).
- Live, with **verify-app**: ⌘J opens the card with the keyboard in it and Escape gives it back; a question about the focused file is answered from the context block; "show me where X is defined" opens the file at the line; open as a pane gives a chat tab named "Assistant" with the context block folded; a transcript selection → reply box → ⌘Enter asks the assistant and leaves the composer empty; the puck drags and keeps its place over a reload; light and dark.

**Verified live (2026-12-08, isolated daemon, real Claude Code, billed):** all of the above on a two-file workspace: first question answered in about eight seconds including the session's start; `show` opened `src/align.py` at line 6; the pane tab showed two questions with no context block; the side question named the passage's chat and answered across `notes.md` and `src/align.py`. Not exercised live: the mic and the spoken reply (no microphone in the preview), Codex as the assistant, an image region.

## Intent

In the maintainer's words (2026-12-08):

- **What it is.** "A 'Side chat' … for the workspace … you could always open up this side 'mastermind' that knows everything and you can ask small questions and it has brief answers and responses, can take actions and knows your whole workspace context, also knows exactly which agents are working and what you have open, what you are currently looking at, what you have marked." "Very close to original mastermind idea but more as an assistant rather than a manager."
- **Never invasive.** "It should be VERY non invasive so only what the user wants (without controls) but like intuitively useful." "Something that can be minimized, expanded, dragged around and sort of floats, hidden … 'summoned' with easy click or with a shortcut."
- **Brief, with a way out.** "You dont want it to like say too much and become this long thing, or if it does you should have the option to like turn it into a thread/session that you can place somewhere"; "if you expand out the mastermind … it should become its own pane"; "it should still be able to float or come back and like live where you live."
- **Context is automatic.** "I dont want the user to have to figure that out, it should be automatic + and you shouldnt have to have it, and it should work together with the 'reference in agent' we already have."
- **The reply box.** "The reply we have right now is great but also needs to be polished so that you can write longer replies etc (and it expands out) and that you can instead ask side question, such as with cmd + enter or something, without this being invasive."
- **One switch.** "This one should be allowed to message or steer any agent (if you dont want the feature opt out, you cannot customize it like that I feel)." "Keep it lean."
- **Voice.** Voice in and voice out are wanted, with the provider's own voice where it has one; a bundled local voice model was rejected.
- **Pending:** the product's name for it; whether a spoken back-and-forth session is wanted beyond one spoken question and answer; where it sits against the paid plan.
