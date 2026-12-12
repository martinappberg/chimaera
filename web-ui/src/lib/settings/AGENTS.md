# web-ui/src/lib/settings — the settings surface

Orientation for coding agents. The client half of daemon settings: a
schema-driven form + a raw-JSON editor over `/api/v1/settings`. Parent map:
repo-root [AGENTS.md](../../../../AGENTS.md). The chat surface next door is
[`../chat`](../chat/AGENTS.md).

## The rule that governs this directory

**`schema.ts` is the single source of truth.** Every setting — its key, type,
default, label, and grouping — is declared there once; the form (`SettingRow`,
`AgentsSettings`) and the raw editor (`SettingsJson`) both derive from it. Add a
setting by adding it to the schema, not by hand-wiring a control. A retired
enum value a settings file may still hold is an entry in that setting's
`aliases` (`sanitize` reads it as the option it became; the daemon must read it
the same way): `agents.communication.wakes` keeps `auto` → `always`.

`chat.activityView` is client-scoped (default `compact`, also `summary` and
`detailed`) and switches `ChatView`'s live/settled activity display immediately
without restarting sessions.

`chat.codexSteering` is launch-scoped: its Agent default preserves the native
Codex configuration; the Next step / Immediate choices override only newly
started or resumed structured chat processes. It does not change queued sends.

`chat.newSessionModel` defaults to the existing remembered model/effort behavior.
Agent default omits those per-agent preferences at launch; explicit choices and
the resumed conversation's own settings still win. Permission-mode memory is independent.

**Exception — Environment.** The Environment category is store-backed, not
schema-backed: `EnvironmentSettings.svelte` edits the daemon's prelude map over
`/api/v1/environment` (persisted as `env-profiles.json`, not `settings.json`).
No schema rows, and an explicit Save that PATCHes only the scopes whose editor
changed (`planEnvironmentSave`): an unchanged scope stays out of the body, so a
value another window saved meanwhile survives, and the daemon serializes
concurrent patches behind the store's disk gate (deliberately not its mutex,
which is never held across I/O). An empty editor sends `null`, deleting
its scope's entry rather than persisting `{text: ""}`. The editors stay live
during a save; each sent scope's baseline becomes the text that was sent, so
keystrokes typed meanwhile remain unsaved. The intro and placeholders follow the daemon's host: GET's `shell` (`getEnvironment` → `{map, shell}`) is `powershell` on Windows, where the copy shows PowerShell lines, says only environment variables carry over, and names `module load` as Linux/HPC only; a daemon that names no shell is POSIX. GET's `not_run` (`notRun`), present only when no prelude runs on the host at all (a Windows Group Policy that allows only signed PowerShell scripts), is the daemon's sentence, shown above the editors as is.

**Exception — Documents.** Also store-backed: `DocumentsSettings.svelte` drives
the opt-in "teach agents the document dialect" installs over
`/api/v1/agent-docs` (an `AGENTS.md` block, a Claude Code skill). The daemon
owns the text; the confirm dialog shows it verbatim before anything is written.

**Exception — Plugins.** A second, declared source beside `schema.ts`:
`PluginsSettings.svelte` lists each installed plugin's `[[settings]]` (the
0.2 platform, docs/design/plugin-platform-plan.md §9) through
`plugins/PluginSettings.svelte`, the rows its card shows too. The daemon owns
the values (`GET`/`PUT /api/v1/plugins/{pid}/settings`, kept per plugin
under `<data dir>/plugins/.data/`, never `settings.json`) and checks each
against its declaration; search matches plugin names and setting labels.

**Exception — Activity.** Also store-backed and read-only: `ActivitySettings.svelte`
shows sessions, tokens and time from the session records across every workspace
(`GET /api/v1/activity`, CSV via `/api/v1/activity/csv`, both through
`../workspace/history.ts`). No dollar figures (cost is only a CSV column); unknown is
"—" with a tooltip, never zero. `jump.ts` lets another surface open Settings at a
section (`requestSettingsSection`) — or at one setting's row, given its id.

**Agents holds schema rows too.** The Agents category renders the bespoke
`AgentsSettings` panel (its `agents.<id>.path` rows are presented there, not
generically), then the `agents.autoUpdate` switch (on by default, gated by `update.autoCheck`
on the daemon) and **Chimaera MCP tools** with one `agents.<id>.mcp` row per provider
(Automatic or Off). Claude’s catalog `enterprise_mcp` flag shows when Automatic
skips its Chimaera MCP connection on this host. The startup recovery card’s
**Open MCP settings** jumps directly to the affected provider’s row.
The **Context** block holds `agents.autoCompact` (Claude's auto-compact for new
sessions; daemon-read: Agent default writes nothing, On/Off write the value; a chat's own
switch wins for its conversation) and `agents.autoCompactAt` (Agent default or 50–90%; Claude's
`--settings` env and Codex's thread config, from a session's next start or resume) and `agents.sleepAfterMinutes` (minutes idle before a chat's agent process is stopped, the chat kept; 0 never; default 60; daemon-read) — then **Agent communication** — `agents.communication.enabled`,
`agents.communication.wakes` and `agents.communication.freeSubagents`, plus
`agents.openItems.enabled` (agents note decisions and open questions),
`agents.threads.enabled` (conversations started under an agent, shown under it
in the rail; agents may suggest one; `threadsEnabled()` in `store.svelte.ts` is
the reactive reader the chat uses), `agents.threads.reportsWake` (a suggested
thread's finished turn starts its parent; off, it waits for Wake) and `mastermind.enabled` — as ordinary `SettingRow`s under their own subheading
(`SettingsView` `isCommsDef`). Rows in the Agents category render only through
these named blocks, so a new Agents row must be added to one of them. The schema has no "show only when" yet, so the
wakes row always shows. A **Browser** block (`browser.path`, the Chrome or Chromium the
[agent browser](../../../../docs/features/agent-browser.md) launches when no app window is connected; empty finds one on the host, else a plugin's, such as the Chromium plugin's download)
sits between Context and Agent communication; `SettingsView` picks it out by id (`isBrowserDef`).

**`mastermind.enabled` is kai, the workspace assistant** (default on since 2026-12-08,
daemon-read; [feature](../../../../docs/features/assistant.md)). Off: `App.svelte` mounts neither
the card nor the docked pane (even one a window remembered open), draws no χ, lets the ⌘J chord
pass through and drops the Quick Open entry; Settings hides the `keys.mastermind` row
(`gates.ts` `settingRowHidden`; the key is still read from the settings file). The switch itself
always shows, and kai's own "…" menu opens Settings at it (`jump.ts` `openSettingsAt`).
Rosters keep filtering out a bound Mastermind session either way.

## File map

| File | What it owns |
|---|---|
| `SettingsView.svelte` | The surface itself, loaded lazily (`layout/lazyViews.ts`). Mounted in two places: a singleton layout tab in a workspace, and a full page over Home (`App.svelte` `homeSettingsOpen`) where no workspace is open, so it must not assume one. Keyboard also lists the native app menu's fixed chords read-only (`appMenuRows`, from `shared/keys.ts` `APP_MENU`); an item with no chord on this platform (New Window on Windows) gets no row. |
| `schema.ts` | The settings schema: keys, types, defaults, labels, groups. Ground truth. |
| `store.svelte.ts` | The reactive settings store: load/patch against `/api/v1/settings`, sparse-map semantics, the echo-guard, `settingsSaveState()`, and document-wide theme/interface/editor CSS variables. |
| `settingsWriter.ts` | The single writer behind `PUT /api/v1/settings`: `idle → pending → inflight → idle`, `failed` (no answer; bounded, visibility-floored backoff via `net/reconnect.ts` `retryDelayMs`) or `rejected` (refused, with the daemon's reason). The map is the queue: one body, the current one. |
| `themes.ts` | The curated light/dark theme definitions + `applyAppearance`. |
| `AgentsSettings.svelte` | Installed-agent cards; Advanced paths and removal. Install, Update, Reinstall, Uninstall and Sign in never wait on a workspace: over Home `getActiveWorkspaceId()` is null and the setup and sign-in requests omit `workspace_id`, so the daemon serving the window (that host's, for a remote Home) acts on its own host. A card the login shell couldn't check (`unchecked`) reads "Couldn't check" with the shell's reason and a Retry (`recheckAgent`, the patient re-detect) instead of Install; a second miss says "Still couldn't check." An installed card shows the catalog's `prerequisite` (a note, an optional command to copy, and an https link opened with `openInSystemBrowser`; Claude Code on Windows without Git for Windows). On a Windows daemon each installed card also shows its **Windows sandbox** line (`../workspace/agentSandbox.ts`) and, for Codex, **Set up** through `../workspace/SandboxSetupConfirm.svelte`, re-reading every 2 s only while a setup runs and the panel is shown. Opens the shared `../workspace/AgentSetupDialog.svelte` through `agentSetup.ts` for install/update/reinstall and recoverable progress/results; the compact dialog keeps technical output under Details and, after an install lands for a signed-out agent, shows the in-app sign-in card (`../workspace/AgentSignInCard.svelte`), never the agent's terminal. A signed-out card's **Sign in** opens that same card under its row (`signingIn`; the card a chat shows), which follows the login and reloads the catalog once the CLI confirms it. Each Claude / Codex / Grok / Antigravity card has a **Plan usage** section beside Advanced, collapsed by default (`agentUsage.ts`, read when first opened and on Refresh, drawn with `../shared/UsageBars.svelte`). Polls only while visible and preserves unfinished edits. Loads on show (`visible && $pageVisible`), and while shown re-reads the catalog when the window regains focus (`watchCatalogOnFocus`, `../workspace/catalogFocus.ts`): on Windows a window that only lost focus stays `visible`, so an agent installed in another terminal was missed until Check. The focus read updates the cards only; `syncInputs` runs from `load()`, so a path being typed is kept. |
| `agentUsage.ts` | `getAgentUsage` for `GET /api/v1/agents/{id}/usage` (the account's plan windows, read live from the agent's CLI) and `USAGE_AGENTS` (the agents that have such a read; Cursor doesn't). `ACCOUNT_USAGE_IN_CHAT` names the agents whose chat stream reports no limits (Antigravity), so their chat header shows this read instead; the others' streams report their own, and a chat never spawns a CLI ahead of them. |
| `agentStatus.ts` | Honest update status rules; unknown/failure never means up to date. |
| `EnvironmentSettings.svelte` | The Environment prelude panel (bespoke, `/api/v1/environment`-backed — see the exception above). |
| `environment.ts` | Wire types + `getEnvironment`/`patchEnvironment` (and the whole-map `putEnvironment`) for the prelude map; `planEnvironmentSave`/`baselinesAfterSave`, the panel's save logic. |
| `DocumentsSettings.svelte` | The Documents panel: the opt-in AGENTS.md / Claude skill installs (see the exception above). |
| `agentDocs.ts` | Wire types + `getAgentDocs`/`installAgentDocs` for `/api/v1/agent-docs`. |
| `PluginsSettings.svelte` | Settings → Plugins: every installed plugin's declared settings (see the exception above); slotted after Extensions. |
| `ActivitySettings.svelte` | The Activity panel (see the exception above): this week's sessions and tokens + time worked, one 14-day sessions chart, by agent and model / by workspace, Export CSV. Fetches while Settings is visible and on the history nudge. |
| `jump.ts` | `settingsJump` / `requestSettingsSection`: open Settings scrolled to a section (Quick Open "Activity", the dashboard's activity line) or to a setting's row by id (the Mastermind panel's "Agent communication is off"); `settingsOpen` / `openSettingsAt` for a surface that can't reach App's callbacks (a chat's usage popover → "Agents"; App watches it). |
| `UpdatesStatus.svelte` | The desktop update warns about shell restarts and interactive Slurm jobs. The Updates section's status block: app / daemon / agents, each up to date, available, or couldn't check (with why), plus "check now". Reads `workspace/update.svelte.ts`; the auto-check switch below it is a schema row. |
| `TelemetrySetting.svelte` | Updates → "Count this install as active": the app's once-a-day anonymous ping ([feature](../../../../docs/features/telemetry.md)). Not a schema row: the shell owns the value (`net/native.ts` `telemetryState` / `setTelemetryEnabled`), so it renders only in a local native window. Shows the exact body the shell would send; an env opt-out turns it off and disables it. Its id `setting-telemetry` is the Home notice's deep link. |
| `NotificationStatus.svelte` | The Notifications section's status line: whether the OS (native) or browser will show alerts, with Allow / Open System Settings (macOS; "Open Settings" on Windows, `ms-settings:notifications`) / Send test. The switches below it are ordinary schema rows. |
| `SettingRow.svelte` | One schema-driven control. |
| `TerminalShellPicker.svelte` + `terminalShells.ts` | The `terminal.shell` row's control (`control: "terminal-shell"`): Automatic, the shells the daemon serving the window found on its host (`GET /api/v1/terminal/shells`), or a custom path; re-reads after each save to say whether the saved path still resolves ([feature](../../../../docs/features/terminals.md#choosing-the-shell)). |
| `gates.ts` | `settingRowHidden`: rows that only mean something while their feature is on (the `keys.mastermind` row while `mastermind.enabled` is off). Never hides a feature's own switch. |
| `SettingsJson.svelte` | The raw-JSON editor (validates against the schema; wraps through `previews/wrap.ts` like every editor). |

## Invariants / gotchas

- **Sparse map: default == delete.** A value equal to its schema default is
  *removed* from the persisted map, not stored. So "reset to default" and "delete
  the key" are the same operation — don't persist defaults.
- **Importing the store has a side effect.** `store.svelte.ts` runs
  `applyAppearance()` at module load (first-paint theme + typography), and it's imported widely —
  so importing it mutates document styles. Intentional, but be aware of import-order
  sensitivity during any restructure. Interface chrome consumes the shared `--text-*`
  scale; chat overrides it locally, while terminal/editor keep content-specific settings.
  Defaults: interface 14 px (`--text-xs/sm/md/lg` = 12/13/14/16, mirrored as
  `app.css` fallbacks), chat 14.5 px at line height 1.6, rendered Markdown 14 px.
- **Reading Width (`chat.contentWidth`) is the column width**, not a cap on 48em:
  `ChatView`'s `--chat-column` and `MarkdownView`/`mdLive`'s `--doc-measure` use it
  directly (default 680, the desktop app's column). Wrapping it in a `min()` with an em measure
  again makes every wider value a no-op — the bug #284 fixed.
- **Every key needs a consumer.** A new schema row is read at its consumption site
  (`getSetting`, or `settings.rs` for daemon keys) and applies live; the PR that adds
  it says where. Numeric rows can carry a display `unit`; a slider shows only when the
  range has ≤120 steps.
- **The echo-guard** (`pending`, `inflight` or `failed`) ignores settings frames
  from the first local edit until the daemon accepts it, so neither our own echo nor an
  older broadcast reverts what the user is typing. Keep it when you touch the
  persist path.
- **A failed write is retried, never dropped.** The writer retries a transient
  failure (no answer, 5xx, 408, 429) on its backoff; a settings frame while
  `failed` means the events socket reconnected, so it re-sends at once instead
  of being ignored. A refused map (`rejected`, any other 4xx such as 413) is
  never re-sent unprompted and does not guard: re-sending cannot succeed, and
  guarding would deafen the window to every other window, so the next frame
  replaces it. An older PUT's answer never clears newer edits: only an accepted
  body equal to the current map returns to `idle`. `flushSettings()` resolves
  `true` once the daemon holds every edit made before the call; it aborts an
  outstanding older PUT and its waiters follow the newer one. The abort cannot
  recall a request already delivered, so the daemon may still apply it.
  Settings shows **unsaved** while `failed` or `rejected` (the tooltip says
  which, with the daemon's reason); clicking it re-sends now.
- **UI quality is an acceptance criterion.** Use the theme tokens; light and dark
  both hold.
- **A row whose control wraps to several lines is not on the shared grid.** The
  theme-card rows are a wrapping flex row (text, then the cards full width below):
  WebKit kept a grid row at its height from the previous width after a container
  query moved the tracks, and the cards' last line ran over the next row
  (`SettingRow.svelte`, `.row:has(.cards)`).
- **Setup survives a missed catalog refresh.** `workspace/agentSetup.ts` remembers
  each pending operation in the window's session storage before POST, replacing
  its ID when it joins existing work. Clear it only after showing the result;
  closing the dialog or a lost response must not discard a failure or update.
