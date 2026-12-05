# web-ui/src/lib/layout — splits, panes, tabs, window state

Orientation for coding agents. This area owns the in-window layout tree (row/col splits, panes, tab stacks), drag and drop, cross-window tab moves, lazy pane views, per-window view state, and the window reload and close gates. It does not own what a tab shows: each surface lives in its own area (`terminal/`, `previews/`, `browser/`, `chat/`, `workspace/`). It does not hold the live layout value: `App.svelte` does. Parent map: repo-root [AGENTS.md](../../../../AGENTS.md). Rules: [.claude/rules/web-ui.md](../../../../.claude/rules/web-ui.md). Feature page: [workbench](../../../../docs/features/workbench.md).

## File map

| File | What it owns |
|---|---|
| `layout.ts` | The layout model: `Layout`, `PaneNode`, `Tab` kinds, and every op (`openTab`, `splitPane`, `activateTab`, `moveTabDirection`, …). Pure and DOM-free; dev-only self-checks at the end of the module. `MAX_PANES = 4`. Also `trimLive`, the trim of a pane's kept-alive view set (Pane's `LIVE_CAP = 8`), which never evicts a file view with unsaved edits. A `BrowserTab` can carry a transient `adopt` (the id of a live pane view it takes over when it mounts, the agent browser's hand-over); it is never persisted. |
| `SplitNode.svelte` | Renders one split or pane node recursively, with the draggable divider. |
| `Pane.svelte` | One pane: its tab layers, kept-alive views (remembered per pane id across a remount, so a split collapse brings back the same set), the per-view `<svelte:boundary>`, and lazy view loading. A browser tab shared with an agent (`browserLinks`) gets that agent's hue border, and the border breathes while the agent drives it (`agentBrowser.driveState`), as a linked terminal's does while executing. |
| `PaneTabs.svelte` | The pane's 28px top bar (34px and the window's caption in the Windows title row: `ctrl.titleBarRole`): tabs, pane controls and menu, the zoom badge, and the drag handle. The chain-link button and "link to agent" menu also serve a browser tab (the app only: `paneViewsPossible()`), and an agent pane shows a chip per browser pane shared with it. A plugin's tab draws the icon its view names (`plugins/platform.ts` `pluginViewIcon`), else the Extensions glyph. |
| `dnd.ts` | Pointer-event drag and drop (no HTML5 DnD): sources, drop targets (`DropSpot`), the movement threshold, and Escape to cancel. The click the browser makes of an active drag's release is swallowed (`swallowDragClick`), so no source acts twice on one drop. The reference/link band's share of a pane is `bandFraction`: ~22%, grown to hold a chat's whole composer (`data-drop-band`); `Pane.svelte` draws it with the same number. `paneBandFraction` measures each pane once per drag (`holdBandShares`, cleared on a window resize), never per frame: the measure queries the pane's whole subtree. Also `LayoutCtrl`, the controller Pane calls into App with (`openFileFrom`, `openSubagentFrom`, `runCommandFrom` for a chat's Run button, …). |
| `crossWindow.ts` | Moving tabs between windows: one adopt protocol over two transports (the native shell, or a `BroadcastChannel` in the browser). `crossWindowController.ts` is the window's side: `createCrossWindow` owns the sender ledger, the per-workspace transport subscription (App's `$effect` calls `subscribe(activeWsId)`; teardown clears `dropSpot`), the receiving adopt (refused while the layout restores), out-drops, detach-out (`buildViewBlob`; `copyTabToWindow` opens a copy and keeps the tab, for a slide show's window: a plugin deck's or a PowerPoint file tab's), re-attach and the Move menu, plus the pure guards (`dirtyMoveReason`, `guardBlocksTab`, `decodeAdopt`, `adoptPayload`). `dragStart.ts` (`createDragStart`) is the tab/row/pane-grip drag start and owns the per-window drag id; an agent session dragged over another agent's pane arms the reference band there (`host.agentRefTargetsFor`, the drop types its `@agent:` id); a link-intent drag (from the chain link) of a terminal or browser tab only ever links, a browser tab through `host.linkBrowser`. Neither holds the layout. |
| `lazyViews.ts` | `PaneViewKind`, the dynamic-import loader per view kind, and recovery of a failed chunk or stylesheet without a reload. |
| `viewState.ts` | `windowKey()` and the daemon-owned `/view-state/{key}` GET/PUT (≤64KB, debounced 500ms). |
| `surfaces.ts` | The window's surface manifest sent with the view-state PUT: identities only, capped at `SURFACES_CAP = 40`. |
| `railState.ts` | Sidebar width and FILES section size per window, in localStorage, clamped on read; keeps the newest 16 windows. |
| `windowPersistence.ts` | The window's view-state persistence: `stateKey`/`wsKey`, the pure `buildViewBlob` (the exact PUT body: v, ws, layout, surfaces, then dt/origin), `pickRestoreBlob` + `restoreFromBlob` (boot's own-key → bare-window-key → `ws_` mirror precedence; a detached window takes only its own), `pruneDeadFiles`, and `createViewPersistence`, the controller behind App's persist effect, boot and workspace switch. It never holds the layout: App lends getters and the setters it defines. |
| `railResize.ts` | `createRailResize`: the rail's FILES divider and width-handle drags (pointer capture, rAF throttle, Escape/cancel restores, `railState.ts` clamps) and the double-click width reset, over App's getters/setters. |
| `tabScroll.ts` | Pure tab-strip scroll arithmetic (reveal a clipped tab, edge fades). |
| `assetTransition.ts` | The `assetTransition` store: when the window must load a new interface (build change, moved connection, failed chunk, manual reload) and when navigation is safe. |
| `assetGate.svelte.ts` | `installAssetGate()`: the effects that carry out an `assetTransition` — the `vite:preloadError` report, the navigation (deferred while `dirtyFiles` or `volatileChatDrafts` is non-empty unless forced), the hidden-window retry catch-up, the timer cleanup, and the Reload Window claim. App calls it once, before its `beforeunload` guard effect. |
| `AssetTransitionNotice.svelte` | The notice for an asset transition that waits or retries. |
| `windowReload.ts` | `window.__chimaeraReloadWindow` for the native Reload Window; routes through App's gate once App runs. |
| `windowClose.svelte.ts` | Native window close and quit with unsaved files: replies `shown`, then `proceed` or `cancel` to the shell. |
| `windowChrome.ts` | The Windows app's own title bar: `windowsShell` (the one place that decides it), `markWindowChrome` (`html.windows-title-bar`, before mount), its metrics (mirrored in the shell's `title_bar.rs`), and `titleBarPanes`/`titleBarRole` (which panes' tab bars are in the row; the corner one leaves the window buttons' room). |
| `WindowTitleBar.svelte` · `AppMenu.svelte` · `appMenu.ts` | The row's fixed controls (the mark that opens the app menu; minimize, maximize/restore, close — they never take focus, and draw the hover the shell's caption window reports) and the app menu: the native menu's sections and items (`appMenuSections`), keyboard (`stepRow`, `typeAhead`, Alt/F10 `opensAppMenu`, `nextAltAlone`; neither key leaves a focused terminal), read out through `aria-activedescendant` as the context menu is. The bar tells the shell when it shows (`nativeTitleBarShown`: on mount, off on teardown and while an HTML fullscreen element is up), and the shell's caption window exists only then. Its own chunk, loaded only in the Windows app. |
| `CloseDirtyDialog.svelte` | "Save changes before closing?" for every close gesture over dirty files. |

Tests: `*.test.ts` beside the modules.

## State owners

| State | Owner | Who mutates |
|---|---|---|
| The live `layout` (`$state<Layout>`) | `App.svelte` | App only, by `layout = op(layout)` with the pure ops from `layout.ts`; `windowPersistence.ts` hands new layouts to a setter App defines. |
| `assetTransition` (writable) | `assetTransition.ts` | Its exported functions (`requireAssetNavigation`, `noteChunkFailure`, `requestAssetReload`, `requestWindowReload`, …). |
| View-state blobs | The daemon (`/view-state/{key}`) | `saveViewState` via `windowPersistence.ts`'s controller (App's persist effect, boot, workspace switch); `putViewState` from `crossWindowController.ts`'s detach-out. |
| Rail dimensions | `railState.ts` (localStorage) | Its save functions; the live values are App `$state`, dragged through `railResize.ts`. |

## Invariants / gotchas

- **Layout ops are pure.** An op takes a `Layout` and returns a new one with structural sharing. Keep DOM and stores out of `layout.ts`; `browser/agentOpen.ts` depends on that to stay unit-testable.
- **Never close a tab or pane from an `$effect`.** A layout write that can empty a pane collapses its split. Written from inside an effect, Svelte re-runs that split's `{#if}` at once, after clearing the old values a teardown would read: the dying `Pane` and `PaneTabs` see `node` as `undefined` and throw, and the abandoned teardown leaves the surviving pane blank. (Opening, focusing or pinning a tab from an effect is fine: nothing collapses.) App applies `lastDiskChange` and `lastFsMutation` (a file deleted or renamed under a pane's last tab) through store subscriptions, which run where the store is set, as a click does; so `notifyDiskChange` and fsEvents' `notify` must never be called from an effect either. A teardown removes the id it registered instead of reading `node` again (`Pane.svelte`'s `registerPane`).
- **The pane cap is 4 for auto-splits and chords.** A manual drag-tear is not capped (`MAX_PANES` comment).
- **A drop is not a click.** A source with its own `onclick` (a tab, a rail row, a chat's file chip) must not be activated by the release that ends its drag. `dnd.ts` swallows that click once for every source; don't work around it per source, and don't rely on a click arriving after a drag.
- **A drop wash is an overlay.** Every drag-target wash in `Pane.svelte` (split/tab zones, link and reference bands, upload) carries `data-overlay`: a pane view's native page is drawn above the DOM and would hide it, so it stands down under a still of its page while the wash shows (`shared/paneView.ts` overlay watch). A new wash needs the attribute too.
- **"Beside" is one rule.** Every open-beside gesture lands through `focusBeside` (the nearest neighbor, else a split right), and a plain open from a chat or terminal with a neighbor through `opensBesideSession`; App's `openFileFromPane`, `openBrowserFromPane` and `openDirInFinder` call them. Don't add a fresh `splitPane` for a link open.
- **Every pane view renders inside `<svelte:boundary>`** (`Pane.svelte`), so one view that throws fails alone. See the rule bullet "A view that throws fails alone".
- **Keep-alive hides with `opacity:0` + `inert`.** See the rule bullet "Hide with opacity + inert". `keepsPaneViewAlive` decides which tabs keep their component tree: every non-terminal tab, and a terminal tab shown as chat. A PTY tab parks its xterm DOM in the terminal pool instead.
- **A cross-window move is sender-removes-on-ack.** The sender drops its tabs only after an ok-ack. A lost or refused ack leaves the tabs in place (`crossWindow.ts` header).
- **The browser has no cross-window drag.** Only the native shell knows window geometry (`crossWindow.ts` header).
- **The surface manifest never carries file contents.** It sends paths, session ids, and singleton names; at most one entry is `focused` (`surfaces.ts` header). The `surfaces` key is additive on the wire.
- **Never lose an edit on close.** The native shell never closes on a failed save; only an explicit Don't save discards (`windowClose.svelte.ts` header).

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/layout
```

Drag, split, and tab-switch changes need a live check in the isolated preview (**verify-app**). Tab-switch cost is measured in `scripts/perf/tab-switch/`.

## Neighbours

[net](../net/AGENTS.md) · [terminal](../terminal/AGENTS.md) · [previews](../previews/AGENTS.md) · [browser](../browser/AGENTS.md) · [workspace](../workspace/AGENTS.md) · [shared](../shared/AGENTS.md) · [chat](../chat/AGENTS.md) · [dashboard](../dashboard/AGENTS.md). Feature pages: [native-app](../../../../docs/features/native-app.md), [lifecycle-and-persistence](../../../../docs/features/lifecycle-and-persistence.md).
