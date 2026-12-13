# Workbench — panes, tabs, workspaces & navigation

The workbench shell: how a window is laid out and navigated. A **workspace** is a
registered project directory; everything else (files, git, terminals, agents) keys off
it. Inside a window the stage is a recursive tree of **panes**, each holding a stack of
**tabs** (terminal / file / diff / Finder / source-control / session-changes / settings /
chat). This page covers the layout engine and the surfaces that get you into a workspace.

**Where it all lives (shared):** the layout engine is `web-ui/src/lib/layout/`
(`layout.ts` pure tree ops, `SplitNode.svelte`, `Pane.svelte`, `PaneTabs.svelte`, `PaneViews.svelte`,
`dnd.ts`, `viewState.ts`, `railState.ts`); it's driven from `web-ui/src/App.svelte` (the
`ctrl` object + `onKeydown`). Default chords are in `web-ui/src/lib/shared/keys.ts`.
Daemon side: `crates/chimaera-server/src/{workspaces.rs,view_state.rs,quickopen.rs,fs.rs}`.

## Workspaces & the home screen

- **What & when.** The landing surface when no workspace is open: your registered folders,
  most-recent-first, with a live-session rollup. Open one to start work.
- **How it's used.** Click a row to open it in this window; Cmd/Ctrl-click (or **Open in new
  window** in the row's "…" menu) opens it in a new window. **Open folder** (`Mod+O`) opens the
  folder picker. A row with live sessions shows **End sessions** on hover and in its "…" menu, which also offers
  **Remove from list** (the folder on disk is untouched). Layout and navigation:
  [native-app.md › Home launcher](native-app.md#home-launcher).
- **Lazy Home.** `HomeScreen.svelte` loads only in a Home window, through the cached view
  loader and asset retry path (`layout/lazyViews.ts`); it stays mounted, parked (hidden + inert),
  under Home's Settings page so its state survives the round trip. Home navigation stays eager; a
  failed load keeps Retry, Settings and Open a folder, and a render error inside either surface is
  contained by a boundary (Try again) like a pane view's.
- **Where it lives.** `web-ui/src/lib/workspace/HomeScreen.svelte` + `sessions.ts`
  (`listWorkspaces`/`deleteWorkspace`/`touchWorkspace`). Routes: `GET/POST /api/v1/workspaces`,
  `DELETE /api/v1/workspaces/{id}`, `POST /api/v1/workspaces/{id}/open` (stamps recency).
- **Key behaviors.** Registration is idempotent per canonical root; `canonicalize`+`is_dir`
  run under `spawn_blocking` (a dead NFS mount must not stall the reactor). Recency sorts by
  `last_opened_at`. The rollup dot is muted (dormant) / accent (live) / amber (needs
  attention). `stop` stays always-visible for a running workspace and asks an inline confirm.

## Folder picker & create-folder

- **What & when.** Browse the daemon's filesystem to open (or create) a folder as a workspace.
- **How it's used.** `Mod+O`. Opens at `$HOME`; type to filter the current directory or type
  an absolute/`~` path for shell-style tab-completion. The list only browses (`..` goes up,
  a row with `›` goes in); a pinned footer holds the commit: a primary **Open <folder>** button
  (Cmd/Ctrl+Enter, or Enter when no row is highlighted) beside **Open in new window**. When the
  typed path doesn't exist the button becomes "Create & open". In browse mode a tail
  **"new folder…"** row swaps to an inline input that creates in the *browsed* directory
  (`a/b` nests) and navigates into it. Recents open in this window on click.
- **Where it lives.** `web-ui/src/lib/workspace/FolderPicker.svelte`; `fsHome`/`fsDirs`/`fsMkdir`
  in `sessions.ts`. Routes: `GET /api/v1/fs/home`, `GET /api/v1/fs/dirs`, `POST /api/v1/fs/mkdir`,
  `POST /api/v1/workspaces`.
- **Key behaviors.** Listings are dirs-only and capped server-side (`MAX_DIR_ENTRIES = 1000` —
  login-node scratch dirs are huge) with an honest `truncated` flag. `new window` targets *this
  window's own daemon* (remote-aware), so a remote workspace doesn't bounce to the launcher.
- **On Windows.** Paths arrive as `C:/…` (`web-ui/src/lib/shared/paths.ts` handles `/`, drive and
  UNC roots). Above a drive root sits **This PC**: `GET /api/v1/fs/dirs?path=/` lists the drives,
  where the footer has nothing to open and no folder can be created. A typed `C:\Users` reads as
  `C:/Users`, and names are checked against Windows' reserved characters and device names. Folders
  Explorer hides (AppData, the home folder's "access denied" junctions) are hidden like dot folders.

## Quick-open palette

- **What & when.** A fuzzy palette to jump to any file in the workspace or any live session, run
  a workbench command, or reopen an ended conversation.
- **How it's used.** `Mod+P` toggles it. Type to filter; Enter opens the highlighted row in the
  focused pane, Cmd/Ctrl+Enter in a fresh split, Esc closes. Matching sessions pin to the top.
  Every ended conversation in the workspace's Recents, threads included, is a command by its
  name (hint "ended ⟨age⟩ · reopen"); it reopens as a Recents click does, and an ended thread of a
  running agent goes back under that agent
  ([agents.md](agents.md#threads--conversations-under-an-agent)).
- **Where it lives.** `web-ui/src/lib/workspace/QuickOpen.svelte`, loaded on demand like the
  folder picker (`App.svelte` `loadQuickOpen`: once the window is idle, or with the first chord
  if that comes sooner); its commands are `App.svelte` `quickOpenCommands`; `fsQuickOpen` in
  `web-ui/src/lib/previews/files.ts`. Route: `GET /api/v1/fs/quickopen?workspace_id=&q=&limit=&dirs=`
  (server `quickopen.rs`).
- **Key behaviors.** Cached results render instantly while the server call debounces 120ms
  (a `seq` guard drops out-of-order responses). The walk skips VCS/build/venv/pipeline dirs
  (`.git`, `node_modules`, `target`, `dist`, `__pycache__`, `.venv`, `.snakemake`, `work` —
  overridable via `quickOpen.ignoreDirs`), never follows symlinks, guards at 100k files / 32
  levels / 3 s wall. Cmd+P is files-only (`dirs=false`); the chat composer's `@`-mention opts
  into dirs. **The index serves stale and refreshes behind:** only a workspace's very first
  query waits on the walk (single-flighted — concurrent cold callers join it); afterwards every
  query — the palette, `@`-mentions, and the terminal/chat link validator's bare-basename
  fallback, which fires on every repaint — answers from the last index at once, and an index
  past its freshness window kicks one background re-walk. Freshness scales with the walk's own
  cost (10× its duration, floored at 5 s, capped at 120 s), so a 3 s NFS crawl is reused for
  30 s while a 40 ms local walk refreshes every 5 s. Walks run on the blocking pool, never on
  the reactor; an index unused for 10 min is dropped on the next query for any workspace
  (eviction is lazy — a fully idle daemon keeps its last index until someone asks again), and
  a deleted workspace's index goes at once. Measured live on a 20k-entry NFS workspace
  before this: every link-validation burst fanned out into five concurrent 3 s walks on the
  blocking pool (389 guard trips in one day), and the palette's own walk ran inline on a
  reactor worker.

## Find in the current pane

- **What & when.** Find text in the active terminal, conversation, code editor,
  rendered markdown, or PDF. **Quick Open (`Mod+P`) remains file/path and session
  lookup**; Find does not scan project files.
- **How it's used.** `Mod+F` (⌘F on macOS, Ctrl+Shift+F elsewhere), the pane-bar
  magnifier, or “Find in current pane” in Quick Open. Plain Ctrl+F also works
  outside PTY panes; a terminal keeps bare Ctrl+F/Ctrl+G for its running program.
  Enter / Shift+Enter navigate; ⌘G / ⇧⌘G and F3 / Shift+F3 also navigate an open
  search. Escape in the find bar closes it and returns focus to its view.
  `keys.find` is rebindable. Modals own their keyboard, and parked tabs never
  receive a find command. Keyboard focus takes precedence over the last clicked
  pane when moving between views with Tab.
- **Where it lives.** `web-ui/src/lib/shared/find.ts` registers each view's search
  handler; `App.svelte` routes shortcuts to the focused pane, `Pane.svelte` /
  `PaneTabs.svelte` expose the mouse path. `FindBar.svelte` supplies the terminal,
  conversation and rendered-document controls. CodeMirror and PDF retain their
  existing search engines and controls. No daemon route or wire change.
- **Scope.** Terminals search their retained xterm scrollback; conversations
  search retained message text, including messages outside the rendered window
  (not tool output). Markdown searches expanded document text, materializing
  windowed paragraphs while find is open. Each search shows its own scope and
  any result limit. Shared Find controls keep the query and match navigation on one row,
  with scope and result count below it, so narrow panes never wrap buttons into the tab row.
  Unsupported surfaces retain their ordinary key handling.

## Splitting, tabs & drag-and-drop

- **What & when.** Divide any pane row/column (recursively) to see surfaces side by side; each
  pane is a tab stack.
  In the sidebar, an agent working in a linked worktree shows a branch glyph after its name, with
  the branch and folder on hover. Agents in the main checkout have no branch glyph. An agent's rail
  row (or its tab) dragged over the rail's agent list moves the row there: reorder, nest under
  another agent, or pull a thread out ([agents.md](agents.md#threads--conversations-under-an-agent)).
- **How it's used.** Split via **Pane actions** (the tab bar’s ellipsis menu), `Mod+D` (right) / `Mod2+D` (down), or drag
  a tab to a pane edge. Drag the divider to reratio (double-click snaps 50/50; Escape restores).
  Open a surface → it appends a tab to the focused pane (VS Code "no duplicates": if already
  open anywhere, that tab is focused). Middle-click or `×` closes a tab (**detaches the view —
  never kills the session**). `Ctrl+Tab` / `Ctrl+Shift+Tab` cycle forward/backward in the
  focused pane in the native app; browsers use `Mod+Alt+]` / `Mod+Alt+[` because they own
  Ctrl+Tab for browser tabs. Both wrap at either end. Closing its active tab returns to the most recently
  used surviving tab, including the agent or workspace view underneath a document. Tab focuses the selected tab;
  Left/Right and Home/End activate and reveal tabs without moving focus into the document. Drag a tab to reorder within a bar,
  move to another pane, tear off into a split, or slam a **window edge** to split the whole window.
  A **pane grip** (six dots) sits with the actions at the right of the tab strip; drag
  it to move the **whole pane** (all its tabs) to another split — center merges, edges tear a
  split, a window edge re-roots — or drag it past the window edge to tear the whole pane out
  into its own window. It hides only while the pane is zoomed (a single-pane window's grip
  still has somewhere to go: out).
- **Many tabs: fit sizing + a scrolling strip.** Tabs never shrink to make room (VS Code
  "fit" sizing): each takes its natural width (glyph + name + close), capped at 180px with a
  64px floor, and a tab's width depends on itself alone — the active weight is pre-reserved,
  so activating, opening, or closing a tab moves none of its neighbours. When the strip
  overflows it **scrolls horizontally** (hidden scrollbar; a vertical mouse wheel over the
  strip scrolls it sideways, trackpad horizontal scroll is native), the clipped side(s) fade
  into the pane ground, and a **"N more" control** (chevron + count of tabs out of view) at
  the strip's end opens a menu of **every** tab in order, the active one marked — pick one to
  activate it. The active tab is scrolled into view whenever it changes (click, `Ctrl+Tab`,
  an open, a layout restore) and stays in view across a resize when it was in view before it — a
  strip the user scrolled away from is not snapped back by an unrelated layout change.
  The reveal accounts for the dropdown taking space; in narrow panes the edge fades yield
  to the selected tab so its right-hand close button stays reachable. Close buttons keep
  their hover/active visibility, with an unread dot in the same slot on inactive agent tabs. Adjacent
  tabs are separated by a hairline and the
  active tab carries a thin accent underline; a tab drag hovering near either edge of an
  overflowed strip auto-scrolls it. The tab row is 28px high and starts flush with the
  pane edge, with no reserved drag-handle gutter. In the Windows app a top-row pane's tab
  row is the window's title row instead: 34px, its empty stretch drags the window, and the
  rightmost pane leaves room for the window buttons
  ([native app](native-app.md#windows-title-bar)). Find and zoom stay directly
  reachable, while split, text size/reset, **Move to New Window** (the active tab),
  and close-view actions share **Pane actions**. Window moves use the same unsaved-edit
  and chat-draft guards as the tab context menu, and are absent on empty panes.
  In narrow panes, changed-file summaries are also available in that menu.
- **Keeping your place.** A live tab keeps its view when you split, collapse, reorder
  or merge panes within a window. Moving a pane's only tab to an edge also carries
  its pane number and font size. A merge uses the destination's existing
  [view limit](files-and-previews.md#preview-keep-alive--live-update).
- **Preview (italic) tabs.** File opens are **preview** tabs, VS Code-style: the name renders
  italic, opening another file **replaces** the one preview slot per pane (so single-clicking
  through files doesn't pile up tabs), and it **pins** (non-italic, permanent) on a
  double-click of the tab or the tree row, on any edit (a dirty file auto-pins so an unsaved
  edit can't be replaced away), or on a tab move/reorder. Tree single-click = preview, tree
  double-click / a created file = pinned; chat/quick-open/terminal-link/Finder opens = preview.
  The preview flag persists in the layout blob (`pv:1`, additive).
- **Open beside.** One rule for every "beside" gesture: ⌘/Ctrl-click (or a middle click) on
  a file or URL link in a chat, a document or a terminal, ⌘/Ctrl-click or ⌘/Ctrl+Enter on a
  file-tree row, and **Open Beside (⌘-click)** in the right-click menu of a file link, a tree
  row or a URL. It lands in the pane next to the source (`layout.ts` `focusBeside`: the nearest
  neighbor, right first), and only splits right when the source is alone — so following links
  stays in two panes and never passes the 4-pane cap. A plain click from a **chat or terminal**
  that has a neighbor lands beside it too (`opensBesideSession`), so a file or app the agent
  mentions opens next to the conversation instead of covering it; with no neighbor it opens in
  the session's pane as before. A file already open anywhere is focused where it is.
- **Document navigation.** Files open above the existing view in the current pane.
  Following nested Markdown links reuses the preview slot; small Back/Forward buttons in a
  compact bottom-left floating control appear only while hovering the document (or focusing
  the controls by keyboard), and only when Back or Forward has a destination. This shared
  pane control works for every file type, clears bottom status bars by one toolbar height,
  and never changes tab-bar spacing. `Mod+[` / `Mod+]` navigate
  that journey (text editors retain their bracket shortcuts). Kept or edited documents stay
  open, and an already-open document is focused rather than duplicated. Each document view keeps at
  most 50 paths followed through its links; opening unrelated files and switching tabs do
  not add to that history. Closing and reopening the document, or reopening/reloading the
  window, starts fresh. Moving the tab carries its history. Renames carry the paths and
  deletions remove them. Link and embed resolution retains the gesture's source pane even
  if focus changes while it resolves. This trail and tab return order stay outside the saved layout.
- **Where it lives.** `web-ui/src/lib/layout/layout.ts` (`splitPane`, `openFile`/`pinTab`/
  `pinPaths`, `detachTab`, `tabKey`, `moveTabToIndex`/`dropTab`/`dropTabAtRootEdge`,
  `movePane`/`movePaneToRootEdge`/`movePaneToIndex`), `dnd.ts` (custom pointer DnD),
  `SplitNode.svelte` and `paneGeometry.ts` (stable pane positions), `Pane.svelte` and
  `PaneTabs.svelte` (chrome), `PaneViews.svelte`, `viewLayers.ts` and `TabLayer.svelte`
  (tab lifetime), `tabScroll.ts` (reveal and fade geometry).
- **Key behaviors.** Ratio clamps to `[0.05, 0.95]` and a 120px minimum during drag; divider
  drags are rAF-throttled and **gate terminal refits** (`pool.setDragging`) to avoid reflow
  jank. The layout tree is pure/immutable with structural sharing. DnD is custom pointer-based
  (HTML5 DnD can't hit 60fps); the source captures the pointer so terminals never see the moves.
  A drag that became active never also clicks its source (`swallowDragClick`): a tab dropped on a
  band is not activated by its own release.
  Two special drop bands over a pane's lower ~22% (more where a chat's composer is taller: the
  band holds all of it): an **"@ reference in ⟨session⟩"** band (a file
  *or folder* drag types its path into a live session — see
  [drag-drop-and-uploads.md](drag-drop-and-uploads.md), which also covers OS-desktop file drops
  and screenshot paste; an agent's tab or rail row dragged over another live agent's pane arms
  the same band there and types its `@agent:` reference, see
  [agent-communication.md](agent-communication.md#referencing-an-agent-in-a-message)) and a
  **"link to ⟨agent⟩"** band (a terminal drag leashes it — see
  [linked-terminals.md](linked-terminals.md)). **Every preview says what it does**: zone previews
  carry a centred label (`split left/right/up/down`, `add to this pane`), the window-edge preview
  says `split window ⟨side⟩`, and the drag ghost's hint names the hovered spot in the same words
  (`add to this pane` over a tab strip too — the caret says where — plus `@ reference in
  ⟨session⟩`, `link to ⟨agent⟩`) — quiet for tile moves, accent for reference/link/out. One
  vocabulary, one source: `zoneWord`/`sideWord` in `dnd.ts` feed both the ghost and the pane
  previews and match the pane-bar split actions; `DragOptions.describe` lets App supply session
  names and `dnd.ts` falls back to generic text, written only on a spot change. A tab-strip drop
  anchors only to the tabs in view — the scrolled-away run under the strip's controls is never
  a target — and lands after the last visible tab past them.
- **Shared browser panes.** A browser pane shared with an agent (app only; the chain link on its
  tab bar, like a linked terminal's) gets the agent's hue as its border, which breathes while the
  agent drives the page, and the agent's own pane shows a chip per shared browser pane (in a
  chat's header, or the tab bar of an agent shown as a terminal; click
  reveals it, × stops sharing). See [agent-browser.md](agent-browser.md#sharing-a-pane-the-chain-link);
  the code is `Pane.svelte`, `PaneTabs.svelte` and `workspace/LinkChips.svelte`.

## Detach & cross-window moves

- **What & when.** Tear a tab (or a whole pane) out of the window into its own standalone
  window — a real OS window in the native shell, a popup in the browser — and move it back,
  or into any sibling window, later. For putting an agent, a terminal, or a preview on its
  own screen.
- **How it's used.** Drag a tab (or the pane grip) **past the window edge**: the drag ghost
  grows an "open as new window" hint; release to detach at the drop point. In the native
  shell, dragging **over another chimaera window** on the same host+workspace flips the hint
  to "move into window" — the target lights up its normal drop-spot previews and the drop
  lands there (Escape cancels and clears the highlight). Without a drag: every tab's context
  menu carries **Move to New Window** and **Move to ⟨window⟩** rows; **Pane actions** also
  offers **Move to New Window** for its active tab. A detached window's
  strip has a one-click **re-attach** that sends everything back to its origin window (on
  success the emptied solo window closes itself). Browser windows have the menu paths but no
  cross-window drag (nothing there can know sibling geometry).
- **Where it lives.** Detach/adopt layout ops `soloLayout`/`adoptTabs`/`allTabs` in
  `web-ui/src/lib/layout/layout.ts`; the `out` drop spot + `dropSpotAt` in `layout/dnd.ts`;
  the adopt protocol + `TransferLedger` + both transports in `layout/crossWindow.ts`;
  `detachOut`/`outDrop`/`acceptAdopt`/`reattachToOrigin` in `App.svelte`; menu rows in
  `layout/PaneTabs.svelte`. Native: IPC `open_detached_window`, `drag_track`/`drag_drop`/
  `drag_cancel`, `adopt_tab`/`adopt_ack`, `list_scope_windows` (`crates/chimaera-app/src/
  shell/commands.rs`), coordinate math + window hit-test in `shell/drag.rs`, `xdrag`/
  `xdrag-ack` window-targeted events. Browser transport: `BroadcastChannel("chimaera.xwin.
  {wsId}")`. Daemon: **no new surface** — a detached window is an ordinary window whose
  view-state blob was pre-seeded (`PUT /api/v1/view-state/{win}_{ws}` before opening).
- **Key behaviors.** A detached window is **just its pane** — `dt:1` in its blob, always in
  focus mode with **no rail and no way to reveal one** (the sidebar affordances are absent,
  the focus-mode chord is gated, and boot heals a blob persisted rail-open; re-attach is the
  way back to the full workbench). Its slim strip shows only its own things: workspace label
  (inert: no agent count, no rail peek), re-attach, host, and the "N awaiting approval" button
  scoped to the sessions THIS window shows — never the workspace-wide roster, and no chips. In the macOS titlebar overlay, the entire strip's
  non-interactive area drags the window, including padding and gaps; buttons stay clickable.
  It titles itself after its tab, never writes the `ws_`
  layout mirror (a partial layout must not poison the workspace window's restore fallback),
  self-closes when its last tab goes, is excluded from "open this workspace" raises
  (`WindowScope.detached`, set-only), and restores on app relaunch like any window. Moves
  are **remove-only-on-ack**: the sender drops its copy only when the receiver confirms
  (2s soft-timeout toast, late ok still converges, `tabKey` dedupe merges instead of
  duplicating — the surface is daemon-owned, so worst case is briefly two views, never a
  loss). Dirty file tabs refuse to move (the unsaved CodeMirror buffer is window-local);
  detaching from a compute (job) window is refused for now. Coordinate spaces are
  per-platform (logical on macOS, physical elsewhere; unit-tested in `shell/drag.rs`).

## Tab context menu & the "master name" rename

- **What & when.** Right-click a pane tab for surface-appropriate actions; renaming is the
  same *thing-level* rename everywhere — a name change applies to the underlying session or
  file, never to a per-tab alias.
- **How it's used.** Terminal/chat tabs: **Rename…** (inline input in the tab) pins the
  session's display name — the same pin as the rail's double-click/F2 rename and chat's
  `/rename`, so the tab, rail row, and quick-open all agree. File tabs: **Rename…** renames
  the file *on disk* (its unsaved buffer follows the rename), plus Reveal in File Tree,
  Download, Copy Path. Every other surface gets Close. Rail session rows also carry a
  right-click Rename…. Every tab type also offers **Move to pane N**, with its shortcut,
  alongside the existing cross-window moves. Right-click empty tab-bar space for pane actions.
  Elsewhere, surfaces offer their own actions, selected text offers Copy, and blank view
  space stays quiet instead of showing the web view's Reload menu. Native text-editor menus
  retain their edit/spelling actions; embedded web apps own the menus inside their frames.
- **Where it lives.** `PaneTabs.svelte` (`tabMenu`, the inline rename input);
  `shared/contextMenu.svelte.ts` + `ContextMenuHost.svelte` (the app-wide menu singleton);
  session rename via `PATCH /api/v1/sessions/{id}` (unchanged), file rename via
  `POST /api/v1/fs/rename` (see [files-and-previews.md](files-and-previews.md)).
- **Key behaviors.** The inline input is armored against the tab's capture-phase drag,
  middle-click close, and double-click zoom; Escape cancels, blur commits a non-empty valid
  name. A file rename flows through the fs-mutation bus, so the tab (and any diff/Finder tab
  under a renamed folder) rewrites in place.

## Zoom, focus mode & keyboard window management

- **What & when.** Focus one pane or hide the rail for a distraction-free / max-width view;
  move focus and tabs by keyboard.
- **How it's used.** Zoom a pane: bar button, double-click a tab, or `Mod2+Enter` (a "restore"
  badge appears). Focus mode (hide the left rail): `Mod+B`; the [focus strip](#focus-strip)
  takes the rail's place. `Mod+Arrow` moves pane focus spatially; `Mod2+Arrow` carries the active tab into
  the neighbor — or, when there is no pane in that direction, **auto-splits a new one** on that
  side (capped at `MAX_PANES` and a minimum pane size); `Mod+1–9` focuses that numbered pane;
  `⌘+`/`⌘−`/`⌘0` bump or reset one pane's terminal/markdown font, and zoom an HTML or browser
  page in its own view (the macOS and Windows apps) as a browser does; a trackpad pinch zooms such a page
  too. They match the character typed, so they work on any keyboard layout (`fontChord`). Two further chords step through the
  sidebar instead of the panes: `⌃⌘A` (`keys.cycleAgents`) opens the next agent in its agents
  list and `⌃⌘T` (`keys.cycleTerminals`) the next terminal in its terminals list (off macOS,
  `Alt+Shift+A/T`). Each wraps at the end and, from outside its group, starts at the first
  row. They open a row the way clicking it does, so an agent already shown in another pane is
  focused there; a detached window, which has no sidebar, ignores them.
- **App menu chords on Windows.** The menu's Ctrl+W, Ctrl+T, Ctrl+Shift+T and Ctrl+, work in the
  Windows app too; a focused terminal keeps Ctrl+W and Ctrl+T for the shell
  ([native app](native-app.md#menu-bar--tray)).
- **Empty panes & numbered moves.** `Mod+N` creates an empty pane to the right, up to
  `MAX_PANES` (4); the same action is available from Pane actions or Quick Open.
  The first split puts panes side by side (`1 | 2`). Subsequent new panes split the
  focused pane top/bottom (`1/3 | 2` when pane 1 was focused). Explicit `Mod+D`
  always splits right; `Mod2+D` always splits down.
  Its blank state offers file/session lookup and teaches dragging or holding the modifier
  to discover `Mod+1–9` (focus) and numbered tab moves (`⌃⌘1–9` on macOS;
  the second modifier layer elsewhere). The extra Control avoids macOS screenshot shortcuts.
  Pane numbers appear only after holding
  the modifier for a second (`chordHints.svelte.ts` `ARM_DELAY_MS`), so a chord, or a pause
  between two, never flashes them. Existing panes keep their shortcut numbers through splits, moves, and
  reloads; new panes take the lowest free number. Agents, terminals, documents, and workspace views use the same tab move operation;
  moving or closing a session view leaves the underlying session running. Empty source panes
  collapse after their last tab moves away. Sessions are reachable from the sidebar or Quick Open.
  Holding the configured modifier for 380 ms fades in a faint pane number and a 3% accent
  tint, with no blur or opaque backdrop. The base layer shows focus shortcuts and its move
  layer shows move shortcuts, plus new-pane / next-tab hints in the focused
  pane. Holding the move modifier keeps the destinations visible. Committing a key,
  releasing the modifier, hiding, or blurring the window clears the hints. No layout shifts.
  Browsers may reserve `Cmd+N`; the native app receives it, and the mouse/Quick Open paths
  are available in either host. `Cmd+Tab` remains macOS application switching.
- **Where it lives.** `layout.ts` (`toggleZoom`, `focusMode`, `moveFocus`, `moveTabDirection`,
  `moveTabToPane`, `navigateFileHistory`, `newPaneSplitDirection`, `setPaneFont` with `FONT_MIN 9`/`FONT_MAX 28`),
  `App.svelte` chords, `keys.ts`, `workspace/sessionCycle.ts` (the cycle order),
  `shared/chordHints.svelte.ts`.
- **Key behaviors.** Zoom always tracks the focused pane (focusing elsewhere clears it, so you
  can't get "stuck" zoomed). The zoomed pane expands in place. Other panes park their
  views as on a tab switch. Only the zoomed pane accepts drops. Focus mode is part
  of the persisted layout. Arrow chords defer to a
  text caret in editable surfaces but **not** in xterm's helper textarea (app chords must work
  over a focused terminal). The chat composer is the one editable that opts in (`data-pane-arrows`
  on its textarea) — for `Mod+Arrow` only, and only when a pane lies that way, so a pane you
  entered by chord is one you can leave by chord while a single-pane window keeps `⌘←/→` as
  line start/end; `Mod2+Arrow` still belongs to the caret there (select to line edge). After any
  pane move, DOM focus follows to the pane's terminal/composer or, for a document or workbench
  view, to the pane root, so typing never lands in the pane you just left. Per-pane font override
  is persisted per pane.
- **Acceptance check.** Advance a PowerPoint deck, split beside it and scroll a document
  partway down. Zoom each pane and restore it, resize the split, toggle kai, then move
  the deck into the other pane. Check the slide and the reading position on return.

## Focus strip

- **What & when.** The one bar a focus-mode window keeps: where you are, and what changed
  while the rail was hidden. It says nothing about a session that has nothing new.
- **How it's used.** At rest it shows the sidebar button, the workspace name with a small
  agent count (the agents the rail lists; threads are not counted), and the host. A **chip**
  appears only for an agent with news, in the rail's order:
  - **at work** — its mark breathes and its name is muted (a turn is running, or background
    work outlives an idle turn);
  - **finished, not looked at** — its name in full ink with the unread dot;
  - **waiting on you** — amber: a permission, a plan approval or a question
    (`needsApproval`), or a wake request from another agent. A thread's report waiting for
    its parent asks nothing of you and makes no chip.

  An agent's chip speaks for its threads too. When a thread carries the news, the chip opens
  that thread and its tooltip names it; otherwise it opens the agent. Terminals get no chip.
  The chip of the agent in the focused pane wears the rail's active-row wash.
  **Hover or press the workspace name** to peek the real rail over the stage without leaving
  focus mode. The peek closes when something is picked from it, on Escape, on a press
  outside it, or when the pointer leaves. The sidebar button (or `Mod+B`) docks the rail for
  good. **"N awaiting approval"** is a button: it opens the first waiting session, as the
  rail lists them. A remote window keeps its latency badge beside the host.
- **Where it lives.** `web-ui/src/App.svelte` (the `<footer class="strip">` markup, the
  `.strip`/`.chip` styles, the rail's `.peek` styles and the peek's wiring),
  `web-ui/src/lib/workspace/stripChips.ts` (pure: which agents get a chip, what it says and
  which session it opens; `foldMark` in `threads.ts` stays the rule for what an agent's
  threads report), `web-ui/src/lib/layout/railPeek.svelte.ts` (`RailPeek`: the open/close
  state machine). No daemon route and no wire change: unread is per window
  (`workspace/unread.svelte.ts`), the rest is the session roster.
- **Key behaviors.**
  - **Nothing moves under the pointer.** The peeked rail is drawn out of flow over the stage,
    at the rail's own width; chips and buttons have a fixed height and only tint on hover.
  - **Hover has intent.** The peek opens 140 ms after the pointer rests on the name and closes
    240 ms after it leaves both the name and the rail. A press opens it at once; from the
    keyboard, Enter on the name toggles it, focus moves into the rail, and Escape returns
    focus to the name.
  - **Escape closes the peek and goes no further.** Passed on, the same press would also
    interrupt a chat's running turn. A terminal program gets its next Escape.
  - **What the rail opened holds it.** A context menu, the new-agent launcher, the New thread
    card, a dialog or an inline rename keeps the peek open wherever the pointer goes, and
    takes Escape first; the peek closes after they do. A tab that opens meanwhile does not
    close a held peek.
  - **Touch has no hover.** A tap on the name opens the peek; a pick or a press outside closes
    it. Only a mouse leaving closes it.
  - **A drag out of the peek slides the rail away** so the stage's drop spots show, and brings
    it back when the drag returns to the left edge. The rail is moved, never hidden: the
    dragged row holds the pointer capture.
  - **A native pane view stands down under the peek.** The peeked rail carries `data-overlay`
    and the collapsed rail is `inert`, which is what `shared/paneView.ts` watches.
  - **The titlebar overlay.** In the macOS app the strip is the titlebar while the rail is
    hidden: it sits above the panes, clears the traffic lights, and every part that is not a
    button drags the window. The peeked rail hangs below it.
  - **A detached solo window** has no chips and no peek (see
    [Detach & cross-window moves](#detach--cross-window-moves)).
- **How to extend it.** A new kind of news is a `ChipNews` value in `stripChips.ts` with its
  rank and a `.chip.<news>` style; keep it to states that end. A new hold is one more term in
  App's `railPeekHeld` and in the effect beside it that calls `settle`.
- **Acceptance checks.** `npm --prefix web-ui run test -- src/lib/workspace/stripChips.test.ts
  src/lib/layout/railPeek.svelte.test.ts`. Live (**verify-app**), in light and dark: a calm
  workspace shows no chip; one agent at work, one finished off-screen, one waiting and one
  with a finished thread show four chips; hovering the name, each chip and the count changes
  no element's box; the peek closes on a pick, Escape and pointer leave; a row dragged out of
  the peek drops on the stage; a detached window shows no chips.

## Layout & rail persistence

- **What & when.** The entire pane tree (splits, ratios, tabs, active tab, focus, zoom, focus
  mode, per-pane fonts) is saved on the daemon and restored on reload — separately for each
  workspace within each window. The rail width + FILES section are remembered too.
- **How it's used.** Automatic. Reload the page — or **reopen a window on the same workspace**
  (even a brand-new one, e.g. after a deliberate close) — and the exact layout returns.
- **Where it lives.** `web-ui/src/lib/layout/viewState.ts` (`windowKey` via `sessionStorage`,
  `serializeLayout`/`deserializeLayout`), `railState.ts` (localStorage, stamped + bounded to the
  16 most recently saved windows since the key is per tab); the per-window and
  workspace-only keys (`stateKey`/`wsKey`) + boot fallback are in `web-ui/src/App.svelte`. Route:
  `GET/PUT /api/v1/view-state/{key}` (server `view_state.rs`, opaque blobs, key
  `[A-Za-z0-9_-]{1,64}`, ≤64KB; the store keeps the 128 most recently written keys — every
  tab ever opened mints its own — and writes the file on the blocking pool, never the reactor).
- **Key behaviors.** The layout is keyed per (window id, workspace) — the window id lives in
  `sessionStorage` — **and mirrored under a workspace-only key** (`ws_<wsId>`). A reopened window
  mints a fresh id (the native shell discards a closed window's identity by macOS convention), so
  boot tries the window key, then the legacy key, then falls back to the workspace key — restoring
  that workspace's last-active layout instead of the empty default (last-active window wins the
  mirror). Writes debounce 500ms and flush on `pagehide` with `keepalive` so a close never loses
  state. Restore has a 3s timeout so a hung daemon never leaves a blank stage; it prunes dead
  sessions and 404 files, and a record-shaped tab of an unknown kind (a newer build's tab, then a
  rollback) is skipped rather than nulling the whole pane. Session ids survive a daemon restart
  (see [lifecycle-and-persistence.md](lifecycle-and-persistence.md)), which is what lets persisted
  tabs rebind with no client migration.

Agent rows keep one compact, vertically centered line, including while renaming or confirming
close. Linked-worktree branches share that line with separate truncation; provider activity is
available in the name's tooltip, so changing a status/title never shifts the rows below.
Their ordering uses the first known creation time throughout view switches and respawns;
attention-state changes do not reorder the sidebar or its numbered shortcuts.
The session list, expanded Recents and file tree share a slim, theme-aware scrollbar
with a transparent track; its drag area is wider than the visible thumb.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Why the workbench is shaped this way
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** Workspace-first, chat-many — the deliberate inversion of the Claude
  desktop app's chat-first / workspace-weak model. The folder *is* the window (file tree, previews,
  git, and N sessions all scoped to it), not an attribute of a chat.
- **Core vs addition.** The workspace-first model is a **core bet** — don't undo it. Split panes,
  focus mode, and the DnD/keyboard details are **additions**: deliberate (panes exist to put an
  agent and its outputs side by side, superseding the earlier "no tiling WM" non-goal) but
  improvable, not sacred.
- **Do not change:** the workspace-first inversion. Everything else in the workbench can change if
  it's a clear improvement.

### VS Code preview tabs — why they exist
_Captured 2026-07-11 (from the maintainer)._

- **Problem it solves.** Browsing files shouldn't litter a pane with permanent tabs. A file open is a
  transient **preview** tab (one preview slot per pane, replaced by the next preview open); editing,
  double-clicking a tab or tree row, or moving a tab **pins** it — muscle-memory parity with VS Code.
- **Grade — addition, improvable.** Deliberate today (the preview flag persists in the layout blob),
  but not a core bet — rework it freely if a better shape appears.

### Detach & cross-window moves — why they exist
_Intent: pending — to be captured via **capture-feature-intent** when the feat ships._

### Workspace-keyed window restore — why it's shaped this way
_Captured 2026-07-12 (from the maintainer)._

- **Problem it solves.** Native feel — a reopened window should come back to where you left it,
  not the empty default.
- **Why workspace-keyed.** *"Workspace keyed is good because we work primarily in workspaces"* —
  restoring by workspace (a reopened window resumes that workspace's last-active layout) fits how
  the app is actually used, and rides the workspace-first core bet above rather than tying restore
  to a throwaway window identity.
- **How settled it is.** *"More just a UX"* — settled as the right default for the workspace-first
  workflow, but an **addition**, not a frozen contract.
- **Do not change (or: open to change):** *"keep a smooth UX for the user"* — the keying mechanics
  are open to improve; only the workspace-first framing (above) is the core bet.

### Open beside — why it exists
_Captured 2026-11-05 (from the maintainer)._

- **Problem it solves (from the request).** "When in chat or MD documents or in general when you
  are in a main pane, you have the option to open something to the right … like in a horizontal
  pane if that is open", with the constraint that the control is "NOT too obvious, verbose". The
  maintainer chose both parts of the proposal: one beside rule for every gesture (reuse the
  neighbor, split only when alone), and a plain click from a chat landing beside it.
- **How settled it is.** None of it is a promise yet (asked which parts are, the answer was
  "Nope"): an **addition**, provisional throughout — including plain-click-beside covering shell
  terminals as well as chats (an agent TUI is a terminal pane).
- **Do not change (or: open to change):** nothing is frozen ("Nope") — the rule, the gestures
  and the chat default are all open to improve.

### Fit-width tab strips — why they exist
_Intent pending — drafted from the maintainer's request, 2026-09-06; questionnaire not yet run._

- **Problem it solves (from the request).** "When you have a lot of tabs open in a pane, they
  can sometimes switch sizes and it is really hard to see which tab is which, what they are
  named or how they jump around." Tabs used to shrink toward zero and re-flow on every
  open/close/activate; now they keep their natural width, the strip scrolls, and an overflow
  list names every tab.
- **Pending.** The fit sizing (vs a shrink-then-scroll hybrid), the 180px cap, the overflow
  count, and the quiet active underline have not been confirmed with the maintainer — capture
  via **capture-feature-intent** when available.

### Focus strip — why it is quiet
_Intent pending — drafted from the maintainer's request, 2026-12-04; questionnaire not yet run._

- **Problem it solves (from the request).** "A quiet bar that only speaks when something
  changed." The strip used to carry one chip per session, idle or not, and the focused one
  was an inverted block whose mark could not be seen.
- **Asked for.** No chip per idle session; a chip only for a top-level session with news; an
  agent's threads roll up into its chip; hovering or clicking the workspace name peeks the
  real rail without leaving focus mode; "hover must never shift layout"; "N awaiting
  approval" opens the first waiting session. Taste: "fewer labels, show don't tell".
- **Pending.** That terminals get no chip, that a wake request counts as waiting, the agent
  mark beside the count, and the hover timings were chosen while building it and have not
  been confirmed with the maintainer.

### Find in the current pane — why it exists
_Captured 2026-10-01 (from the maintainer)._

- **Problem it solves.** A user asked, “Finns de sök funktion cmd f på chimera?” The
  maintainer asked us to “really think it through and make it good,” and confirmed
  that finding text and finding files are both important.
- **Promise vs addition.** “Keep the shortcut distinction; everything else can improve.”
  Keep Find in the current pane distinct from the existing file/session lookup
  shortcut. The remaining behavior and presentation are improvable additions.
- **Open for improvement.** The maintainer requested a separate UI/UX pass on the
  crowded pane headers, Markdown toolbar, and Find controls at narrow split widths.


### Pane shortcuts and document journeys — why they exist
_Captured 2026-10-04 from the maintainer's requests and live-preview feedback in this session._

- **Problem it solves.** The maintainer likes the i3-like hotkeys, but found it
  confusing that “agents and terminals are treated as differently than views and
  panes.” They requested standard tab behavior: keep the previous view underneath
  an opened document, return to it on close, and cycle tabs within the pane.
- **Deliberate navigation choices.** A new pane first creates `1 | 2`; later panes
  split below the focused pane (`1/3 | 2` when pane 1 is focused). Pane numbers
  should appear “only when you hold the cmd key” with a “very subtle” backdrop.
  Shortcut hints “should not distract the UX at all.”
- **Document history scope.** History is “only in the specific view you are in”
  while following links, and should not survive reopening the window. Back/Forward
  should float just above the status line, be smaller, appear on document hover,
  and disappear entirely when there is nowhere to navigate.
- **Grade — addition.** These refine the existing split-pane and keyboard additions
  above. The maintainer approved the resulting native preview: “Great !Looks good.”
  No additional frozen contract or future exclusions were stated in this session.
