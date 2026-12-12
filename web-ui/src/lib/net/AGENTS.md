# web-ui/src/lib/net — transport to the daemon

Orientation for coding agents. This area owns the client side of every daemon connection: authenticated REST calls, the `/ws/events` socket, the shared reconnect policy, pollers, uploads, and the bridge to the native shell. It does not own the per-session sockets themselves: the PTY socket is `terminal/ws.ts` and the chat socket is `chat/chatWs.ts`. Both use `reconnect.ts` from here. Parent map: repo-root [AGENTS.md](../../../../AGENTS.md). Rules: [.claude/rules/web-ui.md](../../../../.claude/rules/web-ui.md).

## File map

| File | What it owns |
|---|---|
| `api.ts` | Window identity from the URL fragment (`#token=…&ws=…&host=…&win=…`), persisted to sessionStorage, then stripped from the address bar. `api()` fetch with bearer auth. The `unauthorized` latch. The `/health` poll. |
| `events.ts` | `EventsSocket`: the daemon-wide `/ws/events` socket. Auth frame, then full `sessions` snapshots and the other pushes (`EventsSocketHandlers`: settings, git epochs, notices, `browser_open`, `browser_request`, `plugin_reveal`, `assistant_show`, update status, plugin frames, and `plugins`: an epoch that moves when the plugin list changes, on which the plugins store re-reads it). `send` carries the agent browser's client messages (false when not open: dropped, never queued); `setHello` keeps the `browser_hello` and re-sends it after every (re)auth. Reconnects forever on unclean closes. |
| `browserWire.ts` | The agent browser's `/ws/events` wire: `decodeBrowserRequest`, `decodeBrowserLinks` (the sessions frame's `browser_links`), the client messages (`browser_reply`, `browser_event`, `browser_hello` with its additive `web_views`, `sameHello`), `parsePluginReveal` (a plugin's `plugin_reveal` frame, which `events.ts` hands to `onPluginReveal`), and `parseAssistantShow` (the assistant's `assistant_show` frame, handed to `onAssistantShow`). What a window does with a request is `browser/agentBrowser.ts`. |
| `reconnect.ts` | The backoff curve, jitter, hidden-document slow tier, `nudgeReconnectors`, the `reconnectingSockets` count, and `UNKNOWN_SESSION_RETRIES`. Shared by `terminal/ws.ts` and `chat/chatWs.ts` so the two cannot drift. |
| `poll.ts` | `POLL_FAST_MS` / `POLL_SLOW_MS` tiers, `healthPollDelayMs`, and `startVisibilityPoll` with its catch-up fetch on visibility return. |
| `rtt.ts` | Rolling minimum of `/health` fetch timings = the link RTT estimate. `LINK_RTT_BADGE_MS` sets when the host chip shows it. |
| `native.ts` | Bridge to the Tauri shell (`window.__TAURI__`). `isNativeShell()` gates shell-only features; every helper has a browser fallback. Pane views include `nativeViewCommand` (`native_view_command`: the host's word to a page's API — web views' data, visibility, theme). The Windows title bar uses `nativeMenuState` / `nativeMenuAction` (`menu_state` / `menu_action`: the calling window's menu state, and a shell-owned menu item or window button), `onCaptionButtons` (the hover and press the snap-layouts input window reports) and `nativeTitleBarShown` (`title_bar_shown`: that window lies over the buttons only while the bar shows). The active-install count's three commands live here too (`telemetryState`, `setTelemetryEnabled`, `answerTelemetryNotice`; local windows only, `null`/throwing in a browser). |
| `remoteReconnect.ts` | Native SSH reconnect view state, `createReconnectListenerGate` (the reconnect waits until the `host-status` listener is attached), and the pure `hostStatusAction` / `connectResultError` decisions: only `connected` heals; `cluster` and unknown statuses never close the overlay. |
| `connection.svelte.ts` | `Connection`, App's daemon-connection coordinator: `health` / `healthUp` / `eventsUp` / `appBuild`, the native remote window's SSH reconnect (overlay state, `host-status` handling, the 401 latch and its 30 s re-arm damp), the window-scope report to the shell, the health poll + kick, build skew, the sessions fallback poll while `/ws/events` is down, and the `onMount` listeners (`listenAppUpdate`, `listenLocalDaemonUpdated`, `listenHostStatus`). App constructs it and calls each `track*` / `poll*` method where those effects sat, so effect order is App's. Everything it needs from a feature area (the update store, the asset-transition bridge, the sessions and links pollers, the appearance bootstrap, `windowKey`) comes in through `ConnectionDeps`, so net/ imports none of them (`scripts/check-dependency-direction.mjs`). |
| `rehome.ts` | `rehomeUrl`: the `http://127.0.0.1:{port}/#token=…&win=…` URL a window navigates to when its daemon's port or token moved. A remote heal passes `host` + job context; the local daemon's self-update passes neither (header). |
| `localDrop.ts` | An OS drop on this computer's own daemon references the file where it is: `pairDroppedPaths` pairs each dropped `File` with a path the shell reported (`native.ts::droppedPaths`: the drag pasteboard on macOS, the dropped files posted to the shell through WebView2 on Windows) by name, kind and size, never by position, macOS and Windows absolute paths alike; `routeDrop` decides reference, upload or refuse; `decodeDroppedPaths` reads the shell's answer. Pure, own vitest suite; App loads it at the first drop (a dynamic import), not with the window. |
| `uploads.ts` | `uploadToSession` / `uploadToDir` (what callers use), the `uploadJobs` chip store, `trackFileOp`, and the path-inserter hook that App registers (`setUploadPathInserter`). It loads `chunkedUpload.ts` with a dynamic import (`loadUploadTransport`), off the entry: App calls that once the window is idle, so an upload started while the link is down still finds it; a failed load fails the upload on its chip, and the next upload asks again. A chip's label leads with "Waiting for the connection" while its upload waits on the link. |
| `chunkedUpload.ts` | The upload transport (`uploadChunked`), client half of the daemon's `/uploads` routes: one piece in flight at a time, sized by `nextChunkSize` to about `CHUNK_TARGET_MS`, the first piece at what the link last carried in that time on this transport (per page; forgotten after any failed attempt or `LINK_MEMORY_MS`), else `CHUNK_FAST_START` on a link whose `/health` round trip is at most `FAST_LINK_RTT_MS` (local or LAN; `rtt.ts`), else `CHUNK_START`; a piece without an answer is asked about and resent from the daemon's offset at half the size (never below `CHUNK_MIN`), forgetting the remembered size; each piece carries its SHA-256 and `finish` a running digest; `STALL_MS` without a confirmed byte fails with how far it got. `UploadIo` is the seam the tests replace. |

Tests: `*.test.ts` beside each module; `uploadNames.fixture.json` feeds `uploadNames.test.ts`.

The `kai-voice` fixture covers signaling and the optional `view` request. The foreground window can advertise view support during voice signaling or open a view-only socket for typed Kai. It replies on that private socket with the request number and bounded context.

**`fixtures/wire/*.json` are written by the daemon's tests, never by hand.** One file per shape family — `chat-events` (every `AgentEvent` as a `SeqEvent`), `chat-socket`, `pty-socket`, `pty-types`, `events-bus`, `session-rows`, `kai-voice` (private WebRTC signaling) — each case `{name, note, frame}`. A chat's session row (`chat-socket`, `events-bus`, `session-rows`) carries `plan` (`{done, total, current?, next?}`, `next` the step after the one in progress; `null` without a plan) and `open_items` (the `OpenItem` objects, `null` when empty), and `chat-events` holds the daemon-journaled `open_items` and `thread_suggestion` events (a card, then the same id marked `started` or `closed`). An agent row (`session-rows`) carries the additive `origin`, `parent` and `rank` of threads and the rail order. A terminal row carries the additive `shell_flavor` (`powershell`, `cmd`, `bash`, `zsh`, `fish`, `sh`, or `null` when the daemon started no shell it knows: an agent TUI, a program run in place of the shell, WSL's `bash.exe`); the UI reads it through `shared/shell.ts` and never guesses a shell from a cwd's path form. `wireFixtures.test.ts` feeds every frame through the real decoders with a fake `WebSocket` (`EventsSocket` here, `chat/chatWs.ts` + the reducer, `terminal/ws.ts`, the `workspace/sessions.ts` row helpers), once as sent and once with an unknown field spliced in, and asserts each lands in a known handler. A Rust change that moves a shape rewrites the fixture (`cargo test`); `just check` and CI refuse a stale one (`crates/chimaera-wire-fixtures`). If this test fails after a Rust change, the client no longer accepts what the daemon sends — fix the client in the same PR, or revert the shape.

## State owners

| State | Owner | Who mutates |
|---|---|---|
| `unauthorized` (writable) | `api.ts` | `notifyUnauthorized` / `clearUnauthorized` only. Any REST call or socket that sees a 401 calls `notifyUnauthorized`. |
| `reconnectingSockets` (writable) | `reconnect.ts` | The `Reconnector` class. Each down socket adds at most one. |
| `uploadJobs` (writable) | `uploads.ts` | This module's functions; `reportUploadError` for an external failure. |
| `askpassActive` (writable) | `native.ts` | `native.ts`. |
| Connection state (`Connection` `$state`: health, `eventsUp`, reconnect overlay, `jobEnded`) | `connection.svelte.ts` | Its own methods; App's events socket reports through `noteEventsStatus`. App's markup reads it off the instance. |
| RTT estimate (readable) | `rtt.ts` | `recordLinkRtt`, called by the `/health` poll. |

## Invariants / gotchas

- **The socket and poll rules are in [web-ui.md](../../../../.claude/rules/web-ui.md).** Read "Never lose a user action to a closed socket" and "Recurring work is gated on document visibility". `poll.ts` and `reconnect.ts` are the reference idioms that rule names. Do not hand-roll a new backoff or poll loop.
- **Every poll fetch has an abort timeout.** A hung fetch stalls the chain (rule bullet, `poll.ts`).
- **A hidden window takes the slow tier only from the third consecutive failure.** `HIDDEN_GRACE_ATTEMPTS = 2` keeps a transient drop fast (`reconnect.ts`).
- **Nudges are damped and spread.** `NUDGE_DAMP_MS` and `NUDGE_SPREAD_MS` stop a crash-looping daemon from causing a synchronized reconnect herd (`reconnect.ts` header).
- **`native.ts` command and event names are a contract with `crates/chimaera-app`.** Change them in the same PR on both sides (`native.ts` header).
- **The hash is the bootstrap channel.** `api.ts` reads `win` from it so a reopened window restores the same layout. Do not write app state into `location.hash`.
- **A failed upload types nothing.** The error shows on the job chip (`uploadAndInsert` doc comment). Only App knows how to insert a path into a chat composer or a PTY.
- **An upload never has more than one piece in flight.** A remote window's requests share one ssh connection; a whole file sent at once queues megabytes ahead of every terminal keystroke and of the app's 2 s tunnel health check, which then tears the tunnel down (measured: ~4 s behind an upload at 1 MB/s). Do not send pieces in parallel, raise `CHUNK_TARGET_MS` toward that deadline, or go back to one request per file (`chunkedUpload.ts` header).
- **Upload progress is what the daemon confirmed.** Never report bytes handed to a socket.
- **The `/ws/events` frame shapes are the daemon↔UI wire.** Do not change a handler's frame shape as a side effect of a refactor (root AGENTS.md). The daemon builds them in `crates/chimaera-server/src/ws/frames.rs`; `fixtures/wire/events-bus.json` is their current form.

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/net
```

A change to reconnect or auth needs a live check: stop and restart the isolated daemon, and watch the window recover (the **verify-app** skill).

## Neighbours

[terminal](../terminal/AGENTS.md) · [chat](../chat/AGENTS.md) · [layout](../layout/AGENTS.md) · [workspace](../workspace/AGENTS.md) · [shared](../shared/AGENTS.md). Feature pages: [remote-connect](../../../../docs/features/remote-connect.md), [drag-drop-and-uploads](../../../../docs/features/drag-drop-and-uploads.md).
