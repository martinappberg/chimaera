# Agent communication

Claude, Codex, Antigravity, Grok and Cursor chats, plus Claude/Codex terminals, can see which other agents
are running and what they're doing, read one's recent work, and send them messages that
actually arrive. The workspace **Mastermind** is part of it: the one coordinator the user
appoints, whose messages carry direction. Since 2026-12-08 it is the
[workspace assistant](assistant.md), on by default (`mastermind.enabled`;
[below](#the-mastermind-inside-it)). Built into Chimaera (it replaced the Agent notes
plugin), **on by default**, switchable off in Settings → Agents. Plan and wire contract:
[docs/design/agent-communication-plan.md](../design/agent-communication-plan.md) (§12).

**Where it lives (shared):** daemon `crates/chimaera-server/src/comms.rs` (the tools, delivery,
wakes, read state, routes), `mcp.rs` (tool lists, instructions, the Mastermind tier),
`agents.rs` (the hook carrier), `chat.rs` (turn ends and steer fates reach
`comms::on_chat_event`), `timeline.rs` (the `note` fields), `ws.rs` (the `comms` frame). Engine
`crates/chimaera-agent/src/model.rs` (`AgentEvent::AgentMessage`, `AgentCommand::SendIfRunning`,
the `agent` / `mastermind` origins, `comms_title_suffix`, `BackgroundTool.for_message`),
`lib.rs` (`ChatManager::annotate`, `main_wait`), `codex.rs` (`agent_steers`), `claude.rs`
(the background-for-a-message notice); `agent_state.rs` (`note_main_call`, a claude
terminal's open calls). UI `web-ui/src/lib/workspace/comms.svelte.ts` (the store),
`web-ui/src/lib/chat/agentMessages.ts` + `AgentMessageCards.svelte` (message cards),
`web-ui/src/lib/dashboard/WakeRequestCard.svelte`, `MastermindDock.svelte`,
`web-ui/src/lib/settings/schema.ts`, the Timeline rows. Wire (bearer-authed):
`GET /api/v1/workspaces/{id}/comms`, `POST …/comms/wakes/{wid}`, `POST …/comms/deliver`,
`POST …/timeline/{seq}/deliver`; the `/ws/events` frame `{"type":"comms","epochs":{…}}`; tools
on the per-session MCP endpoint ([linked-terminals.md](linked-terminals.md#the-mcp-server)).

## The tools

- **What & when.** Four tools on the chimaera MCP server for every agent while the feature is
  on: `workspace_agents {include_exited?}` (who is here: id, name, vendor, chat or terminal,
  working / idle / waiting on the user, its now-line, branch and worktree, recent files, whether it
  is the Mastermind (while one is on), whether it is a thread of another session ("your thread",
  "a thread of s-…"; [agents.md](agents.md#threads--conversations-under-an-agent)), and how a
  message reaches it; for the reader's own group, which leads the list, also where its plan
  stands ("plan 1 of 3 done, now: …") and, once it is not mid-turn, what its last turn
  concluded ("last turn: …", the Timeline's sentence), so an agent and its threads read how
  the shared work is going from one call), `read_agent {agent, lines?}` (a chat's
  transcript tail, a terminal's screen, an ended session's record — costs the other agent
  nothing), `message_agent {to, text, reply_to?, expect_reply?}` (`to` = an id, a unique name,
  `"mastermind"` where the workspace has an enabled, bound Mastermind, or `"everyone"`),
  `read_messages {all?}` (the inbox). Beside them, while threads are on, every chat is offered
  `suggest_thread`: it proposes a thread to the user as a card and messages no agent
  ([chat-mode.md](chat-mode.md#threads-in-the-chat)); a started thread then shows in
  `workspace_agents` as the caller's thread.
- **How it's used.** Agents use them on their own. The MCP instructions' comms paragraph
  (`comms::instructions`) leads with what no tool description can say, most important first:
  the agent's own session id; that other agents' messages are coordination within the user's
  own workspace, often on the user's behalf, so the agent acts on a reasonable request and asks
  the user first only before something destructive or far from its work (the maintainer's call,
  2026-11-30: agents must not refuse to coordinate); that the workspace Mastermind the user
  appointed may direct its work, where there is one; that the harness's
  own agent tools never reach this workspace's agents, and the `@agent:ID` convention. It sits
  right after chimaera's terminal and page rules and before the documents paragraph, so behind
  a plugin lead Claude Code's 4096-character window keeps it (`mcp::tests`). When to message
  (a finding another needs, a blocker, a heads-up, a question), when not (progress chatter,
  thanks), that a message can wake an idle agent at the user's cost, to try `read_agent`
  first, and that durable findings belong in the project's knowledge are in `message_agent`'s
  description, which Claude Code loads when the agent picks the tool. The UI names the calls in words — "Message to
  analyst", "Listed agents" — from the drivers' titles, which carry the target
  (`message_agent (chimaera) → s-…`, `chimaera.message_agent → s-…`).
- **Key behaviors.** Pre-allowed for workers (claude `permissions.allow`; codex and the ACP
  chats — Antigravity, Grok, Cursor — `mcp_auto_approve`, answered by their drivers at the
  prompt in each agent's live-captured frame shape, PROTOCOL.md Pass 45; the codex-terminal
  `approval_mode`), because the setting is the standing permission; an ask-first Mastermind's `message_agent` keeps its prompt. The names
  avoid Claude Code's own `ListAgents` / `SendMessage` (machine-wide, other Claude sessions):
  asked to "use list_agents", a live haiku loaded those instead, so the instructions also say
  the harness's own agent tools never reach this workspace's agents. Those tools stay the
  agent's — never denied, never intercepted; a mix-up fails harmlessly (no Claude session has
  a workspace agent's id), and only haiku ever made one live. Workspace-scoped:
  another workspace's agents are neither listed nor reachable. A message is ≤ 2 KB (bigger:
  write a file and send its path); 10 posts per session per minute (shared with plugins'
  Timeline appends).

## Referencing an agent in a message

- **What & when.** Name another agent of the workspace in what you write to an agent ("ask
  @analyst what it found"), and have the name mean exactly one session. The reference travels as
  `@agent:<session id>`, the id the agents' own tools address each other by, and reads as that
  agent's name wherever a person sees it. An agent may write the same tag in its reply ("I sent
  your message to @agent:s-…"); it is offered to agents, not required of them.
- **How it's used.** In a chat's composer, type `@agent` and pick from the workspace's other live
  agents (name, glyph, what each is doing), or drag an agent's tab or rail row onto the chat: the
  pane's **"@ reference in ⟨session⟩"** band lights, as for a file. The draft shows a chip,
  `@agent:“analyst”`, one unit like a linked terminal's. The sent message shows the agent's glyph
  and name; a click opens that agent where it is already open, else beside the chat. In an agent's
  reply, `@agent:<id>` and a bare session id of a workspace agent read as the same tag (an id put
  in backticks too; an id inside a longer code span stays as written).
- **Where it lives.** UI `chat/agentMentions.ts` (the grammar, `mentionedAgent`,
  `collapseAgentMentions`, the picker's `agentMatches`, and the reference source for prose,
  `agentTagTargets`), `chat/agentRoster.ts` (the leaf App fills: `mentionableAgents`,
  `setAgentOpener`), `Composer.svelte` (the picker), `UserText.svelte` (the sent chip),
  `shared/references.ts` (a target's `label` and `icon` make its chip a tag), `layout/dragStart.ts`
  + `App.svelte` (`agentRefTargetsFor`, `referenceAgentDrop`). Daemon `comms.rs`: one sentence in
  the instruction paragraph, the `to` / `agent` argument descriptions, and `mention_target`, which
  lets `message_agent` and `read_agent` take the mention as it was written.
- **Key behaviors.** Only an id is shortened to a chip; a name typed by hand (`@agent:analyst`)
  stays text for the receiving agent to resolve, and is never taken for an earlier pick. The chip
  is recognized by its text, so undo and paste bring it back whole; the send, a copy and the saved
  draft carry the id. An agent is never offered itself, and the band never lights on the dragged
  agent's own pane or on a shell. A reference grants nothing and links nothing: the tools are
  workspace-wide already. With the feature switched off the tag is still typed and shown; the
  agent just has no tools to act on it. No wire change.

## Send a thread's reply to its parent

- **What & when.** The user hands one reply of a thread to the agent it is a thread of
  ([agents.md](agents.md#threads--conversations-under-an-agent)), so the parent gets the result
  without the thread being asked to message it.
- **How it's used.** In a thread's chat, click the send-to-parent action on an agent reply (next
  to copy). It checks briefly when sent; a refusal shows as a transcript notice
  ([chat-mode.md](chat-mode.md#threads-in-the-chat)).
- **Where it lives.** `comms.rs` (`post_to_parent`, `TO_PARENT_KEEP`, `post_message` with
  `by_user`), `chat/AgentMessageMeta.svelte` (`onSendToParent`), `workspace/sessions.ts`
  (`sendToParent`). Wire: `POST /api/v1/sessions/{id}/to-parent {text}` (204; 409 with the reason).
- **Key behaviors.**
  - **An agent message from the thread.** The reply travels as any `message_agent` message does,
    from the thread to its parent: a running turn takes it at its next step, a terminal reads it
    from its inbox, and it is recorded on the Timeline.
  - **An idle chat wakes without asking.** Where the wake policy would hold the message (a wake
    request, a deferred wake or the inbox), an idle, live parent chat is started at once,
    with the reason that the user sent it: the click is the user's say-so. The bound Mastermind is not woken this way.
  - **Long replies are cut.** A reply longer than a message is cut, ending with
    "[cut here: read_agent ⟨thread id⟩ shows the whole reply]".
  - **Not said twice.** When the reply already waits for the parent as the thread's own
    report ([below](#a-proposed-threads-report)), the click hands that report over (an idle
    parent starts and reads it; a Claude parent mid-turn reads it at its next step) and posts
    no second message (`reports_reply`). A parent on another agent that is mid-turn has no
    carrier for the waiting report, so there the reply is sent as asked.
  - **Refused (409)** while threads or agent communication are switched off, and when the parent
    is not running. Empty text is 400.

## A proposed thread's report

- **What & when.** A thread the parent's agent proposed (`suggest_thread`, started from its
  card) is delegated work, so when one of its turns finishes the answer goes to the parent
  without anyone sending it. A thread the user started is theirs: nothing is reported, and
  **Send to parent** hands up the reply they mean.
- **How it's used.** Nothing to do: an idle parent is started with the report and carries
  on. Settings → Agents → **A suggested thread reports back by itself**
  (`agents.threads.reportsWake`, default on) switches that off; then, and with the wake
  setting on **Never**, the report waits: the parent's rail row shows a small return mark and
  its chat a plain line above the composer (the thread's name, "finished", the answer on one
  line, **Leave** · **Wake**). It asks nothing of the user, so it raises no attention mark and
  no chip in the focus strip. Wake reads everything waiting in one turn. With the wake setting
  on **Always** the report starts the parent whatever the switch says.
- **Where it lives.** `episodes.rs` (`record`: a chat turn that ended `finished`), `comms.rs`
  (`report_turn`, `send_turn_report`, `turn_is_final`, `turn_report`, `Sent::Report`,
  `Plan::Waiting`, `show_waiting`, `REASON_REPORT`), `agent_state.rs` (`Lineage.proposed`),
  `timeline.rs` (`Note.report`), `workspace/comms.svelte.ts` (`isReport`,
  `waitingReportFor`; `wakeAskFor` is what the session mark and the focus strip read, and
  it leaves a report out), `chat/WakeRequestBar.svelte`, the rail row in `App.svelte`.
- **Key behaviors.**
  - **What is sent.** One message from the thread: that it is an automatic report and needs no
    reply, what the thread was asked (one line), and its answer, cut at about 1200 bytes with
    "[cut here: read_agent ⟨thread id⟩ shows the whole reply]". It is a Timeline `note` with
    `report: true`.
  - **Only a real end.** Not reported: a turn that was interrupted or errored, one with no
    answer, a turn that ends while its background work still runs or with a wake the agent
    scheduled for itself (the turn that follows that work is reported), and a turn in which
    the thread already messaged its parent itself. Terminal threads report nothing: their
    turns have no answer text to send.
  - **It starts an idle parent.** A parent mid-turn reads it at its next step, as any message
    (no subagent is moved to the background for it). An idle chat parent is started with it:
    the delivered message says "a thread you proposed finished a turn". A report it had not
    read when its turn ended starts it then.
  - **Held, it waits.** With `agents.threads.reportsWake` off, or wakes on **Never**
    (`comms::report_goes`), it starts no turn. A Claude parent reads it with the user's next
    prompt (the hook carrier) or on Wake; a parent on another agent has no such carrier, so
    there it is read on Wake or when the agent calls `read_messages` (`suggest_thread`'s
    description says so). A setting that stops holding reports lets the waiting ones go.
  - **A loop is told.** A thread's reports to one parent count as one conversation
    (`report_key`): from the fourth that starts the parent since the user last stepped in,
    the delivered message asks the parent to wrap up unless there is something new to do. The
    warning a sender would get goes to the parent, because nobody sent a report.
  - **Shown quietly.** A held report is a wake request whose `reason` is `"report"`:
    one per parent (a newer report updates it), no notification, no card in the dashboard's
    Open section, no attention colour on the glyph. An ask from another agent for the same
    parent takes its place and is announced; a report never replaces an ask, and when that ask
    is dismissed (Leave) a report still unread gets its mark back (`show_unread_report`). A held
    report left unread when the parent's turn ends waits the same way.
  - **The pace still applies.** A report counts as one of the thread's 10 messages a minute
    (the user's own **Send to parent** does not, and is never refused for it);
    a refused one is dropped (the parent still reads the thread's last turn in
    `workspace_agents`).

## Delivery: how a message arrives

- **What & when.** A message is first a Timeline `note` whose `delivery` field is set (a
  plugin's own note has none and is never delivered); its seq is its id (`#12`). Then it takes
  the best carrier that does **not** start a turn.
- **How it's used.**
  - **Claude, chat or terminal:** the next hook that fires answers with it as
    `additionalContext` — at its next step (PostToolUse), with the user's next prompt
    (UserPromptSubmit); never at SessionStart, whose answer could time out after the
    message was settled read. A hook fired inside one of its subagents never carries it
    (it would be read there and never by the agent it was sent to). A chat session also journals an `agent_message` event so
    its transcript shows the message where the agent read it.
  - **Claude chat waiting on a subagent:** a turn blocked on a foreground subagent has no
    next step until it returns. With **Read agent messages while waiting on a subagent** on
    (`agents.communication.freeSubagents`, the default), chimaera first moves that subagent to
    the background (the CLI's Ctrl-B, `background_tasks`): the Agent call returns at once, the
    agent's own PostToolUse carries the message, and the subagent keeps working. The chat
    shows "subagent moved to the background to read a message from another agent; it keeps
    working". Off, the message is read when the subagent returns, and the sender is told so
    ("waiting on a subagent for 4 min (…); it reads this when that subagent returns"). The
    cost of on: it changes the flow of the user's turn, and the subagent's result then arrives
    in a separate turn (Claude Code's own task notification), billed, after the turn the user
    started has ended. It was off by default until 2026-12-05. A proposed thread's automatic
    report never moves a subagent. Broadcasts never move anyone's
    subagent.
  - **Codex chat, mid-turn:** `send_if_running` — steered into the running turn (a queued
    user message with `origin: "agent"`), read (`sent`) at its next step. While the agent
    waits on its spawned agents (`wait`), the steer ends that wait at once: it reads and
    answers, then waits again. One that misses its turn settles `dropped` at that turn's end
    (even while the user's own waiting input is held) and goes back to the inbox — its card
    reads "not delivered — still in this agent's inbox"; it never opens a turn.
  - **Antigravity chat on `agy acp`, mid-turn:** `send_if_running`, as for Codex — the message
    goes into the running turn and is read at its next step. agy refuses it while an approval
    or question is open; it then settles `dropped` and goes back to the inbox. Which chats
    steer comes from the driver's capabilities (`send_if_running`), not the agent's name.
  - **Grok chat, mid-turn:** `send_if_running` too, through Grok's `_x.ai/interject`. Grok's
    echo only says it queued the text; the message is read (`sent`) at the first model call that
    began after it, and Grok, not Chimaera, delivers one it took (after a Stop, with the next
    prompt). It is held back, and settles `dropped`, while an approval is open, and when Grok
    refuses it.
  - **Cursor and the deprecated standalone Antigravity server, mid-turn:** messages stay
    in the inbox. Unread direct messages meet the wake policy after the current turn; these
    agents take no input mid-turn.
  - **Codex terminals:** the inbox only — it sees messages when it calls
    `read_messages` (`workspace_agents` says so, and says how many wait).
  - **Antigravity, Grok and Cursor terminals:** automatic Chimaera MCP injection is not available
    in the verified CLIs. Use Chat for Chimaera messages; no global configuration is changed.
  - **An idle chat:** the wake policy decides (below).
- **Key behaviors.** What the agent reads: a header line
  `[message #12 from "loader refactor" (s-1a2b, claude) to you, re #10 — information … Reply
  with chimaera's message_agent tool (mcp__chimaera__message_agent — not SendMessage) to s-1a2b,
  reply_to 12.]`, then the body quoted (`> `) — the reply instruction names the exact tool
  because a live haiku otherwise answered with Claude Code's own `SendMessage`; the Mastermind's
  header says it is direction and its body is unquoted (a line posing as a header is
  escaped). Every delivery path claims its messages atomically (claude fires parallel hooks
  for parallel tool calls; a message is carried once). Up to 5 messages / 8 KB per hook
  answer; the rest wait. Read state persists per workspace (`<data>/workspace/<ws>/comms.json`,
  atomic rewrite) — a restart neither re-delivers nor loses one. Broadcasts reach every other
  agent's carrier and never wake anyone.
- **What the sender is told.** `message_agent` names what a working reader waits on and for
  how long, and when it will read the message; a message that reaches a waiting agent at once
  waits up to 8 s for the read and says whether it happened (a Codex reader in its `wait`, or
  a Claude reader with `freeSubagents` on: "Sent (#12) to builder — it was waiting on a
  subagent for 4 min (audit the loader); chimaera moved that subagent to the background (it
  keeps working); it has read it"). `workspace_agents` shows the same per agent
  ("working: running a command for 12 min (cargo test) · reads messages when its command
  ends"). The Timeline's delivery chip reads "reached it mid-wait" for those.

**While the reader's turn waits on something** (live, claude 2.1.300 and codex 0.162.1,
[PROTOCOL.md Pass 44](../../crates/chimaera-agent/protocol/passes.md#pass-44-2026-10-14--live-probes-claude-21300--codex-01621-reaching-an-agents-main-thread-while-it-waits-on-a-subagent-adopted)):

| Reader | Waiting on a subagent | Running a long command | The sender is told |
|---|---|---|---|
| Claude chat | read when the subagent returns; with `freeSubagents` on, read now: the subagent moves to the background and keeps working | read when the command ends | what it waits on, for how long, and when (or, freed, whether) it read it |
| Codex chat | read now: the steer ends the `wait`, the subagent keeps working | read when the command ends | the same |
| Claude terminal | read when the subagent returns: nothing can move a terminal's subagent | read when the command ends | "waiting on a subagent for N min (…); a terminal can't be interrupted, so it reads this when that subagent returns" |
| Antigravity chat (`agy acp`) | no subagent surface; read at its next step (a steer), unless an approval or question is open | read at its next step | "reads messages at its next step" |
| Grok chat | no subagent surface; read at its next model call (an interjection), unless an approval is open | read when the command ends | "reads messages at its next step" |
| Cursor chat, standalone Antigravity server | no subagent surface; nothing reaches a running ACP turn | read after the turn, by the wake policy | "it waits in its inbox (its current turn is still running; it is …) until that turn ends, when the user's wake setting decides whether it reads it then" |
| Codex terminal | inbox only (`read_messages`) | inbox only | "sees messages when it calls read_messages" |

Claude Code's own queued input (stdin messages, its cross-session peer messages, its task
notifications) is read only between main-thread steps, and its Send now (`priority: "now"`,
`interrupt {send_now}`) stops the subagent the turn waits on, so neither is used. A command
is not moved to the background: its result may be what the next step needs.

## Wakes and wake requests

- **What & when.** A message to an idle chat agent may start a turn — billed — only as
  Settings → Agents → **Agents may wake each other** says: **Ask me** (default: a wake
  request, every time), **Always** (it wakes on every message; a stored `auto`, the retired
  "Within limits", reads as Always), **Never** (it waits for the agent's next turn or the
  user's hand-over). One exception: an agent and its threads
  ([agents.md](agents.md#threads--conversations-under-an-agent)) are one piece of work, so a
  message inside such a group (thread to parent, parent to thread, thread to a sibling thread)
  wakes as under **Always** unless the setting is **Never** (`comms.rs` `policy_between`). A
  proposed thread's automatic report is not such a message: it waits
  ([above](#a-proposed-threads-report)).
- **How it's used.** A wake request shows where the user looks: a bar above the idle agent's
  own composer — the sender, the message on one line, **Leave** · **Wake** (`WakeRequestBar`)
  with a chevron beside it whose one entry, **Always wake**, wakes it "from now on"
  (`WAKE_ALWAYS`; it sets the policy to Always, which lets go of every waiting request, so the
  other waiting agents wake too)
  — an attention-colored glyph on its rail row, tab and focus-strip chip ("analyst sent a
  message — wake it?"), a "Message waiting" notification (`notifications.needsYou`; a click
  opens the agent), and a card in the dashboard's Open section ("analyst wants to wake reviewer:
  '…'", **Wake** / **Leave in inbox**). **Wake** delivers every unread message as one send
  (`POST /comms/wakes/{wid} {wake}`). A reply to a question the reader asked (`expect_reply`,
  then `reply_to` it) wakes the asker without asking — the question-and-answer that works
  without a blocking call. A chat that ends its turn with messages still unread meets the same
  policy then. The user can also hand an agent its inbox (`POST /comms/deliver`, the
  Mastermind panel's inbox chip) or one Timeline message (`POST /timeline/{seq}/deliver`); a
  prompt the user types carries waiting messages too (claude's UserPromptSubmit hook).
- **Key behaviors.** No count ever holds a wake back. What paces agents is the post window:
  each session sends at most 10 messages a minute (`take_post_slot`, shared with plugins'
  Timeline notes), and the 11th is refused with "too many messages this minute — batch them
  into one". Instead of a cap the sender is warned: chimaera counts the wakes in each
  conversation (a fresh message and the replies that join it), and from the 4th,
  `message_agent`'s answer adds "This conversation has woken an agent N times now: wrap it up
  unless you have something new to add." — the message is still delivered and still wakes. The
  count starts over when the user steps in: a prompt in one of the workspace's chats (the send
  at the socket) or Claude terminals (their UserPromptSubmit; a chat's own UserPromptSubmit
  also fires for a wake, so it doesn't count, and a Codex terminal's prompt never reaches the
  daemon), a Wake, or a hand-over. A wake
  starts with a line saying why ("[chimaera delivered this while you were idle: it answers a
  question you asked]"). Terminal agents are never woken, whatever the policy. Wake requests
  are one per reader (a notification only for a new one), at most 16 per workspace, and vanish
  once the reader has nothing unread.

## The Mastermind inside it

- **What & when.** The workspace Mastermind ([dashboard.md](dashboard.md#the-mastermind-panel))
  uses the same four tools; its extra tier is `workspace_status`, `list_changed_files`,
  `read_timeline`, `spawn_agent`, `spawn_terminal`, `interrupt_agent`.
- **Key behaviors.** Its `message_agent` carries direction (`origin: "mastermind"`, the
  Mastermind header): to a chat worker an ordinary send — Claude/Codex read it at their next
  step while working (with `freeSubagents` on, a Claude chat waiting on a foreground
  subagent has it moved to the background first, as for a peer's message), ACP workers queue it for the next turn, and an idle worker starts a turn —
  gated by the Mastermind's own ask-first/auto mode, not the wake policy; to a claude
  terminal the hook carrier. Messages to it (`to: "mastermind"`) wake an auto-mode Mastermind
  and wait in the panel's inbox in ask-first mode.
- **One switch.** All of the above holds only while `mastermind.enabled` is on (Settings →
  Agents → **kai, the workspace assistant**, daemon scope, default on since 2026-12-08; [assistant.md](assistant.md)). Every agent-facing use reads the binding
  through one predicate, `crates/chimaera-server/src/workspaces.rs` `agent_mastermind`, which
  answers "none" while the setting is off. What a worker sees then: the comms paragraph and the
  `workspace_agents` / `message_agent` descriptions do not name a Mastermind; `to: "mastermind"`
  is refused with `this workspace has no Mastermind: message an agent by its id, or
  "everyone"`; a bound Mastermind is not listed and is never delivered to or woken; the
  Mastermind tier's tools are unknown tools. A bound Mastermind is not running while the setting is
  off: it is not respawned at boot, switching the setting off stops a live one, and appointing
  one is refused (409, "turn it on in Settings first"). The binding,
  the routes and the wire fields stay, so switching it on restores the Mastermind: the dormant
  session respawns, and a switch landing during boot or a spawn still ends as the setting says
  ([dashboard.md](dashboard.md#the-mastermind-panel)). The Mastermind needs this feature on as
  well; its setting says so.

## The switch

- **What & when.** Settings → Agents → **Agents can see and message each other**
  (`agents.communication.enabled`, default on), **Agents may wake each other**
  (`agents.communication.wakes`: `never` · `ask` · `always`, default `ask`; a stored `auto`
  reads as `always`; a PUT that switches it to Always releases every waiting request,
  `comms::policy_changed`) and **Read agent
  messages while waiting on a subagent** (`agents.communication.freeSubagents`, default on;
  Claude chats — see Delivery).
- **Key behaviors.** Off: new sessions get none of the four tools, no paragraph and no
  Mastermind tier, and a codex terminal no MCP injection unless a plugin needs one — the
  worker view is byte-for-byte the one from before the feature
  (`crates/chimaera-server/src/tests/fixtures/agent_view/*_off.*`). Running sessions stop at
  once (calls refused with "Settings → Agents", no carriers, no wakes); their tools stay listed
  until they restart. An appointed Mastermind goes dormant — kept, its panel saying so — and
  appointing one is refused (409). Messages already sent stay on the Timeline and are carried
  when it comes back on.

**Verified live (2026-09-30, claude 2.1.284 + codex 0.157.1, billed):** a haiku chat, asked
in plain words, listed the workspace with `workspace_agents` and asked a codex chat a question
with `expect_reply`; the request showed in Needs you, **Wake** clicked in the UI woke codex,
its `reply_to` answer woke the claude chat with no second request; a message sent while the
claude chat ran a 75 s command reached it at its next step (the journaled `agent_message`
card) in the same turn; one sent while codex ran a 60 s command was steered (queued →
`sent`) and answered in that turn; an auto-mode claude Mastermind directed codex, whose report
woke it; the switch off in Settings refused a running agent's `message_agent` at once and
emptied its tool list to the base six, and the Mastermind panel showed its off banner.
Later the same day: asked in plain words, a sonnet chat and an opus chat each put a question
to the codex chat through `workspace_agents` / `read_agent` / `message_agent` and were woken
by its answers; two haiku chats in a counting relay under the then "Within limits" policy
(retired 2026-12-04) woke each other four times, the fifth asked the user, **Continue** gave
four more; a codex **terminal** read its inbox with `read_messages` when
prompted and answered with `message_agent`, pre-approved, which woke the asker; a codex chat,
asked in plain words, started a conversation itself (`workspace_agents` → `read_agent` →
`message_agent`) and read the haiku's answer, steered into its still-running turn.

**Verified live (2026-10-14, claude 2.1.300 + codex 0.162.1, billed, isolated daemon over
its HTTP/WS API):** a haiku chat asked a chat that was waiting on a 150 s foreground subagent
a yes/no question with `expect_reply`, 24 s into the subagent's run. Claude reader (moving
the subagent, as `freeSubagents` on does now — the runs predate the setting): read
0.2 s after the send (the subagent moved to the background), answered with `message_agent`
4.1 s later, which woke the asker; the subagent finished at 165 s with its own result
("PONG") and Claude Code relayed it in a turn of its own. Codex reader (gpt-5.6-sol, collab
`wait`): read 0.4 s after the send, answered 10.4 s later (codex auto-reviewed the
pre-approved call), waited again, and its subagent finished on schedule.
`message_agent` answered "… — it has read it" in both.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Referencing an agent in a message — why it exists
_Captured 2026-11-26 from the maintainer's messages while it was built. The questionnaire was not
run: how settled it is and what must not change are **pending**._

- **Problem it solves (verbatim):** "Also nice if one could reference other agents in chat (because
  Chimaera can do this natively) but like their id becomes translatable correctly in the UI to the
  chat (in some nice way, like the terminals) and that we can also drag and drop them when needed".
- **Agents too (verbatim):** "when agents also mention another agent they should link them in the
  same way (and the tag should show in their transcript too)", and: "they are not forced to do so
  but if they say like 'I sent your message to bla bla agent' they could use that".
- **Pending:** which parts are promises and which are free to change.

### Agent communication — why it exists
_Captured 2026-09-29/30 from the maintainer, in the design conversation that produced it._

- **Problem it solves.** Agent notes made no sense as a plugin: agents should be able to talk
  to each other over Chimaera's MCP, and every agent should be able to query which agents are
  running — "extend it to be better and have agents be able to talk to each other".
- **Deliberate calls (settled by the maintainer):** built in, not a plugin — the Agent notes
  plugin is deleted; **enabled by default**, and "it is important one can turn it off"; the
  **Mastermind is part of it**; waking an idle agent is a policy defaulting to **Ask me**
  (superseded 2026-10-15, below); peers reading each other's work (`read_agent`) — "yes most
  definitely".
- **Wakes default to Automatically (2026-10-15).** The default was **Ask me** until a peer's
  message sat unread in an idle chat while its wake request waited in the dashboard, out of
  sight: "IT should be auto by default I feel", and a request that does need the user "should
  come up there" — in the agent's own chat. The same day the hourly workspace cap (10 wakes an
  hour) gave way to a budget of about 20 agent wakes since the user last stepped in (a prompt
  to any agent in the workspace, or answering a wake request), asked once past it, with
  Continue refilling it — after the maintainer asked whether 10 an hour "really make[s] sense".
- **Ask me again, with Always one click away (2026-10-23, #344).** Agents still didn't seem
  to reach each other on their own, so the maintainer asked for four modes, "Never — do not
  ever, Ask — ask first (the continue), Always — just let it do this", with Within limits
  kept between them: **Ask me** is the default again ("I think it should be"), Always "should
  have no caps", and the first Wake or Continue offers Within limits or Always — "a very easy
  not too distracting option". Agents are told not to send thanks or acknowledgements, as a
  brief instruction not to spam each other (since 2026-11-30 in `message_agent`'s
  description).
- **No caps on agent messages (2026-12-04).** The maintainer: "There should be NO CAPS anymore
  on agent messages I feel, just some thing where we pace them slightly so that they can't send
  like 10msg a second or something (or some other smart caps)"; "I mean the caps I dont see the
  point ? if so the agent should be warned instead if it is capped"; "just so things dont get
  stuck for no reason (especially within sessions that have threads etc.)". So the per-pair
  gap, the per-conversation limit and the unattended budget are gone, and Within limits with
  them: the post window paces agents, and a conversation that keeps waking agents gets its
  sender a warning instead of a stop. Settings changed with it, alongside threads: "feel like
  settings need to work with these new stuff too and the threads".
- **How settled it is (intended vs provisional):** the calls above are the maintainer's.
  The mechanics — the carriers, the pace, the tool names, the header format — are how it
  works now.
- **Deliberately open / where it may go:** a per-workspace "off here" override (later, if
  someone needs it); visibility across workspaces (not in v1).
- **Do not change (or: open to change):** an agent keeps every tool its harness gave it —
  Chimaera never denies or hides Claude Code's own `ListAgents` / `SendMessage` in the agents
  it spawns, even to stop them being mistaken for the workspace's tools: "no we can absolutely
  not do that" (2026-09-30). Beyond that, pending — not asked.
