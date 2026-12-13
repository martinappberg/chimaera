# Agents — launch, lifecycle & runtimes

Launching and managing Claude Code, Codex, Antigravity, Grok Build and Cursor CLI. Chimaera runs
the agent's own runtime as its **real interactive TUI** in a daemon-owned PTY
(Tier A) or as a **structured chat session** through its native protocol
(Tier B — see [chat-mode.md](chat-mode.md)). Claude Code, Codex and Antigravity (when its
chat runs the CLI's own `agy acp`) can switch a saved conversation between these views. This page covers getting an agent running,
the session rail that tracks it, renaming/killing, managed installs, and resuming
ended conversations.

**Where it lives (shared):** UI `web-ui/src/lib/workspace/{Launcher.svelte,launcher.ts,
sessions.ts}` + the rail/split-button in `web-ui/src/App.svelte`. Daemon:
`crates/chimaera-server/src/{api/sessions.rs,launcher.rs,agents.rs,runtimes.rs,agent_setup.rs,operation.rs,agent_state.rs,
spawn.rs,recents.rs}`. Wire: `POST/GET/DELETE/PATCH /api/v1/sessions*`, `GET /api/v1/agents`,
`GET/POST /api/v1/agents/{id}/setup`, `DELETE /api/v1/agents/{id}/install`, `POST /api/v1/agents/{id}/detect`,
`GET /api/v1/agents/claude/sessions`,
`GET /api/v1/recents`, `GET /api/v1/agents/sandbox`, `POST /api/v1/agents/{id}/sandbox/setup`, `POST /agent-events/{id}?key=`, and `/ws/events` for the roster.

## Your existing agent setup

Chimaera launches the agent's own runtime in your workspace, using that host's
account, environment, project instructions, skills, and configured connections.
A local workspace uses your local setup; an SSH workspace uses your user's setup
on the remote host. Chimaera adds workspace integration through session-scoped
settings, hooks, and MCP tools. Chat controls select the model and permissions
for the current session; see [chat mode](chat-mode.md) for provider behavior and
custom model selection. Settings → Chat → New Chat Model can follow the runtime's
configured model instead of Chimaera's last-used choice. Settings → Agents →
Auto-Compact (Claude) sets Claude Code's own auto-compaction for the Claude sessions
Chimaera starts: Agent default follows your Claude Code settings, On and Off go into each
session's generated settings file and never your own. A chat's own switch wins for its
conversation; Codex has no off switch. Auto-Compact At sets how full the window gets
before Claude and Codex compact on their own (Agent default, or 50–90%), from each session's
next start or resume; a chat's usage popover marks where it compacts. A CLI's identity does not
establish its upstream provider; launcher subtitles describe installation provenance.

**Settings → Agents → Chimaera MCP tools** controls Chimaera’s workspace tools for
each provider on this host. Claude Code’s **Automatic** setting detects its exclusive
enterprise MCP configuration. See [the MCP server](linked-terminals.md#the-mcp-server).

Claude Code 2.1.277+ reads `AGENTS.md` as a fallback when `CLAUDE.md` is absent.
Existing explicit `CLAUDE.md` → `AGENTS.md` bridges remain useful for older
runtimes and Claude-specific additions; Chimaera does not rewrite them at launch.
Before the first Codex chat opens, the launcher lists GPT-6.3 Astra first if the host
reports Codex CLI 0.177.1 or later. [ChatGPT sign-in requires that version for Astra](https://help.openai.com/en/articles/12003714-chatgpt-business-models-and-limits).
If the CLI is older or its version is unknown, the list starts with GPT-6.2 Sol.
The first live catalog replaces the entire list with the models available to the account.
The list order does not override a saved choice or the CLI's configured default.

For visual questions, [kai](assistant.md#talk-to-kai) can ask for a still of the focused
preview through `workspace_status(include_view=true)` while open. To share a selection
with an ordinary agent, use [Reference in agent](files-and-previews.md).

## Launching an agent

- **What & when.** Start a coding agent in the focused pane, as a TUI or a chat session.
- **How it's used.** `POST /api/v1/sessions` with `kind:"agent"`, `agent:"claude"|"codex"|…`,
  optional `model` (an agent-provided id), `resume` (the saved native conversation id),
  `theme`, `cols`/`rows`, and
  `ui:"term"` (default, real TUI) or `ui:"chat"` (structured driver). New agent sessions default
  to chat when `agents.defaultView === "chat"` and the agent is chat-capable.
- **Where it lives.** `api/sessions.rs` (`create_session`, `spawn_chat_ui`); TUI spawn `spawn.rs`;
  chat spawn `chat.rs`; argv assembly `launcher.rs` (`build_agent_command`/`build_chat_command`,
  `safe_arg`).
- **Key behaviors.** The binary is resolved through the interactive **login** shell (`-ilc`, not
  `-lc` — the claude installer's PATH line lives in `.zshrc`, and `claude` isn't on the
  non-interactive ssh PATH on HPC nodes), then the daemon's inherited PATH, well-known prefixes,
  and the managed bin dir. Fallback requires a completed shell probe; a timeout or startup failure
  asks the user to retry or set an explicit executable in Settings. The catalog row then carries
  `unchecked` (the shell's failure in plain words, e.g. "Your login shell (/bin/zsh) took longer
  than 6 seconds to start.") and every surface reads it as *couldn't check* with a Retry, never as
  not installed with an Install. Retry is `POST /api/v1/agents/{id}/detect`: the same resolution
  with a 30 s shell budget (`launcher::verify`; spawns keep 6 s), answering what the row will say.
  A shell that ran out of time is hung up on and given a second to clean up before it is killed,
  so a tool the rc runs behind a lock file (`pyenv init` → `pyenv rehash`) releases it; killed
  outright, the lock stayed and every later shell start waited out pyenv's own 60 s. After a
  restart the daemon looks for the agents it is about to bring back once, with a 75 s budget,
  so a shell that is slow just then does not retire the chats (one it still cannot ask retires
  them as before, without a further shell per chat). The shell is started with the signals that
  end it at their defaults, because a detached daemon (on a remote host, say) ignores the hang-up
  and its children would inherit that.
  One login shell answers for every agent at once, and detections running together share it
  (`launcher::ShellProbes`), so a catalog read starts one shell rather than one per agent.
  A runnable explicit path wins without probing the shell; a
  hit is cached for the daemon's life, a miss for 90 s (`launcher::MISS_TTL`, so a catalog read
  with uninstalled agents doesn't pay the login-shell probe each time) — the launcher's own
  refresh, a runnable explicit path and a landed managed install see past it, and a changed path
  setting forgets every miss (`forget_misses`). The catalog's own `?refresh=true` (the launcher on
  every open, Settings → Agents on show, and the window regaining focus while the rail or Settings →
  Agents is on screen) looks again at most once a minute per agent
  (`launcher::CATALOG_REFRESH_EVERY`); Check, Retry, an install's check and Extensions' re-check
  look at once. `model`/`resume` are
  charset-validated (`safe_arg` refuses flag-shaped/control-byte values). The launcher env scrubs
  the daemon's own `CLAUDE_CODE_*`/`CLAUDE_AGENT_*` markers so a spawned claude doesn't think it's
  a nested child; a daemon started from inside a Claude Code session (`CLAUDECODE` or
  `CLAUDE_CODE_SESSION_ID` set) also drops every other `CLAUDE*` name but `CLAUDE_CONFIG_DIR`, and
  every `ANTHROPIC_*` name (`api::env::claude_code_context`). `CLAUDE_CODE_GIT_BASH_PATH` is never dropped: it names a program, and it is the variable Chimaera itself reads to find Git Bash on Windows. On Windows a variable the user saved in Windows' environment settings is never dropped either, when the daemon holds the saved value unchanged (`CLAUDE_CODE_USE_BEDROCK=1`, an `ANTHROPIC_*` value): the user's `HKCU\Environment`, else the machine's, expanded as Windows does (`environment::registry::saved`, read at each start). A value a Claude Code session added has no saved value and goes; one it changed (it pointed `ANTHROPIC_BASE_URL` at its own endpoint) goes and the saved value is set in its place (`session_env`), as the login-shell capture puts it back on Unix. Terminal `resume` is accepted for Claude, Codex and Antigravity
  (`AgentKind::terminal_resume`; 400 for other agents); all five chat adapters resume saved
  native sessions. Codex TUI resumes map to `codex resume <thread-id>`, Antigravity's to
  `agy --conversation <id>` (in agy since 1.2.16). Chat is gated to
  `chat_capable()` agents: Claude, Codex, Antigravity, Grok Build and Cursor CLI. Gemini CLI remains readable in old records but is retired from the new-agent catalog.

## The environment an agent starts with

- **What & when.** An agent (TUI or chat), and every command its tools run, gets what a terminal
  the user opens would have: the variables and PATH their shell startup files set, the
  interactive rc included (`~/.zshrc`, `~/.bashrc`, fish's `config.fish`) — wherever the daemon
  came from (the app's bare launchd environment, a terminal, `chimaera serve` over ssh).
- **How it's used.** Nothing to do: `export OPENAI_API_KEY=…` or a PATH line in an rc file reaches
  the next agent started. An edited startup file is read again at the next agent start; a change
  in a file the rc *sources* needs Extensions' re-check, a detection Retry, or a daemon
  restart. On Windows there are no rc files: user and system variables live in the registry,
  which the daemon's own environment already carries, so nothing is captured.
- **Where it lives.** `shell_env.rs` (the capture, its cache, `overlay`), `launcher.rs`
  (`wrap_login_shell`), `api/env.rs` (`session_env`, `spawn_env_remove`). Callers: `spawn.rs`,
  `chat.rs`, `agent_auth.rs`, `agent_probe.rs` (`base_command`), `agent_probe/actions.rs`,
  `plugins/mod.rs`, `plugins/jobs.rs`.
- **Key behaviors.** Two steps, because neither is enough alone:
  1. **The spawn runs through the login shell, non-interactively** (`$SHELL -lc`,
     `wrap_login_shell`): the profile is read (`.zprofile`, `.bash_profile`), the rc is not. It
     can't be made interactive: a chat agent speaks NDJSON on stdout and an rc may print, an rc
     may be slow or `exec` something, and `-i` without a terminal warns about job control.
  2. **One interactive login shell is asked for its environment, apart from any spawn**
     (`$SHELL -ilc 'env -0'` between two nonce lines, so nothing a startup file prints is taken
     for a variable; own process group, no stdin, stderr discarded, output capped at 512 KiB). What
     the startup files added or changed relative to the daemon's own environment is laid over
     the spawn's. A login bash reads only the profile, so for bash the capture also sources
     `~/.bashrc` unless the profile already names it.

  **Precedence**, highest first: what the spawn sets itself (`CHIMAERA_*`, the Codex MCP key,
  `AGY_CLI_DISABLE_AUTO_UPDATE`, a sign-in's `BROWSER`/`NO_OPEN_BROWSER`) → the capture → the
  daemon's inherited environment. Never taken from the capture: `CHIMAERA_*`, the capturing
  shell's own `PWD`/`OLDPWD`/`SHLVL`/`_`, and the terminal (`TERM`, `COLUMNS`, `LINES`, `TTY`,
  `GPG_TTY`; it had none). The launcher-context scrub still wins over what the daemon inherited:
  the capturing shell starts without those names, so a `CLAUDE_CODE_*` that comes back is one
  the user's own startup files set, and it arrives (`spawn_env_remove` keeps its remove-list
  disjoint from the adds). One limit: the profile runs again at the spawn, after the overlay, so
  a variable that both the profile and the rc set differently ends with the profile's value.

  **PATH** is restored rather than overlaid: the login profile reorders whatever PATH the spawn
  starts with (macOS `path_helper` puts the system directories first), so the captured PATH
  rides as `CHIMAERA_SHELL_PATH` and the wrap puts it back after the profile, then prepends the
  shim dir, then runs the [environment prelude](environment.md), and unsets the handle before
  `exec` — no agent sees it.

  **Bounds.** One capture serves the process; spawns arriving together share one shell
  (never one per spawn). It stands until a startup file's mtime or size changes (`.zshenv`,
  `.zprofile`, `.zshrc`, `.zlogin` under `$HOME` and `ZDOTDIR`; `.bash_profile`, `.bash_login`,
  `.profile`, `.bashrc`; `config.fish`) or an explicit re-check (`POST /agents/{id}/detect`,
  the check after an install, Extensions' re-check; not the catalog's `?refresh=true`, which
  the launcher sends each time it opens). It has no maximum age, so a value an rc computes at
  shell start (a short-lived token) is as old as the capture: reading again on a timer would
  re-run the rc's other side effects unasked. A spawn waits at most 6 s for it and starts
  without it otherwise; the shell itself gets 30 s, so a slow rc still serves the next agent. A
  failed capture (timeout, over the cap, no markers, an `env` without `-0`) leaves agents
  exactly as before it existed, keeps the last good capture, logs one line naming the shell and
  the reason, and is retried after 10 minutes or on a change. **Values are never logged** and
  never written to disk: API keys live in rc files.
- **Terminals need none of this.** A zsh or bash terminal is itself an interactive login shell,
  so it reads the profile and the rc directly, once each, with nothing captured or cached
  ([what a terminal's shell reads](terminals.md#what-a-terminals-shell-reads)). The capture is
  not laid over a terminal: its rc would then run on top of an environment that rc already
  produced. **Not covered:** a fish terminal is not login, so code under `status is-login`
  reaches fish agents and not fish terminals.

## The launcher — the new-agent row & the agent menu

- **Agent icons.** Shared session icons identify each runtime in the launcher, tabs and rail.
  Cursor uses a mouse pointer, so its mark reads as a cursor at small sizes.
- **What & when.** The primary way to start an agent. The rail's **Agents** section ends in one
  split row, **+ new agent · <saved default>**, styled like **+ terminal**. Every other agent waits
  one step away in the agent menu behind the row's chevron, so the rail never lists every runtime
  a host might have.
- **How it's used.** Click the row to start the saved default in the `agents.defaultView` surface
  (chat or terminal); ⌘/Ctrl-click starts it in the terminal. The same default is what ⇧⌘E and the
  dashboard's **+ new agent** start. With the worktree switch on, the row shows a branch glyph. A
  default that can't start keeps the row with a small accent step instead of spawning a doomed
  pane: **retry** (the login shell couldn't say whether it's installed; looks again, never
  installs, and never starts the agent half a minute later), **install** (curated install, opens
  the setup dialog), **set up chat**, or **set up** (no curated install → Settings → Agents).
- **The agent menu.** The chevron opens it on hover, click, or ArrowDown. The installed agents
  come first, the saved default leading (no built-in bias); the ones not installed stay folded
  behind one *other agents* row (remembered open/closed), and with nothing installed every agent
  shows. One the login shell couldn't check stays up front — it may well be installed — reading
  *couldn't check* (the reason in its tooltip) with a **retry** chip. Each row is one line: glyph, name, version in mono (binary + path in the tooltip; a dated
  build such as Cursor's `2026.10.14-941492e` reads as its date), `→ <new>` when a newer release is
  known, and a terminal glyph that fades in on hover — the row itself opens the chat — or, when
  not ready, *not installed* / *needs an update* / *chat needs setup* with an install/update/set-up
  chip. Docs live in Settings → Agents; the menu has no docs links and no chat pill. The footer
  holds the **In a new worktree** switch in git workspaces (the `⌘↵ terminal` hint elsewhere) and
  **agent settings →**, which opens Settings at Agents.
  Keyboard: focus stays in the menu with a roving highlight (`aria-activedescendant`);
  Arrow keys wrap through the rows, the *other agents* row, the worktree switch and the settings
  link, Home/End jump, Enter does the row's
  action, ⌘/Ctrl+Enter opens the terminal, Escape closes and returns focus to the chevron.
- **Where it lives.** `App.svelte` (`.new-split`, `railStart`, `quickStart`, `openAgentSettings`,
  `launcherPick`), `Launcher.svelte`, `launcher.ts` (`primaryStart`, `primaryAgentId`,
  `groupAgents`, `quickAction`; `listAgents` → `GET /api/v1/agents`, `?refresh=true` bypasses the
  detection cache; `LaunchPick.ui` carries an explicit surface choice into `createSession`).
- **Key behaviors.** The default persists in localStorage (`chimaera.agentDefault`, falling back
  to `claude`); when the loaded catalog no longer lists it (e.g. gemini) the row starts the first
  installed agent in catalog order, else the catalog's first. A menu choice
  becomes the default; an explicit chat/terminal choice there also becomes the sticky
  `agents.defaultView`. When the daemon knows a strictly newer release, a chimaera-managed build
  gets an accent one-click update; your own install gets quiet information (chimaera never
  touches an install it doesn't own). The menu paints instantly from the window's last-known
  catalog and re-detects in the background; only a window that has never seen a catalog shows
  the pulse. The rail's row and Settings → Agents also re-read the catalog when the window
  regains focus (`watchCatalogOnFocus`, `catalogFocus.ts`: one read per return, none within 5 s
  of another refresh), so an agent installed in another terminal shows without a click; a
  WebView2 window that only lost focus never goes hidden, so a visibility gate alone missed it on
  Windows. The daemon's once-a-minute limit still applies: an install finished less than a minute
  after the last look shows on the next focus after that minute. The Mastermind dock (while `mastermind.enabled` is on) still offers Claude Code and Codex and starts on whichever of
  them is the launcher default. Home has no agent list of its own.

## Managed runtimes — install / update / theming shims

- **What & when.** Chimaera installs and updates its own agent copies from official sources,
  with checksums when published and no sudo. Launcher and Settings → Agents open the same setup
  dialog with a short progress or result message. Host, paths and the installer's output
  are available under Details. Installs
  run inside the daemon, without a terminal or a session tab; opening or closing the dialog never starts an agent.
- **Automatic updates.** After a new chat or agent terminal starts, the daemon checks for a
  newer release of that managed agent in the background. The session starts on the installed
  version. Sessions opened after the update use the new one. Opening a plain shell or
  reconnecting does not start an update. Personal installations and explicit executable
  overrides are left alone. To opt out, turn off **Automatically update managed agents**
  in Settings → Agents. Turning off **Check for Updates** in Settings → Updates also stops
  automatic agent updates.
- **How it works.** `agent_updates::after_launch` shares the release cache with the periodic
  checker and limits launch attempts to one per provider per daemon every six hours.
  An unsuccessful check or an unknown version cannot trigger an install. When the cached check
  says an update is available, the launch asks for the release again first. Before installing,
  `agent_setup::auto_update` checks ownership and version again under the shared install lock.
  The installer (`runtimes/install.rs`, the same Rust code on macOS, Linux and Windows) is held
  to the release the check saw: if the vendor's current release has moved on, the update fails
  with "release changed since the update check", and the downloaded executable must report
  that version before it is activated. Either failure activates nothing. Settings → Agents
  shows progress and results through the same setup operation as a manual update.
- **Manual controls.** Choose Install, Update, or Advanced → Reinstall, then start the operation
  in the dialog. Keep working closes the dialog; View progress/result in Agents settings returns
  to it. Reopening from a stale launcher refreshes the catalog and recovers a completed background
  result rather than starting another install. The window remembers a pending operation across
  reloads until its result is shown, even if the catalog refresh was lost. Cancel stops only that
  install. Failure and cancellation keep the last 64 KiB of output; Retry is explicit. Storage/quota, permission, and incompatible
  system-library failures explain what to fix. Results last until the daemon restarts; a lost
  connection is unknown status, never success.
- **An install is checked, not assumed.** An install that ends without an error is followed by a look for the
  executable with the 30 s shell budget (`launcher::verify`); only a found one is a success, and the
  result (`verified` on the operation) shows the version and the path new sessions will run —
  which can be your own copy, by the usual resolution order. A completed look that finds nothing
  fails the install. A login shell that couldn't answer fails it with *Couldn't check* and its
  reason, offering **Check again** (not another install); any later look — that button, a Retry
  elsewhere, a spawn, a catalog read — settles it (`agent_setup::settle`): found is a success, so
  Settings stops saying it needs attention, and a completed look that finds nothing turns it into
  a failed install with **Retry installation**. A Retry started anywhere reads *checking…* on every
  surface and a second click joins it (`launcher.ts` `agentRechecks`).
- **Installation is one step.** A found executable says files were installed, not that
  the account is signed in or structured chat works. Afterward the dialog shows the agent's
  [sign-in card](#sign-in) unless the CLI already reports a login (then "Signed in. Open chat
  when you're ready."); Open chat starts a chat using the account on the host, and a chat started
  while signed out shows the same card in place of the startup error. The terminal is never the
  way in. Settings says “Installed · Supports chat and terminal” rather than claiming readiness.
  Running conversations and account data are kept.
- **Where it lives.** `agent_setup.rs` (on `operation.rs`, the bounded-operation engine it shares
  with the sign-in), `workspace/agentSetup.ts` (on `workspace/operations.ts`, the shared client
  half: phases, `operationRunning`, the request helper), and `workspace/AgentSetupDialog.svelte`: authenticated `GET/POST /api/v1/agents/{id}/setup` and
  `DELETE /api/v1/agents/{id}/setup/{operation}`. POST carries an optional `workspace_id`, an
  `install|update|reinstall` action, and an idempotency `request_id`; same-daemon duplicate clicks
  join active work. Agents are installed per host and the host is the daemon serving the page (a
  remote host's Home is served by that host's daemon), so Settings → Agents over Home, with no
  workspace open, sends none and installs, updates, reinstalls and uninstalls on that host; a
  `workspace_id` that is sent must name an open workspace (404 otherwise), and the operation
  records it (`null` when none). The dialog's opening line follows the action: a fresh install
  promises nothing about an account, an update or reinstall says the account and conversations
  are kept. Over Home its result offers no Open chat (there is no workspace to open it in). The catalog's additive `setup` summary lets Settings rediscover it. One result
  per provider, bounded memory, a 15-minute deadline, and a cancel that stops the download or
  unpack in flight keep work bounded. Polling pauses with a hidden document. The older
  `POST /install` and `/update` endpoints, which typed a script into a terminal, are gone: setup
  is the only way to install. The installer is `runtimes/install.rs`, activation
  `runtimes/activation.rs`, the shims `runtimes.rs`; update discovery in
  `agent_updates.rs`. `DELETE /api/v1/agents/{id}/install` still removes only the managed copy,
  after Settings' confirmation, leaving account data and other installations alone. Removal refuses
  while any workspace holds a package or terminal lease, or an older daemon may still use it.
  Shared and legacy roots are checked together before any files are removed.
- **Key behaviors.** The installer is part of the daemon, written in Rust, and the same on
  macOS, Linux and Windows: no shell script, no sudo, nothing a client sends reaches a URL.
  An install takes the vendor's latest release (Grok Build's `stable` channel). The pinned agent
  version (`TESTED_CLAUDE_VERSION` and the other `TESTED_*_VERSION` constants in
  `chimaera-agent`) is the version Chimaera's chat mode was checked against; the agent Chimaera
  installs can be newer than it (Claude Code 2.1.345 installed while the pin read 2.1.341).
  Download sources are pinned per agent and HTTPS-only, redirects included. Each download is streamed to
  disk under a size ceiling (2 GiB) and a 15-minute clock; Claude Code, Codex and Antigravity are
  checked against the vendor's published sha256/sha512 before anything is unpacked, and a wrong
  or missing checksum installs nothing. A version string is charset-checked before it names a
  path. Archives are unpacked beneath their own folder only (a `..`, an absolute path, a link
  that leaves the folder, a device or a hard link to anything but a file of the same archive
  refuses the archive; a hard link to a file of the same archive lands as a copy of it, and of
  Antigravity's tarball only the `antigravity` binary is taken). A package is put together in a
  staging folder, renamed into place whole, and made active last, so a failed, stopped or
  interrupted install leaves the previous one working and no half-written package. Layout
  `~/.chimaera/agents/<agent>/<package>/bin/`, made active through
  `~/.chimaera/agents/bin/<agent>`: a relative symlink swapped atomically on macOS and Linux, and
  on Windows (where a symlink needs a privilege) a small pointer file holding the same relative
  target, which the daemon resolves to the package's own `.exe` before it starts anything.
  Running sessions keep their existing package on every platform; Windows cannot replace a
  running program's file, so an install there never writes into an existing package folder (a
  reinstall of the same version gets a folder of its own) and an old package is removed only once
  no program runs from it and nothing has a file in it open. Each vendor's Windows build is the one its own installer fetches (Claude
  Code `win32-x64` / `win32-arm64`, Codex `*-pc-windows-msvc`, Antigravity `windows_amd64` /
  `windows_arm64`, the Cursor CLI's Windows package laid out as its installer leaves it, Grok
  Build's Windows executable); Antigravity's separate chat runtime is installed on macOS and
  Linux only. Cluster workspace
  daemons share this directory instead of installing into each workspace's `data/agents`;
  `CHIMAERA_HOME` still isolates development installs. Existing workspace-local copies are
  read fallbacks; updates install into the shared directory. A shared per-agent file lock
  serializes installation, updates, and removal across workspace daemons. If preparing an
  install fails because storage is full or the user's quota is reached, the error names the
  affected installation folder and asks the user to free space or check the host's quota.
  Cleanup keeps the active version and packages leased by running agents. An automatic update
  also keeps the preceding managed package for recovery. Its record in the managed bin directory
  is `.claude.previous` for Claude Code, `.codex.previous` for Codex, and so on (and
  `.agy-acp.previous` for Antigravity's chat runtime): a symlink on macOS and Linux, a pointer
  file on Windows, of the same form as the active one, naming the package's own folder (a
  stamped one on Windows when that version's folder already existed). To use that version, set
  the agent's executable path to the retained binary in Settings → Agents (on Windows the
  `.exe` inside that package folder). The next automatic update rotates the record; a manual
  install leaves it as it is. Cleanup runs around manual installs, after
  sessions close, and after daemon startup restoration. Background updates defer cleanup so
  its exclusive lock cannot interrupt another launch. While an install or update runs, the
  daemon answers the app's update probe as busy (`agent_setup::blocks_update`), so a remote host is
  not restarted for a Chimaera update in the middle of a download. Agent launches pin their executable to the
  protected package so a concurrent update cannot change it between detection and execution.
  Open plain terminals conservatively delay cleanup (they can launch an agent at any time).
  Older daemons on the same shared storage also delay cleanup until closed or upgraded.
  Antigravity's replaced chat packages are reclaimed once their version is unused.
  Codex installs as its
  whole release package into a fresh directory even for a same-version repair, so it never
  replaces companions a running session still needs. It installs the package rather than just the entrypoint — it spawns companions
  (`codex-code-mode-host`, bundled rg/zsh) from beside its own executable, and an entrypoint-only
  install shipped a codex whose code mode failed closed. One install/update per agent (409 when another workspace holds the shared lock). Antigravity installs its complete Google chat package alongside the
  terminal executable. Which server a chat uses is decided at launch (`launcher.rs`
  `chat_executable`): an explicit `agents.agy.chatPath` wins (the standalone `agy_acp_server.par`
  or an `agy` CLI — told apart by file name, so a wrapper must keep the name); otherwise the
  CLI's own `agy acp` once the installed agy reports 1.5.15 or newer (verified on 1.5.26; it brings plan, auto,
  accept-edits and launch-gated Full access modes (auto only where agy's terminal sandbox runs, so not on Windows Server or on Windows
  11 without the August 2026 update, see [Windows sandboxes](#command-sandboxes-on-windows)), built-in `update_steps` task progress, native question forms and mid-turn messages); otherwise the standalone
  server. Windows has no standalone server (Google publishes it for macOS and Linux only), so the
  Windows install skips it; the zip the other platforms download is checked against a sha256 pinned per file name and version (`runtimes/install.rs` `AGY_CHAT_SHA256`); a file without a pin installs with a note in the install log that it was not checked and a Windows chat runs `agy acp` also when agy's version is unknown.
  A version is read with `--version` (run with `GOMAXPROCS=1`: agy is a Go program whose start
  took minutes with the default on a busy machine, PROTOCOL.md Pass 76); a managed agent whose
  `--version` gives no answer in time reports the version its package was installed as, and an
  install whose final `--version` check runs out of time still succeeds, since the package is in
  place by then. Grok uses xAI’s standalone release. Cursor CLI installs the package the
  official installer names (see [Cursor CLI](#cursor-cli)). These two chat/runtime artifacts are
  fetched over HTTPS from the vendor; they do not publish separate checksums at these endpoints,
  and the install's output says so.
  Gemini CLI is retained for reading existing records, with no new managed install. Shims are written **only**
  when chimaera owns the binary (never shadow your own install) and theme injection is skipped when
  your own config already sets a theme (fill the gap, never fight a choice). Typing
  `<agent> update` in a chimaera terminal against a **managed** binary is intercepted by the shim
  with a pointer at chimaera's own updater (field failure: codex's self-updater can't detect an
  install method for a bare binary behind our symlink, and claude's would install a second copy
  elsewhere, leaving the managed link stale); your own binary's `update` passes through untouched.
  Which copy a typed name runs is the same on every OS: your explicit `agents.<agent>.path`, else
  your own install on PATH, else the managed one. On Windows a shim is a small program,
  `<shims><agent>.exe`, with the `<agent>.shim` config the daemon writes beside it
  (`runtimes/windows_shims.rs`; the program is `shim/agent_shim.rs`, built by the server's
  `build.rs` and embedded in the daemon). One `.exe` is found by cmd and PowerShell (PATHEXT) and
  by Git Bash, so there is no `.cmd` and no extensionless script. It hands the agent the command
  line as typed (a `.cmd` would let cmd re-read `&`, `%`, `^` and `!`), runs it on the same
  console, returns its exit code, and ignores Ctrl+C itself: the agent gets the key and decides,
  with no "Terminate batch job (Y/N)?". A managed Cursor starts as its spawns do, the bundled
  `node.exe index.js`. A user's own npm `.cmd` still runs through cmd, as it would without
  Chimaera. A shim in use when it must change or go is moved aside and removed later.
  agy updates itself unasked, writing the new build over the path it ran from. For a managed agy that
  path is the activation link, so the shim, a managed agy's terminal, its `agy acp` chat (started
  from the resolved path, past the shim), sign-in and extension-action spawns, and every
  background probe run it with `AGY_CLI_DISABLE_AUTO_UPDATE=true` (`runtimes::AGY_NO_SELF_UPDATE`).
  Your own agy keeps its updater outside probes. An activation it already rewrote keeps every agy
  package until the next managed install or update restores the link (PROTOCOL.md Pass 61).

- **Check the update flow.** Start a chat while a managed update downloads. Open an agent
  terminal before it finishes. Both should keep their original binaries. After installation,
  open another session and verify that it runs the new version. Repeat with automatic updates
  disabled and verify that no installer starts.

## Sign in

- **What & when.** Every built-in agent signs in from the app: no terminal, no "run `x login`
  and start the chat again". The daemon knows per agent whether its CLI is signed in on the
  workspace host, and one small flow signs it in — from the agent's card in Settings → Agents,
  from the launcher row (a signed-out agent reads *not signed in* with a **sign in** chip), and
  in a chat that could not start because the agent is signed out, where the card replaces the
  raw error and the chat starts itself once the login lands, and at the tail of a live chat whose
  CLI turns out to be signed out — Codex's app-server starts without a login and fails only at the
  first turn (`401 Unauthorized`), so an auth-shaped turn error re-asks the status command and,
  when it says signed out, the card appears there with **Check again** (a login done in a
  terminal or another window) and the composer open — only a chat that has not started yet keeps
  its composer closed ("sign in to Codex first") so its first turn isn't a 401. A sign-in that lands — from any card, Settings or
  another window — relaunches every chat of that agent that waited on it: the ones that died at
  startup for want of a login and the live ones started while the CLI said signed out (their
  process never reloads credentials). Same session id, a second life in the same journal; a
  conversation that had a prompt resumes by its native id, one that had none starts fresh (Cursor
  refuses to load an empty session). A chat mid-turn (running, parked on an approval, or with a
  send queued) is never interrupted: it relaunches in place when that turn ends
  (`AgentRecord.relaunch_after_turn`; a queued send that starts the next turn defers it again),
  and the chat says so — *Signed in — {agent} switches to it when this turn ends.* A chat that
  completed a turn no longer counts as waiting. The daemon is the one owner of that relaunch; a card only
  refreshes the verdict. `/login` typed in a chat relaunches that chat too (`session_id` on the
  start request), and so does every chat of that agent whose process says its account's limit is
  reached (`AgentRecord::stalled_at_limit`: the latest `RateLimit` event, until the reset time it
  named has passed): the login that landed may be another account, and the process holds the old
  one. A relaunch for a sign-in is journaled as
  `ModeSwitch {to: chat, sign_in: true}`; the chat reads it as "continued on the new sign-in" and
  drops the old account's limit state ([the chat's limit line](chat-mode.md#composing--sending)). No
  sign-in runs beside an install or update of the same agent that a person started; an automatic
  background update stops for a sign-in instead and leaves no result behind. One that fails on
  its own leaves none either: the agent's last result stays and the next launch tries again.
- **How it's used.** Signing in is never gated on a state: Settings → Agents always offers **Sign
  in** / **Sign in again**, and every chat offers it in **Chat options → Sign in to {agent}…** and
  as `/login` — signed in or not, mid-turn, idle, or ended (a chat that died on a usage limit or
  a plan without this agent can't take `/login` any more; the menu still opens the card there).
  That is the way to switch accounts or refresh a stale login; Antigravity's headless login only
  finds the existing one, so its card offers no second sign-in. The card shows the page to open (**Open ↗** goes
  through the native shell's browser opener, so it works for a daemon on another host;
  **Copy link** for a browser elsewhere), a device code to enter on that page when the CLI's
  flow uses one, and a field to paste a code back when the page shows one. What the CLI itself
  printed sits under the page, collapsed — open, with no page, when the CLI printed nothing the
  daemon recognizes as this agent's sign-in page. Finish in the
  browser; the card says *Signed in* when the CLI itself reports the login, and a waiting chat
  starts again in place. **Cancel** stops the CLI's login; a failure says what the CLI said and
  offers **Try again**. Antigravity's page waits 60 s for the callback (its CLI's limit), so a
  slow sign-in simply means **Try again**.
- **Per runtime.** Detection is each CLI's own status command, never a credential file;
  chimaera never reads, copies or refreshes a credential.

  | Agent | Signed in? | Sign in | In the card |
  |---|---|---|---|
  | Claude Code | `claude auth status --json` → `loggedIn` | `claude auth login` under the daemon (`BROWSER=true`, so only the app opens the page) | page + paste back the code the page shows |
  | Codex | `codex login status` (exit 0 "Logged in" / exit 1 "Not logged in") | `codex login --device-auth` | page + a device code to enter |
  | Grok Build | `grok models` ("You are logged in" / "You are not authenticated") | `grok login --device-auth` | page + a device code to enter |
  | Cursor CLI | `cursor-agent status --format json` → `isAuthenticated` | `NO_OPEN_BROWSER=1 cursor-agent login` | page |
  | Antigravity | `agy models` (lists the account's models; signed out it says "Please sign in", exit 1; any other failure is unknown) | `agy -p /skills` (no login command, but print mode signs in headlessly: the native zero-turn `/skills` triggers its OAuth URL and waits 60 s for Google's hosted callback or a pasted authorization code; the code goes in through a pseudo-terminal stdin, because a piped stdin makes print mode abandon the login at once (on Windows the whole login runs on a ConPTY, [native app](native-app.md#windows)); a no-op `open`/`xdg-open` first on its PATH keeps it from opening a browser itself, it ignores `BROWSER` and `NO_BROWSER`) | page, or paste the code it shows (within 60 s, else Try again) |

  A status command that does not answer in 10 s is *unknown* (nothing is offered), never a
  verdict. A device code is single-use and leaves the wire with the operation's end.
- **Where it lives.** `agent_auth.rs` (daemon; its operation runs on `operation.rs`, shared with
  the managed installs), `workspace/agentSignIn.ts` (on `workspace/operations.ts`) +
  `workspace/AgentSignInCard.svelte` (the one card; Settings, the chat view). Wire, all
  additive: `GET /api/v1/agents` rows carry `signed_in: true|false|null` and
  `sign_in: {how: browser, command, accepts_code, operation}`;
  `GET /api/v1/agents/{id}/sign-in[?check=true]` (the status, re-asked with `check`),
  `POST /api/v1/agents/{id}/sign-in {workspace_id?, request_id, theme?}` (start or join — a
  repeated click, a second window — the one operation per agent; the workspace lends the login
  its folder and prelude, and without one, from Settings over Home, the login runs from the
  host's home folder with the host prelude, like a status probe),
  `DELETE …/sign-in/{operation}` (cancel, generation-scoped), `POST …/sign-in/{operation}/code
  {code}` (the pasted code, for a login that reads one). A relaunch after a failed startup is
  `POST /sessions/{id}/view {ui: "chat"}` on the dead chat, for every agent (a surface switch
  stays Claude/Codex-only); `{ui: "chat", relaunch: true}` does the same for a live chat.
- **Key behaviors.** The catalog answers at once: the verdict cached in the last 10 minutes, or
  *unknown* while a missing one is probed in the background (the catalog refetches on the change
  bus), so a launcher paint never waits on five CLIs and `?refresh=true` forces no probe. A probe
  runs inline only for an explicit ask — Settings' Check (`?check=true`), a card's Check again, a
  sign-in's end, a chat's startup failure (so the row and card say *not signed in* when that is
  why) — and like a chat it runs the CLI through the login shell with the host prelude, in its own
  process group, output capped. A verdict is the CLI's own words only: an offline or quota failure
  is unknown, never "signed out". A startup failure
  whose words are a missing login, or a chat started while the status said signed out, marks the
  session as waiting on a sign-in (`AgentRecord.signed_out_at_start`); a landed sign-in relaunches
  those (`chat::relaunch_after_sign_in`, at most 8) and clears the mark. The login runs
  as its own process group with a 10-minute deadline, output private to the daemon (64 KiB;
  only the URL, the code, the CLI's own output tail (`printed`, 4000 characters) and a short
  failure tail reach the wire, and the first three leave it with the operation's end), no session
  or PTY entry; cancel is SIGTERM then SIGKILL to the group. **How the page is read** — a
  contract, not a guess: (1) *only the CLI's words*: the login runs behind a `/bin/sh` that
  writes a start marker on stdout and on stderr and then execs the CLI; each pipe is ordered, so
  each is read from its own marker, and everything the login shell printed first (a remote host's
  welcome banner, a profile script's portal link, the prelude) is never searched, however the two
  pipes' reads interleave — on a remote host that banner's link used to become the card's page;
  (2) *the page is the first https link on this agent's login hosts* (the table in
  `agent_auth::login_hosts`, a host or its subdomain; no credentials, no http) — never the last
  link, never another host; (3) *a device code only for a device flow* (Codex, Grok); (4) *no
  page is visible, not wrong*: a CLI that moved its login host or changed its flow shows its own
  output on the card instead, and the fix is the host table. Known limits: a CLI that writes its
  link only to a terminal or holds it in a pipe buffer shows nothing until it exits; a flow that
  returns to `localhost` can only finish in a browser on the daemon's machine (every recipe here
  uses a device code or a hosted callback for that reason). The status command runs behind
  the same marker and is read from it, so a banner's words never answer it either.
  A clean exit is never success by itself — the status command is asked again. The daemon keeps
  an agent's last sign-in result until the next attempt. The finished attempt a card finds when it
  opens is its history (`agentSignIn.ts` `historyAttempt` / `attemptShown` / `attemptLanded`); it
  shows and reports everything after that, its own attempt or one finished elsewhere meanwhile.
  Read as its own, an earlier success closed a chat's `/login` card before it started a login, so
  a second sign-in from a chat never ran. A `/login` that finds a sign-in already running joins it
  through the same POST, so the daemon marks that chat as waiting on it too. Concurrent status probes for one agent share a run. The
  chat view shows one line per failure: a startup error that a fatal banner shows
  is not repeated as a transcript line, and a fatal banner is not followed by *agent exited*.

## Plan usage

- **What & when.** Each agent account's plan limits, read live from the agent itself, under its card
  in Settings → Agents: a **Plan usage** section, collapsed by default (maintainer, 2026-10-15),
  that opens to every window with a bar, its percentage and when it resets, and **Refresh**. Read
  when the section is first opened (the daemon answers from a minute's cache) and on Refresh;
  an Antigravity chat's usage meter shows the same read, since its chat stream reports none
  ([chat-mode.md](chat-mode.md#header-controls)).
- **Per agent.** Each read is the agent's own, with no model call and no quota spent:
  - **Claude** — a short-lived `claude -p` stream-json process answers the `initialize` and
    `get_usage` controls (no MCP servers via `--strict-mcp-config`, no hooks via a process-only
    `disableAllHooks`; under two seconds; nothing written to the user's settings): the session and
    weekly windows, per-model weekly windows ("weekly Fable limit"), and extra usage only while
    it is switched on.
  - **Codex** — a short-lived `codex app-server` answers `account/rateLimits/read`.
  - **Grok** — a short-lived `grok agent stdio` answers its `_x.ai/billing` extension right after
    `initialize` (no session): the period's credit usage ("weekly limit") and its end.
  - **Antigravity** — the CLI's own `agy -p /usage --output-format json` (it "answers without
    starting an agent turn"): a session and a weekly window per model group ("Gemini session
    limit"); an untouched window shows no reset time (it reports "now + window").
  - **Cursor** — nothing a host can read (its usage panel calls Cursor's own servers): no section.
- **Where it lives.** `agent_probe/usage.rs` (`GET /api/v1/agents/{id}/usage[?refresh=true]` →
  `{agent, windows, limit_reached, checked_at_ms, error?}`, 404 for agents without a read; under
  the daemon-wide probe gate and the probe cache, login-shell wrapped with the host prelude,
  `$HOME` as the working directory, process-group teardown); the parsers live with the drivers
  (`claude::usage_windows`, `codex::rate_limit_usage`, `acp::grok_billing_usage`). UI:
  `settings/agentUsage.ts`, `AgentsSettings.svelte`, `shared/UsageBars.svelte`.
- **Key behaviors.** Only answers are cached, so a sign-in or a network blip is asked again on
  the next look; a failed read says so in one line (its reason on hover), never a zero.

## Cursor CLI

- **What & when.** Cursor's terminal agent (`cursor-agent`, linked as `agent` too) as a fifth
  built-in runtime: its own TUI in a PTY, or structured chat over ACP.
- **How it's used.** Start it from the agent menu (under *other agents* while it isn't installed),
  or make it the default.
  The CLI keeps its own sign-in, done from the app ([Sign in](#sign-in)): a chat started while
  signed out fails fast — never a browser opened from the daemon — and shows the sign-in card.
  The terminal view shows Cursor's "Press any key to log in…" until then.
- **Where it lives.** `agent_state.rs` (`AgentKind::Cursor`, id `cursor`, `path_bin()` =
  `cursor-agent`), `launcher.rs` (detection, `build_acp_chat_command` → `cursor-agent acp`),
  `chat.rs` (ACP spawn, `NO_OPEN_BROWSER=1`), `runtimes.rs` (managed install, `cursor-agent`
  shim), `agent_updates.rs` (release from the official installer),
  `chimaera_agent::acp::CURSOR` (pinned to `TESTED_CURSOR_VERSION` 2026.12.04-3564be9).
- **Key behaviors.** Detection searches the PATH for `cursor-agent`, never `cursor` — that name
  is the Cursor editor's app launcher — and the shim is named `cursor-agent` for the same
  reason. Chat is the shared ACP adapter: approvals, cancel, queued sends, resume through
  `session/load`, conversation-copy forks; models and the `agent`/`plan`/`ask` modes appear only
  as the signed-in session advertises them (no curated list, no custom model input, no native
  terminal↔chat switch). Cursor's blocking `cursor/ask_question` and `cursor/create_plan`
  requests are refused with a notice pointing at the terminal view. The managed install reads
  the release from `https://cursor.com/install`, downloads
  `downloads.cursor.com/lab/<version>/<os>/<arch>/agent-cli-package.tar.gz` over HTTPS (Cursor
  publishes no checksum), unpacks the whole ~600 MB package (bundled node + modules) into
  `~/.chimaera/agents/cursor/<package>/` with `bin/cursor` linking its entrypoint, and never
  writes `~/.local/bin`. Releases are dated builds (`2026.10.14-941492e`): updates order by
  date, and two builds of one date are never claimed newer.
- **On Windows.** The package is `windows/<x64|arm64>/agent-cli-package.zip` (~80 MB, ~270 MB
  unpacked) and ships no `.exe`: `cursor-agent.cmd` starts `powershell.exe -File
  cursor-agent.ps1`, which starts the bundled `node.exe index.js`. The managed install lays it
  out as the official installer does (`versions\<release>\` with the launchers copied above
  it; the pointer names `cursor-agent.cmd`). Every spawn of that launcher — chat, the version
  check, sign-in, `status`, `mcp list`, the terminal view — runs the release's `node.exe
  index.js` directly, as the `.ps1` would (`chimaera_agent::cursor_launcher`, which the daemon installs into `proc::command` and the PTY
  spawn when it creates its state), with the `.ps1`'s `CURSOR_INVOKED_AS` and
  `NODE_COMPILE_CACHE`. So no argument passes cmd.exe or PowerShell 5.1 quoting, a start is
  about 2 s faster, and Ctrl+C reaches no batch file. A user's own install under
  `%LOCALAPPDATA%\cursor-agent` is run the same way (its newest `versions\` release; a staged
  `.new` update is promoted only by the user's own next `cursor-agent` run).
- **Its own updater stays off for the managed copy, on every platform.** Cursor's updater
  (`cursor-agent update`, the TUI's `/update`, and a background run 2 s after each TUI start)
  never updates the copy it runs from. It installs the vendor's own layout instead:
  - **macOS and Linux:** `~/.local/share/cursor-agent/versions/<release>`, links
    `~/.local/bin/{agent,cursor-agent}`, and a `~/.local/bin/cursor` script that hands on to the
    Cursor editor. The background run tries the Grok Build host switch first.
  - **Windows:** `%LOCALAPPDATA%\cursor-agent` plus a user PATH entry, which it writes even when
    nothing is newer.

  Detection ranks that copy above the managed one, so a single update would quietly hand the
  agent to an unpinned install. So, for a managed Cursor only (shared code, all three platforms):
  - its terminal view, and the typed `cursor-agent` (the shim), starts with Cursor's own
    `--disable-auto-update`, which skips the background run, the Grok switch included. The
    option is hidden from Cursor's help, so each package is asked once per daemon process
    (`--disable-auto-update --version`) and gets it only once it answers (only the first terminal open of a package waits, up to 30 s; one that gave no answer is not asked again for 10 minutes and later opens start without the option); a release that dropped
    it still starts, with the update-check pin below as its guard;
  - every spawn, and the shim, sets `AGENT_CLI_UPDATE_CHECK_URL` to a non-Cursor host.
    The CLI refuses that before any network call or write, so `cursor-agent update` and the TUI's
    `/update` end with "…not chimaera-updates-this-cursor." and change nothing (the shim
    also refuses `cursor-agent update` outright).

  Chimaera's own Update replaces the package (`runtimes::CURSOR_NO_SELF_UPDATE`). A user's own
  install keeps its updater. Not covered: when Cursor's Grok Build switch is open to an account,
  an interactive `/update` offers that switch before its update check.
- **Extensions.** Cursor is a core agent of Extensions → Connections (`cursor-agent mcp list`,
  with **Sign in in a terminal** for a server that needs a login) and of the Plugins group (a
  notice: its CLI lists no plugins or skills) — [plugins.md](plugins.md#antigravity-grok-build-and-cursor-cli).
- **Status.** Terminal use, detection, installation, sign-in and chat turns are verified:
  `just chat-smoke-acp` passed on 2026.10.22 (Pass 59) and, on native Windows against the
  managed `cursor-agent.cmd`, on 2026.12.04 (Pass 77, with a live install, sign-in and chat).

## Agent detection & catalog

- **What & when.** The launcher popover's truth: which agents this host has (installed? version?
  outdated? newer release upstream?), their curated model lists, install hints, and (for claude)
  resumable past conversations.
- **Where it lives.** `launcher.rs` (`list_agents`, `detect`, `resolve_bin`, `models`,
  `is_outdated`, `claude_resumables`); upstream latest-release probes in `agent_updates.rs`.
  Routes `GET /api/v1/agents`, `GET /api/v1/agents/claude/sessions`.
- **On Windows** there is no login shell: agents are found through PATH + PATHEXT and the vendors'
  install folders (Claude Code `%USERPROFILE%\.local\bin\claude.exe` and npm shims, Codex npm
  `codex.cmd` launched as node + script, Cursor CLI `%LOCALAPPDATA%\cursor-agent` (its
  `cursor-agent.cmd` run as the package's own `node.exe index.js`, see [Cursor CLI](#cursor-cli)), Grok Build
  `%USERPROFILE%\.grok\bin\grok.exe`, Antigravity `%LOCALAPPDATA%\agy\bin\agy.exe`, unverified).
  Chimaera-managed installs work as on macOS and Linux (see [Managed runtimes](#managed-runtimes--install--update--theming-shims)).
  A typed `claude`, `codex`, `agy`, `cursor-agent` or `grok` in a PowerShell, cmd or Git Bash
  terminal reaches a managed copy through its `.exe` shim (see
  [Managed runtimes](#managed-runtimes--install--update--theming-shims)); detection never takes a
  Chimaera shim dir on an inherited PATH for your own install. A user's own
  `statusLine` runs through Chimaera's status line command in the shell the agent ran that command
  through (Git Bash or PowerShell for Claude Code), so it renders as before and the usage meter
  still fills. Claude MCP
  connector sign-in runs on a ConPTY, as the sign-ins that need a terminal do.
- **Claude Code without Git for Windows.** Claude Code runs its shell tool, hooks and status line
  through Git Bash when it finds one, and through PowerShell when it does not (2.1.337, checked
  live with Git hidden: the session offers a `PowerShell` tool in place of `Bash`, and the turn
  works). A fresh Windows PC has no Git, so that is the common first run, and it works. Two things
  make it clear rather than surprising (`git_bash.rs`, which looks for Git Bash the way Claude
  Code does: `CLAUDE_CODE_GIT_BASH_PATH`, from a settings file's `env` or the environment, then
  `C:\Program Files\Git\bin\bash.exe` and its `(x86)` twin, then the `bin\bash.exe` two levels up
  from the `git` on PATH):
  - Claude Code warns in the session, once, when a hook or status line that names no `"shell"`
    runs in PowerShell. Chimaera's own SessionStart command and status line read the same in
    every shell, so with no Git Bash they carry `"shell": "powershell"`
    (`runtimes::ClaudeGates::hook_shell` → `agents::write_settings`) and the warning is left for
    hooks of the user's that really are written for bash. It reaches a chat as a notice.
  - Settings → Agents shows, under Claude Code, that commands run in PowerShell and that hooks,
    skills and scripts written for bash may fail, with the command to install it
    (`winget install --id Git.Git -e`) and a **Get Git for Windows** link (`GET /api/v1/agents`
    row field `prerequisite: {text, command, url, label}`; `command` is optional and only shown).

  A Claude Code that finds neither Git Bash nor PowerShell stops with its own message naming Git
  for Windows, PowerShell 7 and `CLAUDE_CODE_GIT_BASH_PATH` (Windows PowerShell ships with
  Windows, so this needs a stripped system; not checked live); a chat that ends at start shows the
  agent's own last output in its startup-failure banner.
- **Key behaviors.** Detection runs the registered agents' login shells + version probes concurrently (serial would
  visibly stall the popover), with a 6s timeout and a 64 KiB output cap. A runnable
  `agents.<id>.path` wins, followed by the interactive login shell's choice. Only a completed
  shell probe with no choice falls back to the daemon's inherited PATH (absolute directories,
  in order), well-known installer paths, then the managed install. This covers nvm and other
  version managers through PATH without guessing among their installed versions. Versions are
  never ranked: an explicitly selected older install remains authoritative. Invalid explicit
  paths retain the existing fallback behavior. A timeout, failed startup, incomplete answer, or
  vanished shell-selected executable returns an actionable error instead of silently selecting
  another installation. Timed-out probes kill their shell and startup children. Successful
  resolutions log the agent, source, and path; failures log their reason. A hit is cached for
  the daemon's lifetime (stat-validated, so an in-place update is noticed); a miss is stamped for 90 s
  and served to **the catalog read only** (`GET /agents` without `refresh`), so a launcher paint or a
  Settings poll doesn't re-run a login shell per uninstalled agent per call. Everything else probes:
  a spawn, a refresh (the launcher's own open, Settings' load), Extensions' Check again (which also
  forgets the stamps), and a changed `agents.<id>.path` (which forgets them too). A refresh whose
  probe fails keeps a hit that still validates and logs that decision — a slow login shell never
  replaces a known executable with a fallback. Without a prior hit, the failure is served to catalog
  reads for the same 90 s window, while the next spawn or explicit refresh retries immediately. `is_outdated` flags
  npm-era codex (0.1.x). The Antigravity IDE's `agy` symlink (which just opens the GUI) is detected
  and refused. Resumables are scanned off the reactor, exclude transcripts already open in a live
  session, and are titled by the same custom > ai > first-prompt chain as live naming. Latest
  releases are probed from the same official endpoints the installer trusts (bounded curl,
  10s/1MB) by a slow checker (every 6h, gated by `update.autoCheck` like the daemon's own release
  check); rows carry `latest_version`/`update_available` (never guessed — unparseable versions stay
  false), and `GET /api/v1/agents?check=true` (Settings' re-check) probes inline. The launcher
  never blocks on a probe — it reads the cache.

## Command sandboxes on Windows

- **What & when.** On a Windows daemon, Settings → Agents shows each installed agent's
  command sandbox on that host: **On**, **Not set up**, **Not available on this Windows
  version**, **Not offered by this agent** or **Couldn't check**, with a sentence on what it
  means. Where the agent has a setup the app can run (Codex today), the card offers **Set up**
  with a "Needs administrator" note; Set up asks first (`workspace/SandboxSetupConfirm.svelte`
  says what Codex changes on the machine and how to remove it), then runs Codex's own
  setup in the daemon and shows it waiting until Windows' administrator prompt is answered
  and the setup ends. A chat's mode menu marks the modes in which commands run without a
  sandbox ("no sandbox") and adds one line under them, so a mode that runs commands without
  asking never silently means unsandboxed; a Codex chat also shows a one-line notice above the
  composer while the sandbox isn't set up, with Set up and a dismiss. On macOS and Linux the
  report is empty and nothing is shown: the agents' own sandboxes are built in there.
- **Per agent** (PROTOCOL.md Pass 82). **Codex**: its elevated sandbox (two local
  accounts, firewall rules, ACLs) is read with `windowsSandbox/readiness` and set up with
  `windowsSandbox/setupStart {mode: "elevated"}` over a short-lived `codex app-server`; the
  setup lives in the user's Codex home, so the TUI and app-server share it. Without it,
  approved commands run unconfined, so Auto review is marked "no sandbox"; Full access is
  unsandboxed everywhere. The non-admin sandbox counts as on, with a warning, since it
  refuses every command in Auto modes; the app never offers it. **Antigravity**: its sandbox
  needs Windows 11 24H2/25H2 with the August 2026 update (build 26100/26200 at UBR 9278 or
  later), never Server; the daemon reads the build from the registry, since agy has no
  readiness read. **Claude Code** and **Cursor CLI** have no sandbox on native Windows
  (documented: WSL2 only), so the modes that run commands without asking (Auto, Don't ask, Full access) are marked. The tag follows `chat/modeGuard.ts` `isNoPromptMode`, not a list per agent: on a Windows daemon every no-prompt mode of an agent whose row is not **On** is marked, an agent with no row (Grok Build: its CLI documents no Windows sandbox and the daemon has nothing to read, so no footer) and a row that could not be read included; an **On** row leaves them unmarked except Codex's Full access. Antigravity's row says it does not offer Auto mode here, asks before each command, and that Full access runs every command without asking and without a sandbox.
- **Documented vs observed.** Codex's readiness states and setup are observed against
  codex 0.174.0's app-server; the elevated setup itself was not run by the tests (it needs a
  person to answer Windows' prompt). agy's version gate is observed on Windows Server 2025 and
  read from its own logs; Claude Code's and Cursor's are from their documentation.
- **How it's wired.** `GET /api/v1/agents/sandbox[?refresh=true]` →
  `{os, os_name?, os_build?, agents: [{id, state, text, backend?, warning?, setup?}]}`, `setup`
  being `{mode, admin, running, error, finished_at_ms}`; `POST /api/v1/agents/codex/sandbox/setup`
  answers 202 with the report (404 for an agent without a setup, 409 off Windows). Daemon:
  `crates/chimaera-server/src/agent_probe/sandbox.rs` (Codex's answer cached for a minute, the
  setup a single background job that outlives the request; it reports `running: false` as soon as Codex says the setup ended, then waits up to 15 minutes for
  Codex's follow-on permission pass before stopping the app-server, which only holds off a second setup). UI:
  `web-ui/src/lib/workspace/agentSandbox.ts` (the store, `modeSandboxNote`,
  `codexChatNotice`), read by `settings/AgentsSettings.svelte`, `chat/ChatHeader.svelte` and
  `chat/ChatView.svelte`; both poll every 2 s only while a setup runs and the window is visible.
- **Not done.** No setup for agy (it needs a Windows update) or for Claude Code and Cursor
  (none exists); no removal button (`codex sandbox uninstall` as administrator).

## The session rail — state, rename, kill

- **What & when.** The left rail lists every live session in the active workspace (terminals above
  agents) with at-a-glance state; it's where you focus, rename, and end sessions.
- **How it's used.** Click a row (or Enter/Space) to focus it in the current pane; holding the
  modifier fades in `⌘1–9` badges for direct switching. Double-click a label or `F2` to rename
  (an inline pin). Click `×` at the row's edge to end a session (a live one asks an inline confirm
  first); a row with threads carries its fold there instead and ends from its context menu
  (**Kill session**). An agent with running threads takes them with it, so that kill always asks:
  the row reads "kill all 3?" and the threads that go are tinted (the group opens if it was
  folded). Ended threads are not touched. The context menu also holds **Rename…**, for an agent in a managed
  worktree, **Open worktree in new window**, and for a running chat **Sleep** (its agent
  process stops and the chat stays open, as an idle chat sleeps on its own after
  `agents.sleepAfterMinutes`; a chat that is working says why it stays awake). An agent in a worktree shows a branch glyph after its
  name, with the branch and folder in its tooltip.
- **Where it lives.** `App.svelte` (the `sessionRow` snippet, `startRename`/`requestKill`); session
  model + state helpers in `sessions.ts` (`dotState`, `isBusy`, `displayName`, `needsAttention`).
  Roster: `GET /api/v1/sessions` polled every 5s + `/ws/events` snapshots. Rename
  `PATCH /api/v1/sessions/{id}`; kill `DELETE /api/v1/sessions/{id}`.
- **Key behaviors.** State dot: running=accent "alive", needs_permission/idle_prompt=amber "attn",
  finished="done", errored="err", rate_limited="rate". Hook-less agent TUIs (Codex, Antigravity, Grok and Cursor; legacy Gemini records)
  never get hook state — their busy signal is **output recency**: the PTY reader stamps
  `last_output_at` per chunk (`chimaera-pty`, kept off the wire), and `session_view.rs` derives a
  boolean `output_active` for agent rows still in state `unknown` (a working TUI streams tokens /
  animates its spinner continuously; quiet ≥2s = idle — the window sits above a working TUI's ~1 Hz
  repaint so a mid-turn agent never flaps). The dot reads accent "alive" while active, calm "idle"
  when quiet; only an old daemon without the field keeps the muted "unk". A claude TUI whose
  "running" claim has gone silent past the daemon's stall window (`stalled: true`, 180s) also
  drops to "unk" (tooltip "agent says working — no output for a while") — the claim is likely
  stale and the dot says so without touching the record. Every COUNT — the home-screen amber
  rollup, the rail pill, the focus strip, and the window-title prefix — is `needsApproval`
  (needs_permission only: a permission, plan approval, or question blocking the agent), alive-gated
  because a crashed chat driver stays registered (alive:false, errored) until deleted. Finished and
  waiting-for-input sessions are news, not a number: they wear the unread mark (bold name + accent
  dot, see [notifications.md](notifications.md)). The dashboard's Open section blocks on the broader
  `needsAttention` (needs_permission | idle_prompt | errored). Chimaera owns renaming for **all** session kinds (only claude has an
  in-TUI `/rename`); the pin outranks every derived name on every surface. Kill drops the row locally
  even if the DELETE fails (already-gone/unreachable), and **tombstones** the id until a daemon
  snapshot no longer lists it: `DELETE` only signals the process and returns while the session is
  still in the roster until its wait thread reaps it, so lifting the tombstone on the response let
  the row pop back for a beat and vanish again — a visible flicker over a remote link. A tombstone
  that a snapshot never confirms (the kill didn't take) is dropped 20s after the request settles and
  the roster refetched, so the truth returns. Rail rows are drag sources; an agent row dragged
  over the rail's agent list reorders it, nests it under another agent, or pulls a thread out
  (`PATCH /api/v1/sessions/{id}` `{move}`). Agent rows are drawn in groups, each agent with its
  threads under it, in the order the user placed them (`rank`), then by start time
  ([Threads](#threads--conversations-under-an-agent)); `⌃⌘A` and the focus strip follow that
  drawn order, and `⌃⌘A` skips threads a fold hides.
- **Agent status line (chat sessions).** When claude emits a `post_turn_summary` (its own post-turn
  "where things stand" one-liner, e.g. "workflow launched, 2 agents spawning"), the driver maps it
  to a latest-wins `SessionStatus` event: the chat row's name tooltip includes the line (`status_detail`
  on the row JSON), and a summary flagged `needs_action` lands the amber `idle_prompt` attention
  state. Emission is conditional and CLI-version-dependent (see `chimaera-agent/PROTOCOL.md`
  Pass 17) — the surface is dormant when the CLI stays quiet. TUI rows never carry it.

## Threads — conversations under an agent

- **What & when.** A thread is an ordinary agent session started from another one. The rail shows
  it under that session, so side work (a failed job, a literature check) stays with the task it
  belongs to instead of piling up as more top-level rows. Nesting is one level deep. Settings →
  Agents → **Threads** (`agents.threads.enabled`, default on) turns the feature off.
- **How it's used.**
  - **New thread.** Right-click an agent row → **New thread…** opens a small card beside the row:
    an optional first message (one line that grows as you type), one line saying what the thread
    will be ("Claude Code · same model · no context"; the parent's model by name where the row
    knows it) and **Start thread** (⌘/Ctrl-Enter; with nothing typed, Enter alone). That line
    unfolds **Agent**, **Model**, **Worktree** and **Context**. Untouched, it starts a fresh
    conversation with the same agent, on the same surface (chat or terminal), in the parent's
    folder, and for a chat on the parent's current model. A first message or Context makes it a
    chat where the agent can be one. It opens in the focused pane. A thread's own row has no
    such entry (the thread button in its chat starts a sibling).
  - **Context.** Off (the default), the thread starts clean. On, its first message opens with
    where the parent conversation stands: the daemon quotes the parent's last lines (the bounded
    look `read_agent` gives, at most 24 items and 4 kB) ahead of your own first message, and
    asks nothing of the parent. The thread's transcript shows it as one closed line, "Context
    from ⟨parent⟩", above your words. With no first message the agent is asked to say in a line
    or two what it takes the state to be and then wait.
  - **From a chat.** The composer's thread button opens the same card (the first message
    prefilled from the draft, which is cleared once the thread starts). An agent can also suggest a thread: the
    chat draws a **Suggested thread** card with the title, the reason, the first message behind a
    disclosure, Options, **Do it here** and **Start thread** ([chat-mode.md](chat-mode.md#threads-in-the-chat)).
  - **Send to parent.** A reply in a thread's chat has a send-to-parent action: the reply goes to
    the parent as a message from the thread ([agent-communication.md](agent-communication.md#send-a-threads-reply-to-its-parent)).
  - **A thread the agent proposed reports back.** When a turn of such a thread finishes, its
    answer goes to the parent by itself and starts it, so the agent that delegated the work
    carries on with the result. With **A suggested thread reports back by itself** off in
    Settings (or agents not allowed to wake each other), it waits instead: a small return mark
    on the parent's rail row and a line above the parent's composer with **Wake**. A thread you
    started yourself reports nothing until you send a reply up
    ([agent-communication.md](agent-communication.md#a-proposed-threads-report)).
  - **A fork is a thread.** Branching a chat at a message ([chat-mode.md](chat-mode.md#view-switch-rewind-and-branch))
    nests the branch under its source, also when the branch goes to another agent. While threads
    are on, the fork action reads "fork into a new thread from here" and its dialog "continue in a
    new thread".
  - **One control per row.** A row with threads (running or ended) carries the fold chevron at its
    edge, faint until the row is hovered; every other row carries the close `×` there. The
    threads ease out of and into the row. Folded, the chevron shows the number of running threads;
    it turns amber when a hidden thread waits on an approval and accent when a hidden thread has
    output you have not looked at. The fold is remembered per workspace. **New thread**, **Show
    threads** / **Hide threads**, **Rename…**, **Open worktree in new window** and **Kill
    session** are in the row's context menu.
  - **Move rows by dragging.** Drag an agent's rail row (or its tab) over the rail's agent list.
    Drop on the middle of a row to nest it under that agent. Drop on a line between rows to
    reorder it. To pull a thread out, drop it on a line between top-level rows, or at the bottom
    of its group with the pointer out past the rail's edge. A head nested under another agent
    shows its own threads beside it, and takes them back out with it.
  - **Ended threads.** A thread you close leaves the rail but stays with its parent: the group
    ends in one quiet line, "3 earlier". Click it to list them; click one to pick it back up
    under the same parent. Right-click a row → **Archive** hides one; right-click "N earlier"
    → **Archive all** (**Archive** when it is one) hides them together, with the same Undo as
    Recents.
    `⌃⌘A` steps through the rows as drawn, so it skips the threads a fold hides.
  - **A parent that ends** takes its ended threads with it. In the short Recents list its row
    shows `+3`; the full list draws the threads under it. Reopening the parent brings them back
    under it as "N earlier"; reopening one thread alone makes it a row of its own until the parent
    runs again. Threads still running become rows of their own until then. Archiving the parent's
    row archives its ended threads too. Quick open finds every ended conversation, threads
    included, by name.
- **Where it lives.** Daemon: `agent_state.rs` (`Lineage`: `origin`, `parent` and `rank`, on the
  `AgentRecord`), `agents.rs` (`thread_lineage`: where a new thread of a session goes;
  `running_origins`; `move_session`), `api/sessions.rs` (`CreateSession.parent`, `prompt`,
  `suggestion`; `thread_parent`; `close_thread_suggestion`; the `move` body of the rename route),
  `chat.rs` (`fork_session`), `session_view.rs` (`origin_json`, `parent_json` and `rank_json` on
  every agent row), `ledger.rs` (`LedgerAgent.lineage`), `recents.rs` (`RecentEntry.origin` /
  `parent`, `lineage_of`, `nest_threads`), `comms.rs` (`thread_of`, `thread_instructions`,
  `post_to_parent`), `mcp.rs` (`suggest_thread`, `threads_enabled`). Engine:
  `crates/chimaera-agent/src/model.rs` (`AgentEvent::ThreadSuggestion`). UI:
  `workspace/threads.ts` (`groupAgents`, `railOrder`, `moveInRail`, `railSpotAt`, `splitRecents`,
  `foldMark`; pure), `workspace/threads.svelte.ts` (`ThreadFolds`), `workspace/recents.svelte.ts`
  (`top`, `under`, `drawn`, `archiveRows`), `workspace/sessions.ts` (`moveSession`,
  `sendToParent`, `closeThreadSuggestion`), `layout/dnd.ts` and `layout/dragStart.ts` (the `rail`
  drop spot), the chat's `ThreadSuggestionCard.svelte`, `NewThreadPopover.svelte`,
  `ThreadOptions.svelte`, `threadOptions.ts` and `AgentMessageMeta.svelte`, and the rail in
  `App.svelte` (`sessionRow`, `startThread`, `railTargetAt`, `railDrop`, `quickOpenCommands`).
  Wire: `parent`, `prompt` and `suggestion` on `POST /api/v1/sessions`;
  `PATCH /api/v1/sessions/{id}` with `{move: {parent, before}}`;
  `POST /api/v1/sessions/{id}/to-parent {text}`;
  `POST /api/v1/sessions/{id}/thread-suggestions/{suggestion} {state}`; the MCP tool
  `suggest_thread`; the chat event `thread_suggestion`; additive `origin`, `parent` and `rank` on
  every agent session row, and `origin` and `parent` on each `GET /api/v1/recents` row.
- **Key behaviors.**
  - **Two ids.** `origin` is the session id a conversation first ran under. Reopening a
    conversation from Recents mints a new session id and keeps the origin. `parent` is the
    parent's origin, never its live session id, so a parent that was closed and reopened finds
    its threads again. A restart keeps both (the ledger).
  - **One level.** A thread started from a thread becomes its sibling (`Lineage::under`,
    `agents::thread_lineage`), while their parent is running. A thread whose parent has ended is
    a row of its own, so a thread started from it goes under it; when the old parent is reopened,
    the UI flattens the chain and draws both under it. A cycle is drawn as separate rows. A move
    follows the same rule: dropped on a thread, a row goes under that thread's parent.
  - **`parent` on create** names a live agent session in the same workspace. Anything else is
    refused with 409 (the row ended under the click), never dropped silently. A shell with a
    `parent` is refused with 400. A thread of the same agent with no `model` of its own takes
    the parent chat's model.
  - **`prompt` on create** is the first message, sent as the user's once the chat is up. It needs
    `ui: "chat"`, no `resume`, and at most 8000 bytes (400 otherwise). With `suggestion` (and
    `parent`), the parent's card is marked started with the new thread.
  - **The rail's order is the daemon's.** `move` places the row under `parent` (null: a row of its
    own) and just above `before` (null: after the last); `agents::move_session` then numbers every
    agent of the workspace again (`Lineage.rank`). Rows never placed follow the placed ones in the
    order they started (`railOrder`). The rail shows a drop at once (`moveInRail` is the same
    rule); the daemon's next session list is what stays, so a refused move (409: under itself,
    under its own thread, or a parent no longer running) puts the row back. The ledger keeps
    `rank`, so a restart keeps the order and nesting. Recents does not: a reopened conversation
    is a new row at the end.
  - **A thread starts with none of its parent's conversation.** Nothing is summarised or copied,
    so starting one costs the parent no turn and no tokens. With agent communication on, the
    thread's MCP instructions name its parent ("You are a thread of s-… ("title")"), say that
    `read_agent` shows it, say that it works in the parent's folder unless it has a worktree
    of its own, and say that the user can move it and `workspace_agents` shows where it is now;
    `workspace_agents` marks threads for both sides
    ([agent-communication.md](agent-communication.md#the-tools)). The instructions are written
    once, when the agent connects. **An agent whose place changes afterwards hears of it in one
    line** (`comms::place_notice`): one dragged under another agent or out to a row of its own,
    and a thread whose parent was not running when it connected and is reopened later. The line
    comes with the next thing the agent reads from chimaera, never as a turn of its own: for
    Claude the hook context of its next step or of the user's next prompt, for every agent the
    answer of its next chimaera tool call. It compares where the conversation sits now with what
    the agent was last told, so a row moved away and back says nothing and several moves say one
    line; a thread its parent proposed also hears that its finished turns are no longer reported.
    `workspace_agents` reads the live rows, so it always shows the relation as the rail does. Nesting is placement, not a
    boundary: every agent still sees and reaches every other one in the workspace, and
    `workspace_agents` lists the reader's own group first (its parent, its threads, its parent's
    other threads). A fork is the way to start with the history.
  - **An agent and its threads reach each other without a question.** A message between an
    agent and its thread, or between two threads of one agent, wakes an idle chat as under
    **Always**, whatever the wake setting says, unless it is **Never**
    ([agent-communication.md](agent-communication.md#wakes-and-wake-requests)). The message's
    header says where its sender sits ("from your thread", "from the agent you are a thread
    of"), read from the live rows at delivery.
  - **The agent list is the group's shared state.** `workspace_agents` rows of the reader's own
    group carry the plan card's progress and the last turn's concluding sentence (the
    Timeline's `result`, on one line, capped), so a parent asked how things are going answers
    from one call; `read_agent` is for more. Rows outside the group stay short.
  - **Only a thread the agent proposed reports its turns.** `Lineage.proposed` is set when a
    thread starts from the parent's own `suggest_thread` card; the ledger keeps it across a
    restart, and a move under another parent or a reopen from Recents clears it. Such a
    thread's finished turn is handed to the parent as a message, which starts an idle parent
    unless the user holds reports (`agents.threads.reportsWake` off, or wakes on Never)
    ([agent-communication.md](agent-communication.md#a-proposed-threads-report)); the thread
    is told so in its instructions, and `suggest_thread`'s description tells the parent not to
    wait or poll.
  - **An agent with running threads stays a row of its own.** It reorders among agents but
    cannot be dropped under another one (`move_session` answers 409; the rail offers it only
    lines above or below a whole group). Move its threads out first.
  - **A suggestion starts nothing.** `suggest_thread` (chats only, pre-allowed like
    `open_items`, at most 24 cards per chat process) only journals a card; the user's click
    starts the thread. With `as: "session"` the agent proposes bigger work as a session of its
    own (a row beside it, not under it); the user can start either kind either way
    (`POST /sessions` with `suggestion` and `suggested_by` instead of `parent`). The card lives in the chat journal, so it survives a reload, a restart and
    a reopen, and every window shows the same state.
  - **When an agent suggests one.** One sentence in a chat's opening instructions
    (`mcp.rs` `THREADS_INSTRUCTIONS`, offered with the tool) sets the bar: a side task nobody
    asked for now that is substantial work of its own, apart from the task at hand. A small
    one the agent does itself or gives a subagent, a problem it merely notices it mentions,
    and what the user asks for it does in place. The tool's description alone drew nothing
    (Claude Code loads a description only for a tool it already chose). Measured on Claude
    Code 2.1.336, Sonnet, 2026-12-05, one run per task in a small sample project:
    - Without the sentence: 0 suggestions in 8 ordinary tasks; where a side task was named,
      the agent wrote "I can run that check if you want".
    - With it, 11 tasks: one card, for the big side task named in passing ("port the pipeline
      to Nextflow", proposed as its own session). None for a small side task named in passing
      (a literature check, which the agent offered to do), none when the user asked for a
      different or a bigger task after a finished turn (both done in place), none in seven
      plain tasks (explain, typo, flag, count, failed job, refactor, tests).
    - Each clause answers a card an earlier wording drew: "clearly apart … or big" proposed
      the literature check; without "a problem you merely notice, you mention" one of seven
      plain tasks drew a card for failed jobs the agent saw in the logs.
    - It has about 306 characters of room: it rides the slot ahead of chimaera's own text,
      and a longer draft pushed the comms paragraph past Claude Code's 4096-character window
      behind one plugin's lead (`mcp::tests`).
  - **Context is quoted, never the user's words.** `POST /sessions` with `parent` and
    `context: true` (a chat thread, never with `resume`) has the daemon write the first message
    (`thread_context.rs`, `UserMessage.origin: "thread"`): a header naming the parent, its lines
    each led by `> `, an end line, then the user's own text. Naming, the Timeline's headline and
    `@term:` grants read only what follows the block (`thread_context::body`), so nothing quoted
    names a conversation or links a terminal. A parent with nothing said yet starts a plain
    thread. The web UI parses the same shape (`chat/threadContext.ts`); change the two together.
  - **A reopened thread goes back where it was.** `POST /sessions` with `resume` reads the
    conversation's Recents row (`lineage_of`) and restores its origin and parent. A `parent` in
    the request wins over the remembered one. One level holds here too: when the remembered
    parent has itself been nested under another agent meanwhile, the thread comes back beside
    it, under that agent (`thread_lineage`).
  - **A reorder never changes whose thread a row is.** The move request leaves `parent` out
    for a row that is only reordered (`RailMove.parent` undefined, `agents::Place::Keep`), so a
    thread drawn as a row of its own (its parent ended, or threads are switched off) keeps the
    parent it nests under again. Only a drop under an agent, or a thread dragged out of a
    running group, changes it.
  - **Recents keeps threads apart.** Ended threads do not count against the 20-row Recents cap
    (their own cap is 60 per workspace). `GET /recents` leaves `parent` on a row only while that
    parent is running or is itself a listed conversation; any other thread is listed as a
    conversation of its own.
  - **Switched off** (`agents.threads.enabled` false): the rail is flat, though rows still
    reorder by drag. There is no New thread, no suggestion card, no composer thread button and no
    send to parent; `suggest_thread` is not offered and is refused; a fork does not nest; a thread
    is not told about its parent. What is already nested keeps its record and is nested again
    when the setting is switched back on.
  - **Every thread is a live agent process** until you close it. A closed thread costs nothing
    and is one click from running again.
- **How to extend it.** A new surface that lists agents groups them with `groupAgents` and orders
  them with `railOrder` rather than re-deriving the rules; a change to the move rule changes
  `agents::move_session` and `threads.ts` `moveInRail` together
  ([workspace map](../../web-ui/src/lib/workspace/AGENTS.md)). A new thread starter calls
  `LayoutCtrl.startThreadFrom` and shares `ThreadOptions` ([chat map](../../web-ui/src/lib/chat/AGENTS.md)).
- **Acceptance checks.** `cargo test -p chimaera-server threads` (create, one level, refusals,
  what agents are told, Recents across a parent's close and reopen, a moved row keeping its parent
  and place across the ledger, a suggested thread starting with its prompt),
  `cargo test -p chimaera-server nest_threads`, and
  `npm --prefix web-ui run test -- src/lib/workspace/threads.test.ts src/lib/chat/threadOptions.test.ts`.
  Live: start an agent, add two threads (one from the row menu, one from the composer with a first
  message), fold the group, drag a thread out and back in, close one thread and reopen it from
  "1 earlier", send a thread's reply to its parent, and switch the setting off and on.

## Attention hooks (claude TUI)

- **What & when.** Claude Code TUI sessions POST their lifecycle hooks back to the daemon, which
  folds them into the rail's attention state and tail-polls the transcript for a title.
- **Where it lives.** `agents.rs` (`ingest`, `write_settings`, `write_mcp_config`). Route
  `POST /api/v1/agent-events/{id}?key=` (registered *after* the bearer layer; the per-session key
  in the URL authorizes it — claude's hooks can't know the daemon token).
- **Key behaviors.** Settings/mcp files are written 0600 (they embed the secret). Attention state
  is **Claude-only for TUIs**. In chat mode protocol events provide the richer state; Claude
  chat still receives hooks for context, agent-message delivery and transcript integration.
  `SessionStart` is a **command** hook (matcher `startup|resume|compact|clear`): Claude Code never runs
  an `http` SessionStart hook, so its command is this binary's hidden `agent-hook session-start`, which
  posts the hook input straight to the loopback daemon (the key read from a 0600 header file, never
  argv or the URL; no proxy setting can reroute it) and prints the daemon's
  answer; it prints nothing and exits 0 when the daemon is away. Its answer carries the cluster
  context at start and resume and again after a compaction or a `/clear`, active plugins'
  SessionStart lines at start and resume only, and after a chat's compaction its unfinished plan
  (PROTOCOL.md Pass 69). Waiting agent messages wait for the next step instead. The command, and
  the status line's, names this build's own copy of the daemon's executable,
  `<data>/builds/<build id>/chimaera` (`~/.chimaera/builds`; `agent_hook/pin.rs`), not the
  daemon's path: a running agent keeps the line it was started with, and a remote host's or
  cluster's shared `~/.chimaera/bin/chimaera` is replaced by any connect from another version, an
  older one included (one from before `agent-hook` would fail every repaint and SessionStart; one
  from before `--passthrough-file` would drop your own status line). On macOS the daemon gives the hook a separate
  file identity. A hard link can make macOS attribute a running app's folder access to the
  hook path, losing its Files & Folders permissions. The native app keeps the complete signed
  bundle in the build folder and points the hook at its executable. The standalone macOS CLI
  clones or copies its executable. Other hosts use a hard link where possible and copy otherwise.
  The daemon checks the hook with `agent-hook build-id` before using it. On failure the command
  names the daemon's own path. Each live
  daemon touches its build's `used` stamp hourly and puts the copy back if it went; a build no
  daemon touched for 2 days is swept (at start and daily), never one Windows won't let go of
  because it runs. A debug build, or one run from a cargo `target/` folder, is not pinned: its
  commands name its own path. SessionStart sets
  no attention state: it fires for idle sessions. Nor does `SubagentStop`: a compaction fires
  one (Claude runs it as a subagent of its own), and a background subagent's can come after the
  session's `Stop`, so an idle terminal stays idle through `/compact` (Pass 70). A stopped turn
  (Esc) fires no `Stop`, only `Interrupt` (Claude Code 2.1.335 and later): it reads as finished,
  for terminals only (a chat's turn ends are the protocol's). It is wired only for a detected
  2.1.335 or newer (`agents::claude_has_interrupt_hook`), since an older Claude Code shows a
  "Settings Warning" for an unknown hook event (Pass 85). On Windows it is the same `http` hook, with or without Git Bash. Measured on a Claude terminal: the hook took
  158 ms at a first start (beside Claude's own startup work), 20 ms at `/compact`, about 10 ms
  warm, and showed no error in the terminal. The session's files live in a private runtime folder
  (`agents::ensure_agents_dir`) and are removed when the session ends (`recents::retire`); a view
  switch keeps them.
- **Antigravity terminals: the statusLine.** agy has no hooks to wire per session, but its
  statusLine command receives JSON that names the conversation (`conversation_id`, empty until
  the first prompt; agy 1.5.18). An agy terminal at 1.5.15 or newer (`AGY_CLI_CHAT_MIN`; `--settings`
  arrived in 1.5.0) starts with `--settings <file>`
  (`agents::write_agy_settings`, mode 0600, "settings for this session only, never saved")
  whose statusLine is the same throttled `agent-hook statusline` command Claude's heartbeat uses — a changed
  conversation id posts at once, inside the 2 s window too; the ingest keeps the id
  as `AgentRecord::native_id` and the context/model fields as the row's `usage`. It follows a
  `/resume` or `/new` inside the TUI. The user's own statusLine (`~/.gemini/antigravity-cli/settings.json`)
  still renders through that command with its other keys; with none, `stack_with_default` keeps
  agy's default line (a custom line without it replaces the default, seen live), so the TUI looks
  as it did. Their command rides a 0600 file beside the session's settings (`--passthrough-file`),
  so quotes, `$(…)`, backslashes and line breaks reach their shell as written; it runs through the
  agent's own shell (on Windows the `shell` their entry names, else the one that ran Chimaera's
  command) and is stopped after 30 s
  with everything it started: on Unix it stays in the hook's process group (a foreground process
  on the agent's terminal, so a line that reads `/dev/tty` or runs `stty` doesn't stop) and its
  tree is found by parent ids at the limit; on Windows it runs in a job that also ends when the
  agent ends a superseded run, while what a finished line left running keeps running.
  Only a statusLine that isn't a command is left in charge, and the id then stays unknown. agy's `transcript_path` there is one shared log, not a
  per-conversation file, and is never recorded.

## Recents — resume ended conversations

- **What & when.** Below the rail: the workspace's *ended* agent conversations (any agent, newest
  first), remembered by the daemon across restarts. Pick a finished thread back up.
- **How it's used.** Click a `recent` row to reopen it (shows agent glyph, title, relative age).
  The section fills whatever height the sessions column has left and shows **as many rows as fit**
  (measured by a `ResizeObserver`, fixed 26px rows; a floor of 3 below which the column scrolls);
  "more" appears only when more exist and expands into a scrollable list ("less" collapses it);
  it and the all-sessions history mark beside it reveal while the pointer is over Recents
  (always shown on touch).
- **Where it lives.** `App.svelte` (`refreshRecents`/`openRecent`), `launcher.ts` (`listRecents`).
  Route `GET /api/v1/recents?workspace_id=` (server `recents.rs`); reopening rides
  `POST /sessions` with `resume` + `title_hint`. History replay: `chimaera-agent/src/transcript.rs`
  (`import_transcript`) + `journal.rs` (`seed_journal`), glued in `chat.rs`
  (`seed_resumed_journal`) and `api/sessions.rs` (`spawn_chat_ui`, explicit resume validation). Refetch
  driven by a `recents` epoch on `/ws/events`.
- **Key behaviors.** Reopening honors the conversation's last surface; legacy/scanned histories
  default to terminal, independently of the preference for new chats. A saved chat reopens with
  its name and history:
  the row's title seeds the soft `ai_title` (`title_hint`), and the journal is seeded from the
  previous life — copied when a chat journal exists, otherwise **imported from the claude
  transcript** (`~/.claude/projects/<enc>/<id>.jsonl` → `AgentEvent`s, bounded newest-tail with an
  explicit `Truncated` marker; only user/assistant records count toward that tail, so the per-request
  `api-request*` records Claude 2.1.300 writes there never crowd out the conversation). A saved Claude chat whose history cannot be reconstructed reports
  a recoverable error with a terminal suggestion, rather than silently changing views. A Codex
  recent resumes on its last surface: `thread/resume` in chat, `codex resume <thread-id>` in the
  TUI. A normally finished Codex chat copies its native `ChatInfo` thread id into Recents before
  registry removal. An Antigravity terminal's row carries the id its statusLine reported (or the
  one it was resumed from) and reopens with `agy --conversation <id>`. Resume stays **honest per row**: a row with no captured native handle starts
  fresh and says so without claiming the agent lacks resume support; Claude handles additionally
  require a real transcript (Claude 2.1.x interactive sessions can persist none). Cap 20/workspace;
  live conversations are hidden at read time (they return when the session ends). Right-click a
  row → **Archive**, or the header → **Archive all** (with an Undo), hides conversations from the
  rail without deleting anything; a quiet **All sessions** link ends the list
  ([session-history.md](session-history.md#archiving-recents)). An ended thread of a running agent
  is not a row of this list: it shows under that agent. An ended conversation's ended threads stay
  with its row: `+N` in the short list, drawn under it in the full list
  ([Threads](#threads--conversations-under-an-agent)). Quick open lists every ended conversation
  by name and reopens it the same way.

## Where each agent keeps a conversation (resume from any folder)

- **What & when.** Chimaera resumes a native conversation after a restart, from Recents and from
  history. An agent's folder can change under it — a session started in a worktree, a Claude agent
  that calls `EnterWorktree` mid-conversation, a worktree removed since — so each runtime's lookup
  has to match how that runtime files conversations.
- **Where it lives.** `claude_store.rs` (the one Claude lookup: `find`/`find_blocking`,
  `find_known` + `worktree_index` for history's per-row check, `claude_worktree_dirs`), used by
  `chat.rs` (`resurrect_chat`, `switch_view`, `seed_resumed_journal`), `ledger.rs`
  (`resolve_resume`), `recents.rs` (`retire_inner`, the Recents scan), `history/routes.rs`
  (`reopen`) and `launcher.rs` (`claude_resumables`). Codex: `chimaera-agent/src/codex.rs`
  (`thread/resume`). ACP: `chimaera-agent/src/acp.rs` (`session/resume` / `session/load`).
- **Key behaviors.**
  - **Claude** files a conversation under the folder it is working in:
    `~/.claude/projects/<encoded cwd>/<id>.jsonl`, the encoding folding every non-alphanumeric
    character into `-`. `EnterWorktree` moves the file to the worktree's directory
    (`<root>--claude-worktrees-<name>`). Chimaera looks, in order: the transcript path Claude's
    hooks reported (`transcript_path`, now recorded for chats as well as terminals in the ledger,
    Recents and history), the session's own cwd, the workspace root, then the root's own Claude
    worktree directories (one bounded `read_dir` of the store, exact `<id>.jsonl` only; the
    `--claude-worktrees-` part keeps a sibling such as `proj-pro` out). Claude itself resumes by id
    from the repository root even after the worktree is gone (claude 2.1.300, `--resume <id>`, no
    fork), so a chat that entered a worktree and a chat whose managed worktree was removed both come
    back with their memory.
  - **Codex** keeps rollouts by date and thread id (`~/.codex/sessions/YYYY/MM/DD/rollout-…-<thread
    id>.jsonl`), independent of the folder, and resumes in-protocol (`thread/resume`; `codex resume
    <id>` in the TUI). A thread started in one folder resumes from another, including after the
    first folder is deleted (codex 0.162.1). Chimaera passes the id straight through.
  - **Antigravity, Grok and Cursor (ACP)** resume by session id through the adapter
    (`session/resume` when the agent advertises it, else `session/load`, both with the cwd). Antigravity keeps conversations
    by id with the cwd as metadata: the agy CLI, its TUI and its `agy acp` chat in one store
    (`~/.gemini/antigravity-cli/conversations/<id>.db`; `agy -p … --conversation <ACP session id>`
    answered from the chat's history, agy 1.5.18), the deprecated standalone `.par` server in its own
    (`~/.gemini/antigravity-acp/conversations/<id>.*`), whose ids the CLI cannot open. So a terminal
    and a chat move one Antigravity conversation between them only while chat runs `agy acp`. Grok files
    sessions under a directory per cwd (`~/.grok/sessions/<url-encoded cwd>/<id>`), so a Grok chat
    resumes in the folder it ran in: a worktree session comes back while its worktree exists;
    after the worktree is removed it starts at the root, where Grok may not find it.
  - A resurrected chat runs in the folder it ran in while that still exists, else the workspace
    root; a Recents row keeps that folder too and reopens there.

## Documents: the portable dialect, `check_document` and the issues chip

- **What & when.** Agents write reports, READMEs and notes the user reads in the markdown
  preview. Every session is taught a portable dialect (GFM, GitHub alerts, `$…$` math, mermaid,
  YAML frontmatter, relative links and embeds with fragments; it also renders on GitHub and in
  Obsidian) and can check a document before handing it over. The user sees the same findings as
  a chip on the markdown toolbar.
- **How it's used.** For sessions with Chimaera MCP integration (all five chat providers, Claude terminals
  and eligible Codex terminals), the chimaera MCP server's
  `initialize` instructions carry a short documents paragraph (embed and link by relative path, run `check_document`, cite files workspace-relative; a result embedded in a reply also shows on the workspace dashboard), `document_guide` (no args)
  returns the full guide, and `check_document {path}` returns a readable report (a relative path
  resolves against the session's cwd, then its workspace root). Both are read-only and
  pre-approved for native Claude/Codex sessions (`mcp::ALWAYS_ALLOWED_TOOLS`, beside `notify`,
  `highlight_result`, `open_browser`, `update_plan`, `open_items` and `suggest_thread`); ACP providers retain their native approval behavior. In the preview, a quiet
  **"N issues"** chip appears on the markdown toolbar when the document has errors or warnings
  (red with any error, amber otherwise; notes only appear in its popover); clicking an issue
  reveals its line in reading, live or source. For agents launched **outside** Chimaera,
  Settings → **Documents** offers two opt-in writes, each behind a dialog showing the exact
  text: a delimited `<!-- chimaera:docs:start -->…<!-- chimaera:docs:end -->` section in the
  workspace's `AGENTS.md` (created if missing; re-running replaces only the block), and a Claude
  Code skill at `~/.claude/skills/chimaera-docs/SKILL.md`.
- **Where it lives.** Daemon `crates/chimaera-server/src/doc_check.rs` (the checker, the route,
  the MCP report), `agent_docs.rs` (the installs and their text), `doc_guide.md` (the guide),
  `mcp.rs` (`DOCUMENTS_INSTRUCTIONS`, the two tools). UI
  `web-ui/src/lib/previews/DocIssues.svelte` (mounted in `MarkdownView`'s toolbar),
  `web-ui/src/lib/settings/{DocumentsSettings.svelte,agentDocs.ts}`. Routes
  `GET /api/v1/fs/check_document?path=&root=` → `{issues: [{line, severity, code, message, fix}],
  truncated}`, `GET /api/v1/agent-docs?workspace_id=` (each target's path, state and exact text),
  `POST /api/v1/agent-docs/install {target: "agents_md"|"claude_skill", workspace_id?}` →
  `{target, path, changed, created}`; all bearer-authed.
- **Key behaviors.** The checker parses the document exactly as the reading view does (the same
  comrak extensions, frontmatter rule and `$$` promotion; lines stay in source numbering), then
  scans the lines outside code. **Errors:** broken relative links and embeds (with a case-mismatch
  or root-relative fix when one exists; a link that differs from the file on disk only in case is
  broken even where the filesystem ignores case, since the Linux hosts and GitHub do not), `#heading` fragments missing from a target `.md` (GitHub
  slug rule, the nearest slug suggested), `#L` ranges past a file's end, same-document anchors
  with no heading or footnote, dangling footnote references and unused definitions.
  **Warnings:** absolute local paths (`/home/`, `/Users/`, `/scratch/`, `/tmp/`, `~`, `file://`,
  `C:\`; the fix names the relative path), images without alt text or over 10 MB, wikilinks,
  MDX `import`/`export` lines and capitalized tags, `:::` fenced divs, MyST directives and roles,
  Markdoc tags, alert types GitHub does not render (with the standard type to use) or a title on
  the marker line, frontmatter lines that are not `key: value` or list shaped. **Notes:**
  duplicate heading slugs, plain `http://` links. Viewer locators (`#page=`, `#row=`, `#/json`)
  are not checked. Bounds: documents ≤ 4 MB, ≤ 500 issues (the least severe dropped first),
  ≤ 200 target stats, ≤ 20 target reads of ≤ 2 MB, a 10 s budget (the rest reported as one
  "unchecked" note), all under the shared filesystem limiter, off the reactor. Only regular
  files are ever opened (non-blocking, re-checked after the open, and read through the size cap),
  so a link to a device such as `/dev/zero` or to a FIFO is never read. On Windows a target on
  another computer's network share that neither the document's folder nor the workspace root
  stands on is never looked at, since looking would sign in to that computer: it is counted in
  one "unchecked" note instead (`chimaera_core::paths::may_touch`). The chip checks
  only while it can be seen (window visible, its tab's layer active), debounced after a disk
  change, and stays hidden when a check fails. Installs are atomic (temp, fsync, rename), refuse
  an existing file over 1 MiB or with an unmatched marker, and are idempotent (`changed: false`).
  The `AGENTS.md` merge re-reads the file right before its rename, so an edit that landed
  meanwhile (an agent, the user) is merged once more rather than overwritten, and a file that
  keeps changing is refused; a write refreshes the git panel and open previews like a save.
  There is no Codex skill install; Codex reads the `AGENTS.md` section.

## Status: partial

- Antigravity, Grok Build and Cursor CLI share ACP chat; their same-session terminal/chat switch and native
  rewind are not offered. Managed installs include their official native runtimes. Google's
  chat package is pinned independently of `agy`; Linux chat needs glibc. Third-party harness
  registration (including Pi) is [designed, not yet implemented](../agent-guides/agent-integrations.md).
- Gemini CLI is retired from new launches; existing records retain their identity.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Why agents are launched this way
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** Workspace-scoped agent sessions with attention state, replacing scattered
  agent chats — the workbench's reason for being.
- **Core.** The two-tier model with **Tier A (the real TUI) always fully supported and one toggle
  away**, plus `agents.defaultView` as the flip-back lever, is a **deliberate structural hedge**
  against the paused-billing risk — not an accident of history. Keep it.
- **Improvable (additions).** Which agents are first-class (gemini/antigravity today are sequencing,
  not a boundary), attention-state coverage, and the managed-install scope are additions that can
  grow.
- **Do not change:** Tier A staying fully supported and one toggle from chat.

### Why the app shows each agent's Windows sandbox
_Captured 2026-12-07 — the maintainer's decision, relayed by the orchestrating session; the rest of the why is pending._

- **Do not change:** only each agent's own sandbox. No Chimaera-wide wrapper around the agent
  process (restricted token, AppContainer or WSL), not even for a no-prompt mode ("nope we
  dont want a wrapper like that"). An agent without a Windows sandbox is said to have none,
  plainly, and a mode that runs commands without asking warns that they run unsandboxed.

### Why the rail shows the agent's own status line — _Intent pending_
_Shipped 2026-07-16 (claude `post_turn_summary` → `SessionStatus`). The maintainer's why has
not been captured yet — run **capture-feature-intent** for this entry._

### Why recents replay full history (and fall back to the terminal)
_Captured 2026-07-09 (from the maintainer, in-session)._

- **Problem it solves.** Opening a recent used to load "neither name nor history" — a resumed
  conversation the user couldn't recognize. The maintainer chose the fuller option explicitly:
  reconstruct the conversation in chat (importing the claude transcript when no chat journal
  exists) rather than resuming into a blank pane.
- **The fallback is deliberate**, in the maintainer's words: "if a chat can't be opened in a good
  way because it is too 'old' or something goes wrong, we could just open it in the TUI or as it
  is intended in the terminal" — a recent must never open as a blank chat.
- **How settled:** the outcome (name + history, or an honest terminal) is the requirement; the
  import mechanics (bounded tail, `Truncated` marker, reuse of the driver's block mapping) are
  implementation, free to improve.

### Why the rail has one new-agent row and the menu holds the rest — _Intent pending_

- **Problem it solves (verbatim, issue #283):** “I think new agents in left pane, Claude Code + Codex default, then others ? takes you to settings agent view maybe.”

### Why the launcher spells out open-vs-terminal
_Captured 2026-07-09 (from the maintainer, in-session)._

- **Problem it solves.** How a row would open was invisible (a setting decided it). The maintainer
  specified the row design himself: provenance/version as a subheader under the name, an `open`
  affordance plus a small terminal-icon button on the right, and **"the default should be UI so if
  I press the whole button thing it should open it in the UI"**.
- **How settled:** chat-by-default from the launcher row and the explicit per-spawn terminal
  affordance are deliberate; the exact visuals can evolve.

### Agent update awareness & one-click managed updates — why it exists
_Captured 2026-07-16 (from the maintainer, in-session)._

- **Problem it solves — both halves equally.** The field dead end (a managed codex's own
  `codex update` on an HPC login node failing with "could not detect the installation method" — managed
  binaries had no update path at all) AND staleness awareness: agent CLIs release near-daily, and
  the user should see at a glance, on every host chimaera runs on, whether an agent is stale — and
  fix it in one click.
- **How settled (early feature):** all of it is provisional **except the why**. Even the
  managed-only action gate is today's choice, not a locked contract — the maintainer explicitly
  leaves open growing a personal-binary update path later (e.g. running the agent's own
  self-updater, `claude update`/`codex update`, in a visible terminal). The surfaces, the
  `→ <new>` affordance shape, the 6h cadence, the settings poll — additions, improvable freely.
- **Core bet — do not change: never guess `update_available`.** The signal is honest or absent —
  an unparseable version (either side) must never claim an update. Everything else in this area is
  an addition, open to change if improved.

### Automatic updates for managed agents
_Captured 2026-12-11 from the maintainer in this session._

- **Why.** “Like when I open claude code it auto updates right” and, on whether to cover
  both launch paths, “terminal or chat ? i guess chat would be the same”.
- **Agreed behavior (addition).** The maintainer agreed to default-on background updates for
  managed agents when launching either a chat or an agent terminal. Keep running sessions on
  their version, leave personal installs alone, and retain the previous package for recovery.

### Agent-first documents (the dialect, `check_document`, the issues chip) — _Intent pending_

### Busy/idle session status — why it exists
_Captured 2026-07-11 (from the maintainer)._

- **Problem it solves.** An active (accent) dot should **mean something is actually happening** — not
  a perpetual green. A session is "active" only while a foreground command runs (OSC 133 / an agent
  turn); idle shells and between-turn agents read as a quiet dot.
- **Where it pays off.** It makes the update flow honest: the local-daemon update button warns only
  about **busy** sessions ("N busy will restart") — idle ones restore across the stateful restart.
  See also [terminals.md](terminals.md) (the terminal dot) and
  [lifecycle-and-persistence.md](lifecycle-and-persistence.md) (restart).
- **Grade — addition:** the keeper is the *principle* (status must be honest), not the specific state
  machine.


### Threads — why they exist
_Captured 2026-12-04 from the maintainer: his comments on [issue #465](https://github.com/martinappberg/chimaera/issues/465) (a user's request for a per-agent thread switcher) and his decisions in the session that built it. Asked how settled it is and what must not change, he answered (verbatim): "all is provisional regarding the intent"._

- **Problem it solves:** the request, which he called "a really good issue": in a long-running workspace "opening a new agent session per topic" piles up sessions, while `/clear` in one session keeps the rail clean but loses one-click access to earlier conversations. His framing of the answer (verbatim): "The option to spawn a new thread at any point (which then becomes a subconversation to your current one)". He likes the name: "'threads' (I like that name btw)".
- **Decided in the session (each a yes to the option offered):** a finished thread "stays under its parent, folded", one click from running again, rather than going to the flat Recents list. A thread starts with its parent's id and title and reads the parent on demand; no summary of the parent is generated or copied in, so starting a thread costs the parent nothing. The existing fork is the way to start with the history, and a fork nests under its source.
- **One level (verbatim, as a question he then settled with the requester):** "I assume only one level of nesting would be sufficient?"
- **Deliberately left for later, in his words:** agent-suggested threads, "similar behavior to Claude Desktop etc. where the agent also suggests 'threads' … [here you can choose which model to spawn the task from in that case]" — "I think we should plan for this as well. It comes as a follow up PR". Also from his comment on the issue: "drag and drop for current sessions/chats so that you can nest them if you want (or pull them out) from the side bar", and "'orchestrator' functionality so that threads are aware that they are nested".
- **Starting with context (verbatim, 2026-12-04):** "we should def have the context link possibly (from either option)", and of the rail's instant New thread: it "leaves us no options to choose which agent you would have etc". Asked for a design, he approved one card for both places and added: "try to strip it down so it doesnt get too convoluted".
- **How a parent knows what its threads did (verbatim, 2026-12-04):** offered a one-line note left for the parent when a thread finishes, he answered "it could just check too. why not let them have like a shared state machine they can look into ? I thought we already had this. where they both know their rules and the state of what is going on", and agreed to adding the plan step and last conclusion to the agent list for an agent's own group: "ok fine with me".
- **A thread reporting back (verbatim, 2026-12-04 and 05):** he first wanted every thread to report and wake its parent: "when a thread finishes a turn it should report back to its orchestrator ?", "this should not be interim but I do believe the main session should wake right ?". He then asked the issue's author on the PR, who answered "delegated (agent-proposed) threads only" with user-started threads "quiet by default", and "read on its next turn" with "a subtle badge on the parent showing it has a queued report from a thread (so I can trigger the parent when ready, or optionally opt into immediate wake for delegated tasks)", because reporting every turn "would burn unnecessary parent tokens and feed half-baked intermediate answers back to the parent". His decision: "I think that is the way to do it". Later the same day, trying it: "why even keep it waiting then.. like there is still a manual step ? I honestly think it should be automatic (because it was started by the parent) only if it is stil nested below the parent", then "you could have it as a setting" and "default on". So a proposed thread's report starts its parent by default, and the issue author's way (it waits, with the mark and Wake) is the setting switched off.
- **When an agent should suggest a thread (verbatim, 2026-12-05):** asked whether suggestions could go "bananas here and will be miscalibrated and just suggested all the time", then, shown that agents never suggested one unasked: "yeah just try it, but it should really be where it is sufficiently different from the _current_ work in some sense ? … And if the task is huge", "I dont know if it is too risky", of a first wording: "imagine agent finished a full turn and now you want it to do something else, then it shouldnt just suggest to do that in a new thread ? if we can keep it lightweight", and of a card it drew for a quick literature check: "this should be a subagent first and foremost ? very small task". When a third wording drew an unasked card in a plain task (failed jobs the agent noticed), he asked for one more: "yeah something like this, because I think that was not necessarily bad", with the clause that a problem merely noticed is mentioned. That fourth wording ships (the measurements are under Key behaviors).
- **A moved agent learns of it (verbatim, 2026-12-05):** he moved a thread out of its group in the rail and asked it where it sat; it had not noticed until it looked. He asked whether "this looks like it could be an issue or am I overthinking it", and then: "could be next turn but only if the move is current if that makes sense ? like just the last change from what it knew before (if you move it around a lot)".
- **Grade — addition, provisional:** nothing here is a core bet and nothing is marked "do not change". The decisions above are how it is built today, open to change once it has been used.
- **Scope added in the session, 2026-12-04, at his request (no reasons captured):** agent-suggested threads (the `suggest_thread` card, with the agent and model to start it on), a thread started from the chat composer, "Send to parent" on a thread's reply, drag to reorder, nest and pull out rail rows, ended threads nested in the full Recents list with "Archive all" on "N earlier", and the `agents.threads.enabled` switch. Later the same day, from his notes while trying it: thread rows nearly as tall as agent rows with agents a little apart ("to make the distinction"); no confirmation on a drag ("that just makes it too hard"), a brief wash where the row lands instead; killing an agent with threads "should DEF have a confirmation"; an agent and its threads wake each other without asking, "so things dont get stuck for no reason"; agents see the live hierarchy at each message instead of being restricted by it; a suggestion can be a thread ("an adjacent task that fits in under") or a session ("something more and bigger"); rows do not reorder themselves by activity; "I dont think you should be allowed to nest a main session with nested sessions".

### More agents, one understandable experience
_Captured 2026-10-01 from the maintainer's requests in this session._

- **Problem it solves (verbatim):** “both Grok and Gemini are coming out with new models that I think we should 100% also be able to serve in Chat UIs the same way.”
- **Forks and correctness (verbatim):** “Can we not fix so one can fork all of those ? and we should not falsilely mislead users”. Reopening after updates was described as “quite wonky”, including a Claude terminal conversation opening in chat instead.
- **UX priority (verbatim):** “UI / UX needs to be an extreme priority and how easy it is to use for the user” and “we dont want weird jargon and too much stuff for the user that it can't understand”.
- **Google choice (verbatim):** “Only agy if that is the new one, I think we can even retire Gemini CLI if that is not supported”. This is a product choice for new integrations, not a claim that upstream Gemini CLI is unsupported.
- **Open direction (verbatim):** “how you can extend this to Pi harness etc as well (or any other harness you want) with plugins” and “whether or not we should keep only the main providers active right now and have other harnesses as plugins”.
- **How settled / core versus addition (verbatim):** “Four built-ins; others through Extensions, set can evolve.” The chosen set is an evolving addition, not a permanent list.

### Why each build keeps a pinned copy of its binary, and why Windows gets managed agent shims — _Intent pending_

Shipped with the native Windows daemon (2026-12): the per-build pinned executable under
`~/.chimaera/builds` that a running agent's hooks and status line call, and the Windows shims
for managed agents. The maintainer's reasons have not been captured yet: run
**capture-feature-intent** with them before treating any of it as settled.
