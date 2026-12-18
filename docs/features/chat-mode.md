# Structured chat mode (Tier B)

The rich chat surface: instead of running an agent as a raw TUI, Chimaera drives the same
CLI over its **structured JSON protocol** (Claude Code over bidirectional `stream-json`,
Codex over `codex app-server` JSON-RPC, Grok Build, Google Antigravity and Cursor CLI over ACP v1) and renders a first-class chat UI — streamed prose
and thinking, tool cards, permission and question prompts, inline artifacts, model/effort
controls, and lossless reconnect. Claude/Codex can toggle the same session identity between chat
and the TUI (see [view switch, rewind, and branch](#view-switch-rewind-and-branch)).

A new chat and an agent terminal share the same [managed agent update](agents.md#managed-runtimes--install--update--theming-shims)
check. Downloads run in the background. An update leaves the current process running and
takes effect on the next launch.

**Where it lives (shared):** UI `web-ui/src/lib/chat/` (`ChatView.svelte`, `Composer.svelte`,
`ChatHeader.svelte`, `Markdown.svelte`, `ToolGroup`/`ToolCallCard`, `PermissionCard`,
`QuestionCard`, `RewindDialog`, `ForkDialog`, `McpPanel`, `UsagePanel`, `store.svelte.ts`, `chatWs.ts`,
`paths.ts`). Engine `crates/chimaera-agent/src/` (`driver.rs`, `claude.rs`, `codex.rs`, `acp.rs`,
`model.rs`, `journal.rs`). Daemon glue `crates/chimaera-server/src/chat.rs`, WS
`ws.rs::chat_ws`. Wire: `GET /ws/chat/{id}` (events + `AgentCommand`s),
`POST /api/v1/sessions/{id}/view`, `POST /api/v1/sessions/{id}/rewind`,
`POST /api/v1/sessions/{id}/fork`. Deep protocol facts:
[PROTOCOL.md](../../crates/chimaera-agent/PROTOCOL.md); rules:
[rules/agent-protocol.md](../../.claude/rules/agent-protocol.md); working skill:
[chat-mode](../../.claude/skills/chat-mode/SKILL.md).

## MCP forms and browser requests

Claude and Codex MCP input requests appear as answerable cards in the conversation.
Text, numeric, boolean, enum and multiple-choice values retain their types; nested
object forms use field groups. Integer inputs and defaults must fit the browser's
exact integer range (−9007199254740991 to 9007199254740991); larger values are refused
instead of rounded. An unanswered standalone request keeps its attention badge
when another turn starts or is stopped. Submit, Decline, and Cancel remain distinct native
MCP decisions. Unsupported schema constraints explain the limitation and offer
Decline/Cancel; Chimaera never accepts an empty replacement form.

Browser requests show the destination, an explicit system-browser button and a copy
link. A loopback address explains that it belongs to the agent's host. Continue
acknowledges the request; opening a page is not proof of authentication. Claude's
`/mcp` panel offers **sign in again** on needs-auth servers using the existing
[connection flow](plugins.md), then reconnects the session only after the
provider confirms success.

`elicitation_request` / `elicitation_resolved` events and the `elicitation` command
ride the chat socket and ordinary gap replay. Driver validation checks answers
against the retained request; stale replies cannot run twice. Only the decision is
recorded in the resolution event, never the submitted values. Provider/model output
may still repeat those values independently. Requests expire when their native
reply route disappears. Tool permission allowlists apply only to native tool-call
approval requests, never to MCP forms or browser requests.

Implementation: `crates/chimaera-agent/src/elicitation.rs`, both native drivers,
`web-ui/src/lib/chat/ElicitationCard.svelte`, `ElicitationFields.svelte`,
`elicitation.ts`, `store.svelte.ts`, and `ChatView.svelte`. Schemas/answers are bounded
at 64 KiB, pending asks at 32 per process, object nesting at eight levels.

## Model selection after provider errors

The model menu shows the agent's catalog descriptions beneath each name and marks one
active choice using the same alias/resolved-id matching as the header. The menu scrolls
within the window; pointer selection keeps popup focus through the click so WebKit
does not dismiss the option before it runs. Claude's
`<synthetic>` error-message model is never a real selection: quota errors retain the
last known model, and the user can select another model. Observed serving-model changes
are distinct from explicit selections, so they do not replace the user's next-chat
preference. Old synthetic values are filtered from journal replay, saved preferences,
and resume settings. An unrelated model observation does not clear a pending pick.

Implementation: `claude.rs`, `journal.rs`, `chat.rs::resolve_start_settings`, and
`web-ui/src/lib/chat/{modelPicker.ts,ChatHeader.svelte,store.svelte.ts}` and
`web-ui/src/lib/shared/toolbarPopover.ts`.

## Agents and available controls

A chat between turns can still have a watcher, scheduled work or a pending question.
[Remote updates](remote-connect.md) use the chat sleep checks before restarting its daemon.
When an unfinished command needs a Unix process check, a missing agent or an incomplete
process list keeps the chat awake.

Claude Code, Codex, Antigravity (Gemini models), Grok Build and Cursor CLI share the transcript,
composer, permissions, queue and replay core. Session `capabilities` and `catalog` events
control the available header/composer actions. ACP model choices come from the authenticated
provider; unsupported actions are not guessed from the agent's brand. An Antigravity model
remembered from its older combined ids (`gemini-3.8-flash-high`) comes back as that model and
thinking level. A finished shell command shows its output on every runtime, including the ones
that report it only in the command's raw result (Antigravity, Cursor). An ACP agent that names
the conversation (`session_info_update`: Antigravity, Grok, Cursor) feeds the same title chain as
Claude's and Codex's own titles, and a prompt response that reports its tokens (Antigravity) counts
in [session history](session-history.md). Forking works across all
four using native history where available or a conversation copy. Same-session chat/terminal
switching works for Claude, Codex and Antigravity on `agy acp`
([view switch](#view-switch-rewind-and-branch)); rewind remains Claude/Codex-only until the new
providers' native boundaries are verified. See [integration design](../agent-guides/agent-integrations.md) for the plugin boundary.

## Composing & sending

- **Send while the agent works.** Type, Enter to send (Shift+Enter = newline). For
  Claude/Codex, a message sent while a turn runs is read at the agent's **next step** — after its current tool call, inside the
  same turn, several waiting messages together — the way Claude Code and the Codex app behave
  (claude: the CLI's own queue, `priority:"next"`; codex: `turn/steer`). **⌥↩ / Alt+Enter** sends one
  for **after this turn** instead (claude `priority:"later"`; codex's next-run queue). The running
  placeholder names the chord ("add to this turn… · ⌥↩ after it ends"; Esc to stop lives on the
  visible stop button's tooltip). ACP providers queue both send forms for the next turn, with one
  exception: an Antigravity chat served by the CLI's own server (`agy acp`) reads a message sent
  mid-turn inside the running turn (a second prompt steers it; one sent while an approval or
  question is open waits for the turn to end, since agy refuses a prompt then). Grok, Cursor and
  Antigravity's standalone server have no mid-turn input (Grok's `_x.ai/interject` is built in the
  driver and stays off until its unprobed cases run live). `socket.send` returns `false` when the socket isn't OPEN, so the
  draft is only cleared on an accepted send — a message during a reconnect window is preserved, not
  lost; reconnect replays the daemon-owned state.
- **Delivery honesty + pending stack.** A waiting message is not a history block yet — it sits in a
  faded **pending stack at the scrollable transcript tail**, captioned "next step" or "after this
  turn", until the agent actually reads it (claude: the CLI's `command_lifecycle started`; codex:
  the steered message's `userMessage` item — not the RPC ack). Then it leaves the stack and enters
  the transcript right there, solid — mid-turn if that is where it was read. A Codex steer read
  just as its turn finishes (recorded, but no model step after it) is answered in an input-less
  follow-up turn, so it never sits read and unanswered (Pass 54). The stack has one
  **Send now** under its last bubble (stops the current turn, unless Claude can take the messages into it by moving what the turn waits on to the background; everything waiting for the next step is then read at once, as one turn, and after-turn messages run right after it — claude
  keeps its queue through the interrupt; Chimaera re-sends the steers Codex drops and carries the ones Codex had read but not yet answered; an ACP chat gets every waiting message as one prompt; Claude's
  background agents keep running, because Chimaera sends the CLI's own send-now rather than its
  Stop, which ends them for good; PROTOCOL.md Pass 60). Each waiting bubble has **✎**, and **↑** in an
  empty composer does the same for all of them: the message is withdrawn and its words (and
  pictures) come back to the composer to edit, only once the agent confirms the withdrawal, so one
  it read first stays sent. And each has **✕**
  (pulls it back — Claude `cancel_async_message`, an ACP or Codex next-turn queue item
  removed locally; a Codex steer can't be withdrawn and says so). On Claude Code 2.1.318 a
  message sent while a model switch is still being checked waits unqueued; Chimaera repeats its ✕
  once it queues, so the message is withdrawn instead of running (PROTOCOL.md Pass 59).
  A confirmed stop keeps the queue. On Claude Code 2.1.310+ that holds across the race too: a waiting
  message the agent took in just as you pressed Stop stays in the stack and runs as a turn of its
  own (the CLI puts it back); it shows as read only once Claude's reply to it begins. A Stop also
  names the turn it was meant for, so one that lands after that turn ended leaves the next one
  running (PROTOCOL.md Pass 53).
  Codex can finish writing before it closes a turn. After 1.5 seconds the activity line says
  **Waiting for Codex to finish**. You can still send a follow-up. **Send now** keeps it
  pending while Codex stops, for up to two minutes. Clicking again won't send it twice.
  If Codex never confirms the stop, the message stays visible as **not delivered**.
  Explicit **Stop** keeps the shorter 1.5-second timeout, even after Send now. If that
  timeout expires, waiting messages are also marked **not delivered** (Pass 90).
  A Stop the app-server is slow to honor still ends the turn on screen (a watchdog),
  and if that turn was in fact still running, the next send joins it: the chat shows it running
  again and later sends steer into it instead of waiting as "next step" (PROTOCOL.md Pass 56).
  A message still waiting when the daemon died hard (a crash, a kill, a job's time limit) lived
  only in that process's queue: the chat's next start marks it "not delivered" instead of leaving
  a bubble no new process can read or Send now.
  A genuinely undeliverable entry stays marked **"not delivered"**
  (text kept readable/copyable, never auto-dumped into a draft you may have started); ✕ dismisses
  it. This is driven by the single `pendingSends` reducer and journaled via `user_message`
  `id`/`queued`/`after_turn` + `user_message_update`, so replay rebuilds the same order and delivery
  truth (see PROTOCOL.md passes 8, 21 and 38).
- **Image attachments.** Where the provider advertises image input, paste (or drop) an image → a picture tile above the composer
  (`AttachmentStrip`): one 56px row, each tile as wide as its picture's aspect ratio, a small
  always-visible ✕, and a click that shows it large (`ImagePreview`: Esc / backdrop / ✕ close,
  "remove" drops it). Sent as base64 blocks. Downscaled to 1568px max dim, 2 MiB post-encode cap,
  at most four images (8 MiB total); oversized images are silently dropped. The daemon
  independently enforces those image budgets plus 256 KiB of text, a 10 MiB pre-deserialization
  WebSocket envelope, and a per-session 32 MiB / 64-message aggregate across the manager channel
  and driver-held send queue. A refused command raises a visible, nonfatal notice; the socket stays
  healthy. No send carries a blank block: the composer never builds one, the daemon strips
  whitespace-only text and image blocks without data at ingress and refuses a send left with
  nothing (`AgentCommand::strip_empty_blocks`), and every driver skips one as a backstop (an agent
  reads a blank block as a message that came through empty).
- **Your pictures stay in your message.** At WebSocket ingress the daemon saves each sent image
  into the session's upload landing pad (`upload::save_send_images`: same per-session caps as OS
  drops, a client-supplied `path` is always discarded, a failed save never refuses the send) and
  the `user_message` echo carries their paths as `attachment_paths` (PROTOCOL.md Pass 37), across the shared send path. The sent (or queued) bubble shows them as the same tiles, a 112px row
  above the text on the user's side; a click opens the picture in a pane, as an agent's figure
  does. So reloads, other windows and replay show the pictures too. The journal still never holds
  the bytes. Old journals, Remote Control messages and seeded history carry only a count and keep
  the "N images" line; a copy gone with its session's uploads shows a dashed empty tile.
- **Referencing another agent.** `@agent` in the composer picks one of the workspace's other
  agents, and an agent dragged onto the chat is referenced the same way. The draft shows a chip
  (`@agent:“analyst”`), the agent receives `@agent:<session id>`, and the sent message and any
  agent's reply show the agent's tag, which opens it
  ([agent-communication.md](agent-communication.md#referencing-an-agent-in-a-message)).
- **Referencing what the chat shows.** A sent picture's tile, an embedded figure, a file on the
  "Written this turn" line and a file mention chip drag onto the composer, or offer **Reference
  in chat** on right-click, and become a mention of that same file in the draft: nothing is
  opened, nothing is uploaded again. A tab dragged onto the composer is referenced and stays where
  it was. In the native app on the daemon's own computer, a file dropped from the desktop is
  referenced where it is. All of it: [drag-drop-and-uploads.md](drag-drop-and-uploads.md#a-file-a-chat-already-shows).
- **Long drafts.** The composer grows upward with wrapped text to a pane-conscious cap, then scrolls
  internally. Its subtle top-edge grip can expand or contract it manually (drag for a precise size;
  click to toggle expanded/content-fit; Up/Down resize from the keyboard and Home returns to
  content-fit). A manual size remains the baseline rather than locking the input: once new text uses
  the available room, the composer keeps growing to the cap. A successful send resets the next draft
  to its natural height.
- **Composer context.** Branch/worktree, linked terminals and same-file notices share one compact
  row above the input, only when there is context to show. Terminal linking is available through
  `@term` completion, with no permanent launcher. Linked terminals keep their open/unlink controls visible.
- **Autocomplete.** The selected suggestion row leads with a `❯` pointer as well as the highlight,
  so the choice reads without colour (the pointer's slot is always reserved; rows never shift).
  `/` → slash-command popover (native chimaera pickers first, then the CLI's
  own commands and Codex's enabled skills; Claude's list is replaced whenever the CLI pushes a
  new one, so prompts and skills from MCP servers that connect after start appear, and up to 256
  commands are kept, where 64 used to cut `/goal` and `/recap` off a long list); `@name` → fuzzy file/dir quick-open; `@term:` → workspace-terminal grants (see
  [linked-terminals.md](linked-terminals.md)). `/rename <name>` pins a session name. `/compact`
  is native for codex (`thread/compact/start`; the compaction runs as its own turn) — claude's
  `/compact` rides its own CLI catalog as prompt text. Manual and automatic compaction on either
  agent normalize to one journaled lifecycle: while history is being summarized the live status
  reads **"compacting context"** with an indeterminate progress track (no invented percentage),
  and completion becomes a quiet transcript notice
  (including Claude's pre-summary token count when reported) that says whose it was: "context
  auto-compacted · N tokens summarized" when the agent compacted on its own, "context compacted · …"
  when you asked. Reconnect/replay restores an active compaction instead of falling back to a
  generic working spinner; turn abort, failure, or driver exit always settles it. Neither CLI hands
  off to a new session when it compacts: the summary replaces history in the same conversation
  (PROTOCOL.md Pass 50). With Claude's auto-compact off, a full context ends the turn with "Prompt is
  too long" and the notice "context limit reached · /compact to continue".
  With Settings → Agents → Auto-Compact At set, the usage popover marks the threshold the CLI
  really applies on the Context bar and says "Auto-compact at N%" (Claude's is read from its
  own context report and merged settings, so 80% reads 78% on a 1M window; Codex's is checked as
  a turn ends); nothing extra at an agent's default or with auto-compact off. A Claude rewind to
  a message from before a compaction keeps only "restore files" (the CLI can't resume there); a
  fork from there goes portable (PROTOCOL.md Pass 55).
  The slash popover triggers after any whitespace boundary, so prose such as
  `please use /skill` remains fully editable while the matching command menu opens. A mid-draft
  pick completes the token in place; only a whole-draft slash takes the command path. Native
  command arguments are completable too (`/model`, `/mode`, `/effort`, `/ultracode`). Path
  fragments such as `src/skill` are not command boundaries, and an unmatched slash token remains
  ordinary text.
  Codex's cwd-scoped `skills/list` inventory becomes bounded `/skill-name` rows, listed again
  when Codex announces `skills/changed` (its plugin skills finish loading after start), so a
  slow start no longer leaves them out (PROTOCOL.md Pass 85). Sending prose
  containing an exact skill token preserves the visible text and adds Codex's native
  `{type:"skill", name, path}` input block; Claude continues to execute its advertised commands as
  text. Skill invocations are de-duplicated and capped at eight per send.
- **`/login` — every agent.** A chat process can't run its CLI's login itself (claude's `-p
  stream-json` answers "/login isn't available in this environment"; sent to codex it is a billed
  prompt). `/login` (palette + intercepted on send, in any chat whose agent has a sign-in) opens the
  [sign-in card](agents.md#sign-in) at the transcript's tail and starts the CLI's own login under
  the daemon — whether or not the agent is currently signed in (a switch of account, a stale
  login) — and the chat relaunches in place once it lands; chimaera never touches the
  credentials. **Chat options → Sign in to {agent}…** does the same in every state, including a
  chat that ended or failed to start, whose composer can no longer take `/login`. Claude's native `/login` remains in its terminal view (the
  [view switch](#view-switch-rewind-and-branch)) for anyone who prefers it.
- **A limit reached — wait, or another account.** When the agent's own telemetry says the
  account's limit is reached (`rate_limit` with `limit_reached`: Claude's `rejected` window, Codex's
  refused usage, Grok's spent credit period), one quiet line sits at the transcript's tail, a
  notice's weight and never a card: what was hit, in the agent's words, and when it resets
  ("Session limit reached · resets in 2h 14m"), and beside it a muted text link, **Use another
  account** — the same sign-in card as `/login`, started at once. Waiting is the default and the
  agent may have ways of its own (a reset, extra usage), so the link is never a call to action. The
  agent's own failure text stays above it as the turn's error. The login that lands starts the
  chat again in place (the conversation resumes by its native id, the composer's draft stays), a
  "continued on the new sign-in" line marks it, and the old account's limit and plan windows leave
  the header until the new process reports its own; a login that turns out to be the same account
  brings the line back at its next refused turn. Every other chat of that agent stalled at its
  limit starts again with it. The line shows only where the agent's sign-in can replace the
  account (the catalog row's `sign_in` descriptor, `relogin` not false — never the agent's name);
  elsewhere the header's usage meter is the whole story. A reset time that has passed drops out of
  the line, and the line stays until the agent's next request says the limit is over. Not
  recorded, so not relied on: what each CLI's refused turn itself says (see the usage sections of
  the [protocol notes](../../crates/chimaera-agent/PROTOCOL.md)).
- [Talk to kai](assistant.md#talk-to-kai) uses the existing Codex thread for a live voice conversation. Only the choice of microphone is shared with dictation. During voice, the side pane interleaves local spoken captions with agent work. Those captions never become journal blocks.
- **Voice dictation — the mic button.** Every chat composer has a mic beside
  send (on by default; shown only where the daemon's host can dictate — `GET /api/v1/voice`,
  asked once per window and again after a login failure). Click it and speak: the words fill the
  message box at the caret as they're heard — spaced like typed words, settled phrases slightly
  dimmed and the phrase still forming dimmer, the box growing for a long dictation — and a
  five-bar waveform beside the stop button shows the mic hears you (a flat row means it hears
  nothing). Click again and the words turn to ordinary text. Enter stops and sends, Esc restores
  the draft exactly as it was. **Each phrase corrects itself at the pause after it**: the speech
  service revises nothing while audio flows — an early wrong guess (the wrong language, a
  misheard start) stands until its stream is finalized, and only the finalize pass is accurate —
  so a recording finalizes each phrase at a pause (≥ 0.8 s after ≥ 0.6 s of speech; 0.4 s once a
  phrase passes 10 s; silence judged against the speaker's own recent loudness) and speaks on
  into a fresh stream (opened when speech resumes), which also picks its language anew. The corrected phrase lands about a
  second after you pause, in the settled style. The **Dictate** chord (⌃⇧D on macOS, the Codex app's; unbound
  elsewhere, where `Mod+d` is Split Right) toggles it from a focused composer only. Right-click
  the mic to pick the microphone (`chat.voiceMicrophone`, stored by name — device ids are
  per-origin and a daemon's port changes); a silent recording names the device and says how to
  switch. While dictating the box is read-only: the textarea keeps the text (its real size,
  wrapping and scroll) but draws it transparent, and a mirror with the same box and font draws it
  with the spoken part dimmed. Typing is never taken over: Claude Code's hold-Space push-to-talk is a terminal's answer
  to having no buttons and stays with the agents' own TUIs. `/voice on|off` shows or hides the
  mic (`chat.voice`; Claude's `hold`/`tap` read as `on`); `/voice on` also checks the login and
  asks for the microphone up front. A hidden tab finishes into the draft; an unmounted composer
  discards. Settings → Chat also holds the dictation language (`chat.voiceLanguage`: the
  browser's language when the service takes it — the 20 Claude Code dictates — else English).
  **The audio path:** the window records (an AudioWorklet box-filters to 16 kHz mono PCM16, ~100 ms
  chunks; the mic is held only while recording) and streams to the daemon's `/ws/voice`, which
  relays to Claude's speech-to-text service (`wss://api.anthropic.com/api/ws/speech_to_text/voice_stream`,
  the one Claude Code's `/voice` uses) with the claude.ai login `claude` keeps on the daemon's
  host — so a daemon on a login node with no microphone still dictates, and the speech crosses
  the ssh tunnel first. The login is found where claude 2.1.283 looks: `CLAUDE_CODE_OAUTH_TOKEN`,
  else on macOS the login keychain (`Claude Code-credentials`, read with `security` as claude
  reads it, so no prompt), else `.credentials.json` in claude's config dir. Chimaera never
  refreshes it (claude's refresh tokens rotate); an expired login says to send any Claude
  message, which renews it. A dev build can point the relay at a stand-in
  (`CHIMAERA_VOICE_STREAM_URL`), which never gets the login. The relay is one
  socket per recording, first-frame authed, ≤ 4 at once daemon-wide, 10 min per recording, ~30 s
  of audio buffered while the service connects (one reconnect before any words), KeepAlive every
  8 s, and after `CloseStream` it waits ≤ 5 s for the last words (1.5 s if nothing comes). It
  logs one line per recording — length, loudest level, utterance count, never words or login.
  Keyterms (workspace and cwd names, agent names) bias recognition. It is the daemon's one TLS
  client (rustls on `ring`, the host's trust roots, `https_proxy` CONNECT), since curl can't carry
  a two-way stream. The Mac app declares `NSMicrophoneUsageDescription` and the hardened
  runtime's `audio-input` entitlement; a plain browser needs https or localhost for the mic.
- **Where.** `Composer.svelte`, `composer.ts`, `ChatView.svelte` (`sendNow`, `onSlash`, `composerCommands`),
  `composerBus.ts` (other surfaces drop references into the draft). Uses `fsValidate`/`fsQuickOpen`.
  Dictation: `voice.svelte.ts` (the `Dictation` controller, `voiceProblem`), `voiceCapture.ts`,
  `VoiceMeter.svelte`, `voiceLanguages.ts`; the daemon's `crates/chimaera-server/src/voice/`
  (`mod.rs` the relay, `upstream.rs` the TLS/proxy connector, `login.rs` the login read).

## Header controls

- **Model / effort / mode / thinking / ultracode pickers.** Model, permission mode, and
  effort are direct header selectors (also `/model`, `/effort`, `/mode`). On a Windows daemon the
  mode menu tags each mode whose commands run without a sandbox ("no sandbox") and adds a line
  under the modes, with Codex's Set up where its sandbox isn't set up; a Codex chat also shows a
  one-line notice above the composer then ([agents](agents.md#command-sandboxes-on-windows)). Thinking and
  ultracode live in **Chat options** (the ellipsis), with **Sign in to {agent}…**. The header is one 30px row at wide
  widths, or two fixed rows below 480px: session/status above, selectors below. Long labels
  truncate with their full value in the tooltip and accessible name. Usage-limit warnings
  (80%+ or reached) and high context usage (80%+) remain visible in the header, including
  narrow panes. The header has no stop button: stopping is Esc or the composer's button, so
  nothing in the header comes or goes with a turn. What the session holds and has
  changed sits at the header's right, ahead of the usage meter: a pill per linked
  terminal and per browser pane shared with the agent
  ([linked terminals](linked-terminals.md#granting-the-leash)), then the count of files it has
  changed, which opens their review ([git](git.md#session-scoped-changes)). The pane's tab bar
  does not carry them for a chat, so its tabs keep their places from one chat to the next. A crowded header shortens the
  pill names first (never below five characters), then the picker labels; no pill is ever cut.
  Below 480px each pill is its mark alone (the dot, and a browser pane's globe) and the count
  loses its word (`ChatHeader.svelte`'s `context` snippet, filled by
  `layout/Pane.svelte`). Pickers open at the
  current choice. The effort selector sizes each step to its label and stacks the choices
  in windows up to 420 pixels wide. Arrow keys
  and Home/End move focus, Enter selects, and Escape returns
  focus to the trigger. The agent's *live* catalog (claude `initialize.models` / codex
  `model/list`) beats the daemon's curated list — and once any chat of that agent has handshaked,
  `GET /api/v1/agents` serves that live catalog for launch-time choices too.
  Before then, the [launcher](agents.md) offers Claude family aliases and a short
  Codex list based on the host's CLI version. Claude's bracketed ids (`opus[1m]`,
  `claude-fable-5-1[1m]`) are accepted everywhere a model id is. The permission-mode chip is
  seeded at the handshake from `initialize.current_permission_mode` (2.1.259). Effort choices
  come from each model's catalog entry. The picker keeps native names such as `xhigh`
  and shows `persistent` only when the model advertises it.
  Codex exposes Read only / Auto / Auto review / Full access / Plan; every switch sends a complete
  settings tuple so a prior reviewer, sandbox, approval policy, or collaboration mode cannot stay
  invisibly active. Antigravity's own modes are the ones agy lists. On `agy acp` that includes Auto
  only where agy's terminal sandbox runs (Linux, macOS, and Windows 11 24H2/25H2 with the
  August 2026 update or later, see [Windows sandboxes](agents.md#command-sandboxes-on-windows)). On Windows
  Server or an older Windows, agy offers Default, Accept edits and Plan; both Default and Accept
  edits ask before each shell command (PROTOCOL.md Pass 78). Every chat agent offers a consistent
  **Full access** no-prompt mode (#527):
  Claude unlocks `bypassPermissions` via `--allow-dangerously-skip-permissions` and switches on the
  wire with no relaunch; Antigravity (`agy acp`, shown beside `Auto`) relaunches in place with
  `--dangerously-skip-permissions` and resumes the same conversation (between turns if mid-turn);
  Cursor (`cursor-agent acp`) relaunches in place with `--force` and resumes the same conversation;
  Grok Build advertises no modes over ACP, so Chimaera offers Normal and **Full access**, switched
  on the open session with `session/resume {_meta.yoloMode}` at once, mid-turn too; a reopened chat
  states its saved mode the same way, so it never runs on what Grok kept (a Grok without that
  method falls back to its `/always-approve on|off` prompt, between turns). First pick of **Full access** asks for confirmation in `ConfirmDialog`, `Shift+Tab`
  cycling skips it (stepping out if currently active), Masterminds keep their own ask/auto mode, and
  no-prompt modes stay conversation-only (surviving resume/restart/relaunch, never saved as new-chat
  defaults in `prefs.json`). Plan is not offered on Grok yet: Grok asks the client to approve the plan in a request
  whose reply format is not known, so a plan turn could not be approved. Auto-review depends on
  the account and is not offered.
  New and resumed Codex chats default to **Auto review** at thread open — workspace writes remain
  sandboxed and escalation remains on-request, while `auto_review` assesses approval requests.
  **On Windows the sandbox needs a one-time setup**, which Settings → Agents runs (readiness
  on the Codex row, a consented administrator setup; see
  [Windows sandboxes](agents.md#command-sandboxes-on-windows)). Codex 0.174.0's app-server answers
  `windowsSandbox/readiness` with `notConfigured` until `windowsSandbox/setupStart` has run. Without
  it, in an Auto review chat every shell command, a read included, goes to the reviewer first
  ("approved · risk low") and then runs as the user, unsandboxed. So until the setup has run,
  Auto review on Windows means "each command reviewed", not "writes confined to the workspace".
  The header reflects that state from the first `Init`; `/mode auto-review` switches it explicitly,
  and the common `/model auto-review` slip is recovered as a mode switch with a corrective notice.
  The model chosen when a Codex chat is created rides `thread/start` (and resume), rather than
  silently falling back to the CLI default until the first header change.
  Codex's effort chip is seeded from the effective thread setting and each selection is applied
  immediately through `thread/settings/update`, then reconciled from the agent's settings
  notification so it survives remount/reconnect. Older app-servers fall back to carrying the
  selected effort on the next `turn/start`; Plan mode keeps its nested reasoning effort aligned.
  Thinking (claude) and ultracode (claude, gated to an xhigh-capable model) are client-held toggles
  reconciled from `effort_state` read-backs. **Thinking defaults ON** for claude sessions (the
  reasoning pass earns its keep in a coding workbench; the chip shows it explicitly and one click
  turns it off) — the preference lives in the pooled store (`null` = unchosen ⇒ default on; a bool is
  an explicit choice) and is pushed to the live driver once per driver process, re-synced on each
  respawn (a fresh CLI defaults thinking off) but never re-forced, so a tab remount can't reset it and
  a toggle-off always sticks.
- **Remembered model, effort and mode.** In-session picks are session-scoped on the
  providers' wires (Claude `set_model` / `apply_flag_settings` / `set_permission_mode`,
  Codex `thread/settings/update`, ACP session configuration), so the daemon remembers the last model, effort and permission/approval
  mode **you picked**, per agent kind (`prefs.json` beside the chat journals), and starts the next
  chat of that kind with them. **Settings → Chat → New Chat Model → Agent default**
  skips remembered model and effort choices, letting the runtime use its own configuration;
  explicit launch choices and a conversation's saved settings still win. Permission-mode
  memory is unchanged. Only picks count: a safety reroute, a credits fallback, the spawn's
  bootstrap read-back, codex resetting effort on a model switch, or claude leaving plan mode on its
  own are not remembered. Claude gets `--model` at spawn and the effort + mode right after the
  handshake (effort skipped when the catalog says the model has no effort knob, e.g. haiku); codex
  gets the model on `thread/start`; with an explicit model, its saved effort is applied only
  after the catalog confirms support. The mode — Auto review, Read only, Auto, Full access,
  Plan — is applied as a settings update before the first turn. ACP launch picks are applied through advertised session configuration
  after initialization. An explicit launch-time model still wins. New [kai](assistant.md) chats
  follow the same model and effort preferences. The usual automatic workspace binding starts the
  provider in Auto regardless of other chats' permission modes. Reopening restores kai's own mode
  and excludes full access. An ask binding retains the provider's native launch policy. **A reopened chat is not a new chat:** resuming, rewinding, forking, or a
  resurrection after a daemon restart brings the conversation back with *its own* last model,
  effort and mode (the journal index carries them per native conversation); the prefs only fill in what that chat never carried. This
  mirrors the official TUIs, which persist the same choices in their config.
- **Custom models.** The existing model menu offers **Custom model…** only when the
  adapter explicitly advertises `custom_model` (Claude/Codex; ACP remains catalog-only).
  Enter a model ID supported by that agent's configured provider; `/model <id>` accepts
  the same input and preserves case. This selects a model, not a provider or account.
  Unlisted active IDs remain visible in full in the picker; unsupported IDs fail through
  the agent's normal error path. An empty live catalog stays empty, and effort controls
  appear only when the active model's reported metadata supplies them. Credentials and
  provider configuration remain with the CLI on the workspace host.
- **Remote Control (claude).** **Chat options → Remote Control** turns on Claude Code's own Remote
  Control bridge for this session — the same `remote_control` control the official VS Code and
  Desktop hosts use — so you can pick the conversation up in the Claude mobile app or at
  claude.ai/code while it keeps running on the daemon's host (an HPC login node included). The
  popover's dot reads off / connecting (breathing) / on (accent) / failed (warn); it carries
  **Open on claude.ai/code**, **Copy session link**, and the on/off action, or the CLI's own
  refusal sentence (no claude.ai subscription, org policy, nested remote session). `/remote-control`
  and `/rc` toggle it (`on`/`off` pin a direction). The state is journaled (`remote_control`
  events, latest-wins), so reconnects and replays agree; the bridge is process-owned — a respawn,
  view toggle, or exit switches it off and the options menu says so. The session rail shows a small
  **remote** pill while the bridge is up. A message sent from a phone shows a **via Remote
  Control** tag under its bubble (unverified end to end — see PROTOCOL.md Pass 30). The daemon
  setting **Remote Control at Start (Claude)** (`chat.remoteControlAtStart`, default off) turns it
  on for every new Claude chat as soon as it handshakes, registered as `chimaera · <workspace>`.
  A daemon restart brings the bridge back as it was — on if it was on, off if you had turned it
  off — whatever that setting says (see the restart carryover in
  [lifecycle-and-persistence.md](lifecycle-and-persistence.md)).
  Codex's Remote Control belongs to its shared app-server daemon (`codex remote-control start`
  / `codex remote-control pair`), not to the per-session app-server chimaera drives, so a Codex chat
  only relays its status; the popover says how to turn it on.
- **Usage, quiet until it matters.** One usage meter at the header's right edge stands for the
  context window and the plan limits. At rest it is a faint gauge whose needle sits at the fullest
  reading, with no number. Once a reading reaches 80% it says which and how full ("weekly 86%",
  "context 84%") in the warn colour; a limit the agent reports as spent reads "weekly limit reached"
  in the error colour. A click opens the detail: the context window (tokens used of the window, and
  **Compact** while the agent is idle — the same path as typing `/compact`, offered for Claude,
  Codex and any agent whose own command list has `compact` (Antigravity on `agy acp`) — and, in a Claude chat,
  an **Auto-compact** switch for this chat: Claude's session flag, showing what the CLI reports.
  The pick is remembered for the conversation and goes into the generated settings file whenever it
  starts again (reopen, view switch to the terminal and back, rewind, restart), so it never shows the
  default first; a fork or rewind branch starts with its parent's. When the agent's environment sets
  `DISABLE_AUTO_COMPACT` or `DISABLE_COMPACT`, the switch reads Off, is disabled, and says
  "set off by DISABLE_AUTO_COMPACT". Codex has no such switch), then every plan window
  this chat knows, each with when it resets ("in 1h 40m", "Thu 09:00"), and **All limits** →
  Settings → Agents. Claude reports both plan windows on every request (`unifiedWindows`), Codex its
  primary/secondary windows during each turn, Grok its weekly credit window after each turn (an
unused week reads 0%); an
  Antigravity chat, whose stream reports none, shows the account's live read from Agent settings
  instead ([agents.md](agents.md#plan-usage)). Nothing
  shows for an agent that reports neither (Cursor). Subscription usage (`/usage`, `/cost`, the
  meter) shows **percentages, never dollars**.
- **Where.** `ChatHeader.svelte`, `UsageMeter.svelte`, `EffortPopover.svelte`, `UsagePanel.svelte`,
  `web-ui/src/lib/shared/UsageBars.svelte` + `web-ui/src/lib/shared/usage.ts` (levels, reset wording, the headline); store fields fed by
  `model_switched`/`effort_state`/`mode_changed`/`rate_limit`/`context_usage`/`remote_control`
  events. Commands `set_model`/`set_effort`/`set_mode`/`set_thinking`/`set_ultracode`/`get_usage`/
  `set_remote_control`.

## The transcript

- **Content.** User bubbles (right), agent prose (left, markdown), the plan card, permission/
  question cards, inline artifacts — and, between the prose, one family of quiet 12px **activity
  lines** that cluster tight so messages stay the page's voice:
  - **Thought** — a collapsed reasoning block: "Thought" + a faded first line read as plain text
    (Codex titles each reasoning section in bold — `**Checking the screen**` — so the line is the
    newest title, the way Codex's own status line reads, and stays put when the row settles); click
    for the text, rendered as sanitized markdown (paths, hover previews and embeds as in a reply)
    and mounted only while open.
  - **Tool groups** — a run of tool calls as one line. While a call runs the line leads with what
    the call says it is doing in the agent's own words when the wire gives a description (Claude's
    Bash `description`: "⁘ Locating the "also edited by" code… 1m 22s ›"), with a small four-dot
    working glyph (paused when the window is hidden) and the elapsed time; settled, it is titled by
    the agent's own past-tense batch label when it offers one (Claude `tool_use_summary`: "Listed
    files in the workspace"; on by default, `chat.toolSummaries`), else a lone described call's
    description, else readable counts ("Ran 2 commands, read a file") — described lines are
    Claude's alone: Codex and ACP rows carry no description, so their line is always the counts
    (present tense while a call runs) and each expanded row shows the agent's own title — followed by the run's duration (nothing
    under a second; descriptions are read from execute rows only — other tools' `description`
    arguments, like an Artifact's caption, say something else). Calls still running without a
    description read in the present tense
    ("Running agent “…”"). Times are journal-backed (the call's first frame to its terminal
    update), so replay shows the same durations; a live elapsed corrects for a remote daemon's
    clock offset, sampled only from frames delivered live (never replay). One shared 1 Hz clock
    ticks while any live line is shown. Expanded, a described row shows the description first and the command after it
    in mono. Settled activity folds read the same way, with the run's tool time.
  - **Finished work** — "Agent “…” finished · 2 tools · 12.3k tokens · 4s" (click for its report),
    a background command's own close sentence ('Background command "…" completed (exit code 0)'),
    a monitor's end; each links its output file.
  - **Wake markers** — a turn nobody typed is marked by what started it: "Woke on a monitor
    event · “…”", "Woke up · <a loop wakeup's reason>", "Woke on schedule · “<a job's prompt>”",
    "Continuing toward the goal", or "Resumed on its own" when nothing names it — unless a
    finished row already shows why. Loops and goals (their pinned Ahead card, the goal's own
    lines, the folded work strip) are their own page: [loops-and-goals.md](loops-and-goals.md).
  - **Activity & thinking display (`chat.activityView`: `compact` default, `summary`, `detailed`).**
    By default (**Compact**), each contiguous run of thinking and tool calls across every provider
    (Claude, Codex, Grok, Antigravity, Cursor) renders as one steady disclosure (`CompactActivity`)
    with zero layout jumping between steps or on settle. While a turn runs and stays collapsed, the
    single line updates in place to show what the agent is doing right now (explicit `ActivityLine`,
    active tool's humanized `stepLabel` like `"Reading …"` / `"Editing …"` / `"Running …"`, or
    `"Thinking"`), alongside quiet step count or subagent progress and `+N −M` change size, while
    the bottom status row owns the live turn clock. During thinking spans, `"Thinking"` gently
    breathes beside a paced (≥ 1.8 s) single-line indicator: in **Compact**, only explicit section
    headings (`**Heading**`) or token progress (`~250 tokens` from wire `thinking_tokens` or
    estimated from streamed thought chunks on ACP providers like Antigravity/Grok/Cursor — never
    raw chain-of-thought prose); in **Summary**, a cleaned newest prose clause stripped of filler
    and code blocks fills in when no heading exists. Once prose arrives or the turn finishes, it
    settles in place to the concise summary and final duration (`"Thought, edited a file, read a
    file +2 −1 6s ›"`). Expanding (eased with `motion.ts` `fold`) reveals a flat chronological
    timeline of expandable `ThoughtRow`s and direct `ToolCallCard`s (a lone thought expands
    straight to its sanitized Markdown in one click). Switch between **Compact**, **Summary**, and
    **Detailed** (inline live thought previews + unfolded trailing tool groups) in Settings → Chat
    → **Activity & Thinking Display** or Chat options (`…`) → **activity view**.
  - **Folded runs (detailed mode)** — once anything follows them (a reply, a finished-work line, an answered question, a message sent mid-turn), two or more thought and
    tool lines in a row fold into one line — "Thought, ran 6 commands, read 2 files ›" — that
    expands to the original rows. The trailing run stays open while the agent works, so live
    progress is always in view, and so does a run whose last calls are still running when a
    mid-turn row lands after it (a just-approved command, a long call a message arrived during),
    until those calls end; a hard failure inside shows on the folded line. Finished-work lines
    never join that fold: they are the results, and for a woken turn the only stated cause. Three or
    more of them in a row, once something follows, fold on their own into one line that says what
    ended and how — "1 agent finished, 2 background tasks finished, 5 stopped ›" (a failure shows
    on it) — and expands to each line with its report and output link.
- **Interim prose is prose.** Opus 5.5+ ships the sentences it writes between tool calls as
  server-summarized `thinking` blocks tagged `narration` in their signature; the driver classifies
  each block (the `narration_block_indexes` wrapper, else the decoded signature) and renders
  narration as ordinary agent prose — the way the Claude apps do — while real reasoning stays in
  Thought lines. A long narration paragraph may start streaming as a thought before its signature
  arrives; once the signature (or the block's frame) says narration, that thought is retracted and
  the same text shows as prose, live and on replay. Codex's commentary messages already arrive as prose; Codex reasoning summaries are
  now requested (`turn/start.summary: "auto"`, unless the user's config sets its own).
- **File references are links.** A path in agent prose, in inline code (the whole span, or the
  paths inside a command like `cat results/x.csv`), in a markdown link target
  (`[x](src/a.rs#L10)`, `%20` escapes, or spaces as written: chat reads
  `[summary](notes/Gayoso 2026 — model.md)` and `![plot](figs/run 2.png)` as a link and an embed
  when the target is plainly a file, with an extension, though CommonMark does not; prose in
  brackets and web addresses stay text; documents stay strict and `document_guide` asks for
  `%20`), or in your own message becomes a link once the daemon
  confirms it. A link or embed whose target is a local `file:` URL (`[x](file:///tmp/run/x.png)`,
  `file://localhost/…`), as agents other than Claude write them (Antigravity does), is the
  absolute path it names; the daemon resolves an absolute path inside the workspace or outside
  it. The parser is the terminal's (`shared/fileRef.ts`: `:12`, `:12:3`, `#L12-L20`,
  `@mentions` and claude's quoted `@"raw data/qc report.tsv"` — one link, spaces and all —
  `a/`/`b/` diff sides, `…/` tails, `file://`, wrappers and punctuation, Unicode; a native
  Windows path an agent writes, `C:\repo\x.rs:12` or `src\x.rs`, reads as its wire form
  `C:/repo/x.rs`, while `\n` or a doubled `\\` stays text: `nativeWindowsPath`), and
  the candidates resolve against the session's live cwd, its spawn cwd and the workspace root,
  then the workspace index (unique basename or path suffix). Click opens the file at the line, or
  at a locator's spot (`paper.pdf#page=3&xywh=…`, `de.tsv#row=5-9`, `demo.mp4#t=30`);
  Cmd/Ctrl+click, a middle click or **Open Beside** in its right-click menu opens it beside;
  with a neighbor pane a plain click lands there too, keeping the chat in view
  ([open beside](workbench.md#splitting-tabs--drag-and-drop)); a directory opens in the Finder; a name several files
  answer to (dashed underline) asks which in the context menu. Every renderer in a chat shares one
  batched, cached resolver (`paths.ts` `PathResolver`), its answers keyed by the candidate AND the
  base ladder + workspace it resolved against: a miss is asked again after 15 s, after every turn
  end (files the agent mentioned may exist now), when the pointer comes back to the message, and
  on a click of a local link; a hit stands for 60 s; a daemon error is never cached as a miss. A
  click on a linked reference asks again before opening, so a file moved or deleted since opens
  nothing (and loses its underline); an unanswered re-check falls back to the link. Stamping
  stays off the streaming hot path (idle, per closed segment, the open tail at settle), and a
  batch that lands after the stream settled re-stamps the settled message. Only elements the
  renderer stamped open anything: agent HTML that forges the classes opens nothing.
- **Live status line.** While a turn runs: elapsed · output tokens this turn · running tasks
  (subagents + background work) · what it is doing — the agent's own phrase when it offers one
  (Claude `task_summary`, "Measuring file sizes…"), else Starting / Working / Thinking / Writing /
  Running tools / Compacting. The word is dropped only while a row in view already says it: a
  running call's line in the open trailing run (not folded, not scrolled away), or streaming
  prose or a live thought row as the newest block at the reader's bottom (screen readers still hear
  it); a reasoning item that drew no thought row (Codex, empty summary) says Thinking. Waiting on
  a permission, a question or the next step always shows its word. Codex says Thinking from the
  moment a reasoning item starts (its summary, if any, lands only as the step ends), as Claude
  does while it thinks.
  Codex's synchronous SessionStart and UserPromptSubmit hooks show their actual phase
  and a hook row linking to the hook configuration. These can block a turn after the
  runtime has initialized but before it receives the opening message.
  Finished turns keep their duration off the page (it is on the closing message's timestamp
  tooltip).
- **Stopping.** Esc (or the composer's stop button, which takes the send button's place while
  the agent works) interrupts the running turn. A deliberate stop is
  not a failure: the abort event carries a structural `interrupted` flag set by the driver that
  issued the interrupt (claude's result string is free text and never said so), the transcript
  shows a quiet "Stopped" line with a stop mark at the rows' edge, dangling subagents settle neutrally instead of turning their
  tool group red, and the session rail reads finished — the failure row, failed tool rows,
  and the Errored rail state are reserved for genuine failures.
- **Failures.** A failed turn is one row in the same place as "Stopped": a small red mark,
  "Turn failed", and the agent's reason as a short headline (`FailureRow.svelte`,
  `failureText.ts`). An `API Error: <status> <json>` reason reads as the API's own
  `error.message` and the status ("Turn failed · invalid x-api-key (401)"); a long or multi-line
  reason shows its first line, clipped; either way the whole text (the API body laid out, its
  request id included) is one click away in a framed panel with a copy button. On a very
  narrow row the headline moves under the lead rather than shrinking away. A short plain
  reason is shown whole, with nothing to open, and a bare "turn failed" stays the two words.
  Other error lines (a fork or rename that failed, "message not sent — reconnecting", a fatal
  startup error) use the same row without the lead. The headline is the agent's or the API's
  words, shortened, never reworded or explained; a failure the fatal banner shows is not
  repeated, and a sign-in refusal shows the sign-in card instead.
  If Codex has not confirmed receipt of the opening message when stopped, a brief
  notice asks you to resend it. Saying only “Keep going” cannot recover missing input.
- **Anything that would end background subagents or workflows asks once, whatever control
  started it.** Claude's Stop also kills its background agents and its workflows; it leaves
  background commands, Monitor watches and the schedule running (PROTOCOL.md Pass 49). The step
  the turn is on — a running command, or the foreground subagent it waits on — is what a Stop
  is pressed to end, so it is never named. Esc, Stop and Clear goal (Claude clears a
  running goal by stopping the turn first) count every live background agent and workflow. A waiting message's Send now never asks: it ends only
  the step the turn is on, a command or the foreground subagent it waits on, which is what it is
  pressed for, and `interrupt {send_now}` spares background agents and workflows (Pass 44). When
  the count is non-zero, the first press shows one line above the control that was pressed
  ("Also stops 2 subagents · Click again to stop"; "Click again to clear") and gives that control the amber tone. The hint names the real gesture: "Esc again"
  after Esc, "Press again" after Enter or Space on a button, "Click again" after a click; the
  polite live region says the same. The second press of that control or a click on the line does
  it, and for a Stop so does Esc anywhere in the chat; Esc cancels an armed Clear goal (Esc is
  the stop key, never a yes to another question). A press on the other Clear moves
  the question there. Any other key, a press elsewhere, five seconds, the turn
  ending or the named work finishing withdraws it. Esc still closes an
  open picker or menu first. With nothing else to end the first press acts at once, as in every
  Codex and ACP chat: a Codex Stop or Send now (`turn/interrupt`) leaves spawned agents and
  background terminals running, and Codex's Clear goal interrupts nothing.
  `web-ui/src/lib/chat/stopConfirm.ts` decides what counts.
- **Rendering.** Streamed prose reveals word-by-word on a ~75ms ticker (respects
  `prefers-reduced-motion`). Markdown and Codex's common LaTeX delimiters (`$…$`, `$$…$$`,
  `\(…\)`, `\[…\]`) render through **marked + KaTeX MathML → DOMPurify**; math is excluded from
  the streaming word wrapper so equations are never split into animated fragments. `<style>` tag
  and `style` attribute are forbidden (injected CSS can't restyle the workbench to spoof a
  permission prompt), KaTeX trust is off, every external anchor is forced to
  `target="_blank" rel="noopener noreferrer"`, and bad local anchors are neutralized on click.
  Client-side transcript cap of ~2000 blocks, trimmed in batches with a 64-block hysteresis slack
  (oldest dropped behind one "earlier history trimmed" notice; the live tail is never touched, and
  rows keep stable identities across trims, so a trim never remounts the kept rows — the one
  exception is a tool group whose first row is trimmed away, whose render key shifts). User bubbles remain verbatim plain text—not Markdown—but
  recognized LaTeX spans use the same sanitized MathML renderer, so typed equations do not show raw
  delimiters.
- **Assistant message metadata + actions.** Hover an assistant message (or Tab to one of its
  actions — they stay in the tab order, and focus reveals them) to show bare glyphs at the
  message's bottom right, floating over the gap below it, where a long reply leaves the reader:
  the journal-backed send time (its tooltip carries the turn's duration and output tokens), then
  small icons — copy-full-message, rewind-to-here (the RewindDialog flow, anchored
  on the next message you sent, so the reply itself stays; offered once such a message exists),
  and fork-from-here. Hidden, it catches no pointer, so selecting prose under its corner still
  works; a read-only subagent view offers copy alone; while a message streams it is absent.
  Touch devices show it inline after the message's last word instead. The timestamp starts at `now`, advances through minute labels and
  `1h ago`, then switches to the user's local hour cycle and calendar (`today`, `yesterday`, nearby
  weekday, dated time, and a year-bearing date for older calendar years). One view-level timer wakes
  only at the next label boundary rather than leaving an interval on every transcript row. Touch
  devices keep the rail visible; a successful copy briefly swaps its icon to a checkmark.
- **Tables scroll, never squeeze.** A markdown table renders inside a scroll host (`chat/tables.ts`
  wraps marked's default table markup ahead of sanitization), so a table wider than the transcript
  scrolls horizontally in place. Cells wrap only at spaces and hyphens — a number or identifier is
  never crushed into a letter-per-line stack — header cells stay on one line, and numerals are tabular.
  An agent's literal `<table>` HTML gets no host and keeps the old squeeze-to-fit wrapping. The
  table styling itself is one recipe shared with the markdown file preview's reading and live
  modes (`web-ui/src/app.css`, "Markdown tables"); chat adds only the one-line headers.
  Alignment follows the attribute's value on both surfaces: `align="center"` / `"right"` (any
  case) are honoured, anything else — an empty or legacy value in an agent's raw HTML — renders
  left. An overflowing table's scroll host (and a wide fence's code box) is a tab stop — Tab to
  it, arrow keys scroll — for as long as it overflows; one that fits is none (`shared/scrollRegion.ts`,
  re-checked when the transcript or the table's own width changes; a hidden pane catches up when
  shown).
- **Block copy affordances + clean selection copy.** Fenced code blocks and blockquotes carry a
  hover copy button (the shared `shared/copyDecor.ts` decorator, also used by the markdown file
  preview); a blockquote copies its rendered prose whole. Selection-copy of settled prose is
  clean by construction: when a stream settles the transcript swaps to one canonical span-free
  re-parse of the whole message (and during streaming, each fully revealed segment dissolves its
  reveal spans shortly after its fade), because span-fragmented text copies with a hard newline
  at every visual wrap point. Blockquotes render as a quiet accent-washed quote card, distinct
  from code chrome.
- **Run a shell block.** A settled fence a shell reads (```` ```bash ````, `sh`, `zsh`, `console`,
  `shell-session`, `sbatch`, …; on a Windows host also `powershell`, `pwsh`, `ps1`, `cmd`, `bat`)
  also carries a ▶ **run in terminal** button beside Copy. A click
  types the block into the chat's terminal and presses Enter (details on the
  [terminals](terminals.md#commands-typed-in-from-a-chat) page). A transcript-style block (lines
  starting `$ `, and always a `console`-family fence) runs only those lines, prompt removed, with
  their `\` continuations and heredoc bodies minus the `> ` continuation prompt; a `console` block
  with no prompt is output and gets no button. Control characters and zero-width characters are
  dropped, tabs become spaces, and a block with bidi controls gets no button (what it shows is not
  what it would run). The payload is the block as rendered, read at click time, like Copy; only a
  button the app made runs anything, never one an agent's raw HTML forged. Nothing runs without the
  click, and a block still streaming has no button. The buttons follow the terminal a Run is
  expected to type into: when it changes (the chat's terminal ends, another shell starts), a
  `powershell` or `cmd` block gains or loses its button at once. That is a guess, so the
  click checks again against the terminal that actually receives the text, just before typing
  (`chat/runFit.ts`): a PowerShell block runs only in PowerShell and a cmd block only in cmd.exe
  (an unknown shell is refused); every other shell block (`bash`, `zsh`, `sh`, `console`, `sbatch`)
  runs anywhere, since agents on Windows write simple commands as `bash` blocks.
  A refused run types nothing and says so once, e.g. "This is a PowerShell command and the
  terminal runs Git Bash. Nothing was run." (`chat/runCommand.ts` `deliverRun`; App's `runOnce`).
- **Quote part of a reply back to the agent.** Select any text in the transcript — a sentence of a
  reply, a few table rows, a line of tool output — and only a small round comment icon ("Reply to
  this") appears just under the selection's end, where the eye is
  (`SelectionReply.svelte`; it replaced the earlier "`>` quote in reply" chip). It covers nothing
  and changes nothing about the selection, so copying and Shift+arrows work as before. A click (or
  Enter / Space on it) opens a small reply box there: the passage, "Reply here" and the return
  hint. Enter puts the passage into **this chat's own** draft as a quote tag (`“⟨first words⟩…`,
  a pill like an open item's [reply tag](#open-items)) with the typed words after it, on a new
  line; it never sends. The chord `⇧⌘R` / `Ctrl+Shift+R` puts the same tag in without the box. On
  send the tag expands to a Markdown blockquote of the passage — lines kept, so a table stays rows
  of cells; control characters become spaces, blank-line runs fold, capped at 8 KB
  (`composeChatQuote`). Never sent by itself, and never to another agent: a chat that can't take
  a message (exited, degraded, read-only) offers no icon. Escape, a press elsewhere or a new
  selection removes it; Escape from the box gives the selection back. Copying a passage and
  pasting it into a *terminal* agent tags it ` [from <chat> reply] ` (copy provenance).
  - **The passage stays marked while its reply is being written.** For as long as a quote tag is
    in the unsent draft, the passage it quotes stays highlighted in the transcript. Nothing
    sits on the marked text (a × at its end was tried and taken out: Martin regretted it); the
    passage is let go by deleting its tag in the draft. Sending, deleting the tag or clearing
    the draft ends the mark, because the draft is the one owner: every chat
    composer in the window says which passages its tags quote (`onQuoteTags` →
    `replyMarks.ts` `publishQuotes`), and a mark exists only for one of those. Several tags each
    keep their own mark. The mark follows the tag, not the composer: a tag remembers the chat
    its passage came from (`from`, saved with the draft), and that chat's transcript marks it
    wherever it is mounted, so a passage handed to kai's docked pane stays marked in the chat
    it was selected in while the tag sits in kai's draft. A mark is a range painted by the CSS Custom
    Highlight API, so the message's DOM is never touched; a range dies when the transcript's
    window unmounts its row (or a streaming reply re-renders it), and is found again when the row
    is back, by where it was made (block uid and offset) and its words, so the same sentence
    twice in a transcript marks the one that was selected. After a reload, or for a tag the
    reference chord made, there is no such memory and the mark is found by its words alone.
  - **A sent reply looks like what was composed and leads back.** A sent message (waiting or
    delivered) draws each quoted passage as the tag the composer showed, the words about it after
    it on the same line, not as a block of `>` lines; the agent still got the quoted lines, and a
    copy of the message gives them back. The whole passage is in the tag's tooltip. Activating a
    tag scrolls to the passage it quotes and marks it for a moment: the nearest earlier message
    that holds those words is found in the retained conversation (compared by letters and digits
    only, since a selection reads rendered Markdown and the block holds its source), its page is
    mounted, and the passage is marked there. A passage that is gone (rewound, compacted,
    trimmed) or was quoted from a row that is not a message leaves the tag doing nothing. A
    sent message cannot tell a tag's quote from a blockquote the user typed, so both draw as a
    tag.

  Where: `SelectionReply.svelte` (floats on the chat root — not in the column, whose children the
  reading anchor walks as a stack), `ReplyMarks.svelte` (the draft's marks and the way
  back's brief mark), `replyMarks.ts` / `replyMarksDom.ts` (finding a passage again: the pure
  half and the DOM half), `replyTags.ts` (the tag forms, their expansion on send, and
  `sentTagSegments`, which cuts a sent message back into tags and words),
  `ChatView.svelte` (publishes the selection), `quoteSelection.ts` (the DOM helpers),
  `shared/reference.ts` (`ChatSelection`, `composeChatQuote`, `quoteRuns`), `App.svelte`
  (`refTargetSession`, `referenceSelection`), `composerBus.ts` + `composer.ts`
  (`draftWithInsert`), `UserText.svelte`.
- **A long message of your own folds.** A sent message of the user's that runs past 14 lines (as
  it wraps in the pane) shows its first 10, the last of them fading out, with a quiet "Show
  more" under them; "Show less" folds it again and stays where it was pressed, so the reader is
  not thrown down the transcript. Nothing appears or moves on hover. The whole text stays in the
  page while folded, so copying the transcript and find still reach it, and find opens the
  message it lands in. What was unfolded is remembered for as long as the chat's view lives, so
  a row the transcript's window unmounts comes back as it was left. Waiting messages fold the
  same way. Agents' replies never fold. Where: `UserFold.svelte` (measures, before the first
  paint), `userFold.ts` (the two numbers, shared with `heightModel.ts` so an unmounted message
  weighs what its row will draw), `ChatView.svelte` (`unfoldedUsers`, `setUnfolded`).
- **Hydration + history window.** A fresh attach folds replay into the reducer behind one quiet
  "loading recent conversation" state until the advertised journal `head` arrives; it then mounts
  the newest 64 blocks bottom-anchored in one paint, rather than visibly growing from the oldest
  message. Scrolling pages automatically in both directions: the next 64 blocks mount about two
  viewports ahead of the reader in whichever direction they are travelling (one page per frame), so
  a flick through history never stops dead at the rendered edge, and scrolling back down continues
  contiguously — the middle of a long conversation is never skipped. Manual earlier/later controls
  appear only as a compatibility fallback when automatic observation is unavailable. The DOM window
  stays capped at 192 blocks and a clear jump returns directly to the live tail. A spacer above the
  window stands in for the unmounted earlier history (sized from the blocks' content), so the
  scrollbar reflects everything above the reader and dragging it up lands on the matching page.
  Historical artifact tickets, table queries, image decodes, and PDF embeds wait until their
  preview approaches the viewport. This is client-side rendering pagination, not lossy history: the
  reducer still holds the capped 2000-block transcript and the daemon journal remains authoritative.
  Replay/live/control frames are reduced through one order-preserving cooperative queue, yielding
  between bounded slices so a large remote journal cannot monopolize navigation clicks.
- **Scroll ownership.** Stream events, Markdown reveals, and late artifact sizing all request
  bottom-follow through one frame-coalesced scroll writer. A reader scrolled up into history keeps
  the paragraph under them fixed through every change above it — a page mounting or dropping, a
  preview decoding, activity lines folding — on every engine: the history spacer absorbs the shift
  instead of the scroll position being rewritten mid-gesture, which the native app's WebKit (no
  scroll anchoring, a scrolling thread that owns flings) would snap back for a frame. Paging explicitly into older history
  keeps that historical page stable until the reader returns to newest; merely scrolling within the
  live tail does not freeze it. Visible tail rows point directly at the reducer's reactive blocks, so a
  streamed delta updates its own row instead of cloning/repainting the whole window. The tail keeps
  rendering while the reader scrolls or types. Following depends only on where the reader is: at the
  bottom, the chat keeps following new output while a draft is being typed; scrolled up (to look at an
  earlier reply while answering it), it stays put and new output surfaces as “new activity”.
  Submitting is an explicit return to the live edge, so the sent/queued bubble and its reply stay visible.
- **Tab lifecycle.** Recently viewed chat tabs retain only that bounded rendered page in the pane's
  live set. A visible page uses live reducer references; hiding it takes one plain-data transcript
  snapshot plus snapshots of plan/subagent/background/permission/question/queued-send chrome, and
  then scroll-following, Markdown rendering, elapsed clocks, question countdown painting, tray/tool
  animations, and streaming tool-body scrolling pause. Keyed cards stay mounted, so expanded trays,
  selected question answers, and typed permission/plan feedback survive. Hidden prompts never steal
  focus from the active tab; they become focusable again on return. Reactivation catches up behind the saved source-row anchor;
  a backlog too large for the bounded page remains explicit “new activity” rather than evicting the
  row the reader left on. The pooled
  store/socket continues folding authoritative events. Activation reconciles one page at the right
  end in a single paint. If the live set evicts or moves the view, `chatPool` preserves the reducer,
  socket, scroll intent, and rendered-range cursor for a bounded warm remount. Dashboard reporting
  remains independent on the daemon's session event bus, so none of this pauses the agent.
- **Where.** `ChatView.svelte` (`renderItems`), `store.svelte.ts` (the `blocks` reducer),
  `AgentMessageMeta.svelte`, `Markdown.svelte`, `UserText.svelte`, `chatPool.ts`, and
  `layout/Pane.svelte`; timestamp formatting and refresh boundaries live in `web-ui/src/lib/shared/time.ts`, and
  clipboard writes use `web-ui/src/lib/shared/clipboard.ts`.
- **Untrusted output.** Everything the model emits is attacker-influenced — see
  [rules/web-ui.md](../../.claude/rules/web-ui.md). Tool-card bodies/diffs render as plain `<pre>`
  (no `{@html}`).

## Tool cards, permissions & questions

- **Tool cards + grouping.** Each tool call is a collapsible row: a drawn icon for its kind
  (`ToolGlyph.svelte`: read, edit, command, search, web, MCP, agent, …), then the call's name in
  the prose face and its subject in mono ("Read  calc.py"); a command shows only the command
  (or Claude's description, then the command), with the driver's own title on hover. The status
  slot says nothing for a call that ran fine — a running call shows a live dot, a failed or denied
  one a red dot and a red-tinted icon, the rest a chevron under the pointer; a finished edit
  shows its own "+4 −1" at the right of the row, so an opened group shows where its total comes from. Opened, a framed
  panel holds the whole command when the head clipped it, the call's arguments
  (`toolArgs.ts`: what the title, locations and diff do not already show), then its output or
  line diff; a finished command with nothing to print says "no output", and a row with nothing
  to open opens the file it touched; a `↗` to open what it touched — with a count and a compact list when it touched
  several; each location resolves against the session first, so a relative Grep/Glob `path` or
  Codex change opens, and a directory opens in the Finder). Consecutive calls condense into a
  group ("Ran 2 commands, edited a file"). Groups are collapsed by default, including while work is running, and remain
  expandable on demand; the summary badge (`failed` / `recovered`) carries the verdict while
  the sentence stays in the muted activity tone, so live activity and history never turn into a
  wall of command rows. When the run's finished edits changed files, the line ends with the size
  of the change, "+54 −3" in the added and removed colours (`ChangeSize.svelte`: the one `--git-added` /
  `--git-deleted` pair a diff's header uses too, held to 4.5:1 in every theme; `toolChangeSize` in `toolLabels.ts`,
  summed over the run's diff and batch-of-diff results, each diff computed once and cached on its
  content); a running, waiting, failed or denied edit adds nothing, and a run with no change shows none.
  Only an exact figure is shown: a diff cut to fit (`truncated`) or one with no old text (Claude's
  `Write` replacing a file whole, Codex's file change, which carries its hunks in the new text) is
  left out of both the row's figure and the run's, so the line counts the edits it can measure.
  Settled folds show the same figure. A failure is `recovered`
  once a later call in the same turn made up for it — any later successful command for a failed
  command (a retry rarely repeats the exact line), the same file (else the same title) for other
  tools — even when reasoning lines split that turn into several groups. Denials never recover;
  a fold shows only the hard `failed`.
  Tool calls upsert by id (a late enriching re-emit never walks a finished tool back to
  pending); `tool_output_delta` streams live output ahead of the authoritative result, but a late
  delta may only enrich terminal text — it cannot revive the streaming cursor. **Dangling
  rows reconcile at turn end:** on `turn_completed`/`turn_aborted`/`exited` any tool still
  in_progress/pending in the just-ended turn is closed to `completed` (a pure reducer scan back to
  the previous turn boundary). This kills the phantom "running…" a dropped result frame would leave —
  most often a large image `Read` whose `tool_result` exceeds the transport's per-line byte cap and
  is skipped below the event layer, so its completion never arrives and the group never collapses.
- **Background / stop a running row (claude).** A running tool row offers a ⤓ "continue in the
  background" affordance (`background_tool` → the CLI's `background_tasks`, Ctrl-B parity; a
  refusal lands an honest notice), and a running **Agent** (subagent) row offers a ■ stop
  (`stop_task`; the driver resolves the row id to the CLI's opaque task key). Codex has no
  equivalents — the buttons are omitted there.
- **Background-work tray (claude).** Backgrounded Bash commands, **Monitor watches**, backgrounded
  agents and workflows (`run_in_background`, Ctrl-B parity, `/workflows`) get their own pinned strip,
  sibling to the subagents tray. Collapsed, its header says exactly what is out — a watch by name,
  everything else per kind ("Watching “build log” · 1 command in the background") — and doubles as the
  session's "still waiting on something" signal between turns; expanded, each row shows its kind
  (command / monitor / agent / workflow; ambient housekeeping dimmed), description, live elapsed
  (anchored on a driver-journaled start stamp, so replay shows honest ages), status ("watching" for
  a monitor), and a ■ stop. A Monitor rides the same `local_bash` lane as a backgrounded command;
  the driver marks it from its launching tool call. Its events wake the agent but never cross the
  wire (PROTOCOL.md Pass 31), so the transcript marks the unprompted turn instead. Background work is **cross-turn** — the tray persists after the turn that started it
  ends, and dies with the CLI process. Teardown clears its level-set, and every successful driver
  spawn journals the same empty set before its first event so a crash-tailed journal cannot revive
  dead work when the daemon resurrects a session. When a task settles, its verdict folds into the
  transcript as a finished row titled by the CLI's own sentence ('Background command "…" completed
  (exit code 0)', 'Monitor "…" stream ended'; failed renders red) with its output file a click
  away; a subagent's close is its own "Agent “…” finished" row instead, never both. The driver ingests the CLI's task lanes — `background_tasks_changed` (the authoritative
  REPLACE-the-set signal, and the **only** frame that admits a task to the tray) + `task_updated`
  (patch) + `task_started` (non-`local_agent`; enrichment only — it adds the workflow name / card
  binding the set change lacks) + `task_notification` (the only frame carrying the verdict summary)
  — into one level-set `background_tasks` event. Membership hangs on the set change alone because a
  *foreground* long-running Bash emits a `task_started` identical to a backgrounded one (PROTOCOL.md
  Pass 23) — trusting that frame parked every slow foreground command in the tray. Tasks the
  set-change removes before their verdict park in a bounded
  departed buffer so the notification arriving ~ms later still closes them (the live-verified settle
  order). The ■ stop sends `stop_task` with the native task key — the CLI's stop is generic over its
  task registry and acks a raced not-found as success. Codex has no Bash/workflow background-task
  lane — that tray never renders there; long-lived Codex subagents stay in the sibling Agents tray.
- **Rich workflow rows + card verdicts (claude).** A `local_workflow` lane renders richer than a
  bare bash row: the tray row leads with the workflow's `meta.name` (from `task_started
  .workflow_name`; lane + description stay in the tooltip) and carries a per-agent **dot row**
  (filled = done, red = error-ish states, hollow = anything else — at most 24 dots, newest win,
  per-dot tooltip = label — state: result preview) plus an honest "done/total agents" count. The
  driver folds `task_progress.workflow_progress` (per-agent `{index, label, state, resultPreview…}`,
  live-probed shape — PROTOCOL.md Pass 15) into the level-set — 24 stored agents per task (exactly
  the dot-row budget) plus a set-wide 96-entry budget that sheds the oldest tasks' dot rows so one
  `BackgroundTasks` event can never blow the journal's 256 KiB entry cap — with totals deduped and
  counted over the whole wire list, and re-emits **only on state transitions** (the stored fields
  exclude per-tick token churn, so the journal stays quiet). A trailing progress frame that races
  the settle removal still patches the parked counts, and teardown lands an honest
  `workflow "name" interrupted · N/M agents` line on any card-bound run that dies with the CLI. The launching `Workflow`
  tool card ticks "N/M agents done" while the run lives and lands a final
  `workflow "name" completed · 4/4 agents · 7m 15s` line at the close (a `failed` verdict flips the
  card red); the count/elapsed survive the departed buffer because they ride the task identity.
  Inner workflow agents' permission asks ride the normal `can_use_tool` path — they surface as
  ordinary permission cards, and a denied agent shows as an error dot.
- **Live subagents tray + active plan step.** Subagents running *right now* are promoted out of the
  (collapsed) tool groups into a live monitor pinned just above the composer, so parallel work stays
  glanceable instead of scrolling away — collapsed by default to one line (a lone agent is named
  with its latest step: "subagent “Measure file sizes” · Running wc -c · 1 tool · 9.1k tokens";
  several read "N subagents working"), expandable to each agent's progress line (its current
  activity · tools · tokens · elapsed, from `task_progress`) + stop. They keep their in-place
  "Agent:"/"Task:" row in history, and every finished subagent — claude foreground or background,
  codex collab stint — lands one "Agent “…” finished" row with its report (`subagent_finished`); a
  finished/abandoned run drops from the tray (reconciled shut at turn end; a deliberate Stop settles
  neutrally, a genuine error fails).
  The plan card likewise names the current step (its active form) when folded. Both are pure derivations over `blocks`/`plan` — no new events
  (`AgentsTray.svelte`; the plan's folded line is `planCard.ts` `planSummary`).
- **Which model each subagent runs on, and open a subagent as its own chat.** Every subagent row —
  the agents tray, the background tray's `agent` lanes, the "Agent:" tool card and the "Agent “…”
  finished" line — shows the model actually serving it, in the agent's own words (claude's served id
  such as `claude-haiku-4-5-20251001`, labelled through the model catalog when it lists it; codex's
  child-thread model) once the wire names it (`subagent_info`, latest-wins per row; the background
  lane carries `model` too). Pressing the small **agent** label on a tray row (or ↗ on the tool card,
  or **conversation** on the finished line; ⌘-click for a split) opens the subagent's own
  conversation as a tab next to the chat: the same transcript rendering (prose, thoughts, tool
  cards, its nested agents), under a header that says whose it is — "Subagent of ‹chat› · what it
  was asked · kind · model · working/finished · read-only". It has no composer, pickers, fork or
  rewind: a subagent answers to the chat that started it, so you steer it by messaging that chat.
  The view follows a working subagent (a re-read every 2.5 s while the tab is visible and the parent
  still lists it as running; one closing read after), appending rather than reloading, and closes
  with its parent chat. Where it comes from: claude writes each subagent's full conversation to
  `<session>/subagents/agent-<id>.jsonl` beside the parent's transcript (read by the daemon,
  `GET /sessions/{id}/subagents/{agent_id}/transcript`); codex keeps it as a child thread readable
  only on the live app-server connection (`thread/read`, through the driver). Antigravity, Grok
  and Cursor report no subagents on their ACP wires, so they show neither. PROTOCOL.md Pass 42.
- **The task list is the plan card, whichever tool spells it.** Every plan source — Claude's `TodoWrite` or its incremental `TaskCreate`/`TaskUpdate`/`TaskList` family, chimaera's `update_plan`, Codex's built-in `update_plan`, an ACP agent's plan — arrives as the one `plan` level-set, and none leaves bookkeeping rows in the transcript. The Task family carries more than a checklist, so its rows can show **who owns a step** (`@name`) and **what blocks it** (a dashed checkbox and "after #1": a blocked task is still `todo`), plus a muted detail line when the task's description says more than its subject. Blockers are filtered to ones still open, so finishing a dependency visibly unblocks its dependents. The in-progress summary prefers the agent's own present-continuous `activeForm` ("Running tests"). Plans without these fields render without them.
- **Chats are asked to keep a plan card, each in its own runtime's words.** The chimaera MCP server's `initialize` instructions ask a chat for the card on any request that edits files or runs more than one command, and the wording depends on the runtime and surface (`mcp.rs` `task_list_instructions(kind, chat)`, `plan_tool_for`). A **Claude chat** is offered chimaera's `update_plan` tool (a whole-list level-set of `{content, status}` steps that the daemon journals as the normalized `plan` event) and asked to use it: Claude Code offers no TaskCreate/TaskUpdate under `-p` (probed on 2.1.300). A **Codex chat** uses its built-in `update_plan`, explicitly enabled by the driver through `config: {"tools.update_plan.enabled": true}` on thread start, resume and fork. The native tool defaults to disabled; an app-server launch flag alone did not expose it in the live probe. No second MCP task tool is offered (PROTOCOL.md Pass 48). `update_plan` also takes `{advance: true}` — finish the step in progress, start the next — against a bounded per-session copy of the plan, and every reply names the step now in progress and how many remain, so keeping the card current costs one small call per step. Every runtime's paragraph asks for steps of a few words, no explanations, and for the whole list to be sent again, revised, when the work changes; the finish rule asks the agent to update the list itself before its final reply (completed only for finished work, in_progress only for work still running, pending for the rest). The plan paragraph leads chimaera's instructions (directly after active plugins' guidance, which has a budget of its own: [plugins](plugins.md)) so it always falls within the first 4096 characters Claude Code keeps. An **Antigravity chat** on `agy acp` (1.5.16+, live-verified on 1.5.26) uses its built-in `update_steps` tool — `acp.rs` maps it directly to the normalized `plan` event and hides its tool row, with no competing `update_plan` MCP tool offered (`mcp.rs` `task_list_instructions(kind, chat, agy_cli)`, `plan_tool_for`); only the deprecated standalone `agy-acp-server` keeps Chimaera's `update_plan`. The other **ACP chats** are told what their runtime really has (live-probed, PROTOCOL.md Pass 45) and are not offered chimaera's tool: a **Cursor chat** is pointed at its built-in TodoWrite, whose list reaches the client as `cursor/update_todos` and draws the card (`acp.rs` folds `merge: true` by id, answers the documented `accepted` outcome, and hides the agent's own `Update TODOs` rows); a **Grok chat** at its `todo_write`, which arrives as the ACP `plan` update (its `todo_write` rows are hidden too). A **terminal session** of any kind gets neither: its own task list renders in the terminal. `update_plan` stays in `mcp::ALWAYS_ALLOWED_TOOLS` (Claude `permissions.allow`; Codex and the ACP chats `mcp_auto_approve`), harmless where the tool isn't listed, and the Claude driver hides its `mcp__chimaera__update_plan` call row (`claude.rs` `CHIMAERA_PLAN_TOOL`). A plan written as a file or prose draws nothing.
- **A compacted chat gets its plan back.** A compaction's summary keeps no MCP tool state, and a long Claude chat whose context was compacted stopped updating its card. When a chat's context is compacted (automatically or by `/compact`) and its plan still has a step not completed, the agent is handed a short note, invisible in the transcript and starting no turn: every step with its tool status word (`completed`, `in_progress`, `pending`; each cut to 80 characters, the oldest completed steps folded past about 1.5 KB) and how to keep the card current (`chimaera_agent::model::plan_reanchor_note`). A **Claude chat** gets it as the answer of its `SessionStart` `compact` command hook (the plan `update_plan` last drew, `mcp::PLANS`), with the line to load the tool through ToolSearch should the model think it unloaded; a **Codex chat** through the driver's `thread/inject_items` right after the `contextCompaction` item completes (Codex's own last plan), together with the cluster developer note, which a compaction drops too. No plan, or every step completed: no note. The ACP chats get none (no compaction signal reaches the driver), and a daemon restart forgets the plan (PROTOCOL.md Pass 69).
- **Pre-allowed chimaera tools are silent on every chat runtime.** `mcp::ALWAYS_ALLOWED_TOOLS` (`notify`, `highlight_result`, the document tools, `open_browser`, `update_plan`, `open_items`, `suggest_thread`, the agent browser's read tools plus `browser_navigate`/`browser_show`/`browser_close`) and an active plugin's tools raise no permission card: Claude through the generated `permissions.allow`, Codex through `SpawnSpec.mcp_auto_approve` (its app-server elicits every MCP call), and since Pass 45 the ACP chats (Antigravity, Grok, Cursor) through the same `mcp_auto_approve`, which `chat.rs` sets for them and the ACP driver answers at the `session/request_permission` with the offered allow-once option. Each agent names an MCP call in its own live-captured shape, and the driver pre-approves only an exact match — one server, a listed tool, the title agreeing with the structured fields — so a shell command, another server, an unlisted tool such as `list_terminals`, or a reworded frame still asks. The agent keeps no standing grant (never allow-always), so what runs silently is exactly the daemon's list. **Verified live (2026-10-15, Pass 45)** in this worktree's isolated daemon, one turn each asking for `notify`, `open_browser` and `list_terminals`: a Cursor chat and a Grok chat each journaled three tool rows and exactly one `permission_request` — `list_terminals` — with `notify` and `open_browser` run unasked; the same Cursor turn then drew three `plan` level-sets from its TodoWrite (`alpha`/`beta`: todo → done/todo → done/done) and a kept chat showed the card with 1/3 done, the second step in flight and no `Update TODOs` rows; Grok's `todo_write` drew its `plan` (`alpha` done, `beta` todo). An Antigravity chat (its managed package copied into the isolated daemon's own root) did the same: three rows, one ask for `list_terminals`. `just chat-smoke-acp` passed for all three (the Cursor case now asks through a shell command: Cursor applies its own file edits without a permission request, and only a command outside its allowlist asks).
- **Pinned work.** Tasks, subagents and background work distinguish what the agent plans to do,
  who is working, and what continues in the background. Only non-empty cards render. Three or more
  kinds, including goals and schedules, fold into one labelled [work strip](loops-and-goals.md#the-folded-work-strip),
  with one category's details open at a time. Subagents and background work share the `WorkTray`
  shell. The plan card (`PlanCard.svelte`, derivations in `planCard.ts`) is labelled **Tasks** and
  uses square checkboxes: a check for done, a dash for in progress, an empty box for to do, and a
  dashed box for blocked. Schedules use a clock, so the two cannot be mistaken for each other.
  Every runtime's plan arrives as the same `plan` level-set. Rows update in place (keyed by the
  agent's id, else position), never reorder, and scroll only inside the bounded list.
  Idle plans fold to one line and use the task's subject rather than its active wording.
  Agents receive an explicit instruction to update their task list before the final reply, including
  the final completed step. This applies only to a list created or used for that work; it does not
  create a list just to finish a reply. Unfinished work stays pending; only work still running stays in progress.
  The list has no refresh prompt or extra status label. Updates still come from the agent's task tool;
  turn completion never marks tasks done by inference. A completed plan
  folds away when the agent moves on without changing it; a new plan replaces it. The heading toggles
  the list at any time. Completion ticks and fold motion respect visibility and reduced motion.
  The workspace dashboard's Running section shows each chat's progress as `done/total` and the step in
  progress, from the session row's `plan` (`{done, total, current?, next?}`, `null` without a plan; folded in
  `ChatInfo.plan`, cleared on exit, seeded again on a resume). **A subagent's task list is its own**: its `Task*` calls never reach the parent stream, so
  they cannot appear in the parent's plan (verified live) — the subagent surfaces as its Agent row
  and tray entry instead. Where the two connect is `owner`: a task claimed by a teammate shows
  `@name`, which is the same identity `TaskStop` accepts.
- **Codex subagents (collab / multi-agent), same surface.** Codex 0.144.x delegation renders the
  identical way: each spawned agent is an "Agent: {name}" row (name = the model's own
  `agentPath` name; on the multi-agent v1 runtime — gpt-5.6-luna and any model without catalog
  metadata — the nickname Codex gave the child, the row opening under the task's first line until
  that nickname is read; PROTOCOL.md Pass 51) whose progress line folds the agent's live activity in Claude's spelling
  ("Thinking", a command, "Writing", or the newest reasoning-summary section title · N tools ·
  12.3k tokens), so the tray works unchanged. A subagent is a real thread multiplexed onto
  the same connection — the driver scopes every frame by `threadId`, hides the agent's transcript
  from the parent's (claude symmetry), and closes the row when the agent answers ("answered"), is
  shut down ("closed"), or the process itself dies. A parent answer/abort does not close the child:
  delegated threads may keep working after the parent turn, so their cross-turn rows remain in the
  pinned Agents tray and keep the rail/dashboard's off-screen-work cue live until the child's own
  turn ends. New work for a
  closed agent opens a fresh row when the agent's own turn starts (a finished card never walks back
  to running); a `send_message` to an agent that already answered only queues the message, starts
  no turn, and so opens nothing (PROTOCOL.md Pass 43). The parent's
  trailing `subAgentActivity {kind:"completed"}` marker never re-opens a closed stint (PROTOCOL.md
  Pass 31). The model's `wait` renders as a "waiting for subagents" tool row; the v2 collab tools
  get readable titles ("Message → agent_a", "Interrupt agent_a", "List agents"), and a command whose
  `commandActions` are all read/list/search renders as a Read/Search row ("Read a.rs, b.rs"). No per-agent stop for codex (no
  such client RPC on the wire) — the tray's ■ stays claude-only. Wire facts: PROTOCOL.md Passes 16
  and 27.
- **Permission prompts.** A warning card that shows what is being approved, not its arguments: a
  command as the command it will run (led by the agent's own description when it gave one), an
  edit as the file's name and a line diff — changed lines with a little context, unchanged
  stretches folded, the same `DiffView` an opened edit row draws. The subject is read from the
  tool row the request points at (its whole command, its ACP `diff`), else from the request's
  arguments in each agent's own names (`approval.ts`); anything else names the call, and
  `details` shows the raw arguments for every request. Options come in one order on every card —
  allow once, allow and remember, deny (`orderedOptions`; labels stay the agent's own) — with a
  destination cycler for Claude's "always" rules (this project just-you / all projects / this
  project shared / this session, persisted in localStorage). An ACP agent's MCP tool ask that
  offers no "always" option of its own (`agy acp` sends only Allow and Deny) gets "Allow for this
  session": that tool's open cards are answered, and it then runs without a card until the chat's
  agent process ends (`SESSION_ALLOW_OPTION` in `acp.rs`). A Codex MCP tool ask that offers a
  session grant (`_meta.persist` lists "session") gets the same "Allow for this session" for that
  one tool (another tool of the same server still asks), kept for the chat's session like a
  command allowed for the session, also across a sleep and wake; Codex's "always" (it writes `config.toml`) is
  never offered (PROTOCOL.md Pass 85). The card captures focus on arrival —
  unless you are typing (a draft in the composer, a terminal or editor in another pane), so a
  keystroke meant for those never answers a prompt (`promptFocus.ts`; question cards too);
  Enter = allow once, Esc = deny (or closes the feedback row first when it's open), and the two
  buttons say so. The decision is recorded on the call's own row — "allowed", "always allowed",
  "denied", "not answered" — never as a line of its own, so a run of approved calls folds as one
  run; a request with no row (a plan approval) still leaves its one line.
- **Deny with feedback.** Every permission card has a "deny with feedback…" affordance: the typed
  reason rides the deny so the agent reacts to it instead of aborting. Claude: the reason is
  appended to the deny directive with `interrupt:false` — the tool errors but the turn runs on;
  codex: the decline answers the rpc, then the reason steers into the running turn (`turn/steer`).
  Either way the reason is journaled as a user message (it's transcript truth — the model received
  it).
- **Plan approval.** Claude's `ExitPlanMode` renders a dedicated card instead of the generic
  permission prompt: the plan markdown itself (sanitized, file references clickable) plus the
  official three answers — "Yes, and auto-accept edits" / "Yes, manually approve" / "No, keep
  planning" — and an optional comment that rides the decision (approvals:
  `updatedInput.userFeedback`/`userComments`; keep-planning: the feedback-denial). Auto-accept
  follows the allow with a `set_permission_mode acceptEdits`, so the mode chip flips with it.
  Enter (card focused) = auto-accept, Esc = keep planning; Enter inside the comment field is
  deliberately inert (a comment can accompany any of the three answers).
- **Codex auto review.** Auto review is the Codex chat default. It keeps the workspace sandbox and on-request policy but
  assigns Codex's `auto_review` reviewer. Its unstable `item/autoApprovalReview/started|completed`
  lifecycle is normalized into an ordinary bounded tool card (reviewed action/files, verdict,
  risk, rationale); a denied action is a successful safety verdict, while timeout/abort renders
  failed. Codex also repeats routine successful reviews through `guardianWarning`; those duplicates
  stay inside the compact tool history, while genuine or unrecognized guardian warnings remain
  visible as transcript notices.
- **Structured questions.** The agent's multiple-choice/free-text questions (claude
  `AskUserQuestion` / codex `requestUserInput` / Antigravity's `ask_question`) render as one card
  for every agent. Antigravity asks in two shapes, both mapped to the same card (`acp.rs`,
  PROTOCOL.md Pass 62): the CLI's own server sends an ACP `elicitation/create` form (single and
  multiple choice, plus a typed answer), the standalone server a permission request whose options
  are the answers — there a typed answer has no channel, so it withdraws the question and goes
  out as your next message. The CLI's form follows the same rule for a question without a
  free-text field: typed text alone skips it (withdrawing the form when nothing else was
  answered) and goes out as your next message; beside a pick there, the text is not sent. The
  answered row shows only what reached the agent. The question's own markdown draws inline (`questionText.ts`): code
  spans, bold, and links — a `file:` link opens the file it names, any other link reads as its
  label. The options are one list, a line each (label, then its description beneath), each
  line's key at its end; a multi-select line has a box that fills and the card says "choose
  any". An option the agent marked "(Recommended)" shows the label without the marker and a
  "recommended" tag; the answer sent back is the agent's own label. The list's last line is the
  typed answer ("Something else…"); on a single choice, typing replaces a pick and a pick
  replaces what was typed. Several questions are asked one at a time: steps above the question
  (each question's `header`, ticked once answered) say where the others stand and jump between
  them. The card takes the keyboard on arrival: 1–9 pick an option of the question showing, a
  single choice moves on to the next question still open, Enter moves on too and sends once
  every question has an answer, and a lone single-choice question is answered by the pick
  itself. The card answers to its own width (a narrow split, a phone), and key hints are not
  drawn where there is no keyboard. After a pick, by key or click, the keys stay with the card, and
  Enter on a focused option moves on rather than pressing it again (Space still toggles it). One
  answer is sent per card; a card still open after a reconnect has replayed the journal to its
  head never reached the agent, and answers again. Once answered it stays in the transcript as a quiet row per question — what
  was asked, what was chosen — starting at the column's edge like the activity lines, with
  the chevron trailing the first row; it expands to the options not taken. Selections are keyed by
  question/option **index**, not by model-authored id/label (those are untrusted and can collide).
  A codex question carrying `autoResolutionMs` shows a live "skips in Ns" countdown, then auto-skips
  at the driver deadline (empty answers — the official client's behavior) with a visible "question
  timed out" notice. The countdown is presentation-only and never disables an answer: browser and
  remote-daemon wall clocks can differ, so only the driver's monotonic deadline and resulting
  `QuestionResolved` close the card. The journal stores the absolute deadline so reconnect and replay
  do not restart the clock; claude's question timeouts run CLI-side.
- **Where.** `ToolGroup.svelte`, `ToolCallCard.svelte`, `ToolGlyph.svelte`, `ActivitySummary.svelte`,
  `FailureRow.svelte` + `failureText.ts`, `PermissionCard.svelte`, `PlanApprovalCard.svelte`, `QuestionCard.svelte`, `AgentsTray.svelte`, `BackgroundTray.svelte`;
  commands `permission` (optional `destination`, `feedback`) / `answer` / `stop_task`; events
  `tool_call`(`_update`/`_output_delta`), `permission_request` (optional `plan` = the plan-approval
  marker + markdown) / `permission_resolved`, `question_request` / `question_resolved`,
  `background_tasks` (level-set + one-shot `closed` verdicts). Wire facts:
  `crates/chimaera-agent/PROTOCOL.md` pass 8 and "Claude: subagents + queueing truth".

## Open items

- **What & when.** What waits on the user while the agent keeps working: a choice it would
  otherwise have asked about, with its recommendation. Only the question and the recommended pick
  are required; the agent adds, when it helps, what depends on the choice, why it recommends the
  pick, and the other options (up to five, each a name and an optional note). Nothing forces a
  shape: a simple choice stays one line. A
  recommendation is not a decision: the agent carries on with what does not depend on the choice,
  and answering is an ordinary reply. Permissions and direct questions keep their own cards.
  Design record:
  [docs/design/dashboard-redesign-plan.md](../design/dashboard-redesign-plan.md#open-items).
- **How it's used.** Nothing to set up. The agent calls the chimaera MCP tool `open_items` on its
  own, and the chat shows:
  - **The Open card**, pinned above Tasks in the pinned-card recipe (`OpenCard.svelte`). It stays
    folded to one line — "Open · ⟨first question⟩ · n" — and never opens itself or takes focus; a
    user's toggle holds until the list empties. Unfolded, its heading is the diamond, "Open", the
    count, **Reply to all** and the fold control, and the card grows with its items: there is no
    inner scroll box. Past half the chat pane the card scrolls as a whole. Each item is one line
    in the chat's body type (`OpenItemRow.svelte`): the question, then the pick led by a small
    "Recommended" tag, drawn like a reply tag (a faint accent tint). A click opens that item in place: the reason and why as
    one paragraph cut at two lines, the other options by name on one muted line, then quiet links:
    **Reply** · **more** · "asked at 5:46 PM" (· "changed at …" once its text changed). **more**
    shows only when the row hides something and jumps to the block where the agent laid it all
    out. One item is open at a time. With three or more kinds of pinned work, the card folds
    into the [work strip](loops-and-goals.md#the-folded-work-strip) as its own kind ("Open", after
    the goal and Tasks).
  - **"Left open for you" at the end of the answer** (`OpenTurnBlock.svelte`). When a turn ends,
    its answer closes with a block in the answer's own type, after the "Written this turn" line:
    the label "Left open for you", then each item the turn raised or reworded: the question in
    bold with why it matters, then the recommendation as an ordinary sentence led by a small
    "Recommended" tag (the reply tag's look), the pick in bold, ": " and the reason, then "Other options" as a short list
    (each name, ": " and its note) when the agent named any, and a quiet **Reply**. A short item
    is just the question and the recommendation. When older items still wait, the label adds "N more from earlier", which
    unfolds the pinned card; when two or more of the block's items can still be answered, it adds **Reply to all**. Nothing is drawn mid-turn, and the tool call itself draws no row.
  - **A decided item** — a choice the agent says it made itself — is one muted line with a tick in
    that block: "⟨question⟩ Went with ⟨pick⟩." It does not join the list.
  - **An item answered or no longer applicable** simply leaves the list. No line marks it; the
    block that raised it stays in the transcript as its trace.
  - **Reply tags.** **Reply** (on a row or in the block) and **Reply to all** put one tag per item
    into the composer on a new line, the caret after the first (`replyTags.ts`,
    `insertReplyTags`). A tag shows as a pill (`◇ ⟨question⟩`), moves and deletes as one unit, and
    typing at it goes after it; the user's own words follow it. On send each tag expands to a
    quoted line, so the agent reads the question and its recommendation (`> ⟨question⟩ (you
    recommended: ⟨pick⟩)`). The sent bubble draws the tag again as a pill, with the user's words
    after it (`UserText.svelte`). A saved draft keeps its tags across a reload (`drafts.ts`). A
    subagent's read-only view has no Reply.
  - **Replying to a selection** (`SelectionReply.svelte`). Select text in an answer and only a
    small round comment icon ("Reply to this") appears at the end of the selection; it covers
    nothing and changes nothing about the selection. A click (or Enter / Space on it) opens a
    reply box there with the passage and "Reply here". Enter puts the passage as a quote tag
    (`“⟨first words⟩…`) and the typed words on a new line of this chat's draft; it never sends.
    Escape, a click elsewhere or a new selection removes the icon. The passage stays marked
    while its tag is in the draft, and the sent tag leads back to it
    ([quoting a reply](#the-transcript)).
  - **The links** scroll the transcript to the "Left open for you" block of the turn that raised
    the item ("asked at") or the newest block that lists it ("changed at"), and mark it for a
    moment, like Find (`openReveal.svelte.ts`). While that turn is still running there is no block
    yet, and the link goes to the live end. When the block was trimmed from a long chat, the link
    is disabled and says "Earlier history has been trimmed."
  - **From the dashboard.** The dashboard's Open section shows one line per chat with open items,
    unfolding to the same rows, with its own reply box ([dashboard.md](dashboard.md#open)). Its
    links open the chat and ask it to scroll to the block once it is shown and replayed
    (`chatReveal.ts` `requestChatReveal`, dropped after `REVEAL_WAIT_MS`); a trimmed block turns
    into the same notice.
- **Where it lives.** Daemon `crates/chimaera-server/src/mcp.rs` (`open_items`, `parse_open_item`,
  `settle_open_items`, `open_items_tool_def`, `OPEN_ITEMS_INSTRUCTIONS`, `OPEN_ITEMS`,
  `SETTLED_ITEMS`, `forget_open_items`, `open_items_enabled`); engine
  `crates/chimaera-agent/src/model.rs` (`AgentEvent::OpenItems`, `OpenItem`, `ClosedItem`, the
  `OPEN_ITEMS_CAP` / `OPEN_ITEMS_DECIDED_CAP` / `OPEN_ITEMS_CLOSED_CAP` / `OPEN_ITEM_*` caps),
  `lib.rs` (`ChatInfo.open_items`, folded from the event, cleared on `Exited`, seeded on a
  resume), `journal.rs` (`reopened()` keeps the last list); the row field in
  `crates/chimaera-server/src/chat.rs`. UI `web-ui/src/lib/chat/` (`openItems.ts`,
  `OpenCard.svelte`, `OpenItemRow.svelte`, `OpenTurnBlock.svelte`, `OpenGlyph.svelte`, `RecommendedTag.svelte`,
  `replyTags.ts`, `SelectionReply.svelte`, `ReplyBox.svelte`, `UserText.svelte`,
  `openReveal.svelte.ts`, `chatReveal.ts`, the reducer in `store.svelte.ts`, `workStrip.ts`).
  Wire: the chat event `{"type":"open_items","items":[{id, question, pick, why?, because?,
  options?: [{name, note?}], raised_ms, updated_ms}], "closed"?:[{id, question, pick, because?,
  options?, decided, raised_ms}]}` and the session row's `open_items` (the standing items, `null` when
  empty).
- **Key behaviors.**
  - **Nothing steers agents to settle items.** The tool and the instructions ask for a
    recommendation and say to send the list without an item once it is answered (in the user's
    words, however they put it) or no longer applies; they never tell an agent to decide on the
    user's behalf. Items leave the list the way tasks leave a task list. The instructions, which
    sit right after the chat's plan paragraph (the opening every runtime reads; Codex shows little
    else), read: "when your reply leaves the user choices to make, put each in the open_items TOOL
    from the chimaera MCP server, with your recommendation, instead of listing them in your text,
    and carry on with what does not depend on them; send the list without one once it is answered
    or no longer applies."
  - **One tool, the whole list.** `open_items {items}` replaces the last list; `[]` clears it. At
    most 5 open items, plus at most 5 sent with `"state": "decided"` in the same call. `id` ≤ 40
    characters, `question` ≤ 120, `pick` ≤ 80, `why` / `because` ≤ 240 each; `options` at most 5,
    each a bare name or `{name, note?}` (name ≤ 80 on one line, note ≤ 160), never the pick itself.
    Only `id`, `question` and `pick` are required. `id`, `question` and `pick` are one line of plain text: a line break,
    a control character or an invisible formatting character (bidi embeddings, overrides and
    isolates, U+061C, the zero-width space, the left-to-right and right-to-left marks,
    U+2060–U+2064, the BOM; `mcp.rs` `is_invisible_format`) is refused. The zero-width joiner and
    non-joiner are allowed: scripts and emoji need them. The prose fields have that formatting
    stripped and their whitespace folded to single spaces; another control character there is
    refused. Unknown fields, another `state` and repeated ids are refused. Each refusal names the
    field, so the agent rewrites it.
  - **Closing.** An `id` the next call leaves out closes: the event's `closed` records it with
    `decided: false`, and its `pick` stays the last recommendation, never shown as the outcome. An
    item sent with `state: "decided"` is recorded with `decided: true` and the pick it went with,
    and is not kept in the list; the same decision restated is recorded once (`SETTLED_ITEMS`, per
    chat, forgotten on a restart). `closed` is a record of that event only, at most 10, and never
    state.
  - **Daemon stamps.** `raised_ms` is when the daemon first saw an `id` in the chat's list;
    `updated_ms` moves only when that item's text changes. A call that changes nothing journals
    nothing. The daemon journals the list through `ChatManager::annotate`; no driver emits the
    event. The reducer snapshots the list when a turn starts, gathers `closed`, and appends the
    turn's block when the turn ends (completed, aborted, failed or exited), none when the turn
    raised, reworded and settled nothing; replay rebuilds the same blocks.
  - **Every chat, never a terminal.** Every chat runtime is offered the tool and the instructions
    sentence. A terminal session is refused (it has no card). The tool is in
    `mcp::ALWAYS_ALLOWED_TOOLS`, so it never raises a permission card. The Claude, Codex and ACP
    (Antigravity, Grok) drivers hide its call row; Cursor names an MCP call only on a later
    update, so its row still draws, titled "Noted open items" (`toolLabels.ts` `isOpenItemsCall`).
  - **Opt-out.** Settings → Agents → **Open items** (`agents.openItems.enabled`, daemon scope,
    default on). Off: new sessions are not offered the tool, and a running session's call is
    refused at once ("mention the choice in your reply instead"); a running session keeps the tool
    listed until it restarts.
  - **The list ends with its chat.** The card hides while the chat is exited, and the row's
    `open_items` clears on exit. A daemon restart or a relaunch that resumes the conversation
    brings the list back with its stamps. A fork and a fresh conversation in an old journal start
    with none (the spawn journals an empty list when the journal still held one).

**Verified live (2026-11-29, the same run):** `open_items` through a chat's MCP endpoint: a first call, a reworded item ("Updated · …" for that item only), an identical call (nothing journaled), `[]`, and every refusal (a sixth item, a missing field, over-long text, a duplicate id, line breaks and control characters, a terminal session, the setting off); no tool row for the stand-in claude's own `mcp__chimaera__open_items` calls; the folded card, one row open at a time, rows 26 px with and without hover; "raised" and "updated" links landing on their lines, also from the dashboard into a long chat that was not open yet; Reply quoting the question; after a daemon restart with a real resume the card and the roster kept the same items and stamps and a reworded item drew exactly one "Updated" line; a fork and a fresh conversation started with none; a symlink out of the workspace and files under `.venv` and `node_modules` stayed out of an episode's outputs. Not exercised live: Slurm job rows (no scheduler on the test machine), the native app's HTML tile, and real agent CLIs calling the tool (covered by the smoke suite). That run exercised the first build, which marked items with transcript lines ("Left open · …", "Updated · …"); the turn-end block described above replaced them.

## Threads in the chat

- **What & when.** Start a side conversation under this chat without leaving it: from an agent's
  suggestion, from the composer, or by forking. A thread's reply can be handed back to the
  parent. The rail side (nesting, fold, drag, ended threads) is in
  [agents.md](agents.md#threads--conversations-under-an-agent).
- **How it's used.**
  - **Suggested thread.** The agent calls the chimaera MCP tool `suggest_thread {title, prompt,
    why?, agent?, model?}` when a side task is better done apart. The chat draws a **Suggested
    thread** card where the call landed: the title, the reason (`why`), the first message behind
    a **First message** disclosure, and one row of actions. **Options** sets Agent, Model and
    Worktree (the suggested agent and model when this host can run them, else this chat's own).
    **Start thread** starts it, named by the card's title until it titles itself; the card then
    reads "Started" and opens the thread on click. With `as: "session"` the agent proposes bigger
    work that stands on its own: the card reads **Suggested session**, its button **Start
    session**, and what starts is an agent row beside this one, not under it. Options' **Start
    as** switches between the two whichever the agent proposed. **Do
    it here** sends "Do it here: ⟨title⟩" as your message and the card reads "Doing it here".
    The `×` dismisses it to one muted line. The agent does not wait for any of this.
  - **The composer's thread button** (beside the mic) opens a card with an optional first message,
    prefilled from the draft, one line saying what the thread will be ("Claude Code · Opus 5.5 ·
    no context") that unfolds Agent, Model, Worktree and **Context**, and **Start thread**
    (⌘/Ctrl-Enter; Enter alone while nothing is typed). A thread started from the draft clears
    it. Escape or a press outside closes the card. The rail's **New thread…** opens the same card
    beside the agent's row.
  - **A thread started with Context** shows its first message as one closed line, "Context from
    ⟨parent⟩", that opens to the quoted lines as plain text, above the bubble with your own
    words (no bubble when you gave none). The daemon wrote that block
    ([agents.md](agents.md#threads--conversations-under-an-agent)); it is other conversations' text, so it is never rendered
    as markdown.
  - **A waiting report.** A finished turn of a thread this chat's agent proposed starts the
    chat with the thread's answer. When the user holds reports (the setting off, or wakes on
    Never), a plain line above the composer names the thread, says "finished" and shows its
    answer, with **Leave** · **Wake** (the wake bar without its attention tint;
    [agent-communication.md](agent-communication.md#a-proposed-threads-report)).
  - **Send to parent.** In a thread's chat, each agent reply has a send-to-parent action next to
    copy. It hands the reply to the parent as a message from the thread
    ([agent-communication.md](agent-communication.md#send-a-threads-reply-to-its-parent)). A
    refusal (the parent is not running) is a transcript notice.
  - **Fork wording.** While threads are on, the fork action reads "fork into a new thread from
    here" and the fork dialog's title "continue in a new thread"; off, they say "new session" and
    "continue in a new chat".
- **Where it lives.** UI `web-ui/src/lib/chat/` (`ThreadSuggestionCard.svelte`,
  `NewThreadPopover.svelte`, `ThreadOptions.svelte`, `threadOptions.ts`, `ThreadGlyph.svelte`,
  `AgentMessageMeta.svelte` `onSendToParent`, `ForkDialog.svelte` `threads`, `Composer.svelte`
  `newThread`, `ChatView.svelte` `onStartThread` / `onOpenThread`, the `thread_suggestion` block in
  `store.svelte.ts`); the pane passes `LayoutCtrl.startThreadFrom` and `openByOrigin`
  (`layout/Pane.svelte`). Daemon `crates/chimaera-server/src/mcp.rs` (`suggest_thread`,
  `suggest_thread_tool_def`, `THREAD_SUGGESTIONS_PER_CHAT`), `api/sessions.rs`
  (`close_thread_suggestion`; `prompt` and `suggestion` on create), `comms.rs`
  (`post_to_parent`); engine `crates/chimaera-agent/src/model.rs`
  (`AgentEvent::ThreadSuggestion`, `THREAD_SUGGESTION_*` caps). Wire: the chat event
  `{"type":"thread_suggestion","id",title?,prompt?,why?,agent?,model?,started?,closed?}`;
  Start is `POST /api/v1/sessions` with `parent`, `prompt` (sent as your first message),
  `suggestion`, and optional `agent`, `model`, `worktree`; Dismiss and Do it here are
  `POST /api/v1/sessions/{id}/thread-suggestions/{suggestion} {state: "dismissed" | "here"}`.
- **Key behaviors.**
  - **An upsert by id.** The tool journals the card; a later event with the same id carries
    `started` (the new thread's origin) or `closed` (`dismissed` or `here`) and may leave the
    strings empty, so the client merges and never blanks a field. The card lives in the chat
    journal: a reload, a restart and a reopen show it in the same state, in every window.
  - **Caps.** Title 120 and why 240 characters, prompt 8000 bytes; `agent` one of the five agent ids; `model` a
    model id. A chat draws at most 24 cards per process; past that the agent is told to mention
    further ideas in its reply. A terminal session is refused (it has no card).
  - **Pre-allowed.** `suggest_thread` is in `mcp::ALWAYS_ALLOWED_TOOLS`, since it only draws a
    card: the user's click starts anything. Unlike `open_items`, its call row still draws.
  - **One click, one thread.** Start disables itself until the started marker arrives or 5 s pass.
  - **Off with the setting.** With `agents.threads.enabled` off the card, the composer button and
    send to parent are absent, and the tool is neither offered nor accepted.

## Inline artifacts

- **What & when.** The output *is* the point of many jobs. Files show in the transcript as **embed
  cards** — the same cards documents use ([files & previews](files-and-previews.md#embed-cards)):
  a figure, a PDF page, a table slice, a sandboxed HTML report with its assets, a notebook cell, a
  slide, a player, a document excerpt, a file card. Click a card's name (or ↗) to open the full
  viewer in a pane at the same spot.
- **Pages that answer back.** An HTML page embedded with `#inline` (`![quiz](learn/quiz.html#inline)`)
  is part of the answer — no file header or box, at its own height — while one without it stays
  a file card for a report the user opens. An HTML page in an answer may draw anything, with any script; it
  wears the app's theme through `--ch-*` CSS variables, and a click in it can send the user's
  answer back to the chat that showed it (`chimaera.send`) or draft it in the input
  (`chimaera.draft`) — your bubble shows your words with a quiet "from <page>" tag, the agent
  reads them led by the page's name — a quiz, a picker, a
  "which run did you mean?". Only a card in that chat's own answer sends; elsewhere a page only
  drafts. The page API and its checks: [files & previews](files-and-previews.md#embed-cards)
  ("Pages that wear the theme and answer back"); `EmbedResolver.chat` carries the chat's id to
  the card (`chat/embeds.ts` → `Markdown.svelte` → `shared/embed/`).
- **Images in agent prose.** `![alt](figs/plot.png)` renders the file (it used to be a broken
  image). Agents are told so: every **chat** spawn (never a TUI one) carries a short host frame
  (`launcher::CHAT_HOST_PROMPT`) — claude via `--append-system-prompt`, codex via
  `developer_instructions`, a forked branch at the head of its portable context — saying that a
  markdown image link with a workspace-relative path renders inline as a card, to use one for a
  **result** (a figure, an HTML report, a PDF page, a table slice), to link a **document** (a
  markdown note, plan or report) with an ordinary link instead, to put a small table in the reply
  when a few numbers carry the point, and that written files are listed under the reply
  automatically. The target resolves against the session's live directory, then where it
  started, then the workspace root — strictly, an embed names one file — and any fragment picks
  the piece (`paper.pdf#page=3`, `run.py#L10-L30`, `data.csv#row=2-9`). A file the agent
  announces before writing shows as "not found" and turns into its card when it appears.
- **Documents are chips, not excerpts.** A document is read whole or not at all, so an embed of
  one — `![the plan](analysis/PLAN.md)`, a `.docx`/`.pptx` — draws as a **chip** where it stands
  (`embedsAsChip`; several in a row share one line), the same chip the turn-end block uses: click
  opens it, a rest previews it. Results keep their cards, and so does a deck's slide
  (`deck.md#slide=3`, `deck.pptx#slide=3`). Agents mostly write an ordinary link for a document
  now (the host frame); the chip is for the ones that still embed it, and for transcripts from
  before.
- **A PowerPoint slide draws where the reply names it.** `![Click 1](talks/deck.pptx#slide=6)`
  is a tile: that slide drawn live by the `.pptx` viewer's own renderer, the caption under it,
  and beside the caption which slide and click it shows. The slide is named by its place
  (`#slide=6`) or by the id the deck gives it (`#slide=id:257`, the `p:sldId` a tool that reads
  the deck holds, still the same slide after others move), and `&click=K` shows it after that
  many clicks: `click=0` is the slide as it opens, a click past the slide's last is its last, and
  with no `click` the slide is shown as drawn, with everything on it. It is a still: the state
  lands at once and nothing plays. A click on the slide opens the deck at that slide and click.
  **How large it is drawn depends on how many stand together** (`chat/slideRuns.ts`): slides on
  consecutive lines, or in paragraphs of nothing else that follow one another, are one run (the
  sanitize pass marks such a paragraph, so the streamed and the settled reply lay out alike).
  **One slide alone** is presented as a picture is: the width an image embed of that shape takes
  (never taller than 420 px, so 747 px wide at most, and never wider than the reply), with a
  figure's spacing. **Two** share the row, half each. **Three or more** are a strip three across
  that wraps. A slide inside a sentence is a strip-sized tile on its line. A rest on a tile
  previews the same slide larger only where the preview shows more than the tile does (narrower
  than 260 px: a strip's tile, not a pair's or a lone slide's). Each slide's box is 16:9 (a deck
  of another shape is fitted inside) with one caption line; the placeholder, the box before its
  file resolves, a missing deck ("Not found", with a check again), a slide the deck doesn't have
  ("this deck has 4 slides") and the drawn slide are the same box at each size. While a reply
  streams, its last run may still grow (the next line may be another slide), so it is held at
  the strip's size, the smallest, and takes its own size once, when what follows is not a slide
  or the reply ends: a box never shrinks, a lone slide or a pair changes size once and only ever
  grows, and nothing above it moves. What ends a run has to be something the next characters
  cannot take back (the block being written is re-read with every chunk, and a list marker or a
  table under a slide turns its paragraph back into a row), so only a finished block ends one,
  or text that cannot become a slide. A held run is also kept unseen for up to half a second
  (its box reserved), so a slide is first seen at its own size; only when the reply stalls
  there is it shown small and seen to grow.
  A slide is drawn only while its tile is near the viewport and
  let go when it scrolls well away or its tab has been parked half a minute; a deck is read once
  however many of its slides show (`previews/pptxEmbedDecks.ts`, at most 48 MB, kept 20 s after
  its last slide goes); slides arriving together are drawn a few per frame; and a message draws
  its first 24 slides (the rest keep their tile, which opens the deck). The deck is untrusted
  input here as in the viewer: it goes through the viewer's loader and sanitizing, the drawn
  slide takes no focus or pointer, and the caption is only ever text.
- **Hover previews.** Rest the pointer (400 ms) on a file the transcript names — a path link the
  daemon resolved (`notes.md`, `src/a.rs:12`, `[plan](PLAN.md#Results)`), a document chip in the
  prose, a chip on the turn-end line — and the document view's own hover preview opens over the
  transcript: a markdown file's section (or its opening) drawn by the reading renderer, any other
  file the compact body its card would show, at the link's fragment or line. Mod+K on a focused
  link or chip shows it from the keyboard; Escape, a scroll, a press elsewhere or leaving closes
  it. Directories, names with several matches, and links the chat could not resolve preview
  nothing. A chip whose file changed after its turn says so at the top of the preview. A `.pptx`
  previews as a slide, not an icon: the slide and click its reference names
  (`talks/deck.pptx#slide=3&click=2` written in the prose, a slide tile), else the deck's first
  slide with how many it has.
- **Written this turn.** After a turn's closing prose, the files the turn wrote — created or
  changed, by its edit tools or by **shell commands** (a plot saved by a script, a rendered
  report); never source code (its diff is in the tool card), and never a file that lives where
  machinery keeps its own copies, whatever touched it during the turn: a plugin's output folder
  (the daemon's `<cache>/plugins/<plugin>/<workspace>/`, where a plugin renders the pictures an
  agent looks at) and the agent CLI's tool results (claude's
  `<config>/projects/<project>/<session>/tool-results/`, its own copy of an image a tool
  returned). Decided by the folder, never by the file's name (`artifacts.ts` `keptByMachinery`):
  the same picture saved into the workspace is the turn's work. The block **adds, never repeats**:
  the prose is the reader's first view of the turn, so a file it embeds inline
  (`![](figs/plot.png)`) or names (a path link, which previews on a rest just as a chip would)
  is not listed again (a name claims the shallowest match, so `notes.md` covers the one at the
  base, not `docs/notes.md`). The heading says "Written this turn" when the prose named none of
  it and "Also written" when it named some; a turn whose prose covers everything ends with no
  block. **Every file is a chip** on one quiet line after the heading — figures, HTML reports,
  PDFs and clips as much as markdown, docx/pptx, tables and notebooks — in the order the turn
  wrote them: click to open in a pane, rest on it to preview that one file (a picture, a PDF
  page, a document's opening). Nothing draws inline, so a turn that saves twenty plots costs a
  line or two; figures the agent wants seen it embeds in its prose. Past seven files, six show
  — one of each kind before a second of any, so the report and the notes beside fourteen panels
  are never the ones folded — and "+n more" unfolds the rest ("fewer" folds them again). Two
  files sharing a name show their folders (against everything the turn wrote, linked in the
  prose or not). A chip knows its file: gone (struck, not clickable) or changed after this turn
  (its preview says so), kept current by the disk monitor while on screen. A stopped or failed
  turn keeps its block.
- **How the gallery finds shell-written files.** No structured event names them, so the reducer
  lists the artifact-shaped paths the turn's commands and command outputs *mention*
  (`artifacts.ts`), and the gallery keeps those the daemon confirms exist and were **modified
  inside the turn**. A command is scanned whole: an execute
  `tool_call` carries its full text in the additive `command` field (8 KiB head+tail), because
  the ~120-char `title` is spent on claude's `cd "…/absolute/path" && …` prefix before any file
  name appears — between its journal-stamped start and end (daemon clock on both sides, a few
  seconds' slack). A file merely `cat`-ed, or rewritten by a later turn, stays out. One
  `resolve_targets` round trip per gallery, when it nears the viewport; replay rebuilds the same
  `turn_end` from the journal.
- **Where.** `Markdown.svelte` (the sanitizer moves a local `<img>` src out of reach; cards and
  document chips mount beside the placeholder on settled content and closed stream segments, and
  are destroyed with it; resolved path links register their file for hover),
  `ArtifactGallery.svelte`, `FileChip.svelte` / `ProseChip.svelte` (the chip, and the prose
  chip's resolve), `hoverTargets.ts` (what a chat element previews, kept off the DOM),
  `previews/doc/hoverController.svelte.ts` (the shared hover preview; `ChatView` hosts it over
  the transcript), `artifacts.ts`, `embeds.ts` (`EmbedResolver`),
  `store.svelte.ts` (`turn_end.artifacts` / `mentioned` / `covered` / `startedAtMs` /
  `endedAtMs` / `aborted`), `shared/embed/`. Uses `POST /api/v1/fs/resolve_targets` and `GET /raw/{ticket}`.

## Reconnect & gap-replay

- **What & when.** Chat survives socket drops losslessly. On reconnect the transcript catches up;
  while disconnected the empty state reads "connecting…".
- **How.** `GET /ws/chat/{id}` auth frame carries `last_seq`; the server replays the journal gap
  from that point, then goes live. The client dedupes by `seq` (drops `seq <= lastSeq`); one bad
  event costs one event, not the batch. If the journal head is below `lastSeq` (journal recreated),
  the store hard-resets.
- **Where.** `chatWs.ts` (`ChatSocket`, `Reconnector`), `store.svelte.ts` (`apply` seq-dedupe).
  Engine: the seq-numbered journal in `crates/chimaera-agent/src/journal.rs`.

## The engine — journal, protocol, startup

- **Normalized event/command model** (`model.rs`): one shared vocabulary the native drivers
  and ACP adapters translate into, so the journal/WS/UI all speak it. Capability events gate
  provider-specific actions; arbitrary third-party agent registration is still planned. **Size caps live at
  event construction** (`TOOL_OUTPUT_HEAD 12k`/`TAIL 4k`, diff budgets) so a giant tool input never
  reaches the journal, ring, or a client.
- **Seq-numbered journal + gap-replay** (`journal.rs`): every event gets a monotonic, gap-free `seq`
  assigned *once* in `Journal::append` — the durable JSONL, the live broadcast, and every client agree.
  `seq` must stay the first serialized key of `SeqEvent` (the write-path scan depends on it). The
  journal repairs a crash-torn tail, compacts at a turn boundary past `FILE_CAP 4 MiB`, and is
  size-capped per dir (`100 MiB` / `200 files`): history goes oldest-first, but never a live
  session's journal or one the boot ledger is about to resurrect — chats outlive the daemon, so an
  idle one is often the oldest file there (`journal::prune_dir`'s `keep` set; the server's
  `chat::prune_journals` runs on every spawn and once boot restore settles). Resuming a finished
  conversation seed-copies the old journal so `attach` replays the whole history (via a native-id →
  chimaera-session index).
- **Pinned protocols** (`claude.rs`/`codex.rs`/`acp.rs`): native `stream-json` and
  `app-server` formats, plus the ACP adapters, are **pinned, not trusted**. Each adapter records
  its `TESTED_*_VERSION` constants. Driver or CLI changes require the relevant live gate:
  `just chat-smoke` for Claude/Codex, `just chat-smoke-acp` for Grok/Antigravity
  (existing credentials, billed turns). Keep shared behavior consistent while preserving
  provider-specific capability limits.
- **A signed-out agent** shows its sign-in card in place of the startup error (the catalog's
  verdict, re-asked on the failure) and relaunches in place once the CLI confirms the login
  (`POST /sessions/{id}/view {ui:"chat"}` on the dead chat, every agent); a live chat whose turn
  fails with an auth-shaped error (the `authShapedError` derived in `web-ui/src/lib/chat/ChatView.svelte`: the newest notice the daemon classified as a missing login) re-asks the status command and shows the
  card at its tail with the composer closed, and a landed sign-in relaunches every chat of that
  agent that waited on it (`chat::relaunch_after_sign_in` → `{ui:"chat", relaunch:true}`, resuming
  the native conversation once it had a prompt) — [agents.md › Sign in](agents.md#sign-in). A fatal startup error renders once: the banner, no
  twin transcript line and no trailing "agent exited".
- **Chimaera MCP recovery.** Claude Code’s exclusive enterprise MCP policy is detected on
  the host before launch. If Claude still reports the policy conflict, or Codex reports
  that the required Chimaera MCP server failed, an ordinary chat offers **Turn off and retry**.
  It saves that provider’s preference on the host and restarts the same chat. **Open MCP settings**
  goes to its setting. A bound Mastermind requires Chimaera’s tools, so its card points to
  restoring MCP access or resetting the Mastermind to choose another provider.
  A chat that opens with an optional server failure in Codex or
  Grok shows a notice. If an ACP runtime reports it cannot accept the MCP registration,
  Chimaera can retry the session request once with its own server omitted. See
  [the MCP server](linked-terminals.md#the-mcp-server).
- **Startup watchdog** (`driver.rs`, `chat.rs`): providers have 60 seconds (Antigravity 180:
  agy 1.5.25 stalls for minutes when the host's CPUs are saturated, PROTOCOL Pass 76) for login-shell
  setup, workspace startup hooks, MCP discovery and protocol initialization; a timeout says whether
  the agent had answered at all or was still opening the conversation. Once initialized,
  leaving a chat idle does not expire it. Failed launches stay visible with their diagnostic and
  recovery recipe, even before the first prompt. Missing Linux library versions get a plain-language
  explanation alongside expandable startup details; reinstalling the same incompatible package
  cannot repair the host's libraries. Switching to a terminal is always a deliberate action.
- **Before the first prompt:** the model chip uses the configured launch model when known,
  otherwise a neutral startup placeholder / “agent default”; catalog order never selects it.
  Model picks show “applying…” until the provider acknowledges them. Failure clears the pending
  indicator, and a dead chat does not offer a model switch.

## View switch, rewind, and branch

- **View switch.** `POST /api/v1/sessions/{id}/view {ui:"chat"|"term", force?}` flips a session
  between chat and TUI on the same id (same AgentRecord, resume target) when the two keep one
  conversation store (`AgentKind::shares_conversations`): Claude and Codex always, and Antigravity
  when its chat runs the CLI's own `agy acp` (from agy 1.5.15, or an `agents.agy.chatPath` naming an
  agy binary), whose sessions live in the CLI's store. A chat on the deprecated standalone `.par`
  server keeps its own store and never switches (400); Grok and Cursor neither. The row's
  `view_switchable` carries the verdict per session (`AgentRecord::view_switchable`, judged at each
  spawn), and the route judges a terminal again by the chat it would start now. An Antigravity
  terminal switches to chat only once its conversation id is known — resumed from one, switched from
  a chat, or reported by its statusLine after the first prompt
  ([agents.md](agents.md#attention-hooks-claude-tui)); before that the toggle is hidden and the route
  answers 409. Chat→terminal runs `agy --conversation <id>` with the managed agy's updater off;
  terminal→chat opens the id with `session/resume`. agy's `session/resume` replays no history, so turns
  taken in the terminal are in the agent's memory but not in the chat transcript, which shows the
  chat's own earlier turns and the “continued in …” markers. Every switch to the terminal records the
  id it resumed (`AgentRecord::resumed_from`), so a switch back, and a restart, reopen that
  conversation even when the terminal reports none (a Codex TUI). Kill-then-respawn is **not
  atomic** — every respawn precondition is resolved before the kill; concurrent toggles serialize on
  `chat_switching` (double-click → 409). On term→chat, native or earlier Chimaera history is imported
  before the transition marker, so the chat reopens with its transcript rather than only “continued
  in chat”; a terminal resurrected after daemon restart uses its durable resume handle even before a
  fresh transcript hook arrives. A busy `Running` agent needs `force` (409); the UI then asks in an
  in-app `ConfirmDialog` ("Open as chat?", Enter switches, Escape keeps the turn). **Account use:**
  the agent runs under its own credentials and settings; the chat side drives its structured protocol. This
  `/login` no longer rides this switch: it opens the in-app sign-in card (see
  [Composing & sending](#composing--sending)); the terminal view remains where claude's own
  `/login` can be run by hand.
- **Branch at any message, without stopping the source.** Hover an assistant response and choose its
  fork action to create a new idle chat immediately after that response. The rail shows the branch
  under its source, as a thread ([agents.md](agents.md#threads--conversations-under-an-agent)), and
  the action and dialog are worded as one ([Threads in the chat](#threads-in-the-chat)). The composer is empty and no
  synthetic prompt or agent turn is sent. Forking from your own message instead branches immediately
  **before** that message and restores its text into the new composer as an unsent draft, ready to
  edit. The picker is a pane-local dialog: Escape anywhere in its pane or a press in the pane outside
  the dialog cancels it, other panes keep their keys, and it never interrupts a running turn behind
  it. The picker can target any installed chat-capable agent. An exact same-agent boundary uses the
  vendor's native history: Claude can use the selected user checkpoint's preceding message; Codex
  uses `thread/fork` through a completed turn. Every other combination — cross-agent, a same-agent
  boundary the native API cannot represent exactly, or a source with no reusable native id — copies
  the normalized visible Chimaera prefix and installs a bounded vendor-neutral transcript as quiet
  system/developer context for Claude/Codex. ACP attaches it to the first real user prompt,
  without an initialization turn. Antigravity reads only 192,000 bytes of a prompt and cuts the rest
  off the end, so there the copy is fitted beside the user's words when they send, leaving out whole
  rows from the middle (`acp.rs` `prompt_text_cap`, `model.rs` `fit_fork_context`). While a fork's
  view replays the copied history it sends no setting to the new agent: the copy carries the source
  agent's controls, not the destination's. Copies include messages/tool results but not image bytes,
  private reasoning or running tasks. The new journal retains the full copied visible prefix; only the
  model-facing handoff is head/tail capped. Neither path rolls files back, kills the source process,
  truncates its journal, or asks the destination agent to speak before the user sends something.
- **Rewind + fork (claude).** Hover a user message → "↺" → a dry-run report → a dialog listing the
  files that will revert → "restore files" or "restore + rewind conversation". File-restore rides the
  chat socket (`rewind`); the conversation fork is `POST /api/v1/sessions/{id}/rewind {resume_at}`,
  which respawns `--resume … --fork-session --resume-session-at …` and truncates the reused journal at
  the fork. Needs `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=true`; tracks only file tools (a
  Bash-created file survives).
- **Rewind (codex, conversation-only).** Same "↺" on user messages that opened a turn (steered
  mid-turn sends aren't rewindable boundaries, and codex has no file restore, so the dialog is a
  plain confirmation). The same rewind endpoint truncates the journal at the checkpoint, counts the
  dropped turns, and respawns `thread/resume` + `thread/rollback {numTurns}` — the thread id
  survives (no fork). The count is journal-derived, so turns run outside chat (TUI-interleaved via
  the view toggle) are invisible to it — see PROTOCOL.md pass 8.

## Status: partial

- Chat sessions survive a *disconnect* **and a daemon restart** — the ledger resurrects them live
  (resuming the native conversation, carrying the pinned title and supported controls such as
  Claude Remote Control and ultracode; a turn or background work the restart cut off is handed back to the agent in one
  message tagged **sent by chimaera after a restart**, setting `chat.resumeAfterRestart`,
  except Mastermind and cluster workspace jobs, which reopen idle; a bound Mastermind is not
  respawned at all while `mastermind.enabled` is off, see [dashboard.md](dashboard.md#the-mastermind-panel)). A normally finished Codex chat
  preserves its native thread id in Recents, whose click starts `thread/resume` under a new Chimaera
  session id (see [lifecycle-and-persistence.md](lifecycle-and-persistence.md)).
- Codex rewind's rollback count only sees turns the chat journal saw (TUI-interleaved turns
  undercount it — the rollback then leaves those turns in place).
- Native same-agent branches are available only at boundaries the vendor exposes: a Claude user
  checkpoint can authenticate the message immediately before that prompt, while Codex exposes
  completed turns. The branch action remains available at every message, but uses the portable
  handoff elsewhere.

## Find in conversation messages

`Mod+F` and the pane magnifier search retained user, assistant and agent-to-agent
message text. Results are **messages**, with a source-text excerpt and a visible
mark on the matching row; Enter / Shift+Enter wrap through up to 500 matching
messages. Source markdown is searched, so a link target can match even when its
label is all that is displayed. Tool output and thinking are excluded. The bar
says when earlier history has been trimmed from the retained conversation.

`ChatFind.svelte` owns the controls and highlights, `chatFind.ts` the bounded
message lookup, and `ChatView.svelte::revealFindMessage` mounts the target's
ordinary bounded transcript page by stable block uid. It never renders the whole
history or changes the journal. Streaming refreshes results at a bounded cadence
without moving the reader, and finding a reply at the live edge keeps that reply
streaming. Closing or hiding the view clears marks and pending search work. A
long message of the user's own that is folded opens when find lands in it, so a
match under the fold is shown.

---

### Startup visibility

While an agent starts, the chat shows its current phase instead of leaving every
wait labelled as a connection problem. Claude reports running startup hooks;
Codex reports loading configuration and opening a conversation; Antigravity and
Grok report checking sign-in and opening the conversation/tools. These updates
stay out of the transcript and disappear when the agent becomes ready or exits.
You can write and queue a message while it starts. User-configured hooks and
cloud-backed workspace files can delay readiness; Chimaera keeps those hooks
intact rather than bypassing them.

### Runtime steering and background lifetimes

Settings → Chat → **Codex Steering Timing** controls new and resumed structured
Codex processes. **Agent default** leaves the user's native configuration alone;
**Next step** disables `features.instant_interrupt`; **Immediate (experimental)**
enables it (Codex 0.159.0+). Codex 0.163.0 turned the flag on by default, so Agent default
is immediate there unless the user's config turns it off (Pass 51). Immediate steering can interrupt a model response or
code-mode call to read a steer, including one delivered by another agent. It does
not promote messages queued for a later turn. Changing the setting does not
restart a running chat. The daemon reads
`chat.codexSteering` in `settings.rs` and passes the override through
`launcher.rs` at `chat.rs`'s spawn boundary.

Claude 2.1.288 applies its background command time limit to `-p` / SDK sessions,
which includes Chimaera structured chats. Keeping the daemon alive does not
remove that upstream limit. Use a linked Chimaera terminal for a dev server or
other process that must outlive the agent's command, and a scheduler job for
cluster work. The tray continues to reflect Claude's actual task lifecycle;
closing a view keeps the agent running, while stopping/restarting the agent ends
its process-owned background work.

Stopping an agent (closing a chat, a view switch, a rewind, the daemon's exit)
asks it to stop first. On Unix that is SIGTERM. On Windows, Claude gets
Ctrl+Break in its own hidden console (`Driver::stops_on_ctrl_break`), which it
handles the same way: it ends its background shells and exits 0, in 0.4–0.7 s
live (Pass 80), without waiting out the 3 s grace for the Job Object to end it.
Codex and the ACP agents get no break, since a break kills Codex outright; they
exit on the stdin close within tens of milliseconds.

## Intent — human-authored ground truth

### October runtime compatibility — why it exists
_Captured 2026-10-03 from the maintainer in the implementation chat._

- **Problem it solves:** “We need to do all of these” in response to the Claude
  Code / Codex update assessment, including runtime compatibility and immediate
  steering.
- **Addition to the core:** detailed behavior and UI constraints for this
  setting are pending; the existing queue and steering contract remains the
  starting point.

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Messages sent mid-turn are read at the next step, with Send now — why it exists
_Captured 2026-09-28 from the maintainer's own words in the session that built it; the settled/open questions are still pending._

- **Why (maintainer, verbatim):** "Claude transcripts have like a new 'send now' and also items that are queued seem to be read even mid a turn ? is this true ? can we fix so chimaera works this way as well. And also if multiple messages are queued I assume they should all be read at the same time? This is just for good measure to keep on par with the other tools". Then: "Do a similar check for codex too to make sure we are on par".
- **Decision the maintainer took (asked, with both agents' native defaults and his own Codex desktop setting `followUpQueueMode = "queue"` laid out):** "Read at next step" for both agents — Enter while an agent works is read at its next tool call and shows grey until then; a chord sends a message for after the turn instead; every waiting bubble has Send now and ✕. (The chord became ⌥↩ because the proposed ⇧⌘↩ is Zoom Pane here.)
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked. The stated goal is parity with the official Claude and Codex clients._
- **2026-11-04 (#355, maintainer, verbatim):** "If you have more than 1 msg in the queue, need to fix the queue handling here. All queued up (unless queued after turn) should send immediately. Can we figure out good UI / UX for this?" Offered one Send now for the whole waiting stack instead of one per bubble, he chose "Yes, one control", then added: "but if so, one should be able to edit the waiting stack I feel too" — hence ✎ and ↑ to take waiting messages back to the composer.

### Quoting part of a reply back to the agent — why it exists
_Captured 2026-09-28 from the maintainer, in the session that built it._

- **Why (maintainer, verbatim):** "Can we make it so even in the chat one can refer certain parts of a response (to the current agent)" — asked over a screenshot of part of a reply's table selected in the transcript. "Even in the chat": file views and terminals already had the context bridge's "reference in agent"; the transcript did not.
- **What the request fixed in scope:** the reference goes to the current agent — the chat the passage was selected in — never to another one.
- **How settled it is (addition, not a core bet):** "This is just nice UI / UX open to change." The chip, its wording, the blockquote format, the muted quote in sent bubbles and where the quote lands in the draft are all free to improve; nothing here is a do-not-change.

### The turn-end block — "Written this turn" / "Also written" — why it exists
_Captured 2026-09-26 from the maintainer's own words in the session that shipped it (PR #171); the settled/open questions are still pending._

- **Why (maintainer, verbatim):** "'Made this turn · 3 files' — is this really even only when just files have been changed? Should this really be expanded? I know when agents want to show images figures etc. that is good, but just like this? I feel maybe collapsed by default or something, and in a better way." Later: "when the agent links to files here there is a lot of information on what was written that turn? like is that how we want it. Can we think about this so it becomes optimal experience for the user. And also think about the wording. If a file is only changed, is it really made that turn?" And: "can we make the tiles etc. prettier? so that it actually looks nice for the user? Still with our own touch but so that one actually wants to use this app."
- **Decisions the maintainer took in that session:** ~~no hover-peek on chips ("too cluttered")~~ — retracted 2026-09-28, see below; one heading, not two; chips must know their file's state; same-named files must be told apart; billed CLI runs are fine for verifying this.
- **What this fixed in the design:** the block now adds what the prose did not already show (an embedded figure is not tiled again, a linked document is not chipped again), the heading is precise ("Written", never "made", for an edited document; "Also written" when the prose showed a share), figures are a strip of captioned tiles, documents one line of chips.
- **Figures became chips too (2026-09-28, maintainer verbatim):** "'Written this turn' images should also just be hoverable chips I feel! If a turn makes a lot of images that looks terrible. This should be default for all of those." The figure strip is gone: every written file is a chip that previews on a rest, and a figure the prose names (not only one it embeds) is no longer listed again, since its path link previews the same way.
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked._

### Document chips and hover previews in chat — why they exist
_Captured 2026-09-28 from the maintainer's own words in the session that built them; the settled/open questions are still pending._

- **Why (maintainer, verbatim):** on an agent reply that embedded two plan documents in full: "This shows the full .md files in the preview. I am thinking that is too much and clutters ? maybe a hover is actually what we need ? similar to how the rest of the .md files are handled in the app." And: "That preview would also let you hover the other 'Written this turn' files and see them a tiny bit before going all in on them. But figures etc. is stil nice if the agent can include in a good way when talking about results ? as well as tables. So maybe this is more a system prompt issue."
- **Decision:** the earlier "no hover-peek on chips" call is retracted — "I retract my earlier call because the fact that we do 'preview' and it shows all of them at the same time now is even worse UI / UX". The chips' "preview" fold is gone; a rest on a chip previews that one file.
- **What it changed:** documents in prose are chips (results keep their cards), every resolved file the transcript names previews on a rest the way a document's links do, and the host frame tells agents to embed results and link documents.
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked._

### PowerPoint slides drawn in the reply — why they exist
_Captured 2026-11-28. The maintainer's sentence is verbatim; it and the two observations reached the session that built this through the session coordinating the work, not from the maintainer directly. The settled/open questions are still pending._

- **Why (maintainer, verbatim, from his own test of two chats with the PowerPoint extension):** "One can not see the slides in view."
- **What he saw, as relayed:** an agent wrote a `.pptx` slide as an image (`![Click 1](<deck>.pptx#slide=6)`) and the chat drew a file chip whose hover card showed an icon, the size and the date, no slide; another reply described three clicks in a table while the pictures the plugin's `render_slides` tool had given the agent appeared only under "Written this turn", as files with hash names, each twice (the plugin's cache picture and the agent CLI's copy of it).
- **What it changed:** a slide a reply embeds is drawn where it stands, at the click the reference names, several as a strip; a `.pptx` chip or path previews its slide on a rest; and "Written this turn" no longer lists a plugin's rendered pictures or the agent CLI's copies of a tool's result, told by the folder they live in.
- **A slide alone is as large as a picture (2026-11-28, maintainer, verbatim, after trying the first version; relayed the same way):** "Looks good, but if it is just one slide (not many at a time) it is pretty small inline right ? Like imagine how images are presented inline". One slide alone now takes the size an image embed takes; two share the row; three or more stay a strip.
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked._

### Conversation branching — why it exists
_Captured 2026-07-19 (from the maintainer, in-session)._

- **Problem it solves:** the maintainer wants to "fork a conversation (and keep the current one
  running) at any message in the conversation" and send that branch to Codex, Claude, or another
  agent. A failed rewind after moving conversations exposed that the old destructive-respawn path
  was not a general branching primitive.
- **Settled behavior:** the source conversation keeps running; the branch may start at any rendered
  user or assistant message; and when source and target are the same agent, Chimaera should use that
  agent's native fork rather than translating through the standardized format whenever the native
  protocol can represent the selected boundary.
- **Deliberately open:** the visual chrome, icon, labels, and the normalized portable transcript
  presentation are implementation details and may improve. Native APIs do not expose every rendered
  boundary, so the portable fallback at those points is an explicit compatibility choice, not a claim
  of native identity.
- **Grade — addition:** the branching surface is improvable. Do not casually turn it into an in-place
  rewind, stop the source, or prefer a portable handoff over an available exact native fork.

### Rich workflow rows — why they exist
_Captured 2026-07-16 (from the maintainer, PR #69)._

- **Problem it solves:** "parity with the claude app" — the official chat UI renders Workflow runs
  as a rich card (name, agent count, elapsed, per-agent dots); Chimaera's chat mode should show the
  same run, not an anonymous tool card.
- **How settled it is:** nothing here is a promise — it's "subject to change if how claude works
  changed." The feature tracks the upstream wire (PROTOCOL.md Pass 15) and should follow it when it
  moves.
- **Deliberately open / non-obvious decisions:** none named by the maintainer. (The tray-as-live-
  surface / card-as-transcript-artifact split is the implementer's fit to the existing workbench
  design, not a maintainer constraint.)
- **Do not change:** nothing — the **whole area is open**. Grade: an addition, no core bets.

### Why chat mode exists
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** The rich Tier-B surface that replaces the Claude desktop app. It became the
  *default* agent view on 2026-07-07, deliberately accepting the billing exposure (Tier B is exactly
  the usage class Anthropic's paused change targets).
- **Core vs addition.** Chat mode is an **addition** — improvable — but two things in it are
  load-bearing and shouldn't be casually undone: `agents.defaultView` as the one-key flip back to
  the billing-safe TUI, and the **protocol-authoritative** state rule (hooks don't fire under
  `-p stream-json`, so state is derived from events, not hooks).
- **Do not change (without care):** the `agents.defaultView` lever and the protocol-authoritative
  rule.

### Plan approval + deny-with-feedback — why they exist
_Captured 2026-07-10 (from the maintainer)._

- **Problem it solves:** chat mode is meant to be "a fully functioning working version of the chat
  UI, so that people don't have to use the wonky TUI most of the time. But for that we can't leave
  features out." Plan approval and deny-with-feedback were the two highest-leverage permission-UX
  gaps vs the official vendor UIs; closing them is feature-parity work, not new invention —
  "Parity!" is the whole rationale for deny-with-feedback.
- **How settled it is:** parity with the official clients is the promise — option wording, wire
  shapes (`updatedInput.userFeedback`/`userComments`, `interrupt:false` denials), and two-driver
  symmetry follow the vendors' own semantics (PROTOCOL.md pass 9). The card layouts themselves are
  **additions** — improvable like the rest of the chat chrome.
- **Do not change (without care):** the parity direction — when the official UIs and chimaera's
  permission UX diverge, the gap is a bug to close, not a place to invent different behavior.

### Parity batch (codex rewind · /compact · question timeouts · background/stop) — why it exists
_Captured 2026-07-10 (from the maintainer, PR #43)._

- **Problem it solves:** chat mode must not be second-class. It is the default agent view, so
  anything the CLI/TUI or the official clients can do — rewind, compact, background a tool, stop a
  subagent — must work there too; using chimaera should carry no capability tax.
- **How settled it is (intended vs provisional):** the *capabilities* are the promise — that
  rewind/compact/background/stop exist in chat mode. The *mechanics* are free to improve: the
  journal-derived turn counting, the dialog shapes, the button styling are implementation details,
  not contracts.
- **Deliberately left out:** a visible countdown for `autoResolutionMs` questions, the codex
  create-time-model seam, and rendering the guardian auto-approval reviewer — all conscious
  deferrals, open for later.
- **Grade — addition, open to change:** improve freely, as long as two-driver symmetry and the
  additive-only wire rule hold. (The one technical sharp edge — codex `thread/rollback` silently
  clamping on overcount, hence the exact journal-derived count — is recorded as a wire fact in
  PROTOCOL.md pass 10 rather than frozen here.)

### Chat tab keep-alive (the chat pool) — why it exists
_Captured 2026-07-11 (from the maintainer)._

- **Problem it solves.** Switching chat tabs must not refetch the journal or drop the socket. A
  session-keyed chat pool holds a warm store + open socket per session, so transcript state, the
  bounded render cursor, scroll, and the live stream survive a remount (mirrors the terminal
  `termPool`; the turn timer's start lives in the pool so it survives a mid-turn switch). Hidden
  views freeze only their bounded rendered snapshot: the pooled reducer/socket and daemon-owned agent
  continue working, and returning to the chat can send the next message normally. Even an LRU client
  eviction closes only that browser socket; it never stops the agent, and the next open gap-replays
  the journal.
- **The promise (the load-bearing bit).** **Chat tabs are as durable as terminal tabs** — a view
  switch is a view switch, never a reload. Keep that parity.
- **Grade — addition** otherwise: the pool mechanics are implementation, free to improve.

### Chat-UX batch (tool-state · subagents tray · thinking-default · slash-anywhere · /login) — why it exists
_Captured 2026-07-12 (from the maintainer, in-session)._

- **Problem it solves:** rough edges that made chat mode feel less than the workbench it should be —
  phantom "running…" tool rows that outlived their turn, subagents buried in scrolled-off tool groups,
  and no way to recover an expired login from chat. The framing the maintainer set: chimaera is a
  **workbench, not a chat window** (unlike the Claude desktop app) — so long-lived, *monitorable* work
  (subagents, the plan) should be promoted OUT of the transcript into calm pinned surfaces, while the
  transcript stays for the conversation. Don't copy vendor chrome; use chimaera's own idioms.
- **Deliberate defaults:** thinking defaults ON for claude ("the reasoning pass earns its keep in a
  coding workbench") — shown on the chip, one click off, and easy to reverse if it's the wrong call.
  The subagents tray is collapsed by default (a quiet one-line indicator, expand for detail).
- **Auth was native-only, by decision — reversed 2026-10-15 (PR #295, wording pending the
  maintainer's):** `/login` used to route to the CLI's own auth flow in the TUI, because auth
  methods vary (OAuth, `setup-token`, SSO) and a custom in-app flow was judged too risky. The
  in-app sign-in keeps the part of that decision that mattered — chimaera still **never** builds
  credential entry or handles secrets; it runs each CLI's own login headlessly and shows the page
  and code the CLI prints — and drops the terminal detour. The original note follows: the
  `/login`→TUI flip was the minimal unblock; the fuller auth UX (auth-fail card, `/logout`, `/auth status`, codex parity, and
  the stuck-`Running`-after-auth-fail state) is a conscious follow-up.
- **Grade — additions, open to change:** all improvable; the load-bearing bits are the
  **native-auth-only** rule and the **workbench-promotion** principle (pin long-lived work, keep the
  transcript for conversation).

### Background-work tray — why it exists
_Captured 2026-07-15 (from the maintainer)._

- **Problem it solves:** both the trigger and the frame. The trigger: backgrounded bash/workflows
  were invisible the moment the turn ended — nothing showed what was still running, nothing could
  kill it, and completions arrived silently. The frame: the same **workbench-promotion** principle
  as the subagents tray — long-lived, monitorable work belongs in a pinned surface, not scrolled-away
  transcript.
- **How settled it is:** **mostly provisional** — only the *why* is settled. The surface, placement,
  notices, and chrome are all free to change if improved.
- **Deliberately open / where it may go:** both known gaps are open improvements, not decisions —
  the close carries `output_file` but the tray doesn't yet open/preview the task's output, and codex
  has no background lane today (claude-only by wire reality, not by design choice).
- **Open to change:** fully. **Grade — addition**: no locked rules beyond the repo's standing
  invariants; don't treat any of the current mechanics as a contract.

### Codex subagents (collab / multi-agent) — why it exists
_Intent pending — not yet captured from the maintainer (shipped 2026-07-16, autonomous session)._

- Derived context, not intent: codex parity for the rich subagent surface was the named open
  improvement in the PR #63 intent capture, and the two-driver-symmetry rule made claude's Agent-row
  surface the natural mapping target. The thread-scoping gate is wire-correctness, not a choice —
  see PROTOCOL.md Pass 16. Run **capture-feature-intent** with the maintainer to replace this stub.

### Subagent models + open a subagent as its own chat — why it exists
_Captured 2026-10-05 (from the maintainer's request, in his words; the questionnaire has not run — see **capture-feature-intent**)._

- **Problem it solves:** with several subagents in the background tray ("3 agents in the background")
  one could not see "which models these subagents are running (for all different providers)", and
  there was no way to look inside one: the maintainer wanted to "press the little 'agent' label" and
  "open them up as their own chat so you can see everything going on in there … if you want to
  inspect outputs".
- **Deliberate:** the view must be "UI clearly labeled that it is a subagent of chat x" — hence the
  header that names the parent chat and says read-only, rather than a look-alike chat tab. He
  framed it as "still a fix I feel, because this is not really a feature anyway": parity with what
  the agents already know, not new capability.
- **Deliberately open:** the model is shown verbatim in the agent's vocabulary (never relabelled);
  codex's `agentNickname` is not used as a label yet; a codex child history past the 8 MiB line cap
  would need `thread/turns/list` paging.

### Codex parity (review · launch model · math · timed questions) — why it exists
_Intent pending — not yet captured from the maintainer (shipped 2026-07-17, autonomous session)._

- Derived context, not intent: the maintainer requested parity with the Claude chat experience while
  preserving Codex-native behavior, including its current modes, queue/steer semantics, and protocol
  quirks. Run **capture-feature-intent** with the maintainer to replace this stub.

### The `Task*` task list (owners, blockers, folded completions) — why it exists
_Intent pending — not yet captured from the maintainer (shipped 2026-07-18)._

- Derived context, not intent: the maintainer noticed task bookkeeping rendering as anonymous
  transcript rows and asked whether the plan panel had already been fixed — it had (#25, #48), but
  only for `TodoWrite`, which Claude replaced. So the *restore* is a regression fix; what is a real
  choice is how far the panel goes beyond a checklist. The maintainer chose "full richness now"
  (owner + blockers + description) over parity-first, and separately asked that a failed tool group
  stop auto-expanding, that finished tasks minimize, and that the panel always be minimizable —
  stated as a standing UI bar: "make sure this is very usable and not too cluttered".
- Known-open, not decided: the `@owner` chip is a label, not a control, though `TaskStop` accepts the
  same agent identity — wiring it would cross into the Mastermind story and was left deliberately
  untouched. Run **capture-feature-intent** with the maintainer to replace this stub.

### Remote Control in chat mode — why it exists
_Intent pending — not yet captured from the maintainer (shipped 2026-09-06, autonomous session)._

- Derived context, not intent: the maintainer asked whether Claude's and Codex's newly shipped
  Remote Control could be activated from chimaera's chat UI "or whether that is strictly forbidden
  outside the official harness", and asked for the surface to look integrated. It turned out the
  official SDK hosts drive it through the same `remote_control` control chimaera speaks, so it was
  built as a first-class header chip rather than a hidden toggle. Two decisions were made without
  the maintainer and are open: the daemon setting `chat.remoteControlAtStart` defaults **off** (the
  official hosts follow the CLI's auto-on verdict; enabling registers the session with claude.ai,
  which felt like the user's call), and the bridge is registered under `chimaera · <session name>`.
  Codex's daemon-level Remote Control was deliberately left as status-only. Run
  **capture-feature-intent** with the maintainer to replace this stub.

### Transcript fidelity (interim prose, activity lines, live status) — why it exists
_Captured 2026-09-23 (from the maintainer, in-session)._

- **Problem it solves:** "The 'interim' messages dont really come through… it is like they are hidden in the thoughts" — Opus 5.5's between-tool prose landed in collapsed thinking. More broadly: "make sure we capture everything that is in their UI properly", including "the small 'highlight' notes and when subagents etc. are finished (for both GPT and Claude)", and "background tasks and monitors, I want those to be nice and accurate so it is clear to see". The live line should say how the turn is going ("something like this that is accurate": elapsed · tokens · running tasks · activity), and a running monitor should read as the session waiting on something, "so it feels more interactive".
- **How settled it is (intended vs provisional):** an **addition, improvable** — deliberate today, open to change if improved; nothing here is a locked contract.
- **Deliberate choices voiced while building it:** the new rows must not "take over the actual messages" — prose leads and the activity lines stay quiet (balance is the goal, the exact styling is not). A finished turn's duration was judged unnecessary on the page ("It is just important to know how long the current turn has been going on"), so only the live elapsed shows. The "wakes on each event" hint was dropped as unnecessary. The thought and tool lines above a reply fold into one once the reply has come ("To not clutter, and can be expanded if the user wants to").
- **Open / known limits:** Claude never puts a monitor event's text on stdout, so a monitor-woken turn names the watch, not the event.
- **Do not change (or: open to change):** open to change.

### Your image attachments, shown as pictures — why they exist
_Captured 2026-09-26 (from the maintainer, in-session, PR #174)._

- **Problem it solves (verbatim):** "when you upload a file (such as screenshot) or something, it is nice to see your attachments etc. in the same way as the agent presents them (but for your message) and similarily that you can remove or something." Asked to think of it "in a VERY UI / UX friendly way", and: "uploads etc., we don't want them to take insane amount of space".
- **How settled it is (intended vs provisional):** **all provisional** — an addition. The tile sizes, the preview overlay, the short upload names and how the daemon keeps the copies are all free to change if improved.
- **Keep (the two design goals the maintainer marked):** attachments stay **compact** (they must not take a lot of space in the composer or the transcript), and your attachments keep reading **like the agent's files** (the figure-strip language of the turn-end block). These are goals, not a locked implementation: any look that meets them is fine.
- **Deliberately open:** nothing further stated.

### Voice dictation (`/voice`) — why it exists
_Captured 2026-09-28 from the maintainer's own words in the session that built it; the settled/open questions are still pending._

- **Problem it solves (verbatim):** "We need Chimera voice mode in all the agents. The slash voice. Uh, it should work for both Codex and Claude."
- **Choices the maintainer made:** dictation for both agents (not a spoken conversation), on **Claude's dictation service** rather than the browser's built-in speech recognition — and approved chimaera reading the claude.ai login for it ("I appove the token use").
- **The mic button is the chat's voice mode (verbatim):** "I think we should have only the icon be the voice mode (in chat UI) while in the terminal it could be different" — after hold-Space pushed a stray space into the message ("when you press space (but hold it) in the chat box, also one 'space' is sent"). And on whether it needs turning on: "should the voice not always be on or do we have to explictly turn it on by voice ?" — so it is on by default.
- **Quality bar (verbatim):** "Make sure UI / UX for this is GREAT too. We don't want it to be a poor experience (and too verbose etc.)"
- **Codex (verbatim):** "I think for Codex though, are you sure there is no voice mode ? like what if you open from the terminal ? If not then it should be excluded". Codex's own `/voice` is a spoken realtime conversation, not dictation; dictation is offered in Codex chats because the words only become composer text — whether to hide it there is pending.
- **How settled it is / what must not change:** _pending_.

### MCP input requests — why they exist
_Captured 2026-10-03 from the maintainer in this session._

- **Problem it solves (verbatim):** “We need to do all of these” in response to the runtime compatibility assessment, including MCP forms, browser requests, and reauthentication.
- **How settled it is / deliberate limits:** pending specific MCP intent. The maintainer's “Use your judgment; the UI can evolve” answer concerned Claude Mods; it is not a separate promise about MCP forms.

### Provider-independent model controls — why they exist
_Captured 2026-10-04 (from the maintainer, in-session, PR #249)._

- **Problem it solves (verbatim):** “Not specifically for open router, but just in general.”
- **Design constraint (verbatim):** “we are not too verbose and that we stay in line with our UI / UX that we have now which is pretty good for all of this.”
- **Direction (verbatim):** “make sure Chimaera is generalizable in terms of this (and also in terms of how providers change, or if we add other CLIs / harnesses)”.
- **Grade:** an addition to the existing capability-based architecture. Exact controls remain implementation choices; no new provider-specific UI contract was requested.

### Grok's mode selector — why it exists
_Captured 2026-10-05 (from the maintainer, in-session, PR #259)._

- **Problem it solves (verbatim):** “Ok but all of those modes don’t show up in the top bar as they do for the other agents ?”
- **On the first version leaving out Always-approve (verbatim):** “why is always approve not in the picker ?” — the PR was held until it was.
- **Scope (verbatim):** “that should work with the other providers too (if it is not fully grok specific)” — the effort scale's faster → smarter ordering applies to every agent; the mode offer itself is Grok's.
- **Grade:** parity with the other agents' header, limited to what was verified against Grok (Normal and Always-approve). Plan waits on the approval reply format.

### Usage that stays quiet until it matters — why it exists
_Captured 2026-10-15 (from the maintainer, in-session, while the chat-UX batch was being tested)._

- **Problem it solves (verbatim, relayed by the loops session and confirmed in-session):** people want to see their usage limits and context %, "not only via /usage", and "the limit chip that shows up today should look and work better".
- **The shape (verbatim):** “I think A instead ? but only show it when it gets much, otherwise just a faint "usage" icon of some sort that if you click shows more?” — A was meters in the chat header; the faint gauge, the 80% threshold and the click-through detail are that sentence.
- **What was turned down (verbatim):** “I dont like B because it puts it into your head too much” — B kept every agent's limits always visible in the workbench chrome. “but I feel like we could put it on Agent settings ?” — hence the live read on each agent's card.
- **Scope (verbatim):** “and we do this for all agent providers right ?” — every agent that reports anything (Claude, Codex, Grok, Antigravity); none is invented for one that doesn't (Cursor).
- **Grade:** shipped as the design picked in-session; thresholds (80%) and the wording are the builder's, open to change.

### Pre-allowed tools and the plan card on ACP chats — why it exists
_Intent pending — not yet captured from the maintainer (shipped 2026-10-15, autonomous session)._

- Derived context, not intent: the 2026-10-14 batch's cross-runtime review found the ACP chats getting less silently — every pre-allowed chimaera tool still raised a permission card there, and Cursor's to-do list was discarded. Both were held back until the frames were captured live (the repo's rule: agent wire formats are pinned, never guessed; PROTOCOL.md Pass 45). Decisions made without the maintainer and open: the driver answers only an offered allow-once (never a standing allow-always in the agent), a cancelled Cursor to-do leaves the card rather than drawing a fourth state, and an agent's own plan-tool rows are hidden as Claude's TodoWrite is. Run **capture-feature-intent** with the maintainer to replace this stub.

### Running a shell block from chat — why it exists
_Captured 2026-11-04 (the maintainer, in the session that built it)._

- **Problem it solves:** when an agent gives "terminal commands it would want you to run", "one
  should be able to do this in chat", not by copying them into a terminal by hand.
- **How settled it is:** the why is settled; which fences qualify, which terminal it picks and how
  the text is typed are additions, free to change if improved.
- **Do not change (or: open to change):** open to change; nothing about the Run behavior is frozen.

### Approvals, questions, tool rows and the task card that read at a glance — why it exists
_Captured 2026-11-26 from the maintainer's own words in the session that built it; settled vs. free-to-change is still pending._

- **Why (maintainer, verbatim):** "Agy is becoming MUCH more relvevant … especially AGY, such as when it asks questions or call tools etc. should be updated ? in general the whole chat UI can get a little polish there with tool calls, when checking commands etc. Think of a nice smooth UI for this that makes sense, and that it is easy to follow what is going on (but not crowded when just chatting) similar to how we have it today but polish it and make it nice."
- **Tool rows (verbatim):** "the commands in the normal chat, like when you are inspecting what it is doing, these are sometimes not clickable, or you cant really see what is going on, in a nice way (for when you're interested)."
- **Task list (verbatim):** "the TOOLing like the progress task list, is SO bad, like the agents really do not adhere to that for some reason ? it is kinda annoying. Especially on long running tasks. You want to see what is in progress and what it is working on." He showed Claude desktop's pinned task list (filled check, spinner, dashed ring) and said: "I also really like these cards".
- **Antigravity sends (verbatim):** "Also AGY send now send later etc. is that working as expected ?"
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked. Choices made without asking, open to change: a permission decision is recorded on its tool row instead of a transcript line; a lone single-choice question is answered by the pick itself; an arriving prompt does not take the keyboard from typing; Antigravity chat moves to `agy acp` only from agy 1.5.15._

### Compact activity & thinking display across all providers — why it exists
_Captured 2026-12-08 from the maintainer's own words in the session that built it; settled vs. free-to-change is still pending._

- **Why (maintainer, verbatim):** "Should we implement a more compact thinking mode ? where you do not see all thinking and what it thinks at all times and a more structured output and how things are going with that. Like closer to what one would have on the claude desktop apps but I still want good and nice status on what is going on. Across all agent providers"
- **Expandable & zero jumping (verbatim):** "I like when you can sort of expand it out ? in some sense. Like it should be something you can see but the UI / UX for this needs to be immaculate." When the first live-peek prototype expanded and collapsed mid-turn: "I do feel like potentially it is moving around and jumping too much ? and is not really a good and nice UX UI" — so the collapsed bar stays one steady line from step 1 through settle.
- **Three-tier choice & Antigravity liveness (verbatim):** "this one is standard [compact] would be nice tho to have some indicator for Agy for instance where it is not clear if it is thinking and here you still see right when it is working with files ? then the other one is some mid thing ”summary” and the last one would be detailed" and "Like I still like when it is like ”thinking” ”checking” ”reading file” and like status updates." Hence **Compact** as default (live action labels + structured headings or token progress only, zero raw thought prose), **Summary** (adds the paced 1-line live thought clause), and **Detailed** (classic inline view).
- _Settled vs. free-to-change, and what must not be "fixed": pending — not yet asked. Implementation details open to change: whisper hold duration (1.8 s), token estimate rounding thresholds, and exact menu hint copy._
