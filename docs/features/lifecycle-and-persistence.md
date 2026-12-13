# Lifecycle & persistence

Sessions are **daemon-owned processes**, and windows are views onto them. Disconnecting or
quitting the client leaves sessions running while their host and daemon remain alive. A remote
host can keep working while your laptop sleeps; work hosted on that laptop pauses with it.
Compute work also ends when its allocation ends. Reconnecting to a live session restores its
view. After a daemon restart, the **session ledger + restart handoff** resume conversations
and respawn shells as new processes; they do not preserve the old terminal screen or process memory.

**Where it lives:** `crates/chimaera-server/src/{ledger.rs,lifecycle.rs,persist.rs,update.rs,
state.rs,api/shutdown.rs}`; `Manifest`/`Handoff`/token in `chimaera-core`; CLI daemon-stop in
`crates/chimaera/src/kill.rs`. The two reconnect mechanisms this rests on live with their features:
PTY snapshot-on-attach ([terminals.md](terminals.md)) and the chat seq-journal gap-replay
([chat-mode.md](chat-mode.md)).

## Daemon-owned persistence

- **What & when.** Every terminal and chat session is a daemon child, not owned by any window.
  Close a window → the session keeps running on its live host; reopen → it re-attaches to that
  live session. Restarting the daemon follows the restoration path below.
- **Key behaviors.** The **manifest** (`~/.chimaera/manifest.json`, 0600, carries the bearer token) is
  the single source of truth for "is a local daemon running". Terminals rebuild from a server-side
  snapshot; chat rebuilds by replaying the journal gap. Chat sessions survive a *disconnect* — the chat
  WS handler just exits the socket task when the client leaves, never killing the driver — **and** a
  daemon restart, which the ledger now resurrects them across (see below).
- **One daemon per state dir.** `serve` refuses to start when the manifest's daemon is provably
  alive (live pid **and** an HTTP answer on its port — a crash leftover or recycled pid doesn't
  block startup): a second daemon over the same ledger would respawn every session again as
  duplicate agent processes. Parallel daemons are sanctioned only via distinct `CHIMAERA_HOME`s.
- **Hot state on Windows.** Per-session agent files (settings, MCP config, statusline) live in the
  runtime dir, which the OS scrubs on Unix. Nothing scrubs `%LOCALAPPDATA%\chimaera\run`, so past
  the one-daemon refusal and before resurrection, `serve` removes every session's set whose files
  all sat untouched for 3 days (`agents::sweep_runtime_files_at_start`), and prelude files a crash
  left under `preludes\` once untouched for an hour (`environment::sweep_stale_preludes`); a
  resurrected session writes any file it lacks.
- **This build's own executable.** Right after that, in the background, a release `serve` places
  its executable under `~/.chimaera/builds/<build id>/`. Daemons on the same home share the
  copy. On macOS the native app keeps an independent signed bundle so folder permissions stay
  with the installed app. Once the copy has proved it runs, the sessions it starts or resurrects
  name it in their hook commands, so replacing the daemon's binary under them can't break them
  (until then, and always for a development build, they name the daemon's own path). The restore
  of the last daemon's sessions runs in the same moment, so it waits for the first attempt, 5 s at
  most (`pin::first_outcome`); the daemon's serving never waits. A running
  daemon touches its build hourly; builds untouched for 2 days are swept at start and daily
  ([agents](agents.md#attention-hooks-claude-tui), `agent_hook/pin.rs`).

## Session ledger + restart handoff

An [automatic remote update](remote-connect.md) can restart an idle daemon with restorable
sessions. Open shell tabs return in new processes. The remote update waits for a ready
prompt and for dependent jobs to finish. On Linux an independent background job that
ignores hangups and has its streams redirected can outlive the shell. The new shell
cannot bring that job to the foreground.

- **What & when.** A daemon restart stops the shells and agents it owns. A
  continuously-reconciled `sessions.json` records each session's *semantic* identity (workspace, cwd,
  agent kind, **surface** (term/chat), native conversation/thread id + transcript path, chat model,
  pinned name, dims, theme, a plain terminal's shell program, linked-terminal edges). On boot the daemon **resurrects**: shells respawn at
  their last cwd, claude TUI agents respawn with `--resume`, an Antigravity TUI whose conversation id
  its statusLine reported respawns with `agy --conversation <id>` (with none it retires to Recents; a
  Codex TUI always does, since it never confirms which thread it is on), **chat sessions respawn as chat** through
  `chat::resurrect_chat`, retaining all five providers' native handles (Claude `--resume`, Codex
  `thread/resume`, ACP session load/resume) and replaying the on-disk journal. Native resume
  still depends on the provider accepting that handle. Sessions Chimaera cannot resurrect live retire
  into Recents; a row resumes when its native handle was captured, otherwise its tooltip honestly
  says that this specific row must start fresh. A finished Codex chat carries its `ChatInfo` thread id
  into Recents before the chat registry entry is removed.
  Before it brings agents back, the daemon looks for their binaries once with a patient
  login-shell budget (75 s, `launcher::warm_for_restore`): a shell that is slow right after a
  restart no longer retires every chat through a 6 s check each. A shell that does not answer
  even then retires them, as before.
- **How it's used.** No route — this is boot/shutdown lifecycle, gated by `daemon.restoreSessions`
  (default true). The daemon keeps a **handoff** (port + token) current while it serves — written at
  listen time, refreshed every 30 s, and written again at a graceful stop — so a successor daemon
  rebinds the same port with the same token, after a planned restart or a crash alike: ssh forwards
  stay valid and every client (a plain browser tab included) heals with a plain reconnect.
- **Where it lives.** `ledger.rs` (`LedgerEntry`/`LedgerAgent` incl. `ui`+`model`, `snapshot` — now
  enumerating `state.chat` alongside the PTY roster — `plan_restore`, `resolve_resume`, `respawn`,
  `retire_to_recents`), `chat.rs::resurrect_chat` (the chat spawn recipe), `lifecycle.rs`
  (`Handoff::consume`/`rebind`), `state.rs` (the `restored` watch gate).
- **Threads survive it.** An agent entry carries its lineage (`LedgerAgent.lineage`: the
  conversation's `origin`, its `parent` and its rail `rank`), so a restart brings a thread back
  under the same agent and keeps the order and nesting the user made by dragging rows
  ([agents.md](agents.md#threads--conversations-under-an-agent)). `rank` is the session's own:
  Recents does not keep it, so a conversation reopened from Recents is a new row at the end. A
  thread suggestion card is a chat journal event (`AgentEvent::ThreadSuggestion`), so it comes
  back with the chat after a restart or a reopen, in the state it was left. Additive: an older
  ledger has none, and those sessions come back as rows of their own.
- **Key behaviors.** The ledger stores **no argv** — resurrection rebuilds commands through the normal
  spawn path so hook URLs / shims / themes match the *new* daemon. A plain terminal's `shell` (the program it ran, additive: an older ledger has none) is the one exception: it restarts the same shell while that program exists, else the [`terminal.shell`](terminals.md#choosing-the-shell) setting. **Session ids are preserved**, so
  persisted layout tabs and open windows rebind without id migration. Linked-terminal edges
  restore only when both endpoints appear in the restored PTY roster; chat-agent links currently
  need re-granting (see [linked-terminals.md](linked-terminals.md)). A
  recorded claude resume id is a *claim*, not a promise — restore verifies the transcript on disk first
  (claude 2.1.204 interactive sessions persist no transcript, so a missing file boots fresh, not "No
  conversation found"). The check follows the conversation wherever claude filed it: the
  hook-reported transcript path (recorded for chats and terminals alike), the session's own cwd (a
  worktree it started in), the root, and the root's Claude worktrees
  ([agents.md](agents.md#where-each-agent-keeps-a-conversation-resume-from-any-folder)). A resumed
  claude chat reports its id only with its first turn, so until then the ledger keeps the id it was
  resumed from — a chat restarted twice without a turn between still resumes. A client connecting mid-restore waits `wait_restored()` (cap 15s) so it never
  prunes still-respawning tabs. A busy handoff port after ~5s falls back to an OS-assigned port (stay up
  on a fresh port rather than die); a handoff older than 120 s (a daemon dead for longer) is dropped and
  the successor mints a fresh token; an explicit conflicting `--port` wins.
- **Chat journals survive the restart too.** The chat-journal dir budget (100 MiB / 200 files) waits
  for restore (`ledger::consume_boot` → `chat::prune_journals`): until a ledgered chat respawns it is
  live nowhere, yet its journal is what it replays and resumes from. After that the budget evicts
  history oldest-first but never a live session's journal — an idle resurrected chat is routinely the
  oldest file in the dir.
- **A retired Mastermind waits.** While `mastermind.enabled` is off, restore does not respawn a
  workspace's bound Mastermind chat: the ledger keeps its entry dormant (`ledger.rs` `park`), every
  ledger write carries it, and its journal stays out of the prune (`dormant_ids`). Switching the
  setting off stops a live bound Mastermind the same way, without retiring it to Recents or
  unbinding it (`take_parking` in the chat exit path; a stop clears the parking marks); switching
  it on respawns each dormant entry that is still bound, and the entry leaves the dormant list only
  once its session is back (`mastermind_switched`). Switches and a restore's respawn of a bound
  Mastermind are serialized under one lock (`SWITCHING`), each acting on the setting as it reads
  then, and after every such respawn the setting is checked again, so a switch during boot or
  during a spawn ends in the state the setting asks for. While the setting is off,
  `PUT /workspaces/{id}/mastermind` answers 409 and `DELETE` still works. A dormant entry whose
  binding no longer names it — unbound by `DELETE`, re-bound by a `PUT` whose successor is
  confirmed bound, or its workspace removed — is dropped (`forget_unbound_dormant`, also on every
  ledger write); while a `PUT` is still spawning its successor (it may roll back) the entry is kept.
  So it never respawns as an ordinary chat. See [dashboard.md](dashboard.md#the-mastermind-panel).
  Restore also parks a bound Claude or Codex Mastermind whose launch settings exclude
  Chimaera’s MCP tools. See [the MCP server](linked-terminals.md#the-mcp-server).
- **A stop during restore loses nothing.** Restore is sequential, and the boot entries it has not
  settled (respawned, retired or dropped) stay *pending*. A stop that lands meanwhile ends restore at
  the next entry (`resurrect_chat` and the PTY respawn also check `stopping` before they spawn, and no
  restart pick-up is sent once stopping); the final flush waits for it for at most 5 s — well inside
  the app's and the remote stop's ~10 s budget, past it the entry in flight stays pending — and writes
  the live sessions plus every pending entry verbatim — a live row wins by id, a pending
  row is skipped when a live row of the same agent resumes the same native conversation, and a chat
  that landed during the stop keeps its old carryover until its process reports its own. Nothing
  retires to Recents, the journal budget waits for the next boot, and the successor restores each
  entry once. A crash meanwhile leaves the old file: nothing writes the ledger before restore ends.

## Sleeping chats

- **What & when.** An open chat that sat idle for an hour has its agent process stopped and stays
  exactly where it was: the same row in the rail, the same tab, the same transcript. A Claude Code
  process holds about 260 MB and a Codex one about 420 MB, so a rail of idle chats no longer costs a
  process each. The next thing said to the chat starts the process again on the same conversation:
  a message you send, the first key typed in its composer, a header pick (model, mode, effort), or
  another agent's message. Nothing marks a sleeping chat; a message sent to one shows at once, with
  the quiet "Starting…" line where "Thinking…" would be until the agent answers (about a quarter of
  a second for Claude Code, half a second for Codex, a second and a half for Antigravity). Closing a
  sleeping chat retires it to Recents like any other.
- **What keeps a chat awake.** A turn in progress, a message waiting to be delivered, an open
  permission or question card, background work, a scheduled wakeup or job, a goal that is not
  paused, the Remote Control bridge, a view switch, a worktree still being checked out. Codex and
  Antigravity report no background work, so for them a command that was started and has not
  finished keeps the chat awake while its process still runs. On Unix an incomplete process
  snapshot also keeps the chat awake until a later check. A program a command left running
  after it returned (a detached server or job) is not seen: when the chat sleeps, the stop ends
  it with the rest of the agent's process tree, so keep such a program in a terminal instead.
- **What a woken chat keeps.** The conversation, its model, effort, mode, auto-compact pick,
  ultracode and thinking switch, the MCP servers you switched off, and what you allowed "for this
  session": Claude Code's session rules and added folders are handed back to the new process, a
  Codex "Allow for this session" answers the same request again without a card, and Chimaera's own
  "Allow for this session" on an Antigravity tool holds. Your own MCP servers start again with the
  process, and Claude Code's `SessionStart` hooks run again as for a resumed conversation.
- **Which chats.** Claude Code, Codex and Antigravity sleep by themselves. Cursor and Grok Build do
  not (a Cursor resume takes several seconds); the rail's right-click **Sleep** works for
  every chat and says why when a chat has to stay awake. Sleep on a chat that is already asleep
  does nothing and reports no error.
- **On Windows.** A sleep stops the agent with its whole process tree (its Job Object), as
  closing the chat does: Claude Code first gets Ctrl+Break, and a window the agent opened, such
  as a sign-in browser, stays open. Codex and Antigravity commands still running are read from
  the Windows process table; a process Chimaera may not ask its age (a command sandbox
  account's) counts from when Chimaera first saw it, so one left over from an earlier command
  no longer keeps the chat awake. Antigravity chats sleep only when asked, and a restart starts one
  that was awake at once: on Windows `agy` takes 29 to 75 seconds to start while the computer is
  busy.
- **Setting.** `agents.sleepAfterMinutes` (Settings → Agents; default 60, 0 = never). The hour is
  how long Claude's prompt cache lasts on a subscription, so a chat woken later would have paid to
  read its context again either way.
- **After a daemon restart.** A restored chat with nothing to pick up comes back asleep: its row
  and transcript are there at once and its process starts with the first thing said to it, so a
  restart no longer starts every open chat's agent together. A chat that was asleep when the
  daemon stopped comes back asleep for every agent, Cursor and Grok Build included and with the
  setting at 0 (the session ledger records it); an awake one comes back asleep only where chats
  sleep by themselves. A chat the restart cut off mid-work, or one holding scheduled work, a
  running goal or the Remote Control bridge, starts at once as before
  ([Restart carryover](#restart-carryover-chat-sessions)).
- **Where wired.** `crates/chimaera-server/src/chat/sleep.rs` (the idle sweep, the wake,
  `POST /api/v1/sessions/{id}/sleep`), `ChatManager::{sleep, wake, busy}` in
  `crates/chimaera-agent/src/lib.rs`, each driver's session grants, and the chat store's `asleep`
  state in `web-ui/src/lib/chat/store.svelte.ts`. Contract:
  [cross-agent.md](../../crates/chimaera-agent/protocol/cross-agent.md#sleep-and-wake).

## Reopening keeps the conversation's view

The default view applies only to new conversations. Saved chats reopen in chat, saved terminal
conversations reopen in terminal, and legacy entries without a view default to terminal. This
prevents upgrades or a changed launcher preference from migrating old CLI conversations into chat.
A failed resumed handshake remains visible in chat; it never automatically reroutes the saved
conversation. All five chat providers retain their native resume handle through the ledger.

## Restart carryover (chat sessions)

- **What & when.** Resuming the conversation brings back what the agent *said*, not what its process
  *held*. On an update or restart, each chat also comes back with the parts that die with the
  process: supported native controls such as the **Remote Control bridge** (on if it was on, off if you turned it off — this wins over
  `chat.remoteControlAtStart`), **ultracode**, and, when the restart cut work off, **one message to
  the agent** listing what stopped — a turn that was still running, and background commands,
  monitors, workflows and background agents — asking it to restart each one the way it started it
  (skipping only what is clearly no longer needed, and saying so) and carry on.
- **How it's used.** Nothing to do. The message appears in the transcript as a user bubble tagged
  **sent by chimaera after a restart** and starts a turn on your account. It is sent only when work
  was actually cut off and the conversation really resumed (a chat that had to boot fresh has no
  memory of that work), never to a workspace Mastermind or a cluster workspace job (those restored chats wait for
  the user), and not
  again within 10 minutes of the chat's last one — a daemon crashing in a loop would otherwise start
  a billed turn on every crash. Setting **Pick Up Interrupted Work After a Restart**
  (`chat.resumeAfterRestart`, default on) turns the message off; the bridge and ultracode come back
  either way. Model, effort and mode already came back through the journal index.
- **Where it lives.** `chimaera-agent` `lib.rs` (`Carryover` — folded per session from the event
  stream, read by `ChatManager::carryover`; `command_as` stamps a daemon-sent message's
  `UserMessage.origin = "restart"` via the Send↔echo reservation), `ledger.rs`
  (`LedgerAgent.carryover`), `chat.rs` (`resurrect_chat` → `RemoteControlAtStart` +
  `SpawnSpec.initial_ultracode`; `pickup_message` / `restart_message`; `stop_all_for_exit`),
  `lifecycle.rs`.
- **Key behaviors.** A graceful stop now **ends chat agents cleanly** before the daemon exits
  (SIGTERM, stdin closed, the 3 s kill grace, then SIGKILL) instead of the runtime's drop-time
  SIGKILL. That matters because Claude Code starts its background shells and Monitors detached: a
  SIGKILLed claude leaves them running on the host (a dev server holding its port, a monitor's
  command that never ends), and the resumed agent would then start each one a second time. On
  SIGTERM claude stops them itself and exits in ~0.3 s (PROTOCOL.md Pass 32). The same SIGTERM-first
  stop now applies to every chat stop chimaera makes — closing a chat, a view switch, a rewind —
  where a bare stdin close used to leave the shell running and wake a turn. On Windows, Claude's
  SIGTERM is a Ctrl+Break into its own hidden console; it exits 0 in 0.4–0.7 s with its background
  shell gone (Pass 80). This runs after the
  ledger's final flush, and with
  `stopping` set: the ledger reconciler stops writing, and the chat exit path and the agent watcher
  retire nothing, so the deliberately ended chats stay in the ledger and never land in Recents.
  Measured: 0.19 s to stop with two chats (fake agents), 0.84 s with a real Claude 2.1.283 chat whose
  background `sleep` ended with it; after the restart that chat's agent restarted the command itself. A crash still leaves whatever the process
  held; the ledger's last reconcile (≤ 5 s old) still carries it. TUI sessions are out of scope —
  claude resumes there with `--resume`, but nothing types into a PTY on the user's behalf.

## Graceful shutdown & close-all

- **What & when.** End every session (daemon stays up), or end everything and stop the daemon.
- **How it's used.** `DELETE /api/v1/sessions` kills all sessions; `POST /api/v1/shutdown` kills all then
  stops the daemon. SIGINT/SIGTERM does the same graceful stop, and so does SIGHUP (a closed terminal
  or dropped ssh session in front of a foreground `chimaera serve`), unless the daemon started with
  SIGHUP ignored: `--daemonize` ignores it before detaching, because sshd hangs up on a remote start.
  (`run()` reads that disposition first thing, without changing it, so no child ever inherits a
  disposition the daemon did not choose.)
- **On Windows**, where there is no SIGTERM, `POST /api/v1/stop` (bearer-authed) is the graceful
  path SIGTERM takes on Unix: ledger final flush plus the restart `Handoff`, so sessions come back on
  the next start. `chimaera kill` and the app's updater use it, falling back to `TerminateProcess`
  (sessions lost). `shutdown` is unchanged. Child process trees end via Job Objects
  (`chimaera_core::proc::ProcessTree`) rather than process-group signals; the graceful stop's last
  step hangs every terminal up (`SessionManager::hang_up_all_for_exit`), so its console programs end
  and the programs with windows it started live on, as with a closed tab
  ([what a closed tab ends](terminals.md#kill--last-words)); a daemon that dies instead takes
  everything its terminals started with it. A sign-out, restart or
  shutdown runs the same graceful stop: `WM_ENDSESSION` to a hidden window the detached daemon owns,
  or the console's close/logoff/shutdown event for a daemon in a console (`session_end.rs`).
- **Where it lives.** `api/shutdown.rs` (`delete_all_sessions`, `shutdown`, `kill_all_chat`),
  `lifecycle.rs::shutdown_signal`.
- **Key behaviors.** Both stop **chat drivers too** (`SessionManager::kill_all` only covers PTYs — chat
  agents would otherwise keep running and billing). `shutdown` SIGHUPs everything, replies at once (the
  caller's tunnel is about to drop with the daemon), then outlasts the kill-escalation grace before
  tripping the graceful-stop future so a session that ignores SIGHUP isn't orphaned. A graceful stop
  flushes the ledger (which now carries chats for resurrection), writes the handoff, and removes the
  manifest — it must **not** retire chats here (that would strip their workspace mapping and the
  reconciler would drop them). The *deliberate* close-all/`shutdown` above still kills chat drivers.
- **An upload in progress does not survive a restart, and leaves nothing.** Open uploads live in the
  daemon's memory; each has a record under `<data dir>/uploads-open/`. At boot the next daemon
  removes the hidden temp file each record names (`upload::chunked::spawn_boot_sweep`), and the
  window sends the file again from the start
  ([drag-drop-and-uploads.md](drag-drop-and-uploads.md#os-desktop-file-drops)).

## Update awareness (daemon-side)

- **What & when.** The daemon checks its own GitHub releases a few times a day and reports whether a
  newer chimaera exists — so even a browser-only user learns about updates from the daemon they're
  already talking to. *Applying* updates stays with the clients (the app's signed updater;
  `chimaera connect --update-daemon`).
- **Where it lives.** `update.rs` (`get_update`, `run_checker`, `check_now`). Route `GET /api/v1/update`
  (`?refresh=true` = "check now") + an `update` frame on `/ws/events`.
- **Key behaviors.** Transport is a bounded `curl` subprocess (10s, 1 MB) — the one HTTP client every
  HPC site ships and proxies. Check interval 6h with a 60s initial delay (staggers login nodes booting
  together). Dev builds (version `0.0.1`) stay silent and off the network unless `CHIMAERA_RELEASES_API`
  overrides; users can disable with `update.autoCheck` (an explicit `?refresh=true` still runs — the
  setting governs phoning home on its own). Test knobs: `CHIMAERA_RELEASES_API`,
  `CHIMAERA_UPDATE_CURRENT` (also reported as `current`, so a dev build exercises the whole UI).
- **A failed check is reported as one.** The status carries one `state` word
  (`unchecked | current | available | failed`), `checked_at` (last attempt) vs `succeeded_at`
  (last answer), the failure in plain words (`error`: curl's own diagnosis minus its prefix; a
  GitHub 403/429 is named as the rate limit a shared login-node address hits), `dev`, and
  `interval_secs`. A known newer release outranks a later failed re-check — the release didn't stop
  existing. Every finished check moves the epoch, so windows' "checked 2h ago" stays true. Checks are
  serialized (`AppState.update_check`): a "check now" landing mid-check waits and reuses that answer.
- **Where it shows.** The update toast ([native-app.md](native-app.md#update-toast)), Settings → Updates
  ([settings.md](settings.md#updates-status)), and the home screen's version stamp — "· \<new\>
  available" in accent when a release is known, a hover that says when it last checked, and a click that
  checks now.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Sleeping chats — why they exist
_Captured 2026-12-10 from the maintainer's messages while it was designed and built, answering issue #577. The questionnaire was not run._

- **Problem it solves.** Every open chat held a full agent process, and the only way to give the memory back was to close the chat, which also put it out of reach of other agents.
- **It must be automatic and invisible.** Open chats stay open and go idle by themselves; nothing in the rail or the pane says so, and nothing has to be set up. "No new UI by default." The right-click **Sleep** exists because the issue's author asked for a switch, not because the feature needs one.
- **Waking must not be felt.** Coming back to a sleeping chat never reloads the pane; the transcript stays on screen, and a slow start hides behind the same quiet line that "Thinking…" uses. Typing is enough to start it.
- **A sleeping chat stays reachable.** Other agents can message and wake it; only a chat the user closed, in Recents, is out of reach.
- **Never while something would be lost.** The agent must not be waiting for anything, and nothing it scheduled may fail because it slept.
- **Approvals survive.** Losing "allow for this session" on a wake would be "horrible", so what the user allowed is carried into the new process. Losing the state of the user's own MCP servers is acceptable.
- **Cursor stays awake by itself** because its resume is slow; sharing one Codex or Antigravity process between chats was set aside, since a crash would then take every chat with it.
- **Next.** Compacting a large conversation before it sleeps, with each agent's own compaction only, so a late wake does not pay to re-read a full context.

### Why persistence is the central bet
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** "Close the laptop, nothing dies" — tmux's ownership model, the exact inverse
  of code-server's failure. The daemon owns everything; windows are just views.
- **Core.** This is *the* core bet, and several mechanics are load-bearing, not conveniences: session
  ids are preserved across a restart so layout/links rebind with no migration; graceful shutdown
  **force-kills sessions first, then waits the SIGKILL grace** (a HUP-ignoring agent would otherwise
  reparent to init and survive); the ledger stores no argv (it rebuilds via the normal spawn path so
  the new daemon's hooks/shims/themes match).
- **Improvable.** Chat-session resurrection across a restart (the former `sv-11` follow-up) now
  ships — see the capture below; its resurrect-vs-retire mechanics remain an improvable UX detail.
- **Do not change:** never-silently-kill; daemon-owns-everything / windows-are-views; the
  force-kill-then-grace shutdown mechanism.

### Chat resurrection across a daemon restart — why it exists
_Captured 2026-07-12 (from the maintainer)._

- **Problem it solves:** native feel — nothing more. A restart (update / crash / `kill`) that lost
  your chats would break "close the laptop, nothing dies"; chats must be daemon-owned and come back
  like the TUI because *"it should be the native workspace."*
- **How settled it is:** the *behavior* — a restart brings your chats back — is the aim and a
  promise (*"yes, that is what I am aiming for"*). The specific mechanics are *"more just a UX,"*
  not a contract.
- **Deliberately open / where it may go:** the resurrect-resumable-live / retire-the-rest policy is
  a UX detail, free to improve toward a smoother experience.
- **Do not change (or: open to change):** *"keep a smooth UX for the user"* — don't regress the
  core "never silently lose a chat" property (the daemon-owns-everything bet above). Grade: an
  **addition** — the exact resurrect-vs-retire mechanics can change if improved.

### Restart carryover — why it exists
_Captured 2026-09-25 (from the maintainer)._

- **Problem it solves:** updating should not cost you where a chat was — *"just nice, to be able to
  update more consistently."* A chat that comes back with its bridge, ultracode and cut-off work
  picked up makes an update something you just do.
- **How settled it is:** *"not at all — whatever is best UI / UX."* Every mechanic is provisional:
  the automatic message and its on-by-default setting, the "restore unless clearly no longer needed"
  wording, the 10-minute loop guard, and SIGTERM also ending background work on a view switch or
  rewind.
- **Deliberately open / where it may go:** what is left out (TUI sessions, the UI-only thinking
  toggle, queued-but-undelivered messages, codex cross-turn agents) and the Mastermind exclusion are
  fine as they stand; the aim is *"as seamless an experience as possible."*
- **Do not change (or: open to change):** open to change — *"this can change."* Grade: an
  **addition**; improve it toward a smoother update freely. The one thing it serves is the core bet
  above: a restart never silently loses a chat.

### Update status — why it exists
_Captured 2026-09-26 (from the maintainer)._

- **Problem it solves:** *"just so that it makes it more clear whether there is an update"* — of the
  chimaera binary and the rest (the app, the agents). A failed check used to look exactly like "no
  update", and nothing ever said "you're up to date".
- **How settled it is:** only the honesty is settled — the status must be honest. The surfaces
  (Settings → Updates, the toast's copy, the clickable version stamp, the Check for Updates… menu
  item) are **additions**, free to improve.
- **Deliberately open / where it may go:** nothing specific — open to improvement in any direction.
- **Do not change (core bets):** *asking always answers* — an explicit check always gets a visible
  answer, "You're up to date" included; and *asking beats snooze/skip* — an explicit check shows what
  it found even when that version was snoozed or skipped. Everything else here is an addition.
