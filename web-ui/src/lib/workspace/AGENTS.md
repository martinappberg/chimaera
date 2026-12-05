# web-ui/src/lib/workspace — workbench domain surfaces and stores

Orientation for coding agents. This area owns the workbench's domain data and the surfaces that show it: sessions and workspaces, the files tree, git, the agent launcher and agent setup, Home, clusters and compute, Timeline, Knowledge, session history, agent communication, notices, and updates. Each store mirrors daemon state; the daemon stays the authority. It does not own the pane layout (`layout/`), file views (`previews/`), chat (`chat/`), or the dashboard's composition (`dashboard/`). Parent map: repo-root [AGENTS.md](../../../../AGENTS.md). Rules: [.claude/rules/web-ui.md](../../../../.claude/rules/web-ui.md). Feature page: [workbench](../../../../docs/features/workbench.md).

## File map

**Entry points.** `sessions.ts` (workspace and session types, roster predicates, `/sessions` and `/workspaces` calls) and `HomeScreen.svelte` (the local Home: hosts and workspaces). App activates the stores below with the workspace.

| Family | Files |
|---|---|
| Sessions | `sessions.ts` (a chat row's `plan` `{done, total, current?, next?}` and raw `open_items`, read only through `chat/openItems.ts` `parseOpenItems`; an agent row's `origin`, `parent` and `rank`; `AgentSpawn.context` asks the daemon to open a thread with where its parent's conversation stands, sent only with `parent`; the thread calls `moveSession`, `sendToParent`, `closeThreadSuggestion`), `sessionRoster.ts` (pure half of App's `applySessions`: kill tombstones, first-known `created_at` rail order, agent-set change), `sessionCycle.ts` (next agent/terminal chord), `recentSessions.ts` (grace for a new tab before its create lands), `recents.svelte.ts` (rail Recents: fetch, fit, expand, archive + Undo, reopen; `top` is the list, `under(r)` the ended threads kept with a row, `drawn` the rows as drawn (the full list nests each row's ended threads under it, the short list counts them), `archiveRows` several rows under one Undo, used by "Archive all" on the list and on an agent's "N earlier"), `threads.ts` (pure: `groupAgents` puts each live agent's threads, running and ended, under it by `origin`/`parent`; `railOrder` (placed rows by `rank`, then start order); `moveInRail` (the daemon's `agents::move_session`, ahead of its answer; change the two together); `railSpotAt` (where a drag over the rail's agent rows would land; a row drawn as a head that lands at head level sends no `parent`, the daemon's "keep it", so a reorder never erases a thread link the rail is not drawing); `splitRecents`; `foldMark`) + `stripChips.ts` (pure: the focus strip's chips — only agents with news, `waiting` over `unread` over `working`, an agent's chip speaking for its threads and opening the session that carries the news; terminals get none) + `threads.svelte.ts` (`ThreadFolds`: which groups are folded, per workspace in localStorage), `worktreeNotice.svelte.ts` (the rail's kept-worktree notice + open a worktree in a new window), `unread.svelte.ts`, `agentLinks.ts` (linked terminals; also the shared browser panes: `putBrowserLink`, `deleteBrowserLink` (`keepalive`, so a closing window's unlink still lands), `listBrowserLinks`, and the `LinkCtrl` browser methods), `linkChips.ts` + `LinkChips.svelte` (one session's links as pills: linked terminals, shared browser panes, a terminal's way back to its agent) and `ChangesChip.svelte` (the changed-files count that opens the review), both drawn in a chat's header or a terminal view's tab bar, `sameFile.svelte.ts` + `SameFileNotice.svelte`, `SessionsView.svelte` (all past sessions), `SessionChangesView.svelte` + `SessionEdits.svelte` |
| Files | `FileTree.svelte` (rail FILES, lazy; ⌘/Ctrl-click, ⌘/Ctrl+Enter, a middle click or "Open Beside" call `onOpenBeside`), `fsEvents.ts` (in-app fs-mutation bus: `fsEpoch`, `lastFsMutation`), `diskWatch.ts` (daemon disk-change monitor), `fileClipboard.svelte.ts`, `fileTransfer.ts`, `QuickOpen.svelte` |
| Git | `git.ts` (status/diff client + stores), `gitDeco.ts` (one status decoration everywhere), `gitFormat.ts`, `GitView.svelte` (Source Control panel), `GitRepoSection.svelte`, `GitDetailView.svelte` (`gitx` tab), `GitHistoryList.svelte`, `CommitRow.svelte` |
| Agents | `launcher.ts` (catalog, resumables, saved default) + `Launcher.svelte` (App loads it with a dynamic import once the window is idle, or at the popover's first open), `launcherState.svelte.ts` (the rail's new-agent split button + popover state; starts go back through App's spawn), `agentSetup.ts` + `AgentSetupDialog.svelte` (managed install/update), `agentSignIn.ts` + `AgentSignInCard.svelte`, `operations.ts` (shared operation phases and request helper) |
| Home and hosts | `HomeScreen.svelte`, `homeGroups.ts` (pure: workspaces → active/idle, hosts → up/down), `HomeNavigation.svelte` (the rail; its footer holds the daemon version stamp Home passes in, and the GitHub and bug-report links), `HomeActions.svelte` (row menu), `FolderPicker.svelte`, `RemoteSettingsDialog.svelte`, `ReauthOverlay.svelte` (blocking re-auth), `AskpassModal.svelte` + `askpassScope.ts` (in-app SSH prompts) |
| Clusters and compute | `cluster.ts` (pure words and launch spec), `clusterRow.ts` (the home row's subset), `clusterStore.svelte.ts`, `ClusterPage.svelte`, `ClusterStartSheet.svelte`, `ClusterFolderPicker.svelte`, `ClusterSettingDialog.svelte`, `JobClusterHome.svelte`, `JobWindowNotices.svelte`, `compute.ts` (`/api/v1/compute` store), `ComputeBanner.svelte`, `ComputeStrip.svelte` |
| Timeline, Knowledge, history | `timeline.svelte.ts` (also an episode's `evidence.outputs`, kept to strings and `OUTPUTS_MAX` = 12, a `highlight` entry's `{path, caption}` parsed as `evidence.shown` is, and `evidencePath`: a workspace-relative evidence path made absolute, an absolute one kept as is) + `timelineModel.ts` (pure), `TimelineView.svelte`, `TimelineRow.svelte` (shared row anatomy; a `highlight` is a ★ line opening its file, the caption plain text), `knowledge.ts`, `history.ts` (history, edits, activity, CSV) |
| Comms, notices, updates | `comms.svelte.ts` (agent communication; a wake request with `reason` `"report"` is a proposed thread's report waiting for its idle parent: `isReport`, `waitingReportFor`, never an attention glyph or an amber strip chip, which read `wakeAskFor`), `WakeSplitButton.svelte` (a wake request's Wake/Continue + its "from now on" chevron, shared by the chat's wake bar and the Needs-you card), `notices.ts` (browser notifications), `update.svelte.ts` + `UpdateToast.svelte`, `TelemetryNotice.svelte` (the one-time active-install notice for local Home; renders only while the shell says it is pending; "See what's sent" opens Settings at `telemetry`), `WindowNameCard.svelte` (a workspace window's name while macOS Mission Control is open; App passes `shown` from `onMissionControl`) |

Tests: `*.test.ts` beside the modules.

## State owners

| State | Owner | Who mutates |
|---|---|---|
| Git status, repos, worktrees (readable stores) | `git.ts` | Its private writables, through its exported functions. |
| Timeline entries (`timelineStore`, runes class) | `timeline.svelte.ts` | The class methods. |
| Comms state (`commsStore`) | `comms.svelte.ts` | The class methods. |
| Knowledge (readable stores) | `knowledge.ts` | Its exported functions. |
| Compute snapshot (`computeStatus`) | `compute.ts` | The module's fetch loop. |
| Agent catalog (`agentCatalog`) | `launcher.ts` | The module (read-only `subscribe` export). |
| `updateState` (`$state`) | `update.svelte.ts` | The module's functions. |
| `fsEpoch`, `lastFsMutation`, `pendingDelete` | `fsEvents.ts` | Any surface that creates, renames, or deletes; App reads `lastFsMutation` to fix open tabs. |
| Unread marks, `sameFile`, `clusterOverviews`, file clipboard | Their `*.svelte.ts` modules | Their exported functions. |
| Rail Recents, thread folds, kept-worktree notice, launcher popover + catalog copy (`RecentsRail`, `ThreadFolds`, `KeptWorktreeNotice`, `LauncherState`) | `recents.svelte.ts`, `threads.svelte.ts`, `worktreeNotice.svelte.ts`, `launcherState.svelte.ts` | Their class methods. App constructs one each and calls their `track*` methods at the original effect positions; the session roster and `layout` stay App's (spawns go through App's `spawnSession`). |
| Tombstones, first-known `created_at`, previous agent set (`SessionRoster`) | `sessionRoster.ts` | `applySessions`, `tombstone` and the tombstone expiry in App. |

## Invariants / gotchas

- **Daemon paths may have a drive or UNC root** (a Windows daemon sends `C:/x`). Path logic goes through `shared/paths.ts`; the folder picker shows **This PC** above a drive root (`fs/dirs?path=/` lists the drives there) and checks names against Windows rules under a drive root. Cluster paths stay POSIX.
- **Git, Timeline, and Knowledge are pulled, never pushed.** `/ws/events` carries only a small epoch nudge. Each store mirrors only the active workspace (`git.ts`, `timeline.svelte.ts`, `knowledge.ts` headers).
- **Store modules own their `visibilitychange` listener** when the return needs an immediate refetch (`compute.ts`, `comms.svelte.ts`, `timeline.svelte.ts`, `knowledge.ts`). See the rule bullet on recurring work.
- **Compute asks at most once a minute.** That is the scheduler-politeness floor (`compute.ts` header).
- **Use `branchLabel()` from `sessions.ts`** for branch names, detached `Commit <hash>` and unborn `No commits yet` across git surfaces. A missing Git context renders no chip.
- **Group agents with `groupAgents()` from `threads.ts`.** A thread names its parent by `origin`, which a reopened conversation keeps and its session id does not; a surface that matches `parent` against session ids loses every thread of a reopened parent. One level only: a deeper chain is flattened, a cycle is separate rows ([agents feature](../../../../docs/features/agents.md#threads--conversations-under-an-agent)).
- **Use `isMastermind()` from `sessions.ts`.** Do not re-type the predicate inline ([dashboard map](../dashboard/AGENTS.md)).
- **Unread is per window and in memory.** A reload forgets it on purpose (`unread.svelte.ts` header).
- **The dashboard's last look is per viewer.** The last-seen seq lives in localStorage, and every access is wrapped (`timeline.svelte.ts` header).
- **Cluster words are cluster, job, workspace, chats** — never server, session, or allocation (`cluster.ts` header).
- **A remote window takes only its own host's SSH prompts.** Null scope is the local fallback (`askpassScope.ts`).
- **A sign-in card never reports the attempt that was already finished when it opened.** The daemon keeps an agent's last sign-in result until the next attempt; `agentSignIn.ts` `historyAttempt` / `attemptShown` / `attemptLanded` make that one history (read as a new card's success, it closed a chat's `/login` card before any login started) while a sign-in finished elsewhere since still counts.
- **Pending agent setup survives a reload.** `agentSetup.ts` stores the operation id before the POST and clears it only after the result shows ([settings map](../settings/AGENTS.md)).
- **A deleted or vanished tree row hands focus on, never to `<body>`.** `FileTree` moves focus from a focused row that a re-list drops to the same path, a renamed row's new path, the row now in its place, or the tree. A delete asked from a row also re-checks once the confirm dialog closes, because the disk monitor can re-list before the delete call returns. It only acts when focus was on one of this tree's rows and is now nowhere, and never from an `inert` tree. Its context-menu picks rely on `ContextMenuHost` giving focus back to the right-clicked row before a pick runs, so the dialog records the row as its opener ([ui-contracts §2–3](../../../../docs/agent-guides/ui-contracts.md#2-buttons-dialogs-popovers-menus-tabs-selection-destructive-actions)).
- **`fsEvents` and `diskWatch` are separate signals.** One in-repo change can refresh twice; both re-lists are idempotent (`fsEvents.ts` header). Neither is ever published from inside an `$effect`: App closes tabs and panes in its subscribers to `lastFsMutation` and `lastDiskChange`, and a close from inside a flush blanks the window ([layout map](../layout/AGENTS.md), "Never close a tab or pane from an `$effect`").

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/workspace
```

Drive store and surface changes live in the isolated preview (**verify-app**).

## Neighbours

[layout](../layout/AGENTS.md) · [previews](../previews/AGENTS.md) · [net](../net/AGENTS.md) · [shared](../shared/AGENTS.md) · [dashboard](../dashboard/AGENTS.md) · [chat](../chat/AGENTS.md) · [settings](../settings/AGENTS.md) · [knowledge](../knowledge/AGENTS.md) · [plugins](../plugins/AGENTS.md). Feature pages: [git](../../../../docs/features/git.md), [compute](../../../../docs/features/compute.md), [agents](../../../../docs/features/agents.md), [timeline-and-knowledge](../../../../docs/features/timeline-and-knowledge.md), [session-history](../../../../docs/features/session-history.md), [agent-communication](../../../../docs/features/agent-communication.md), [notifications](../../../../docs/features/notifications.md), [linked-terminals](../../../../docs/features/linked-terminals.md).
