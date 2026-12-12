# Settings

One flat JSON object of dotted keys (`terminal.fontSize`, `git.path`, `daemon.scrollbackLines`,
…) at `~/.config/chimaera/settings.json` — the ground truth every surface reads. Both the UI and
a hand-editor (vim over ssh) are first-class; a change from either propagates live.

**Where it lives (shared):** UI `web-ui/src/lib/settings/` (`SettingsView.svelte`,
`AgentsSettings.svelte`, `SettingRow.svelte`, `SettingsJson.svelte`, `schema.ts`, `store.svelte.ts`,
`themes.ts`). Daemon `crates/chimaera-server/src/settings.rs`. Wire: `GET/PUT /api/v1/settings` and
a `settings` frame on `/ws/events`. Map: [settings/AGENTS.md](../../web-ui/src/lib/settings/AGENTS.md).

## The settings model

- **What & when.** The single store for user preferences — interface/chat/editor/terminal
  typography, themes, dashboard behavior, file and quick-open behavior, keybindings, runtime paths,
  daemon persistence, and update behavior.
- **How it's used.** The Settings pane (a singleton tab in a workspace; a full page over Home, see
  [native-app.md › Home launcher](native-app.md#home-launcher)) edits keys through typed rows; a raw-JSON
  editor (`SettingsJson.svelte`) is available for anything the schema doesn't surface. `GET
  /api/v1/settings` returns the map; `PUT /api/v1/settings` replaces it whole (≤256 KB, 204). Changes
  broadcast on `/ws/events` so every window converges. Each window has one writer (`settingsWriter.ts`):
  edits are debounced into a single PUT of the current map, a failed PUT is retried with bounded backoff
  (slower while the window is hidden) and immediately when the events socket reconnects, and the header
  shows **unsaved** until it lands (click to retry now). Until the daemon accepts a local edit, incoming
  settings frames are ignored so they cannot revert it. A map the daemon refuses (e.g. too large) is not
  retried; the indicator shows the daemon's reason, and the next settings frame replaces the refused map.
- **Where it lives.** `settings.rs` (`get_settings`/`put_settings`, `SettingsStore`); UI schema in
  `web-ui/src/lib/settings/schema.ts` (where defaults live).
- **Key behaviors.** External edits surface without a restart: hand-edits reach the daemon's
  cache within two seconds (one off-reactor poll), `GET /settings` and a new window's first
  frame re-read the file, and a PUT installs at once; the daemon's own readers use the cache
  and never touch the disk. A change bumps a content generation that `/ws/events` diffs against. Daemon-consumed keys include
  `git.path`, `agents.*.path`, `agents.communication.*`, `agents.openItems.enabled`, `agents.threads.enabled`, `agents.threads.reportsWake`, `mastermind.enabled`, `notifications.*`,
  `daemon.scrollbackLines`, `daemon.restoreSessions`, `agents.autoUpdate` (on by default for
  [managed agent launches](agents.md#managed-runtimes--install--update--theming-shims) when
  `update.autoCheck` is on), `agents.autoCompact` (Agent default, the
  default, writes nothing, leaving the user's own Claude Code settings in charge; On / Off write
  `autoCompactEnabled` into each new Claude session's generated `--settings` file; a conversation's own
  pick wins over it), `agents.autoCompactAt` (Agent default writes nothing; 50–90% in 5s goes
  into a new or resumed Claude session's `--settings` `env` as `CLAUDE_AUTOCOMPACT_PCT_OVERRIDE`
  and a Codex thread's `model_post_turn_compact_threshold_percent`), `agents.sleepAfterMinutes` (how long an idle chat keeps its agent process: [sleeping chats](lifecycle-and-persistence.md#sleeping-chats)), `chat.remoteControlAtStart`,
  `chat.toolSummaries`, `chat.codexSteering`, `chat.resumeAfterRestart`, `update.autoCheck`,
  `quickOpen.ignoreDirs`, `terminal.shell` (the shell new terminals start; empty is Automatic, the host's default shell: the login shell on macOS and Linux, PowerShell on Windows;
  its row lists the host's shells from `GET /api/v1/terminal/shells`, [terminals](terminals.md#choosing-the-shell))
  and `browser.path` (the Chrome or Chromium the
  [agent browser](agent-browser.md)'s Chromium engine launches; empty finds one on the host, else the browser of a plugin switched on in the workspace, such as the Chromium plugin's download); unknown keys are opaque and preserved verbatim (forward-compat — a newer
  UI's keys survive an older daemon). A corrupt/oversized/non-object file degrades to an empty map with
  a warning — settings must never brick the daemon. A changed `agents.*.path` triggers shim regeneration
  + a detection-cache drop.

## Settings surface and typography domains

- **The schema is the contract.** Every typed row, default, range, category, JSON completion, and
  validation message derives from `schema.ts`; default values remain sparse (choosing a default
  deletes that key). A retired choice still in a settings file reads as the one it became
  (`aliases`: **Agents may wake each other**'s old `auto`, "Within limits", shows as Always). The UI covers Appearance, Agents, Environment, Dashboard, Chat, Terminal,
  Editor, Files, Quick Open, Git, Extensions, Notifications, Daemon, Updates, and Keyboard.
  On a Windows daemon, Agents also shows each installed agent's command sandbox and Codex's
  Set up ([agents](agents.md#command-sandboxes-on-windows)).
  Bespoke sections use their own stores: Environment's multiline preludes use
  `/api/v1/environment` and `env-profiles.json` (Save PATCHes only the scopes you changed, so another
  window's save of the other scope survives; on a Windows daemon its copy and placeholders are
  PowerShell, [environment](environment.md#windows-powershell-preludes)); Plugins exposes each plugin's declared
  settings; Activity reads session records. Documents offers opt-in writes of the documents dialect into the workspace's `AGENTS.md` or a
  Claude Code skill over `/api/v1/agent-docs`
  ([agents.md](agents.md#documents-the-portable-dialect-check_document-and-the-issues-chip)).
- **Interface typography applies app-wide.** `appearance.interfaceFontSize` (14 px by default;
  12/13/14/16 px for xs/sm/md/lg)
  rebuilds the shared `--text-xs`/`--text-sm`/`--text-md`/`--text-lg` scale live, so the rail,
  file tree, pane tabs, dashboard, settings, dialogs, Git, and preview chrome move together.
  `appearance.interfaceFontFamily` supplies the shared UI font stack. Small chrome uses those
  tokens rather than fixed rem/px sizes.
- **Content surfaces stay independently legible.** Chat defaults to a 14.5 px base at line height
  1.6 and overrides the shared scale within each `ChatView` (panes, the subagent read-only view,
  and kai's panel) and exposes font size/family and line height. Terminal
  keeps its xterm-specific font controls. Editor typography
  covers code, diffs, and the JSON editor; rendered Markdown defaults to 14 px (half a pixel under Chat's 14.5), so
  an agent's reply and the document it wrote read alike,
  but has its own font-size and line-height settings rather than borrowing `terminal.fontSize`.
  CodeMirror views reconfigure while mounted. Word Wrap (`editor.wordWrap`, on by default) applies
  to the same set, the JSON editor included (`previews/wrap.ts`).
- **Reading Width is the column width.** `chat.contentWidth` (Appearance › Reading Width, 680 px by
  default, the Claude desktop app's column) sets the transcript column, its composer and trays, and the
  rendered Markdown column (plus its padding) on every chat surface; a narrower pane still fits its
  space. It used to cap a 48em column, so any value above 48em did nothing.
- **Chat activity & thinking display.** `chat.activityView` (Chat › Activity & Thinking Display,
  client-scoped, default `compact`) chooses between **Compact** (one steady line with live action
  labels and headings/token progress while thinking), **Summary** (adds a paced live thinking
  clause), and **Detailed** (inline live thought previews and unfolded trailing tool groups); also
  pickable from Chat options (`…`).
- **Newer surfaces are represented.** `dashboard.landing` controls the workspace landing and
  `dashboard.cardDensity` picks cards or rows for the dashboard's running agents (Auto and Compact:
  one row each that unfolds to its task list; Comfortable: a card each). Under Agents, `agents.openItems.enabled` (default on) offers chats the `open_items` tool
  ([chat-mode.md](chat-mode.md#open-items)), `agents.threads.reportsWake` (default on) lets a suggested thread's finished turn start the agent that suggested it (off, the answer waits for Wake), `agents.threads.enabled` (default on) turns threads
  on: conversations started under an agent and shown under it in the rail, the `suggest_thread`
  card, the composer's thread button and send to parent; off, the rail is flat and nothing new
  nests, while what is already nested keeps its record
  ([agents.md](agents.md#threads--conversations-under-an-agent)), and `mastermind.enabled` (titled **kai, the workspace assistant**, default on) is the one switch of the
  workspace assistant ([assistant.md](assistant.md)); all three are daemon-read, and
  `keys.mastermind` is not shown in Settings while the assistant is
  off (`settings/gates.ts`; the switch itself always shows). kai's
  agent/mode are workspace state edited in its setup card, while Environment preludes remain scoped
  records rather than being flattened into global preferences.
- **Keyboard lists the app menu's own chords too.** Below the rebindable `keys.*` rows, the
  native app's fixed menu chords (Close view, New agent, New window, Reload window, …) are
  shown read-only from `APP_MENU` (`shared/keys.ts`), so the whole map lives in one place. An
  item with no chord on this platform has no row: New Window has none on Windows, where Ctrl+Shift+N
  is the page's New Empty Pane ([native-app.md](native-app.md)).
- **Labels follow the platform.** Fixed ⌘-or-Ctrl gestures read ⌘ only on macOS (`PRIMARY`,
  `PINNED` in `shared/keys.ts`): Quick Open's Ctrl+↵ split, Ctrl-click for a new split. On Windows
  the Base Modifier (`keys.modifier`) offers no "⌘ / Meta": Meta is the Windows key there, whose
  chords the OS keeps, so a stored `cmd` reads as Auto. `notifications.dockBadge` is titled
  "Taskbar Badge" on Windows, where it is the taskbar button's overlay badge and flash
  ([notifications.md](notifications.md)), and "Dock Badge" elsewhere.

## Updates status

The app update warns about fresh local shells and attached Slurm jobs. Connected hosts
[update automatically when idle](remote-connect.md): a host that is behind is checked every 30 seconds.

- **Updates section** (`UpdatesStatus.svelte`, above the `update.autoCheck` switch) — the one place that
  answers "is there an update?": a line each for the app (native), the daemon serving this window
  ("chimaera" in a browser, "local daemon" / "daemon on \<host\>" in the app) and the agent CLIs (one
  summary line, "Agents ↓" jumps there). Each says up to date / \<new\> available / couldn't check (with
  the reason) / not checked yet, plus when it last checked and the cadence; "check now" asks every source
  at once. Agents read "up to date" only when every installed agent has comparable versions and a successful latest check. Failed re-checks preserve the known release while displaying the failure; unknown versions never count as current. The Agents and Updates sections share the catalog, so installation and path changes refresh both.
- **Count this install as active** (`TelemetrySetting.svelte`, after the `update.autoCheck` switch; native
  app, local windows only) — the switch for the anonymous active-install count, with the exact JSON a
  ping would carry shown beneath it and a link to `TELEMETRY.md`. An environment opt-out
  (`DO_NOT_TRACK`, `CHIMAERA_TELEMETRY`) shows it off and disabled with the reason, as does a dev build
  without `CHIMAERA_TELEMETRY_DEBUG` ("Development builds never send"). Its line says what is sent: the
  version, operating system and CPU type, marked if it is the first this week or month; no ID. The state lives in the
  app, not in the daemon's settings. See [telemetry](telemetry.md).

## Activity

- **Activity section** (`ActivitySettings.svelte`, store-backed like Environment and Documents —
  no schema rows) — sessions, tokens and time from the session records across every workspace
  (no dollars), with a CSV export; see [session-history.md](session-history.md#activity).

## Agents settings & themes

- **Agents panel** (`AgentsSettings.svelte`) — one card per built-in agent (Claude Code, Codex,
  Antigravity, Grok Build, Cursor CLI) shows version, chat/terminal readiness,
  and whether Chimaera manages the installation. Install, Set up chat, or Update is offered when
  applicable; personal installations link to official update instructions. An installed agent whose
  CLI reports no login reads "Installed · Not signed in" with a **Sign in** that opens the sign-in
  card under the row (the same card a chat shows; [agents.md › Sign in](agents.md#sign-in)) — the
  card follows the login and the row refreshes when the CLI confirms it. Antigravity's chat setup
  installs Google's companion on macOS and Linux, for an agy older than `agy acp`; Windows has no
  companion, so its row never offers it (an agy too old to chat reads "Needs an update" instead).
  Advanced holds custom executable paths, Reinstall and Uninstall. An installed agent's card shows
  the catalog's `prerequisite` note when there is one, with its link opened in the system browser:
  today only Claude Code on a Windows host without Git for Windows, which says Claude Code runs
  commands in PowerShell and shows `winget install --id Git.Git -e` to copy ([agents.md](agents.md)).
  None of these needs an open workspace: agents are installed and signed in per host, and Settings
  over Home acts on the host whose daemon serves the window (this machine for local Home, the
  remote host for its own Home).
  Installation progress follows the daemon's retained setup result (the install runs inside the
  daemon, never in a terminal, and the daemon checks the executable once it ends well), with
  bounded polling only while
  Settings is visible. Re-checking and saving another row preserve unfinished path edits. The
  panel reads the catalog when it shows and again whenever the window regains focus while it is
  shown, so an agent installed in another terminal appears without Check for updates
  ([agents.md](agents.md#the-launcher--the-new-agent-row--the-agent-menu)).
  The agent menu's **agent settings →** opens this panel; it is where every agent is set up and
  managed. Cursor's custom executable is `agents.cursor.path`; a dated Cursor
  build reads as its date and is "Up to date" only when the installed build is the latest one.
  See [agents.md](agents.md).
- **Automatically update managed agents** is on by default. A new chat or agent terminal
  starts immediately. If an update is available, the daemon installs it for later sessions.
  Turn this off to keep update notifications and install updates manually. Turning off
  **Check for Updates** also stops background release checks.
- **Chimaera MCP tools** has an **Automatic** or **Off** choice per provider on the
  connected workspace host. **Off** starts that provider without Chimaera’s tools.
  The provider’s own MCP configuration still applies. Changes take effect when the
  agent starts or resumes. When Automatic detects Claude Code’s exclusive enterprise
  `managed-mcp.json`, Settings shows that Claude will use the organization’s servers.
  See [the MCP server](linked-terminals.md#the-mcp-server).
- **Theme palettes** (`themes.ts`) — each theme carries its own hand-tuned 16-color terminal ANSI
  palette alongside the UI tokens; a UI theme without a terminal palette is "half a theme". UI quality
  (curated light/dark) is an acceptance criterion, per [rules/web-ui.md](../../.claude/rules/web-ui.md).
  The set: the two Chimaera defaults, then GitHub Light, One Light, Catppuccin Latte, Rosé Pine Dawn,
  Terracotta Light and Graphite Light; Tokyo Night, One Dark Pro, Catppuccin Mocha, Terracotta Dark
  and Graphite Dark. Terracotta (ivory and charcoal, a clay accent) and Graphite (true neutrals, a
  soft green accent) are Chimaera's own pairs; the rest start from their canonical palettes with
  surfaces stepped for the rail/pane layering. A stored id the registry no longer knows falls back to
  the mode's Chimaera default. The Light Theme and Dark Theme rows show the palettes as cards on an
  even grid under the row's text (two to four columns by width), at every width
  (`SettingRow.svelte`).
- **Legibility contract** (`themes.contrast.test.ts`) — every color a theme uses as text holds
  WCAG 4.5:1 on its pane sheet (comments 3.8, muted also 4:1 on a selected row, terminal ANSI 4.5 /
  bright 3.5); a canonical tone that misses is moved by OKLab lightness only, hue and chroma kept,
  so the theme still reads as itself. The accent is a dot-and-button color and may sit under the
  floor; where it renders as text (markdown links, tool-card paths) it goes through
  `--accent-text` (`app.css`: the accent a quarter toward `--fg`), which passes on every theme.
  Secondary chat lines (thoughts, tool rows, finished work) use `--muted` at full strength — no
  opacity tier below it — because faded-muted text was the one tier that failed everywhere.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Why settings exist
_Captured 2026-07-09 — drafted from context, reframed by the maintainer._

- **The vision (this is the intent).** Settings isn't really a design *choice* so much as a standing
  vision: **everything should be customizable.** The store is the ground-truth expression of that —
  the UI and a hand-editor (vim over ssh) are both first-class against it because you often reach the
  daemon only over ssh.
- **Incidental (not intent).** The mechanics — which keys the daemon consumes, hand-edit re-stat +
  broadcast, never-brick-on-corrupt, defaults living in the web-ui schema — are how it's implemented
  today, not the point.
- **Do not change:** the direction — that more of the app becomes user-customizable over time.

### Why the theme set and the legibility floors
_Captured 2026-10-15 from the maintainer's direction in the session that shipped them._

- **Readability first, identity kept.** The complaint was that chat text sometimes read worse than
  the Claude desktop app. Measurement showed the base colors were fine and the faded secondary tier
  was the problem; the fix is to stop fading, not to crank contrast. The two Chimaera defaults are
  the product's look — "it should still be the dark and the white" — and a warmed variant was tried
  and rejected as "too prominent, almost green". A darkened accent read as "cold, less awake", so
  the vivid accent stays and only its text use is mixed toward the foreground.
- **Themes are "just themes".** The extra palettes exist to be nicer, readable and modern, not to
  carry structure; swapping dated editor palettes for current ones was meant to be a small change.
  Rosé Pine Dawn stays as the one playful light theme. Terracotta and Graphite answer a wish for a
  warm-paper look and a true-neutral look under Chimaera's own names, never another product's.
- **Do not change:** the floors (they are the test), the default neutrals, and the rule that a
  palette moves by lightness only.
