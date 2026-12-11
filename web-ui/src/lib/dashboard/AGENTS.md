# web-ui/src/lib/dashboard — the workspace dashboard

Orientation for coding agents. The workspace-first landing surface (the
feature page: [docs/features/dashboard.md](../../../../docs/features/dashboard.md);
the design record: [docs/design/dashboard-redesign-plan.md](../../../../docs/design/dashboard-redesign-plan.md),
which supersedes [agent-dashboard-plan.md](../../../../docs/design/agent-dashboard-plan.md) for the page).
Parent map: repo-root [AGENTS.md](../../../../AGENTS.md).

## File map

| File | What it owns |
|---|---|
| `DashboardView.svelte` | The page: the header (workspace name · the branch chip with ahead/behind + uncommitted count, opening source control · the Slurm compute chip), then five sections each **absent when empty** — Open, Running, To do, Recent in a left column (flex-basis 460px, max 520px; 720px when Outputs is absent) and Outputs filling the right at 900px+ of its own width (container query), one column below that — then `PluginPanels`. Also the skeleton, the blank state (nothing running: brand mark, spawners — `+ mastermind` only with `mastermind.enabled` — and recents; a bound Mastermind counts as running only while enabled), the viewer's last-look baseline (`lastSeen`/`markSeen`, captured each time it becomes visible), the minute clock for ages, and the bounded warm chat stores (`RICH_LANE_MAX`) for answering permissions in place. |
| `OpenSection.svelte` | **Open** (hollow diamond, "Open", the count of every item and blocking row) in one `ListBox`, every collapsed row 36px on one gutter (it sets `--dash-row-*` for its `ListRow`s and `--open-row-height` for `OpenItemRow`; the blocking cards' `flat` padding matches): blocking rows first, one each — `AttentionCard`s (`flat`) for live agents that `needsAttention` (Allow/Deny in place), then `WakeRequestCard`s and their failures — then ONE line per chat with open items (`open.ts` `openChats`, newest activity first: chevron, the name, its first question muted, the count in mono), unfolding in place to its `chat/OpenItemRow`s on a tinted ground (under `openRowGroup()`, one expanded at a time; links call `chat/chatReveal.ts` then open the chat) with a quiet **Reply to all**; the knowledge plugin's asks are one more such line named by the provider's source (`waitingOnYou`, each opening its entry). More than six groups fold behind "N more" in place. An item's Reply or a group's Reply to all opens `chat/ReplyBox.svelte` right under that chat's group — one box on the page; Reply on another item of the same chat adds its tag (`addReplyTag`, the same box, the list grows); `onContinue` opens the chat. Unfolded groups live for the page's life only. |
| `RunningSection.svelte` | **Running**, under the small label "In progress" (the task list's step-in-hand ring as its mark): live agents, whoever did something latest first (`running.ts` `byActivity`: the working ones in the order they started — a stop counts as working for `WORKING_GRACE_MS`, 20 s, so a hook-less TUI's flickering output never moves its row; one timer, gated on the page being seen, re-derives the order when that grace ends (`graceEndAfter`) — then the rest, each by the newest of its last Timeline entry, the start or stop this page saw — `ActivityClock`, a memo observed inside the derivation — and its start; creation order breaks ties). One row each (`dashboard.cardDensity` `auto`/`compact`): two buttons on one 36px line — the row (dot, name, the phrase muted in the rest of the width, the goal glyph) opens the chat; `done/total` + chevron (`aria-expanded`) unfolds the chat's task list under it on a tinted ground in the Tasks card's marks (`role="list"`, each step's status in `sr-only` words), from the row's `plan.steps` (`planStepRows`, "N more" past the first 16; an older daemon falls back to `cardSteps`), unfolded rows a `SvelteSet` for the page's life. An idle chat with nothing to say is one quiet line. Only idle agents fold, past ten rows ("7 more idle", `foldRunning`), so anyone with a phrase always shows. Cards only with `"comfortable"`, in the same order: the NoGoal sketch's card each — dot, the name semibold (bolder while unread), `done/total` in mono; the goal line (`GoalGlyph`, objective, `goalStatusWord`); a mini task list (`cardSteps`: "N done", the step in progress with what it is doing beside it, the next step from `plan.next`, "N more"), or the state phrase on its own line; a mono footer when true (`cardFooter`); `SameFileNotice`. Running Slurm jobs (name in mono, time left) and one quiet terminals line. |
| `TodoSection.svelte` | **To do**, only while a knowledge provider is active with open to-dos: the provider's word for to-dos, "from <source>", a "knowledge" link; three rows (`todo.ts` over `openWork`) with the status as written in a `Badge` toned only by the provider's status words and the qualified id in mono; "N more" opens Knowledge. |
| `RecentSection.svelte` | **Recent**: the newest four lines (`recent.ts` `recentRows` over `groupTimeline`; groups of the same kind, outcome and headline fold into one with a muted "· 3 chats" that opens the Timeline — a restart's identical pick-up prompts never crowd out the news; bad never folds into good) — a red dot for `bad`, else the task list's done mark; the headline; a short age; an accent dot past the baseline. Opens the live session, else the Timeline. Leaves `highlight` entries to Outputs. Absent when the Timeline route is missing or empty. |
| `OutputsSection.svelte` + `OutputTile.svelte` | **Outputs**: tiles from `outputs.ts` — only what agents put in front of the user: files an answer embedded (`evidence.shown`), a `highlight` entry's file (`highlight_result`), and what this viewer kept; an embedded file under the workspace root shows whenever it was written (the daemon skips the freshness check for such embeds, once it has stat'ed them); a file a turn merely wrote or edited is not a tile (the maintainer, 2026-11-30: "a suggestion … to put something interesting … not all") — each path resolved (`shared/embed/embed.ts` `resolveFile`, re-asked fresh on a disk change) and left out when missing; `repeat(auto-fill, minmax(160px, 1fr))`. The headline (`pickHeadline`: the newest highlight still on the grid, whatever its kind; else the newest picture an agent showed; else the picture kept last) goes first (`arrangeOutputs`) and spans 2×2 when there are three columns; every other tile keeps one size and its order. A tile the agent showed with a caption takes it as its title (semibold; `--text-md` on the headline) over a muted line with the path in the file face, the chat and the age. A tile is a media card: the preview flush with its top and sides at 4:3 (the lead tile's fills its two rows), `EmbedCard` (`compact`, `thumbnail`, `chrome={false}`) restyled flush — pictures flush, contained and centred on a white ground in either theme, a PDF page as wide as the tile from its top (`PdfBody` `thumbnail`), tables clipped without their caption, markdown/code/notebooks laid out at 2× and drawn at 0.5, HTML as `HtmlBody`'s thumbnail (scaled frame; in the app a still or the file icon, never a live view); clipped documents fade at the bottom (paper kinds into white); a quiet skeleton while resolving. Then the caption (file name, one muted line: chat · age, new dot, pin). The preview is one click target with no pointer input to the viewer; Keep/Remove over its corner on an opaque backing, shown by `visibility` (always on touch). A click opens the file in a pane (`ctrl.openFileFrom`). |
| `ListBox.svelte`, `ListRow.svelte`, `StateDot.svelte` | The page's list box (hairline-separated rows), its one-line row (36px by default; lead · text · mono tail; a button when it opens something), and the rail's state dot (`dotState`, drawn with `shared/ui/Dot.svelte`). The small section label is `shared/ui/SectionLabel.svelte`, shared with plugin screens. |
| `open.ts`, `running.ts`, `todo.ts`, `recent.ts`, `outputs.ts` | The sections' pure logic, each with a Vitest suite: the open items grouped per chat, the fold rule and the reply box's tags; Outputs' headline and order; who runs and in what order (`byActivity`), cards vs rows, the unfolded task list (`planStepRows`), the honest phrase, jobs and terminals; to-do rows and status tone; Recent headlines and ages; Outputs derivation, keep/remove and their per-workspace storage (`chimaera.dashboard.outputs.<wsId>` → `{keep: string[], remove: {path, at}[]}`, each ≤50, every access wrapped; a removal hides the path until an entry newer than `at` shows it again, and keeps its highlight out of the lead until a newer highlight). |
| `PluginPanels.svelte` | Active plugins' `slot = "panel"` views (the 0.2 platform), after core's sections, full width: the view's title and the plugin's name as the heading, the screen in a card (`plugins/ui/PluginScreen.svelte`). Nothing when no active plugin has one. |
| `MastermindDock.svelte` | **Unmounted since 2026-12-08** (kept, not deleted: the session's surface is `lib/assistant/`, see [assistant.md](../../../../docs/features/assistant.md)). The Mastermind's content, hosted by `MastermindPanel`: setup card (agent + ask/auto), embedded `ChatView` on the chat pool, the clickable `acts:` gate badge, **Brief me** + the one question about the focused tab (`context`, from App) + **What's next?** + the empty-transcript "Anything conflicting?" + the inbox chip — the comms store's unread count for the Mastermind's session; a click hands them over (`comms.deliver`, one message, one turn; a refusal shows in the daemon's words), the quiet "Use mycelium" line, the native-permission-mode caveat line, close (expand only when a host passes `onToggleExpand`), mode-switch/retire, the honest gone/degraded states. The Mastermind is part of agent communication: with `agents.communication.enabled` off, a calm "Agent communication is off" strip with **Open Settings** (`onOpenSettings`, App → Settings at that row) replaces the prompt row, a bound Mastermind's transcript stays readable (dormant, not retired), and the setup card's controls are disabled with that reason. The header reflows against its own width (container query) so no control is pushed off the edge. |
| `MastermindPanel.svelte` | **Unmounted since 2026-12-08** (kept). The window's ONE right-hand Mastermind panel (mounted beside the stage in `App.svelte`, lazy-loaded on first open so `ChatView` stays out of the entry bundle): a sibling card of the panes, left-edge resize, docked or — on a narrow window — floating over the stage. |
| `mastermindPanelState.svelte.ts` | Its runes state: open/closed per window (sessionStorage), width per profile (localStorage), and what the corner icon in `PaneTabs` needs (`available`, `cornerPaneId` = `layout.topRightPane`, `attention`). Also the one overlay rule for kai's side pane (`panelOverlays`, `STAGE_MIN`) and the width of a drag in flight (`dragWidth`), which `AssistantPanel` and `App.svelte` both read so the pane and the Windows title row agree on who holds the corner. Mutated only through its functions. |
| `AttentionCard.svelte` | One blocking row of Open: the session, and a chat's real `PermissionCard` answered in place; questions keep their door into the chat. `flat` drops its own box inside the list. |
| `WakeRequestCard.svelte` | A wake request in Open (`flat` inside the list) (the "Ask me" wake policy): "⟨from⟩ wants to wake ⟨to⟩" with vendor marks (the sender's from the request's `from_agent` when the roster doesn't know it), the message as one clamped plain-text line, **Wake** (split with a "from now on" chevron, as the bar has) / **Leave in inbox** (the same request shows in the idle agent's chat as `chat/WakeRequestBar.svelte`). The daemon drops a request whatever the answer, so a refused one (`comms.wakeFailures`) stays as this card with the daemon's words and **Dismiss**. A thread's waiting report (`isReport`) asks nothing and gets no card here: `OpenSection` leaves it out of the list and the count. |
| `dash.ts` | `relPath` and the `DashCtx` type (incl. the openers for the Timeline / Knowledge singletons). |

## Invariants / gotchas

- A bound Mastermind with an errored chat row shows its journaled diagnostic and reset
  action in `MastermindDock`. Prompt shortcuts require a live session.

- **Each section is absent when it has nothing** — no heading, placeholder or
  prompt to set something up. The page shows work and never starts it: the only
  turns it causes are the user's own Allow/Deny/Wake clicks.
- **Status must be honest.** Running derives from the same `agent_state`/`dotState`
  vocabulary as the rail (`running.ts` reuses `scheduledWake`, `isBusy`); a dot
  never renders confident green from a liveness-only signal. A to-do's status and
  a goal's status are shown as the agent wrote them; tone only from the
  provider's own status words.
- **Sections read stores, not props** beyond the roster: Timeline, Knowledge,
  plugins, comms, compute and settings come from their stores.
- **Keys are ours.** Open-item rows key by session + id (ids repeat
  across chats), asks by position, Outputs by path, Timeline groups by their
  `key`; a duplicate `{#each}` key freezes the window.
- **Hover never shifts layout.** Outputs' Keep/Remove swap by `visibility`
  over the tile's corner; the Recent "new" dot keeps its slot when off; a
  Running row is 36px with or without hover (only its ground tints).
- **Outputs show what agents chose to show.** Never tile a file because a
  turn wrote it; `highlight_result`'s own description is the only place an
  agent hears of the dashboard's lead — never add it to the instructions
  (the maintainer: "we don't want to steer too much and like force outputs").
- **The Mastermind is the observer, not the observed**: every roster surface
  filters through `isMastermind()` (workspace/sessions.ts) — never re-type the
  predicate inline.
- **Warm chat detail rides the shared chat pool** (`chat/chatPool.ts`), which
  refcounts holds — acquire/release in pairs, and keep the lane acquisition
  bounded (`RICH_LANE_MAX`).
- `visible` into `MastermindDock`/`ChatView` means what it means for a pane tab
  ("this surface is showing"): an open panel passes `true`. Never feed it document
  visibility — `ChatView` freezes a `visible: false` transcript, so a panel opened
  in a background window rendered empty (found live).
- **Only user-clicked turns.** Nothing in this folder starts a Mastermind
  turn on its own — no timer, no reaction to state. "Brief me" and the
  suggestion chips each send ONE canned prompt on the user's click, over
  `acquireChat(id).socket` (the composer's own path); `send` returning
  `false` surfaces as a store notice — never a client queue. The inbox chip
  and a wake request's **Wake** are the user's click on a daemon route
  (`comms.deliver` / `comms.wake`), never a client-built prompt.
- **The last look is per viewer, not daemon state.** It marks Recent rows and
  Outputs tiles newer than it with an accent dot. The baseline is the
  seq this browser had looked up to (localStorage, `workspace/timeline.svelte.ts`
  `lastSeen`/`markSeen`), captured when the dashboard becomes visible and
  held while it stays visible; a stored seq above the daemon's head (data
  dir wiped) resets.
- **Outputs keep/remove are per browser profile**, like the last look: nothing
  is stored on the daemon, so nothing can go stale against the files.
- **Timeline / Knowledge / plugin status / comms are stores, not props**
  (`workspace/timeline.svelte.ts`, `workspace/knowledge.ts`,
  `plugins/store.ts`, `workspace/comms.svelte.ts`): activated with the
  workspace in App.svelte, refetched off their `/ws/events` epoch nudges
  (`timeline`, `comms`), quiet while hidden. Comms also refetches after the
  events socket reconnects (a restarted daemon renumbers its epochs).
