# chi, the workspace assistant (side chat)

**chi** (χ) is a small chat that knows the workspace: which agents are running and what they are doing, what is open, what the user is looking at and has selected. It answers in a sentence or two, opens the file or session an answer is about, and hands real work to an agent (it can message any agent, start one, or stop a turn). It is the workspace's Mastermind session given a new surface and a new role: an assistant, not a manager. One switch turns the whole feature off.

**Where it lives (shared):** UI `web-ui/src/lib/assistant/` ([map](../../web-ui/src/lib/assistant/AGENTS.md)): `Assistant.svelte` (the floating card), `AssistantPanel.svelte` (the attached side pane), `assistantState.svelte.ts` (open, attached, place, the ask bus), `context.ts` (the context block); mounted in `web-ui/src/App.svelte` (the χ in the rail footer, `AssistantView`, `AssistantPanelView`, `assistantSnapshot`, `onAssistantShow`); the reply box `web-ui/src/lib/chat/SelectionReply.svelte` (`onSide`) and the transcript fold in `web-ui/src/lib/chat/ChatView.svelte`. Daemon `crates/chimaera-server/src/launcher.rs` (`MASTERMIND_SYSTEM_PROMPT`, the role), `mcp.rs` (the Mastermind tier, the `show` tool), `ws/frames.rs` (`assistant_show`), `workspaces.rs` (`mastermind_enabled`, default on). Wire: `PUT /api/v1/workspaces/{id}/mastermind` (unchanged), the `/ws/events` frame `{"type":"assistant_show","session_id","workspace_id","path","line","target"}`. The binding, routes, tier and roster filters are the Mastermind's: [dashboard.md](dashboard.md#the-mastermind-panel), [agent-communication.md](agent-communication.md#the-mastermind-inside-it).

## Where it lives in the window

- **One quiet home.** Closed, chi is a single χ in the rail's footer strip, beside the settings gear: the strip that already holds what belongs to the whole workspace (host, branch, settings). It is one per window, it never moves with the panes, and it covers nothing. A click on it, or **⌘J** (`keys.mastermind`, labelled "chi", rebindable), opens chi; the same again closes it. Quick Open has "chi". A dot on the χ is the only signal chi ever gives: a reply not yet seen, or a permission it waits on.
- **One card.** It hangs just above the footer, as tall as its content up to its height: a header (χ, "chi", a "…" menu, close ×), the latest exchange, and the field. There is no larger mode of the card: the whole conversation is the attached pane. Under "…": Attach as a side pane, Continue in a new session, Answer with Claude or Codex, Model and settings (attaches it with the agent, model and mode row shown). The card is pushed back inside the window if it would overhang.
- **It moves like one thing.** The exchange opens when there is something to show, and every change of size eases on one timing. When the user is elsewhere (their last press was outside the card, or the keyboard moved to another view) and nothing is arriving, the card draws in: 300 px wide, a few fading lines of the exchange; pressing its exchange or field opens it again. Picking it up by its header only moves it: a drawn-in card stays drawn in while it is dragged and after. Held against the window's right edge, a band shows where it will attach, and letting go there attaches it as the side pane. The corner away from where the card is pinned resizes it (a faint grip shows there on hover), in steps (340, 460 or 600 px wide; 240 to 720 px of exchange), so it always lands on a known size; the size is kept (`chimaera.assistant.size`). Moving it never changes its size.
- **Answers fit the card.** The context block says how much the card can show (`context.ts` `room`): at the smallest sizes chi is asked for two or three sentences, at the middle ones a short paragraph or a few bullets, and from 560 px of exchange nothing is asked.
- **Just the conversation.** chi's chat (the largest size and the attached pane) has no agent header row, no branch chip, no fork and no rewind (`ChatView` `bare`, and its Mastermind checks). "Model and settings" in the "…" menu brings the header row back.
- **Continue in a new session.** The button beside the field (the thread mark; ⌘Enter or Ctrl+Enter in the field; also under "…") asks chi for a short brief for an agent that has not seen the conversation (`context.ts` `SPIN_OFF_ASK`). When the brief is written, a new agent of the user's usual kind opens and is started on it at once, as a thread starts on its context (`App.svelte` `spinOffChi`); only where it cannot be sent (a terminal agent) does the brief wait in the session's input. Words in the field go along as the new session's request, after the brief; with nothing asked of chi yet, the words alone start the session. chi shows one line while it writes ("Writing a brief for a new session…") and nothing of the hand-off afterwards: the card is back on the exchange before it.
- **Drag it out.** Dragging the header puts the card anywhere in the window; the place is kept across restarts as a distance from the nearer edge on each axis. Dropping it back near the χ, or double-clicking the header, sends it home.
- **Never invasive.** It never opens by itself and never takes the keyboard unasked. **Escape** or × closes it and gives the keyboard back to whatever had it. A floating card does not reopen after a reload; an attached pane does. A detached single-pane window has no chi.
- **Few controls, the rest behind a menu.** The header has three buttons: a "…" menu, attach, close. The menu holds the choices that are rarely made: answer with Claude or with Codex (switching starts a new conversation). There is no setup step and no mode to pick.
- **The card shows the latest exchange only**: the question (three lines at most) and the answer, rendered by `chat/Markdown.svelte`. The whole conversation is in the attached pane (below).
- **The field** grows with what is typed up to about seven lines, then scrolls. Enter sends, Shift+Enter is a new line. A selection the question is about rides in the field as a small tag (its first words; × or Backspace in an empty field takes it out). With no selection, the same spot names the focused view in muted text, so what chi is looking at is always said in one place. While the card is open it follows the selection: marking something else replaces the tag, and dropping the selection elsewhere drops it.
- **First use.** The first question creates the session (`PUT …/mastermind {agent, mode: "auto", theme}`, Claude on the `sonnet` alias) and is sent once the chat connects; nothing runs before that.

## What it knows: automatic context

- **The user manages none of it.** Every question sent from the card starts with a block the app composes (`App.svelte` `assistantSnapshot`, `context.ts` `composeAssistantMessage`): the focused view, the other open views, the agents of the workspace with id and state (working, waiting on the user's approval, idle, errored), and the selection if there is one. The user's words follow after a blank line.
- **Built on reference-in-agent.** The selection is the same one "reference in agent" uses (`shared/reference.ts` `activeSelection`): text in a file with its line range, a viewer locator's words ("p. 3 region", "rows 5–9"), a terminal or chat selection. A selected image or PDF region rides along as an image block. The selection is captured when the card is pressed or summoned, because focusing the field ends it; a sent question spends it. Text is cut at 2000 characters; lists name at most 12 items and say how many more.
- **A χ beside every reference affordance.** Wherever a selection offers "reference in agent", a small χ sits beside it while chi is available (`shared/reference.ts` `chiAvailable`, `requestChi`; `App.svelte` `referenceInChi`): the floating chip in file views (`shared/ReferenceChip.svelte`), the terminal's button in the tab strip (`layout/PaneTabs.svelte`), beside the chat's reply icon and inside its reply box beside the enter glyph (`chat/SelectionReply.svelte`). It opens chi by the selection (not at its home) holding it, closed or not; an attached chi gets the reference in its composer as any agent would.
- **In the transcript** the block is not shown: the assistant's own chat renders the words after it (`parseAssistantMessage` in `ChatView.svelte`). The role prompt tells the assistant to use the block and never repeat it.
- **Everything else it reads itself** with the Mastermind tier's tools (`workspace_status`, `read_agent`, `read_timeline`, `list_changed_files`) and its ordinary file tools.

## What it does

- **Answer** in two or three sentences (the role prompt, `launcher.rs`).
- **Show.** The `show` tool (`mcp.rs`) takes exactly one of `path` (a file under the workspace root, optional `line`) or `session` (an agent or terminal of the workspace). The daemon checks the target exists and that a window is connected, then broadcasts `assistant_show`; the window on that workspace opens the file at the line (`openPath` with a reveal) or brings the session's tab forward. The session runs in `auto` mode, so the call needs no approval.
- **Hand off.** `message_agent` to any agent, `spawn_agent`, `spawn_terminal`, `interrupt_agent`. The session is always created in `auto` mode: there is no per-capability permission to set. The only control is the feature's switch.

## The side question from the reply box

- **The reply box takes longer replies.** Selecting text in a chat transcript shows the reply button; its box is now a field that grows up to about six lines (Shift+Enter for a new line, Enter adds the reply to the composer as before).
- **⌘Enter (Ctrl+Enter) asks the assistant instead.** The typed words go to the assistant with the passage as the selection and the chat it came from named; nothing lands in that chat's composer, and chi opens with the answer. A bare chord with no words does nothing. The box's enter glyph says so in its tooltip. Not offered in chi's own chat, in a detached window, or while the feature is off.

## Attached: a side pane, never a tab

- **Attach** (the card header) turns chi into the window's one right-hand side pane (`AssistantPanel.svelte`): the same conversation in full, in an ordinary chat view, beside the panes with their radius and edge. It is not a tab: it cannot be mixed into a pane's tabs, split or moved between panes. Its edge resizes it (300 to 640 px); on a window too narrow to keep 560 px of panes it lies over the stage's right edge instead of squeezing them.
- **Float** (the pane header) turns it back into the card; × or ⌘J closes it, and the χ or ⌘J brings it back attached.
- **The side question still works** while attached: it is sent into the pane's conversation with its context.
- **Not in the roster.** The session stays out of the rail's agents, the dashboard and the counts (`isMastermind`), as before.

## Voice

- **In.** The card's mic uses the composer's dictation (`chat/voice.svelte.ts` `Dictation`, where the host can dictate): press, speak, press again to ask.
- **Out.** A question asked by voice is answered aloud with the device's speech synthesis (`speechSynthesis`), at most 700 characters, markup stripped; any key or press stops it. A typed question is never read aloud. Neither Claude Code nor Codex offers a voice for a signed-in CLI account today, so the device voice is the only one.

## The switch

- **`mastermind.enabled`** (Settings → Agents → **chi, the workspace assistant**, daemon scope, **default on** since 2026-12-08). Off: no χ, ⌘J passes through, no Quick Open entry, the `keys.mastermind` row is hidden (`settings/gates.ts`), and the daemon retires a bound session exactly as it retired the Mastermind (no tier, never respawned, the binding kept).
- **Needs agent communication.** The tier is `comms::enabled && mastermind_tier()`: with "Agents can see and message each other" off the assistant is off too: the window shows no χ (`App.svelte` `mastermindOn` reads both settings) and the setting's note says so.
- **The old surfaces are unmounted, not deleted**: `dashboard/MastermindPanel.svelte`, `MastermindDock.svelte` and the pane bar's corner icon stay on disk; nothing opens them. The side pane reuses the old panel's width state (`dashboard/mastermindPanelState.svelte.ts`).

## How to extend it

- A new fact the assistant should know about the window goes in `assistantSnapshot` (`App.svelte`) and one line of `composeContext` (`context.ts`); keep the block short, it rides on every question.
- A new thing it can show is a field on `assistant_show` (`ws/frames.rs`, a fixture case in `ws.rs`, `net/browserWire.ts` `parseAssistantShow`, the expectation in `net/wireFixtures.test.ts`) and a branch in `onAssistantShow`.
- Another way to ask from elsewhere calls `askAssistant(words, about?)` (`assistantState.svelte.ts`).

## Acceptance checks

- `npm --prefix web-ui run test` (`assistant/context.test.ts`, `net/wireFixtures.test.ts` for `assistant_show`, `settings/gates.test.ts`); `cargo test -p chimaera-server mastermind` (default on, the switched-off retirement).
- Live, with **verify-app**: the χ sits in the rail footer; ⌘J opens the card above it with the keyboard in it and Escape gives it back; a question about the focused file is answered from the context block; "show me where X is defined" opens the file at the line; a transcript selection → reply box → ⌘Enter asks chi and leaves the composer empty; the card drags, keeps its place over a reload, and a double-click on its header sends it home; attach gives the right-hand side pane with the context blocks folded, float gives the card back; light and dark.

**Verified live (2026-12-08, isolated daemon, real Claude Code, billed):** all of the above on a two-file workspace: first question answered in about eight seconds including the session's start; `show` opened `src/align.py` at line 6; the side question named the passage's chat and answered across `notes.md` and `src/align.py`; the side pane docked beside the panes at 1400 px and lay over them at 800 px. Not exercised live: the mic and the spoken reply (no microphone in the preview), Codex as the assistant, an image region, a side question while attached.

## Intent

In the maintainer's words (2026-12-08):

- **What it is.** "A 'Side chat' … for the workspace … you could always open up this side 'mastermind' that knows everything and you can ask small questions and it has brief answers and responses, can take actions and knows your whole workspace context, also knows exactly which agents are working and what you have open, what you are currently looking at, what you have marked." "Very close to original mastermind idea but more as an assistant rather than a manager."
- **Never invasive.** "It should be VERY non invasive so only what the user wants (without controls) but like intuitively useful." "Something that can be minimized, expanded, dragged around and sort of floats, hidden … 'summoned' with easy click or with a shortcut."
- **Brief, with a way out.** "You dont want it to like say too much and become this long thing, or if it does you should have the option to like turn it into a thread/session that you can place somewhere"; "if you expand out the mastermind … it should become its own pane"; "it should still be able to float or come back and like live where you live."
- **Context is automatic.** "I dont want the user to have to figure that out, it should be automatic + and you shouldnt have to have it, and it should work together with the 'reference in agent' we already have."
- **The reply box.** "The reply we have right now is great but also needs to be polished so that you can write longer replies etc (and it expands out) and that you can instead ask side question, such as with cmd + enter or something, without this being invasive."
- **Its name and its place.** "Its name should be chi and then the symbol chi (math symbol)." "It should have its natural place somewhere where it is not in the way and doesnt look weird … not taking up too much space but that you can drag it out if needed"; "not in every tab bar corner"; "it needs to have a REALLy well thought out none invasive place to live." "If you attach it I am not sure it should become a tab but … rather it can live as a pane only."
- **One switch.** "This one should be allowed to message or steer any agent (if you dont want the feature opt out, you cannot customize it like that I feel)." "Keep it lean."
- **Voice.** Voice in and voice out are wanted, with the provider's own voice where it has one; a bundled local voice model was rejected.
- **Pending:** whether a spoken back-and-forth session is wanted beyond one spoken question and answer; where it sits against the paid plan.
