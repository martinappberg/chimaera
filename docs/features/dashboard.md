# The workspace dashboard

The landing surface of a workspace. It gathers what the workspace already records into five sections — **Open**, **Running**, **To do**, **Recent** and **Outputs** — and each section is absent when it has nothing to show. Every row routes into the live session, a file, the Timeline or Knowledge. The page shows work and never starts it. An empty workspace layout opens onto it; the rail's `dashboard` row reaches it any time. Design record: [docs/design/dashboard-redesign-plan.md](../design/dashboard-redesign-plan.md) (2026-11-29), which supersedes the page described in [agent-dashboard-plan.md](../design/agent-dashboard-plan.md) and §3 of [timeline-knowledge-plugins-plan.md](../design/timeline-knowledge-plugins-plan.md). The Mastermind's daemon side from those records is kept, off by default ([below](#the-mastermind-panel)).

**Where it lives (shared):** UI `web-ui/src/lib/dashboard/` ([map](../../web-ui/src/lib/dashboard/AGENTS.md)): `DashboardView.svelte` (the page), one component per section (`OpenSection.svelte`, `RunningSection.svelte`, `TodoSection.svelte`, `RecentSection.svelte`, `OutputsSection.svelte` + `OutputTile.svelte`), their pure logic with Vitest suites (`open.ts`, `running.ts`, `todo.ts`, `recent.ts`, `outputs.ts`), the shared list pieces (`ListBox.svelte`, `ListRow.svelte`, `StateDot.svelte`; the section label is `web-ui/src/lib/shared/ui/SectionLabel.svelte`), `AttentionCard.svelte`, `WakeRequestCard.svelte`, `PluginPanels.svelte`, `dash.ts` (`DashCtx`), and the Mastermind panel (`MastermindDock.svelte`, `MastermindPanel.svelte`, `mastermindPanelState.svelte.ts`). The open-item row and the reveal leaf come from chat: `web-ui/src/lib/chat/OpenItemRow.svelte`, `openItems.ts`, `chatReveal.ts`. The `dashboard` surface is in `web-ui/src/lib/layout/layout.ts` (`DashboardTab`, `openDashboard`, key `v:dashboard`) with its branches in `Pane.svelte`/`PaneTabs.svelte`; the landing switch and rail row are in `web-ui/src/App.svelte` (`pruneAndAutoOpen`, `openDashboardSurface`, `dashCtx`).

**What it reads:** the `/ws/events` roster (the session rows, including a chat row's `plan`, `goal`, `next_wake` and `open_items`), the git status store, the compute store, the comms store (`workspace/comms.svelte.ts`), the Timeline store (`workspace/timeline.svelte.ts`, including each episode's `evidence.outputs`), the Knowledge stores (`workspace/knowledge.ts`, `knowledge/store.ts`), the plugin store (`plugins/store.ts`) and settings. It holds one thing of its own: a bounded set of warm chat stores for the chats blocked on a permission, through `web-ui/src/lib/chat/chatPool.ts` (`acquireChat`/`releaseChat`, refcounted, at most `RICH_LANE_MAX = 8`). See [timeline-and-knowledge.md](timeline-and-knowledge.md), [agent-communication.md](agent-communication.md) and [plugins.md](plugins.md).

## Landing & entry points

- **What & when.** Opening a workspace whose layout is empty lands on the dashboard instead of the first session. A restored non-empty layout is never touched.
- **How it's used.** Automatic, by the setting `dashboard.landing` (default `auto`; `never` restores the old first-session behavior). Manual: the fixed `dashboard` rail row above the terminals section. (Mod+0 opened it until 2026-11-05; it is now the font/zoom reset, as in a browser.)
- **Key behaviors.** The tab is a singleton (re-opening focuses it). It serializes additively in the layout blob (`{v:"dashboard"}`); older builds skip it without resetting the layout. Before the first session snapshot it shows a skeleton ("connecting…"), never a false "everything died".
- **The blank state.** When nothing runs in the workspace, the surface shows no dashboard chrome: the brand mark, the workspace name, "Nothing running here yet.", `+ new agent` and `+ terminal`, the rail's recents ("pick up where you left off", at most 5) and the Quick Open hint. Since 2026-12-08 the blank state has no `+ mastermind` and a bound assistant does not count as something running ([assistant.md](assistant.md)); before that, with `mastermind.enabled` on, a quiet `+ mastermind` opened the window's Mastermind panel on its setup card, and a bound Mastermind counted as something running: the page shows, with a "No workers running yet." box holding the same two spawners.

## The page

- **Header.** The workspace name, the branch chip (a neutral mono chip: ahead/behind and the uncommitted count, opening source control; the live `gitStatus` store, epoch-driven, never polled) and a compute chip, the same neutral mono chip, when the daemon sees a scheduler (`computeStatus`: Slurm running/pending counts, or a live walltime countdown inside an allocation that ticks only while the pane and the document are visible; nothing renders otherwise).
- **Layout.** At 900 px or more of the page's own width (a container query), Open, Running, To do and Recent form a left column (flex-basis 460 px, at most 520 px; 720 px when Outputs is absent) and Outputs fills the right. Below that width, one column in that order.
- **Plugin panels.** Active plugins' `slot = "panel"` views render after the core sections, full width (`PluginPanels.svelte`; [plugins.md](plugins.md#workbench-plugins)). Nothing renders when no active plugin has one.
- **The last look.** A per-viewer baseline marks Recent rows and Outputs tiles newer than it with an accent dot. The baseline is the Timeline seq this browser had looked up to (localStorage through `lastSeen`/`markSeen` in `workspace/timeline.svelte.ts`). The page captures it each time it becomes visible and holds it while it stays visible, so the dots do not vanish under the reader. The stored mark follows the head only while the window is also focused. A stored seq above the daemon's head (data dir wiped) resets.

## Open

- **What & when.** Everything that waits on the user, and the items agents left open for them.
  Label: a hollow diamond, "Open", the count of every blocking row and item. Absent when empty.
- **How it's used.** One list (`OpenSection.svelte`), every collapsed row one line, 36 px tall:
  - **Blocking rows first**, one each. An `AttentionCard` for each live agent that
    `needsAttention` (`needs_permission`, `idle_prompt`, `errored`), in creation order. For a
    **chat** the pending permission is the real `PermissionCard` (the component the chat uses),
    answered in place over the session's own `/ws/chat/{id}` socket (`{type:"permission"}`):
    answering here is answering there. A send that finds the socket closed leaves the card
    answerable and says so. Structured questions keep their door into the chat. A **TUI** session
    says what is known ("needs permission — answer in the terminal") and offers the door.
  - **Wake requests** ([agent-communication.md](agent-communication.md#wakes-and-wake-requests))
    as `WakeRequestCard`s: "⟨from⟩ wants to wake ⟨to⟩" with the message on one clamped line,
    **Wake** (its chevron wakes it "from now on") and **Leave in inbox**; past a conversation's
    wake limit, "… have been going back and forth — let them continue?" with **Continue**. A
    refused answer stays as a card in the daemon's words with **Dismiss**. A proposed thread's
    report ([agent-communication.md](agent-communication.md#a-proposed-threads-report))
    asks nothing and is not listed, also while it is held and waits.
  - **One line per chat with open items** (`open.ts` `openChats`, through `chat/openItems.ts`
    `parseOpenItems`; every live chat of the workspace except the Mastermind), newest activity
    first: a chevron, the chat's name, its first question muted, the count in mono. With twelve
    items across five chats the section is five lines. A click unfolds the chat's items in place
    on a tinted ground, with a quiet **Reply to all** beside the line. Each item is a
    `chat/OpenItemRow.svelte` in body type: the question, then the pick led by a small
    "Recommended" tag, drawn like a reply tag (a faint accent tint). A click opens one item at a time: the reason and why cut at two
    lines, the other options by name, then quiet links: **Reply** · **more** · "asked at 5:46 PM"
    (· "changed at …"); **more** opens the chat at the block where the agent laid it all out. A link asks the chat to scroll
    to the "Left open for you" block that lists the item (`chat/chatReveal.ts`
    `requestChatReveal`) and opens the chat. The chat side is in
    [chat-mode.md](chat-mode.md#open-items).
  - **The knowledge plugin's asks** (`knowledge/overview.ts` `waitingOnYou`) as one more such
    line, named by the provider's source, only while a knowledge provider is active. Each ask
    opens its Knowledge entry.
- **The reply box.** An item's **Reply** or a chat's **Reply to all** opens a small reply box
  right under that chat's line (`chat/ReplyBox.svelte`, loaded on first use), with one tag per
  item and room for the user's words, as in the chat's composer. There is one box on the page;
  **Reply** on another item of the same chat adds its tag to it. Sending sends one message to that
  chat over its own socket, as the composer's Enter does; a refused send keeps the draft and says
  so. **continue in the chat** moves the draft, tags and all, into the chat's composer and opens
  the chat.
- **Key behaviors.** Every blocking row shows. More than six chat lines (`OPEN_GROUPS_MAX`) fold
  into "N more", which expands in place; a single extra line is never hidden behind "1 more".
  Which lines are unfolded lasts for the page's life only. Item rows key by session and id,
  because ids repeat across chats. Agent text is plain text.

## Running

- **What & when.** Who is working now, under the small label "In progress" (the task list's
  step-in-hand ring as its mark). Absent when nothing runs.
- **How it's used.** Live agent sessions, never the Mastermind, whoever did something latest first (`running.ts` `byActivity`): the agents working now (`isBusy`, or stopped within the last 20 s, `WORKING_GRACE_MS`, so a terminal agent whose output flickers keeps its row still; the section re-orders when that grace ends, one timer while the page is seen, `ActivityClock.graceEndAfter`) lead in the order they started, so a working row never moves under the pointer; then the rest, by the newest of the session's last Timeline entry (a turn's end, a message, a highlight; `lastTimelineActivity`), the moment this page saw it start or stop working (`ActivityClock`, a memo the section keeps while it is mounted, since a turn's episode lands a moment after the turn), and its start; creation order breaks ties. The roster carries no activity stamp of its own.
  - **Rows**, one per agent (`dashboard.cardDensity` `auto` or `compact`): the state dot, the name, what it is doing muted in the rest of the width (the phrase below: the step in progress while it works), the goal glyph, and, when the chat keeps a task list, `done/total` with a chevron. The row opens the chat; `done/total` is its own button (`aria-expanded`) that unfolds the chat's task list under the row on a tinted ground, in the Tasks card's marks (done, the step in progress with what the agent is doing beside it, to do; a list to assistive tech, each step's status in visually hidden words), from the row's `plan.steps` (`planStepRows`; the first 16 steps, "N more" past them; an older daemon's row falls back to `cardSteps`). Any chat unfolds, working or idle; which rows are unfolded lasts while the page is open. An idle chat with nothing to say is one quiet line (the name in regular weight). Only agents with no phrase (idle or finished) fold: every agent with something to say always shows, idle ones fill the places left up to ten (`ROWS_MAX`), the most recent first, and the rest fold into one row, "N more idle" (`running.ts` `foldRunning`, `foldLabel`), never a single agent behind it.
  - **Cards** only with `dashboard.cardDensity: "comfortable"`, in the same order. A card is a header (the state dot from the rail's `dotState`, the name — bold while unread — and `done/total` from the row's `plan`), the goal line when the chat has one (`GoalGlyph`, the objective, `goalStatusWord`), then a mini task list drawn with the Tasks card's marks (`running.ts` `cardSteps`): "N done", the step in progress with what the agent is doing beside it when that says more than the step, the next step (`plan.next`), and "N more". Without a plan, the phrase stands on its own line. A footer reads "N files changed · branch" (`cardFooter`); the branch shows beside changed files, or alone when it differs from the workspace's checkout. A chat with nothing to say is one line. A card also carries the same-file notice ([session-history.md](session-history.md#two-sessions-one-file)).
  - Then running Slurm jobs (name in mono, time left) and one quiet terminals line ("2 terminals · 1 running a command").
- **Key behaviors.** The phrase (`runningPhrase`) comes from the rail's vocabulary, never a state of its own: "needs permission", "waiting on you", "agent error", "rate limited", "wakes in 4m · ⟨reason⟩" ([loops-and-goals.md](loops-and-goals.md#rail-dashboard-and-notifications)), "no output for a while" for a stalled claim, else while the session works the plan's step in progress, then its `now_line` or `status_detail`. A chat that is simply idle or finished has no phrase; the hollow dot says so. Unread uses the shared rules (`workspace/unread.svelte.ts`; [notifications.md](notifications.md)).

## To do

- **What & when.** The project-wide to-dos the knowledge plugin reads, only while a knowledge provider is active and has open to-dos.
- **How it's used.** The provider's word for to-dos, "from ⟨source⟩", a "knowledge" link, then three rows (`todo.ts` `TODO_MAX` over `openWork`): the status as written in a `Badge`, the title, the qualified id in mono. A row opens its entry in Knowledge; "N more" opens Knowledge.
- **Key behaviors.** The badge's tone comes only from the provider's own status words. Core has no task list of its own.

## Recent

- **What & when.** What finished lately: the newest four Timeline groups (`recent.ts` `recentRows` over `groupTimeline`, `RECENT_MAX`). Groups of the same kind, outcome and headline fold into one row with a count (a daemon restart gives every resumed chat the same pick-up prompt); bad news never folds into good.
- **How it's used.** One line each: a red dot for bad news (the Timeline model's `bad`), else the task list's done mark; the headline; a short age; an accent dot past the last look. A row opens its live session, else the Timeline.
- **Key behaviors.** Absent when the Timeline route is missing or has no rows. The "new" dot keeps its slot when off, so nothing shifts.

## Outputs

- **What & when.** The results agents put in front of the user, as a grid of up to nine tiles
  (`outputs.ts` `OUTPUTS_GRID_MAX`): the files a turn's answer embedded inline, with their captions
  (`evidence.shown` on each Timeline episode; [timeline-and-knowledge.md](timeline-and-knowledge.md#the-timeline)),
  whenever a file under the workspace root was written (a figure a command made, or one from an
  earlier turn; one reached only through the chat's folder outside the root must have been written
  that turn) — still only a viewable file under the workspace or the chat's folder, outside hidden
  folders and `node_modules`, confirmed on disk (an embed no edit tool wrote waits for that check),
  and the one an agent may highlight (`highlight_result`, below). A file a turn merely wrote or
  edited (`evidence.outputs` without being shown) is not a tile: a chat that edits the project's
  docs or code puts nothing here. Nobody has to choose a tile.
- **Highlighting a result.** Every session but the bound Mastermind has the chimaera tool
  `highlight_result {path, caption}` (pre-allowed, like `notify`). Its description is worded as permission ("When a result is worth
  the user's attention — a key figure or finding — you may put it on the workspace dashboard"),
  and no instruction paragraph mentions it, so no agent is steered into making outputs. The daemon
  checks the file as an output is checked (`episodes.rs` `place_highlight`, off the reactor within
  5 s): a file a person views (a figure, report, PDF, table, notebook or document), whose real path
  is under the workspace root or the chat's folder, outside hidden folders and `node_modules`; the
  caption is one line of at most 120 characters that says more than the file name. It appends a
  Timeline entry of kind `highlight` (`highlight: {path, caption}`, the caption also as its
  `title`), at most six per chat an hour; a repeat of the workspace's newest highlight appends
  nothing and tells the agent only that nothing changed (a removal is per browser, so a repeat never
  brings back a highlight the user removed). Nothing else is stored: the grid resolves the path when it draws and drops a missing
  file. Recent leaves highlights to this grid; the Timeline shows each as a ★ line.
- **How it's used.** The newest highlight first, then kept tiles, then the rest newest first, each
  path once (`deriveOutputs`); a path kept before this rule still shows as kept. A tile is a preview
  (`EmbedCard` with `compact`, `thumbnail` and no chrome) flush with the card's top and sides at
  one 4:3 shape, then a caption. A click opens the file in a pane (`ctrl.openFileFrom`). **Keep**
  and **Remove** sit on a backing at the preview's top-right, shown on hover or focus by
  `visibility` (always on touch). Until the file resolves, the preview is a quiet skeleton in the
  card's tone.
- **The headline tile.** One tile leads (`pickHeadline`, placed first by `arrangeOutputs`): the
  newest highlight still on the grid, whatever its kind; else the newest picture an agent embedded
  in its answer; else the picture kept most recently. It spans two by two when the grid has three
  columns; every other tile keeps one size and its order. Without one every tile is the same size.
  A highlight the user removed stays out of the lead even when a later turn shows the file again;
  a newer highlight is new information, and removing the lead lets the next highlight still on the
  grid lead. Like every tile, it comes from the Timeline the page holds: the newest 100 entries when
  the page loads, plus everything since, so a highlight older than that leads no more after a
  reload.
- **Captions.** A tile the agent embedded with a caption takes that caption as its title
  (semibold; larger on the headline), over a muted line with the path in the file face, the
  producing chat and the age. Otherwise the title is the file name, over the chat and the age. The
  line also carries the new dot and a pin when kept.
- **Previews by kind.** A picture is contained, flush and centred on a white ground in either
  theme (a dark ground put dark bars around a white plot). A PDF shows its first page at the
  tile's width from its top (`PdfBody`'s `thumbnail` mode). A table fills the tile with no
  caption. Markdown, code and notebooks are laid out at twice the tile's width and drawn at half
  scale. Clipped document previews end in a short fade; a PDF page and an HTML report are paper
  and fade into white.
- **HTML tiles.** In the browser an HTML page shows as a scaled thumbnail of the whole page. In
  the native app no live view is mounted for a tile (a native view lies over the card, where CSS
  can neither scale it nor make it inert): the tile shows that page's still from another card in
  this window, scaled (`liveViews.anyStill`), else the file's icon.
- **Key behaviors.** The grid's columns are `repeat(auto-fill, minmax(160px, 1fr))`. A path is
  stored workspace-relative when the file is under the root and absolute otherwise (a chat in a
  worktree outside the root; [what counts](timeline-and-knowledge.md#the-timeline)); the tile keys
  on it as stored and opens, resolves and checks the absolute form (`workspace/timeline.svelte.ts`
  `evidencePath`). Each path is resolved (`shared/embed/embed.ts` `resolveFile`, asked again on a
  disk change) and left out when missing. Keep and Remove are per browser profile and per
  workspace in localStorage (`chimaera.dashboard.outputs.<wsId>`, each list at most 50, every
  access wrapped). A kept path stays after its episode rotates out of the Timeline window. Remove
  hides the version that was showing; a newer episode or highlight that shows the path again brings
  it back.
  Nothing is stored on the daemon, so nothing can go stale against the files.

## The Mastermind panel

> **Superseded 2026-12-08.** The Mastermind session is now the [workspace assistant](assistant.md): `mastermind.enabled` defaults **on**, its surface is kai (a χ in the rail footer, a floating card, an attached side pane), and its role is an assistant's. The panel, the dock, the corner icon and the blank state's `+ mastermind` described below are unmounted (their code is kept); ⌘J (Ctrl+J on Windows and Linux) and Quick Open summon the assistant instead. The binding, the routes, the wire fields, the MCP tier, the roster filters and the switched-off behaviour below still hold. The rest of this section describes the panel as it was.

- **Off by default.** The Mastermind is retired, not deleted: the daemon setting `mastermind.enabled` (Settings → Agents → **Mastermind**, default off) gates it. The binding on the workspace, the `PUT`/`DELETE /api/v1/workspaces/{id}/mastermind` routes (`crates/chimaera-server/src/api/workspaces.rs`), the `mastermind` fields on the workspace and session wire and the roster filters stay unchanged either way, so turning it on restores it whole.
  - **Off, in the UI** (`App.svelte`): no panel mounts (even one a window remembered open), the pane bar draws no Mastermind icon, the ⌘J (Ctrl+J) chord passes through, Quick Open has no "Mastermind" entry, the blank state has no `+ mastermind`, and the dashboard gets no Mastermind. Settings hides the `keys.mastermind` row (`settings/gates.ts` `settingRowHidden`). The roster surfaces still filter out a bound Mastermind session.
  - **Off, in the daemon** (`crates/chimaera-server/src/workspaces.rs` `mastermind_enabled`, `agent_mastermind`): agents see no Mastermind. The Mastermind MCP tier does not exist (its tools answer as unknown tools), the instructions and the comms tool descriptions do not name it, `"mastermind"` is not an addressee, and a bound Mastermind is never listed, delivered to or woken ([agent-communication.md](agent-communication.md#the-mastermind-inside-it)). The Mastermind also needs agent communication (the setting's note says so). A bound Mastermind is not respawned at boot: the ledger keeps its entry dormant with its journal (`crates/chimaera-server/src/ledger.rs` `park`, `dormant_ids`). Switching the setting off stops a live bound Mastermind the same way, without moving it to Recents or unbinding it; switching it on respawns every dormant one that is still bound, and an entry leaves the dormant list only once its session is back (`ledger::mastermind_switched`, from both a settings PUT and a hand-edit). Switches run one at a time, each on the setting as it reads then, and a boot restore's respawn of a bound Mastermind takes the same turn; after any such respawn the setting is read again and the session parked if it went off, so a quick off/on/off, or a switch during boot or during a spawn, ends in the state the setting asks for. Appointing is refused while off: `PUT /workspaces/{id}/mastermind` answers 409 ("turn it on in Settings first"); `DELETE` still works. A dormant record goes when its binding goes — a `DELETE`, the workspace's removal, or (with the setting on) a `PUT` once its successor is confirmed bound; a `PUT` whose spawn fails rolls back to the old binding and keeps the record — so it never comes back at a later boot as an ordinary chat (`forget_unbound_dormant`).
  - **On:** everything below.
- **What & when.** The one home of the workspace's privileged agent (plan §7: exactly one per workspace, it delegates rather than does): a right-hand panel of the **window**, on every view — a file, a chat, a terminal, the dashboard — never one per pane (`MastermindPanel.svelte` hosting `MastermindDock.svelte`, mounted beside the stage in `App.svelte`, lazy-loaded on first open). Until one exists the panel shows a **setup card** — brand mark, plain-English help (sees every session, answers questions, delegates work; never does the work itself; bills as your own account), the agent choice, the ask-first/auto mode choice, and Start.
- **How it's used.** Start `PUT`s `/workspaces/{id}/mastermind {agent, mode, theme}`; the
  daemon creates the chat session AND binds it in one step and the panel swaps to the
  identity header (mark · "Mastermind" · agent chip · the clickable `acts:` gate badge)
  over an **embedded `ChatView`** — the same component the panes use, on the same chat
  pool, so permission prompts of an ask-mode Mastermind render inline in its own chat
  (never in the dashboard's Open section). A failed chat remains in the dock with its startup
  diagnostic and a reset action while its errored session is available. The header's
  `acts:` badge (and its `⋯` menu) switches
  the gate with an inline confirm — a mode change is a re-PUT that restarts the session;
  neither agent re-reads its gating after spawn — and the menu's "retire" (inline confirm
  → `DELETE`) unbinds and ends the session. For a chat Mastermind a **prompt row** sits
  above the embedded chat, questions only: **Brief me** always — one turn with a canned
  prompt and a fixed answer shape (*Needs you · Done · Problems · Next*, sessions cited by
  name, reading `read_timeline` + `workspace_status` first); **one question about the
  focused tab** ("How's <session> doing?", "What happened in <terminal>?", "What changed in
  <file>?", "What's happening in <folder>/?", "Review <session>'s changes" — the prompt
  carries the session id or path); **What's next?**; the inbox chip ("N new messages from
  agents") whenever workers' messages to the Mastermind are unread (its cursor is per
  browser, localStorage — handing them over quotes up to 20, oldest first, in the prompt, and
  marks them seen only once the send left); and, while the
  transcript is empty, "Anything conflicting?" plus a quiet "Use mycelium for Knowledge →"
  line when that plugin isn't active. Each is one user click sending one prompt over the
  session's own socket, disabled while the Mastermind is busy or disconnected; a failed send
  surfaces as a notice, never a queue. A sent prompt follows the reply to the bottom, like a
  typed send (`chat/composerBus.ts` `followToBottom`).
- **Key behaviors.**
  - **The act gate (ask first vs auto) is its own badge — `acts:`** — deliberately named
    for what it gates (the Mastermind's OWN workspace acts), not to be confused with the
    embedded agent's native permission-mode picker in the chat header. Ask-first raises
    the agent's own permission prompt on an act (reads never ask); auto acts without
    asking, every act audited. The gating rides the agent's native harness, set at spawn.
  - **The two-mode caveat (claude, ask mode).** The ask-first gate works by NOT
    pre-allowing acts — which only bites while claude's own permission mode actually
    asks. If the user flips claude's native mode to auto/bypass (its header picker or
    shift+tab), the panel says so in a warn line rather than wearing an `acts: ask first`
    badge that's silently moot. Codex has no such caveat — its gate is the driver
    answering elicitations, which no native mode bypasses.
  - **Claude or codex.** Both enforce the mode through their own harness: claude via
    the generated settings' pre-allows; codex via the driver answering its MCP
    tool-call elicitations from the recorded mode (its app-server elicits every MCP
    call regardless of approval-mode config — live-probed, PROTOCOL.md Pass 19 — so
    the pre-allow answers at the prompt). Both gates generate from the one shared
    read-tool list, so ask-mode semantics are identical: reads silent, acts prompt.
    A mode switch keeps the bound agent. PUT errors (the 409 missing-binary conflict
    included) surface inline in the server's own words.
  - **Reactive, except for messages it allows**: no briefing prompt on setup, no timer, no
    event-nudged sends. It speaks when the user types or clicks one of the prompt-row
    buttons — or, in **auto** mode, when a worker's message wakes it (never while the
    wake policy is Never).
  - **Senses & memory** (the Mastermind MCP tier, `crates/chimaera-server/src/mcp.rs`):
    beyond the roster digest, `workspace_status` carries each terminal's last few commands
    with exit codes (redacted heads, never output), the cached Slurm snapshot (never a cold
    `squeue`), what the environment prelude *loads* (module/conda/source lines only — never
    exported values), what each open window shows (the additive `surfaces` key the client sends on
    its view-state PUT — identities only, `web-ui/src/lib/layout/surfaces.ts`), and the
    active plugins. `read_timeline` is its memory
    ([timeline-and-knowledge.md](timeline-and-knowledge.md#the-timeline)); both are reads,
    pre-allowed in ask mode via the shared `MASTERMIND_READ_TOOLS` list. Terminal output is
    read with `read_agent` (`read_terminal` reaches only terminals linked to it).
  - **The observer, not the observed**: session rows flagged `mastermind: true` are
    filtered out of the rail, the dashboard's sections, the chord map, quick-open, the home-screen
    rollups, and the recents-adjacent surfaces. The panel is where it renders.
  - **Getting to it — never pushy.** It never opens on its own. The ways in: the
    Mastermind mark in the tab bar of the pane touching the window's **top-right corner**
    (exactly one per window, only while a Mastermind is bound — no Mastermind, no icon),
    **⌘J** (`keys.mastermind`, rebindable; also opens the setup card), Quick Open's
    "Mastermind", and the blank state's `+ mastermind`. The dashboard has no Mastermind pill. The icon's
    only signal is a dot when the Mastermind waits on a permission or finished a reply
    while the panel was closed (the per-window unread mark, which a Mastermind earns like
    any agent and which clears whenever the panel is open in a visible window).
  - **Open / closed and size.** Open/closed is remembered per window (sessionStorage —
    survives a reload of that window, never shared with another); the width (300–640 px,
    default 380) per browser profile, drag-resized from the panel's left edge (double-click
    resets). It docks beside the stage as a sibling of the pane cards; when that would
    leave the panes under ~560 px it floats over the stage's right edge instead.
  - **Part of agent communication.** The Mastermind is the coordinator inside
    [agent communication](agent-communication.md#the-mastermind-inside-it): workers reach it
    with `message_agent {to: "mastermind"}`; its own `message_agent` carries direction. A
    message to it lands on the Timeline; while it works it reads it at its next step; idle in
    **ask-first** mode it waits in the panel's inbox (the chip is the comms store's unread count;
    its click hands everything over, `POST /comms/deliver`); in **auto** mode it wakes it
    ("[chimaera delivered this while you were idle: the user lets the Mastermind act on its
    own]"). With agent communication **off** the panel shows "Agent
    communication is off" with **Open Settings**, the binding is kept, its tools refuse, and
    the setup card is disabled with that reason.
  - **Honest gone-state**: a binding whose session is missing/dead says "the Mastermind
    session is gone — set it up again" with a reset (DELETE, then the setup card) —
    never a ghost chat.

## Key constraints

- **Each section is absent when it has nothing.** No heading, placeholder or prompt to set something up.
- **Shows work, never starts it.** The only turns the dashboard causes are the user's own Allow / Deny / Wake / Continue clicks. Nothing on the dashboard or the Mastermind panel starts an agent turn on its own (Brief me, the suggestion chips and the inbox chip are each one click, one turn).
- **Status must be honest** (design spine): Running derives from the same `agent_state`/`dotState` vocabulary as the rail (`running.ts` reuses `scheduledWake` and `isBusy`), and a dot never shows confident green from a liveness-only signal. A to-do's status and a goal's status show as written.
- **Composes, never owns, state.** The sections read the client stores; a daemon without the Timeline or Knowledge route leaves those sections out rather than showing a spinner. The stores refetch off their `/ws/events` epoch nudges (`timeline`, `comms`) and stay quiet while hidden; the minute clock for ages ticks only while the page is visible.
- **Bounded.** Open shows every blocking row and one line per chat, six lines before "N more"; Running ten rows (only idle agents fold), each task list its first 16 steps; To do three; Recent four; Outputs nine. The warm chat stores are capped at `RICH_LANE_MAX` and released on unmount (`releaseChat`, never `disposeChat`).
- **Hover never shifts layout.** Outputs' Keep/Remove swap by `visibility`; an open item's row and a Running row are one line tall, hover or not.

## How to extend it

- A new section: add its component and a pure `*.ts` with a Vitest suite beside the others, render it in `DashboardView.svelte` in the left column, and keep it absent when empty. Follow the [dashboard map](../../web-ui/src/lib/dashboard/AGENTS.md).
- A plugin's own panel: declare a `slot = "panel"` view ([plugins.md](plugins.md#workbench-plugins)); core needs no change.

## Acceptance checks

- `npm --prefix web-ui run check` and `npm --prefix web-ui run test` (the section suites `open.test.ts`, `running.test.ts`, `todo.test.ts`, `recent.test.ts`, `outputs.test.ts`; `chat/openItems.test.ts`; `settings/gates.test.ts`; `net/wireFixtures.test.ts` for the row and episode fields, including `plan.steps`).
- `cargo test -p chimaera-server` for `evidence.outputs` (`episodes.rs` tests), `highlight_result` (`tests/mcp.rs` `highlight_result_names_one_checked_file_on_the_timeline`: the refusals, a symlink and a `../` out of the workspace, the Mastermind) and the Mastermind switch (`tests/mastermind.rs`); `cargo test -p chimaera-agent` for `plan.steps` (`PlanBrief`).
- Live, with **verify-app**: an empty workspace lands on the blank state; a chat that asks a permission shows in Open and is answered there; a chat that calls `open_items` shows one line in Open that unfolds to its items, a reply from the reply box reaches the chat, and the links open the chat at the item's block; a turn that embeds a figure in its answer adds an Outputs tile and one that only writes or edits files adds none; `highlight_result` makes its file the lead tile; Running lists working chats first, then by their latest turn, and a row's `done/total` unfolds its task list; Keep and Remove survive a reload; `mastermind.enabled` off hides every Mastermind entry point, on brings a bound one back.

**Verified live (2026-11-30, a throwaway daemon and stand-in Claude chats, nothing billed):** a git repo with tracked `README.md` and `docs/*.md`; eight chats that edited seven tracked docs, wrote an untracked `report.md`, edited `src/model.py`, wrote `plot.png` and embedded it with a caption then called `highlight_result` on it, embedded `figs/loss.png` later, and kept plans in different states (two still working). The origin/main build tiled all eleven files (the docs, the report, both plots); this build tiles only `plot.png` (the 2×2 lead, its caption as the title, though the loss plot is newer) and `figs/loss.png`. Removing the lead put the loss plot in the lead. Running listed the two working chats first, then the idle ones by their latest turn (not their creation order); a new turn in the oldest chat moved it up while the page stayed open; `done/total` unfolded a working chat's and an idle chat's task lists, also from the keyboard (`aria-expanded` true); a row's box was the same with and without hover. The Timeline showed the highlight as a ★ line; Recent left it out. Light and dark.

**Verified live (2026-11-29, a throwaway daemon and stand-in agents, nothing billed):** the blank state, a three-chat day and a seventeen-chat day in light and dark, down to a 420 px pane with no horizontal scroll; Allow and Deny on a real permission request answered from the Open section (the turn continued and wrote its file; denied wrote none); Keep, Remove, a removed file returning after a later turn rewrote it and a deleted file dropping out; To do rows and asks from Mycelium 0.2.1 installed from the locked build; two columns at 900 px; the Mastermind's entry points gone with the setting off and back with it on, a bound Mastermind not respawned across four restarts while off, stopped when switched off while live and restored when switched on. The page was then polished against the approved sketch on realistic demo workspaces (three chats, twelve chats, a new project) and re-shot in light and dark after a daemon restart that restored every chat's task list, goal and open items.

**Verified live (2026-11-29, the same run):** `open_items` through a chat's MCP endpoint: a first call, a reworded item ("Updated · …" for that item only), an identical call (nothing journaled), `[]`, and every refusal (a sixth item, a missing field, over-long text, a duplicate id, line breaks and control characters, a terminal session, the setting off); no tool row for the stand-in claude's own `mcp__chimaera__open_items` calls; the folded card, one row open at a time, rows 26 px with and without hover; "raised" and "updated" links landing on their lines, also from the dashboard into a long chat that was not open yet; Reply quoting the question; after a daemon restart with a real resume the card and the roster kept the same items and stamps and a reworded item drew exactly one "Updated" line; a fork and a fresh conversation started with none; a symlink out of the workspace and files under `.venv` and `node_modules` stayed out of an episode's outputs. Not exercised live: Slurm job rows (no scheduler on the test machine), the native app's HTML tile, and real agent CLIs calling the tool (covered by the smoke suite). That run exercised the first build, which marked items with transcript lines ("Left open · …", "Updated · …") and showed every item as its own Open row; the turn-end block and one line per chat replaced them.

The notes below are history: they verified the surface this page described before the 2026-11-29 rebuild (the attention lane, the roster cards, the Mastermind end to end).

**Verified live (2026-07-15):** empty-workspace landing + blank state; spawn terminal +
claude chat from the dashboard; the attention lane rendering a real Write permission and
answering it inline (file created); provenance/now-line/ctx meter on the hero card;
changed-files attribution (`claude` vs `you`); evidence link opening the session Changes
view beside the dashboard; container-query collapse.

**Verified live (2026-07-16, billed real-agent runs):** the v0.2 feed on a real claude
TUI (hook state transitions, `now_line` per tool, statusline `usage` — ctx meter +
footer cost on the hooks-tier card — `subagents[]` around a real Task fan-out, and the
full `stalled` lifecycle via a SIGSTOP-frozen process flipping true at ~3 min and
clearing on resume); the Mastermind end to end — setup card → ask-mode session whose
generated settings pre-allow exactly the read tools → `workspace_status`/`read_session`
answered with zero prompts → `spawn_agent` + `message_agent` each raising claude's
native permission card inline in the dock → the attributed `[from the workspace
Mastermind]` hand-off kicking off a worker whose own Write permission landed in the
attention lane and was answered there (docstring on disk); daemon restart resurrecting
the binding, the mode, and the pre-allow; the `⋯` mode switch to auto (re-PUT, whole
`mcp__chimaera` pre-allow) acting with no prompt + the `tracing` audit line; codex chat
carrying the injected MCP URL, listing and calling `chimaera.list_terminals` with its
approval answered from chimaera (post-fix — see PROTOCOL.md Pass 18); blank-state
`+ mastermind`; hidden-from-roster across rail/roster/home rollups; light + dark.

**Verified live (2026-07-16, codex-as-Mastermind, billed):** the setup card appointing
a **codex** Mastermind through the UI; ask mode — `workspace_status` running with zero
prompts (three separate turns) while `spawn_terminal` raised the native permission card
inline in the dock and ran on Allow (terminal in the roster); auto mode — both tools
unprompted, `tracing` audit lines for each act; the role prompt via
`-c developer_instructions` ("I'm the workspace Mastermind, overseeing and delegating
work"); a daemon restart resurrecting the codex Mastermind with binding, mode, and
driver pre-approval intact; retire → setup card → re-appoint through the card. The
gating mechanism (driver-answered elicitations) exists because codex's app-server
elicits every MCP tool call regardless of approval-mode config — five live probes,
recorded in PROTOCOL.md Pass 19. `chat-smoke` after the driver change: 16/16 (one
claude-side flake passed alone).

**Not exercised live yet:** the compute chip against a real Slurm scheduler (it reuses
`ComputeStrip`'s exact parsing; needs a pass on a real cluster).

---

## Intent

Captured from the maintainer's design review (2026-07-15) — the full record is the
decisions block + §10 of [docs/design/agent-dashboard-plan.md](../design/agent-dashboard-plan.md).

- **Core bet (this page's reason to exist):** the dashboard is one leg of docs/design/README.md's
  founding moat ("attention-aware multi-agent dashboard") — an *attention router into live
  sessions*, never a monitor that replaces them, and never a second IDE. The wedge is the
  attention lane: answering an agent's ask, workspace-wide, surviving laptop-close.
- **Landing:** on for everyone with an off switch; when nothing is running, *nothing
  dashboard-shaped shows* — just the launcher-style blank state.
- **Honest asymmetry is intentional:** cross-vendor status differs by tier (protocol /
  hooks / output-only) and the card must say so rather than fake parity.
- **The Mastermind (v1 shipped 2026-07-16):** exactly one user-picked privileged agent
  per workspace, living only on the dashboard dock, may direct workers (message / spawn /
  interrupt); nobody commands sideways. Its act tools are gated by an ask-first/auto mode
  routed through the agent's own permission harness (its prompts render in its embedded
  chat). Reactive-only in v1 (maintainer, 2026-07-16): nothing triggers a turn but the
  user typing — `suggest` and worker-side `ask_mastermind` moved to v1.x (fire-and-forget
  queueing would trigger unprompted billed turns). No Mastermind → the dock is the setup
  card.
- **Deliberately deferred:** memory indexing (files-as-links first), chat-card cost
  (TUI cards carry it from the statusline heartbeat; the chat wire doesn't yet), codex
  TUI telemetry (consent-gated by codex itself — pitched as a dashboard card),
  kanban-style managed columns (never — derived states only).

### The re-centred dashboard (Since you left · Where things stand · Now · Brief me) — why it exists
_Captured 2026-09-25 (from the maintainer, via capture-feature-intent)._

- **Problem it solves:** all four of the maintainer's triggers — the Mastermind was "sometimes superfluous, not really always doing anything" and the dashboard "doesn't say much and feels redundant"; Chimaera should know what is going on in each project — fully mycelium-compatible with good UI on top, yet still working a little without it; agents across vendors (claude ↔ codex, even subagents) should be able to talk to each other; and attaching mycelium should be quick and plugin-like, generic enough for LaTeX and other harnesses later.
- **How settled it is (intended vs provisional):** only the *why* is settled. Which sections exist, their order, the one-line Now and the Brief me shape are how it works for now.
- **Deliberately open / where it may go:** all left open for later, not ruled out: a Browse/marketplace for skills and plugins; more workbench plugins (LaTeX, built by another agent; the specified-but-unbuilt views/settings/commands contribution points); a Chimaera-side knowledge store (today, without mycelium, Knowledge shows guidance files and Claude memory only); and agents directing each other beyond informational notes (subagents addressable).
- **Do not change (or: open to change):** open to change — an addition to the core, not a core bet. Offered four candidates to freeze (nothing changes for agents unless a plugin is on; Chimaera never curates knowledge; notes never start a turn; hook trust is never silent), the maintainer answered "all can change". They are how it was built today, not locked contracts.

### The rebuilt dashboard, open items and the retired Mastermind — why they exist
_Captured 2026-11-29 from the maintainer during the design session (his own words, quoted). Design record: [docs/design/dashboard-redesign-plan.md](../design/dashboard-redesign-plan.md)._

- **Problem it solves:** the dashboard was "abundantly missing and out of place + poorly designed"; "one doesn't really work with stuff like that anymore".
- **The bar:** it "needs to be SUPER DUPER SUPER DUPER UI / UX friendly, like not cluttered, not unclear"; open items "CANNOT swamp the UI / UX in anyway".
- **Goals and lists:** the goal is "what someone is working towards? and how far that is", but "we also don't want like a total Kanban that is out of sync"; "nothing should be contingent on that"; "We dont want people to HAVE to put in a goal when they start a project"; on several goals at once: "WITHOUT too many moving parts". His summary of the result: "So it essentially just a combination of the task_lists?"
- **Agents keep it current:** "the user should not have to do stuff like that"; "it should just be part of the Chimaera MCP directly, not too much stuff of like 'ask and allow' etc. please, but opt out should be Okay".
- **Open items:** "they have like open items that need to be settled (or decisions)"; "what is really important there is traceability, like one should be able to go back to where that open item was mentioned (in the actual chat transcript)"; agents "explain that poorly the why and the how so that needs to be included in open decisions"; "the recommendation is really good, and it should say why it recommends it too"; no settle buttons: "this is not a control board in that sense I feel. We don't want too many moving parts!"; and agents must not get anxious about them: "we don't want them to go crazy being like 'oh something is open! not sure what to do' at LEAST not more than what is already in regular chat. So try to occam's razor this ... the task list is for instance a really good example of what works well".
- **Not starting work from the dashboard:** "Maybe we hold off with starting things here for now and LATER in another PR we would have like 'suggested tasks / nested session chats' but should then come as a separate feature".
- **The Mastermind:** "we should retire the mastermind because I am certain nobody uses that"; "mastermind should be retired but actually doesnt need to be deleted ! I have plans later for mastermind being the entrypoint for when you want to consolidate many projects into the PRO workflow and have like a mobile app".
- **How settled it is:** Not captured.

### Outputs that agents chose to show, and In progress by latest activity — why (2026-11-30)
_The maintainer's own words on a screenshot of the first build, whose Outputs grid was full of the docs one chat had edited. Design record: decision 7 and "The page" in [docs/design/dashboard-redesign-plan.md](../design/dashboard-redesign-plan.md)._

- **Outputs:** "what are all these files? they just put a bunch of .md files up there that really make no sense? that needs much better calibration? Why show those." Then: "Dashboard files was supposed to be a suggestion to put something interesting, like an interesting result for the project or something?? not all, it should be a suggestion for agents to put I guess?"
- **Highlighting:** agents "should also be allowed to like highlight something big that is cool maybe? as a suggestion. Like we don't want to steer too much and like force outputs … like a dashboard needs to be something you want to see."
- **In progress:** "one probably wants to be able to expand the todo in progress of current chats, and just have 'idle' ones that you can expand. So it sorts after whoever did something latest if that makes sense."
- **How settled it is:** Not captured.
