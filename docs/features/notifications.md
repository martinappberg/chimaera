# Notifications & attention

How Chimaera tells you something happened while you were looking elsewhere: an agent
**finished** its turn, is **blocked on your approval** (a permission, a plan, a question),
stopped on an **error** or a **usage limit**, or **sent you a message** itself through its
`notify` tool. The daemon decides *what happened*; the native app turns it into real OS
notifications (with the app in the background, for every workspace on every open daemon), a browser tab
into Web Notifications; and inside the workbench the same facts show as the approval count
and the unread mark.

**Where it lives (shared):** daemon `crates/chimaera-server/src/notices.rs` (the feed, the
edge watcher, `GET /api/v1/notices`, the `notify` tool's back half) with the words stashed by
`chat.rs::note_for_notices` / `agents.rs::note_for_notices`, and the tool in `mcp.rs`. Native
shell `crates/chimaera-app/src/shell/notices.rs` (per-daemon watchers, suppression, click
routing, Dock badge, tray counts) over `crates/chimaera-app/src/notify.rs` (the platform
APIs; Windows in `notify/win.rs`, its taskbar badge and flash in `notify/taskbar.rs`). UI `web-ui/src/lib/workspace/notices.ts` (browser delivery), the `notices` frame in
`net/events.ts`, the notification bridge in `net/native.ts`, `settings/NotificationStatus.svelte`,
and in `App.svelte` the view reporting + `focusFromNotification`.

## The notice feed (daemon)

- **What & when.** Discrete "a person may want to know this now" events, one per real state
  edge of an agent session: `done` (running → finished), `input` (the turn ended waiting on
  you), `permission`, `question`, `error`, `rate_limited`, `agent` (the `notify` tool), and
  `wake` — another agent's message waiting for the user's OK to wake an idle agent ("Message
  waiting", subtitle "Message from ⟨sender⟩"; one per new wake request, pushed by
  `comms.rs`, never by the state watcher — [agent-communication.md](agent-communication.md#wakes-and-wake-requests);
  a proposed thread's waiting report asks nothing and sends none).
  Each carries the session's display name, its workspace, a state phrase, and a body quoting
  what it was about — how the final reply starts, the permission line ("Bash: rm -rf build"),
  the question, the error — and `quiet`, true for an interim turn end (below): consumers
  post those without sound.
- **How it's used.** Consumers pull it: the native shell long-polls `GET /api/v1/notices`
  (bearer-authed) once per daemon it has open; browser tabs get `{"type":"notices"}` frames on
  `/ws/events`. Which kinds exist at all is the daemon's `notifications.*` settings (so every
  consumer agrees).
- **Where it lives.** `notices.rs` (`Notices` store, `run` watcher, `get_notices`,
  `frame_since`, `push_agent_notice`, `push_wake_notice`); the record fields `AgentRecord.notice_note` /
  `reply_draft` (`agent_state.rs`).
- **Key behaviors.**
  - **One detector, every surface.** Agent state is written by claude hooks, chat protocol
    events, and the transcript watcher (claude chats get two of them), so notices are NOT
    emitted at the write sites: one watcher diffs `AgentRecord.state` on every change wake
    (plus a 1s backstop) and sees each transition once, whichever writer caused it. First
    sight of a session is a baseline, never an edge — a daemon restart does not re-announce
    resurrected sessions.
  - **Settle before speaking.** An edge becomes a notice only after holding ~0.8s: an
    auto-approved permission or a reply the instant a turn ends never alerts, and a turn end
    the agent immediately follows with "waiting on you" arrives as one `input` notice. The
    Mastermind is never announced (its dock owns its attention).
  - **Interim is quiet.** A turn that ends while its background work still runs — a chat's
    background tasks and cross-turn subagents (`ChatInfo::background_running`), a TUI's
    hook-tier subagents — is posted once as a `quiet` `done` with the phrase "Still
    working", and stays pending, re-checked each second. When the work ends and the agent
    is still finished, the real "Finished" follows (with sound, and the words it kept); an
    agent that resumes instead cancels it, and its next turn end speaks. Work that never ends
    on its own (a dev server, a watcher) is waited on for 15 minutes at most; after that the
    quiet notice was the turn end's only one. A `done` is not posted at all, quiet or not,
    between `/loop` ticks (a scheduled wake).
  - **Decisions wait.** A turn that ends having raised or reworded open items (the
    `open_items` tool; `raised_ms`/`updated_ms` since the session's last turn end was settled,
    or since the watcher first saw it) arrives as `input` ("Waiting for you") with the first item's question as its
    body, whether or not background work still runs: a decision outranks an interim end.
    With "needs you" notifications off it stays a plain `done`.
    Items left standing from an earlier turn don't count — the chat and the dashboard
    still show them.
  - **Words ride the record.** Writers stash the descriptive half (`note_for_notices`): the
    chat reply draft keeps the opening of the turn's LAST prose segment (a tool call starts a
    new one), permission/question/error events set their line, TUI hooks contribute the
    Notification message and — on newer claude builds — the Stop hook's final message. The
    watcher consumes the note at the edge, so a stale one never labels a later notice.
    Markdown emphasis is stripped; text is capped at 240 chars.
  - **Bounded, never replayed as news.** A 64-notice ring; ids restart per daemon process,
    so every response carries a `boot` nonce. A consumer with no/mismatched `boot` starts at
    the head (opening the app never replays history); a reconnecting one gets only notices
    younger than 10 minutes. `/ws/events` clients always start at the head.
  - **The long-poll** returns at once for new notices, a changed attention set (`attn` hash),
    or a fresh consumer; otherwise it holds up to `wait` seconds (cap 30). It releases on
    shutdown (`AppState.stopping`) so a held poll never stalls a graceful drain.
  - **The attention set** returned alongside is the live sessions blocked on an approval
    (`needs_permission` — permissions, plan approvals, questions), Mastermind excluded: what
    the Dock badge and the tray count.

## Agent-sent notifications (`notify` tool)

- **What & when.** Every session that has the chimaera MCP server (all five chat providers, Claude
  terminals and eligible Codex terminals) can call `notify(message, title?)` — "ping me when the job finishes" now works. The
  tool description steers agents to use it only for news the user
  asked for or would want while away: turn ends and permission asks are already automatic.
- **Where it lives.** `mcp.rs` (`notify_tool_def`, `notify`, `ALWAYS_ALLOWED_TOOLS`),
  `notices.rs::push_agent_notice`.
- **Key behaviors.** Pre-approved on every chat runtime — Claude via `permissions.allow: ["mcp__chimaera__notify", …]` in the generated
  settings, codex via `SpawnSpec.mcp_auto_approve` (the driver answers those tools'
  elicitations), the ACP chats (Antigravity, Grok, Cursor) via the same `mcp_auto_approve`,
  answered by the ACP driver at the permission request in each agent's live-captured shape
  (PROTOCOL.md Pass 45).
  `ALWAYS_ALLOWED_TOOLS` also holds the read-only document tools, `open_browser`, `update_plan`, `open_items` and the agent browser's read and own-page tools. Rate-limited per session (one per 5s, 20 per hour; the refusal text tells the
  agent why). An agent message supersedes the automatic `done`/`input` notice for the same
  session for 2 minutes, so "notify me when done" pings once, in the agent's words. With
  "Messages from Agents" off, the tool answers that the user turned it off.

## Native notifications (the app)

- **What & when.** Real OS notifications from the shell, posted once however many windows
  are open, for every workspace on every daemon the app has open — including workspaces with
  no window. (Closing the final workspace window opens Home; closing the final local Home window or
  quitting the app stops notifications.)
- **How it's used.** Automatic. Clicking one raises the window already showing that session
  (else a window on its workspace, else opens one) and focuses its tab. Settings →
  Notifications shows whether the OS allows them, with **Allow notifications** (asks now),
  **Open System Settings** (after a denial; on Windows **Open Settings**, at Settings →
  System → Notifications, where Windows keeps the switch: it never asks), and **Send test**.
- **Where it lives.** `shell/notices.rs` (`start`, `watch`, `apply`, `route_click`,
  `mark_seen`, `window_scoped`/`take_pending_focus`), `notify.rs` (macOS
  `UNUserNotificationCenter` + delegate, Dock tile badge/bounce; `notify-rust` on
  Linux), `notify/win.rs` (Windows: WinRT toasts posted directly, and their sound),
  `notify/taskbar.rs` (Windows: the taskbar overlay badge and flash),
  `notify/toast_identity.rs` (whom Windows shows a toast from). Commands: `report_window_view`, `take_pending_focus`,
  `notification_permission`, `request_notification_permission`, `open_notification_settings`,
  `test_notification`; event `focus-session`.
- **Key behaviors.**
  - **One watcher per daemon** (local, each tunnel, each compute-job tunnel), re-reading the
    port + token before every poll (both move on reconnect); a supervisor starts watchers as
    tunnels appear, and a watcher ends — dropping its badge contribution — when its daemon
    goes away.
  - **Never alert from the window you're in.** A notice about any session of the focused
    window's workspace is dropped, whether or not its tab is on screen — the rail's unread
    mark and approval count say which tab needs you. A torn-off window is only its own
    tab, so it covers just the sessions it reports on screen (each pane's active tab; only
    the zoomed pane while zoomed). Sessions in a window that isn't focused DO alert while
    Chimaera is in front — another workspace, or a session on screen in another window
    (even of the same workspace) — unless "Notify While Chimaera Is in Front" is off. macOS
    presents these banners in the foreground (the delegate's `willPresent`). The focused
    window is `shell::window_has_focus`: the foreground window on Windows, where tauri's
    own `is_focused` answers false once WebView2's page holds the keyboard focus, and
    never a minimized one (the last window open stays the foreground window when it is
    minimized to the taskbar).
  - **One alert per session.** A newer state takes back the session's older alert (agent
    messages are kept); a blocker that stops blocking (answered anywhere) takes its alert
    back; focusing a window clears alerts for the sessions it shows. Alerts group per
    workspace in Notification Center (thread id = host + workspace); remote hosts append the
    host to the subtitle. On Windows each toast carries a tag (a hash of its identifier,
    Windows caps tags at 64 characters) and the group `chimaera`, which is how it is taken
    back out of the notification centre; Linux alerts can't be taken back.
  - **Clicks survive a relaunch** (macOS): the notification identifier encodes host, workspace,
    and session, so a click on an alert from an earlier run still routes. On Linux a click is
    heard only by the run that posted it, and on Windows only while the app runs (below). A window opened by a
    click is owed its focus until the page asks (`take_pending_focus`), so the event can't
    race the page's listener.
  - **Dock**: the badge counts sessions awaiting approval across every daemon; a new
    approval bounces the icon once while Chimaera is in the background. Both talk to
    `NSApp`'s dock tile directly, independent of which windows exist.
  - **Windows: the taskbar.** Same count, same setting, same rule for the flash. A desktop
    app's taskbar button has no badge label (Tauri's `set_badge_count` does nothing there),
    so the badge is the button's overlay icon (`ITaskbarList3::SetOverlayIcon`): a red disc
    with the count in white, "9+" past nine, drawn by the app at the small-icon size for
    the window's DPI, and cleared at zero. Each icon is drawn once per label and size and kept
    for the app's life: Explorer takes its copy after the call returns, so an icon freed
    right away shows nothing. Its description, which screen readers announce
    with the button, gives the exact count in the tray's words ("3 agents awaiting
    approval"). An overlay belongs to one button, and every window has its own, so every
    window gets it; each window is subclassed to hear Explorer's `TaskbarButtonCreated`, so a
    window opened later, or every window after Explorer restarts, gets it back. Where macOS
    bounces the Dock, the most recently focused window's button flashes (`FlashWindowEx`
    through Tauri's `request_user_attention`; a grouped taskbar flashes the group). Windows'
    own "Show badges on taskbar apps" switch (Settings → Personalization → Taskbar → Taskbar
    behaviors) hides every app's overlay. The setting reads **Taskbar Badge** there.
  - **Chimaera's own sounds**, one per kind of news so they are told apart by ear:
    "finished" (`done`), "needs you" (`input`, `permission`, `question`, `error`,
    `rate_limited`, `wake`) and "message" (`agent`) — a soft low tone with a third, an
    octave or a fifth joining it, peaking at −16 dBFS (the macOS default it replaces peaks
    near full scale). Generated by `scripts/gen-notification-sounds.mjs` into
    `web-ui/public/sounds/`, bundled as app resources (`tauri.conf.json`), and named per
    notification (`notify.rs` `Sound`); a `quiet` notice and "Play a Sound" off post
    silently. At launch the macOS app copies the three files into `~/Library/Sounds`, where
    Notification Center looks a named sound up (in the bundle it did not find them after an
    in-place update), as Codex does with its own sound. Each copy is named after its bytes
    (`chimaera-finished-<hash>.wav`, `Sound::installed_name`), and a notification names a sound
    only once its copy is in place (until then, the default sound): Notification Center
    remembers per app, until it restarts, a name it once failed to find, and plays the default
    for it without looking again. A changed sound is a new name, and an older hashed copy stays
    (another install may still name it); the unhashed names 0.81.1 used are removed. Linux passes the file as the `sound-file` hint. A Windows toast from an
    unpackaged app can play only a system sound (`ms-winsoundevent:`), never a file, so the
    toast is posted silent (`<audio silent="true"/>`) and the app plays the WAV beside it
    (`PlaySoundW`, from the install folder, or the checkout for a debug build), only when
    Windows would have sounded the toast itself: the app's and the user's notifications on,
    the user accepting notifications (`SHQueryUserNotificationState`: not Do Not Disturb, a
    full-screen app or a presentation), and the app's own "Play a sound when a notification
    arrives" switch on (an empty `SoundFile` value under its key in
    `HKCU\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings` means off).
    Without the file the toast falls back to Windows' default sound. The isolated dev app copies the files into its macOS wrapper
    bundle.
  - **macOS needs a real bundle.** `UNUserNotificationCenter` throws outside an `.app` and
    silently refuses a bundle whose signature doesn't bind its `Info.plist` — a bare
    `cargo run` has no notifications (logged once), and the isolated dev app ad-hoc signs its
    wrapper bundle for exactly this reason. The first notification ever raises the OS
    permission prompt.
  - **Windows: toasts come from chimaera.** Windows shows a toast only for an
    AppUserModelID it can resolve to an app, and names the toast, its notification-centre
    group and its switch in Settings → System → Notifications after that app; a toast under
    any other id is dropped silently (it never reports an event either), so without an id
    toasts go out as Windows PowerShell. What resolves an unpackaged app is a Start-menu
    shortcut carrying the id (`System.AppUserModel.ID`; name = the shortcut's, icon = its
    target exe's). A per-user `HKCU\Software\Classes\AppUserModelId\<id>` registration alone
    does not: on Windows Server 2025 such a toast reaches the notification history but is
    never shown (checked live). So the app posts under its own id only once a shortcut
    carrying it is known to exist, and otherwise keeps PowerShell's id (logged once at start):
    a toast under the wrong name beats one that vanishes.
    - The installed app's id is its bundle identifier `dev.chimaera.app`. Tauri's NSIS
      installer writes `<Programs>\chimaera.lnk` (the user's Programs folder for a per-user
      install, all users' for a per-machine one) and a desktop shortcut, both stamped with
      it; the app checks both Programs folders for it and adds only the toast activator
      (below). The uninstaller deletes the shortcuts. A bundled exe without that shortcut
      (never installed, installed with `/NS`, the shortcut deleted) keeps PowerShell's id
      rather than add a Start-menu entry nobody asked for.
    - An unbundled build (`target/debug`, the isolated `chimaera-dev`) keeps a shortcut of
      its own, `chimaera-dev\<id>\chimaera-dev (<checkout>).lnk` in the user's Programs,
      under the isolated app's per-worktree identifier (or `dev.chimaera.app.dev` for a plain
      build), never the release id; the per-id folder keeps two checkouts that share a folder
      name apart. It is rewritten at start when missing, pointing at another exe (compared
      canonical and case-insensitive) or carrying another id or activator. Shortcuts there whose exe is
      gone (a removed worktree) are deleted at start. Plain builds from different checkouts
      share `dev.chimaera.app.dev`, and with it one shortcut, renamed for whichever started
      last; they also share the single-instance key, so only one runs at a time, and its
      name is the one shown.
    - No registry key is written for either. The process takes the same id
      (`SetCurrentProcessExplicitAppUserModelID`), so its windows group on the taskbar under
      the id its toasts carry however it was started (a launch from the shortcut already has
      it; a direct launch, such as an update's relaunch, would otherwise group by exe path,
      apart from a pinned shortcut).
  - **Windows: clicks.** A click on the popup is the toast's `Activated` event. A click on
    a toast already in the notification centre reaches the app only through COM: Windows
    creates the class the shortcut names as `System.AppUserModel.ToastActivatorCLSID` and
    calls `INotificationActivationCallback::Activate` with the toast's `launch` string (its
    identifier, percent-encoded). The CLSID is derived from the app id, so no two builds
    share one. The app registers that class in its own process only
    (`CoRegisterClassObject`, never a registry key), so a click lands while it runs and goes
    nowhere after it quits. A dev build writes the CLSID into its own shortcut. Tauri's
    installer can't, so the app adds it to the installer's shortcut when it can write that
    file (a per-user install's); a per-machine install's all-users shortcut needs
    elevation, so there only the popup's clicks route. One click can arrive both ways; a
    repeat within 3 s is dropped.
  - Linux/Windows: no subtitle line (it leads the body). Linux: a bounded number of shown
    notifications wait for their click (at most 8 parked waits, after which notifications
    still show but without a click route), and alerts can't be taken back.

## Browser notifications

- **What & when.** The same notices as Web Notifications, for a Chimaera tab in a browser.
  Needs permission (Settings → Notifications → Allow; browsers require the click).
- **Where it lives.** `workspace/notices.ts` (`deliverBrowserNotices`, `clearBrowserNotices`).
- **Key behaviors.** Every tab receives each notice, so tabs coordinate over a
  `BroadcastChannel`: a focused tab on the session's workspace (or showing the session)
  claims it as seen (nothing posts); the others wait 250ms for a claim, then post under a
  per-notice `tag`, so duplicates collapse into one alert. A newer alert about a session
  closes that tab's older one; returning to a tab clears alerts for what it shows. A tab
  can't see what its siblings show, so unlike the native app a session on screen in another
  tab of the same workspace is still covered by the focused one. The native app never takes
  this path.
  A Web Lock per notice picks the one tab that sounds it: it plays Chimaera's sound for the
  notice's kind (Web Audio, a context per sound, closed when it ends) and posts silently, or,
  before the page has had any user activation (the browser won't play audio then), posts
  with the system's notification sound. The other tabs post only after it has, silently: a
  same-tag replacement makes no sound. A `quiet` notice plays nothing.

## Counts and the unread mark (in the workbench)

- **Counts mean approvals.** Every number — the rail's workspace pill, the window title's
  `(N)`, the focus strip's "N awaiting approval", the Home screen's per-workspace badge, the
  Dock badge, the tray's per-window "— N awaiting approval" — counts only live sessions in
  `needs_permission` (`needsApproval` in `workspace/sessions.ts`). Finished and
  waiting-for-input sessions are news, not a number.
- **Unread is the news cue.** A session whose turn finished (or ended waiting for input)
  while it wasn't focused wears a bold full-ink name plus a small accent dot — on the rail
  row (in the close button's slot), the pane tab (the dot becomes × on hover), the focus-strip
  chip, and the agent's card or row in the dashboard's Running section ([dashboard.md](dashboard.md#running)).
- **Window wayfinding.** macOS's Window menu (and the Dock icon's menu) list every window by
  its title, which carries the `(N)` approval prefix; the tray names each workspace window
  with its count. See [native-app.md](native-app.md).

## Settings

Category **Notifications** (daemon-scoped, `settings/schema.ts`): `notifications.turnFinished`,
`notifications.needsYou` (permission / question / waiting / error / limit / a message waiting to wake an agent),
`notifications.agentMessages`, `notifications.sound`, `notifications.whileFocused`,
`notifications.dockBadge` (badge + bounce; titled "Taskbar Badge" on Windows, where it is the
overlay + flash). All default on. Per daemon, like every setting: a
remote host's alerts follow that host's settings.

## Status: partial

- Chimaera's sounds on Linux depend on the notification server honouring `sound-file`.

- Linux notifications are build-checked only.
- Windows, checked live on Windows Server 2025 with an isolated dev build and real Claude Code
  turns. Checked:
  - the toast shows under the build's own name and icon;
  - the app's audio session peaks at the bundled WAV's level, with the toast itself silent;
  - nothing plays with the app's sound switch off, nor under Do Not Disturb (the toast still
    lands in the notification centre);
  - a minimized window (still the foreground window) gets the toast, and a focused workspace
    window doesn't;
  - a newer notice takes the older toast back;
  - a mouse click on the toast in the notification centre reaches the activator, brings the
    session's workspace window to the front with its tab focused, and clears the toast;
  - the taskbar badge, with real Haiku chats waiting on a permission: "2", then "1" as one
    ended, gone at zero, gone with the badge setting off and back with it on, and the
    button flashing when a chat got blocked while the app was in the background.

  Not checked yet: a click on the popup itself (the `Activated` path), "9+" on the taskbar
  (the drawing is unit-tested), the badge coming back after an Explorer restart or on a
  window opened while the count stands, what a screen reader announces, and an installed
  build.
- Hook-less agent TUIs (Codex, Antigravity, Grok and Cursor; legacy Gemini records) have no
  authoritative attention edges, so they produce no automatic turn/approval notices. Their
  rail dots use output activity. All five chat providers use protocol state; an eligible
  Codex terminal can still call `notify` explicitly.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Notifications — why they exist
_Captured 2026-09-25 (from the maintainer, answering the intent questionnaire in the building session)._

- **Problem it solves:** "Just nice, so you know when things happen" — while agents run, you find
  out when one finishes or needs you without watching every tab.
- **How settled it is (intended vs provisional):** having notifications is intended ("we want
  notification"); every mechanism behind them "can change". Nothing here — the kinds, the settle
  window, one-alert-per-session, alerting while Chimaera is in front, the pre-approved `notify`
  tool — is a locked contract.
- **What shaped it / left open:** interactivity is the point — "good to have it interactive": a
  notification should take you somewhere (click → the session's window and tab), not just inform.
  Richer interaction (e.g. answering from the banner) is open for later.
- **Do not change (or: open to change):** **open to change**, with one standing aim: keep a
  **basic observability/notification framework that can be extended** — one feed of
  "something happened" events that new sources (other agents, terminals, jobs) and new
  consumers can plug into, rather than one-off alerts wired per surface. Grade: an addition to
  the core, not a core bet.
- **Earlier direction (same day, while building):** a number (Dock badge, rail pill, window-title
  count) should mean something really requires approval — never unread news — and unread needed
  a clearer cue than a bold name alone, without getting loud. Also an addition: improvable.

### Sound and interim notices — why
_Captured 2026-12-04 (from the maintainer, in the session that built them)._

- **Problem it solves:** the macOS default sound was "a bit boring and loud" for what are
  usually just updates. The aim was something "much more subtle and cool" that is
  recognizably Chimaera's own ("like Slack has it") and "should not be annoying".
- **What shaped it:** he rejected bright, chime-like candidates ("too much … too bright"),
  liked a soft low tone, tuned it himself, and asked for a different interval per kind of
  news ("maybe octave or something depending on notification"), then for a cleaner, less
  "low quality" render, checked against the real macOS default.
- **Interim turn ends:** a turn that ends while work continues "should still send message
  (just without sound)"; the ones that need him — questions, decisions, the real end —
  keep the sound.
- **Do not change (or: open to change):** open to change, like the rest of notifications;
  the standing aim is quiet by default and audible only for what needs him.

### Why notifications on Windows work as they do — _Intent pending_

Shipped with the native Windows daemon (2026-12): toasts under Chimaera's own name and icon,
the taskbar count and flash. The maintainer's reasons have not been captured yet: run
**capture-feature-intent** with them before treating any of it as settled.
