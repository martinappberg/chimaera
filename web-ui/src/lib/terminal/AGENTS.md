# web-ui/src/lib/terminal — the PTY client stack

Orientation for coding agents. This area owns the browser half of a terminal: the xterm pool, the per-session PTY socket, path and URL links, predictive local echo, and the terminal-only window. It does not own terminal state: the daemon holds the grid and sends snapshots (`crates/chimaera-pty`). It does not own structured chat: a session shown as chat lives in `chat/`. Parent map: repo-root [AGENTS.md](../../../../AGENTS.md). Rules: [.claude/rules/web-ui.md](../../../../.claude/rules/web-ui.md). Feature pages: [terminals](../../../../docs/features/terminals.md), [linked-terminals](../../../../docs/features/linked-terminals.md).

## File map

| File | What it owns |
|---|---|
| `termPool.ts` | The facade App imports on every route. Synchronous reads stay synchronous; mutations queue behind one cached dynamic import of the runtime. `PoolHandlers` is the callback contract with App. |
| `termPoolRuntime.ts` | The pool: one warm xterm `Terminal` + `SessionSocket` per session id, `show()` / `release()`, the hidden stash, the LRU cap (`POOL_CAP = 12`), per-container refits (80ms debounce, off during a divider drag), and `hoistStyles`. |
| `parkedBuffer.ts` | Pure state machine for a parked terminal's output: buffering, awaiting-snapshot, desynced. |
| `ws.ts` | `SessionSocket`: the per-session PTY WebSocket (auth with grid dims, binary output, resize, park/unpark, resync). Reconnect policy comes from `net/reconnect.ts`. |
| `Terminal.svelte` | The pane view: mounts the pooled terminal into its host element, plus find. |
| `TerminalWindow.svelte` | A terminal-only window (`term=` hash param) for a cluster login-node shell. Links are off. `main.ts` loads it with a dynamic import, so it is not in every window's entry. In the Windows app the stage starts below the page-drawn title bar (`layout/windowChrome.ts`), and the window claims F5 (reload, plain: it holds no edits) and F11 (full screen) in capture itself, since no native accelerator carries them and App is not mounted here; while the terminal has focus both go to its program (`shared/keys.ts` `windowKey`), and the app menu's items still reload and go full screen. |
| `links.ts` | File-path links: parse with `shared/fileRef.ts`, validate in batches with `POST /fs/validate`, cache verdicts, open on click. On a Windows host also UNC paths (`unc: true`; the daemon decides which servers it may touch), spaced drive/UNC paths a line delimits (`spacedPaths`) and `Get-ChildItem` table entries joined onto their `Directory:` header (`powershellEntry`, hover only). |
| `urlLinks.ts` | Underlines only proxyable URLs (loopback, or a host with an explicit port) and opens them in a browser pane. |
| `localEcho.ts` | Predictive local echo as a ghost overlay on high-RTT remote links (`LOCAL_ECHO_MIN_RTT_MS = 45`). |
| `terminalKeys.ts` | macOS Option+Left/Right → readline Meta-b/f, outside full-screen TUIs; `pasteChord`, the paste chord per platform (Windows: Ctrl+V and Ctrl+Shift+V; other non-mac: Ctrl+Shift+V, bare Ctrl+V stays ^V; macOS: none, Cmd+V is native). The client's platform decides, by design: a Windows client pastes on Ctrl+V in a remote Linux shell too, and ^V is lost there (vim visual-block, readline quoted-insert). `termPoolRuntime.ts` `registerTerminalClipboard` lets the browser's own paste run for it (no `preventDefault`), so bracketed paste, `Terminal.svelte`'s image upload and the provenance listener all see it. Copy (`copyChord`): Cmd+C on macOS, Ctrl+Shift+C elsewhere, only with a selection; on a Windows client bare Ctrl+C copies too, as in Windows Terminal, and only while there is a selection (then cleared, so the next Ctrl+C interrupts), by the client's platform as paste is, so also in a remote Linux shell. |
| `terminalMetrics.ts` | Font settings and cell measurement without loading xterm (`estimateSize`). |

Tests: `*.test.ts` beside the modules. `net/fixtures/wire/pty-socket.json` + `pty-types.json` (written by the daemon's tests) go through `SessionSocket` in `net/wireFixtures.test.ts`: the text-frame vocabulary of `/ws/sessions` as the daemon sends it.

## State owners

| State | Owner | Who mutates |
|---|---|---|
| The pool (`Map` of entries: xterm, socket, parked buffer) | `termPoolRuntime.ts` | Its functions only, through the `termPool.ts` facade. |
| Session title, exit, selection | App, through `PoolHandlers` callbacks | App. |
| Terminal grid, scrollback, cwd, busy state | The daemon | The daemon. The client never serializes the grid. |

## Invariants / gotchas

- **Terminal state is server-side.** Never serialize the xterm grid (root AGENTS.md). A reconnect or adopt gets a fresh snapshot from the daemon.
- **xterm instances are plain objects, never `$state`.** `previews/DiffView.svelte` and `previews/buffers.svelte.ts` cite this rule.
- **Parked terminals buffer and do not parse.** Parking is an explicit lifecycle flag (`release()` parks, adopt unparks). Do not derive it from DOM position: a drag-out can move DOM without a release (`termPoolRuntime.ts` header).
- **Attach, park and focus keep their call order.** Moving the xterm element drops its focus, so a park that lands after a focus loses the keyboard with no sign of it. Once the runtime is loaded, `termPool.ts` calls `show`, `release` and `focusTerminal` straight through; only calls made before that queue.
- **A desynced parked buffer forces a resync on adopt.** The latch clears only after a resync was issued (`parkedBuffer.ts` header).
- **A parked attach omits grid dims.** A hidden window's stale dims must never reflow the server grid (`ws.ts`, `SessionSocketHandlers.parked`).
- **Resize before reset.** When the server tags a resync with its grid, resize to that grid before the snapshot is written (`onReset` doc).
- **Input frames drop while the socket is down.** `sendText` returns `false` then, and the caller falls back to a one-shot socket. See the rule bullet "Never lose a user action to a closed socket".
- **Only a click submits.** Context-bridge references carry no newline; a chat's Run button (`chat/runCommand.ts`) ends in Enter, waits for a new shell's prompt first, and reuses only a shell at its prompt (App's `runOnce`).
- **Only real files underline.** `links.ts` validates every candidate with the daemon. General web URLs are not linkified (`urlLinks.ts` header).
- **Local echo is a ghost, never buffer state.** The xterm buffer holds only what the server sent (`localEcho.ts` header).
- **xterm plants a `<style>` element.** `hoistStyles` moves it out of the re-parented element. See the rule bullet "Hide with opacity + inert".

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/terminal
```

Resize, reconnect, park, and resync bugs pass unit tests and fail live. Drive the real PTY in the isolated preview (**verify-app**).

## Neighbours

[net](../net/AGENTS.md) · [layout](../layout/AGENTS.md) · [browser](../browser/AGENTS.md) · [shared](../shared/AGENTS.md) · [chat](../chat/AGENTS.md) · daemon side: [chimaera-pty](../../../../crates/chimaera-pty/AGENTS.md).
