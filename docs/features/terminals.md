# Terminals

Persistent, daemon-owned terminal sessions — plain shells and agent TUIs alike. The
terminal is the product's core primitive: the child process lives in the daemon, not the
window, so closing a window or dropping the socket leaves it running while its host and
daemon remain alive. Host sleep pauses local work; a daemon restart respawns a new shell.
The client is an ephemeral xterm.js that renders bytes; **all terminal state is server-side**.

**Where it lives (shared):** the engine is `crates/chimaera-pty/src/`
(`lib.rs` `SessionManager`, `session.rs`, `snapshot.rs`, `marks.rs`, `exec.rs`, `tests.rs`);
the daemon bridge is `crates/chimaera-server/src/{ws.rs,spawn.rs,exec.rs,api/exec.rs}`; the
client is `web-ui/src/lib/terminal/` (`Terminal.svelte`, `termPool.ts`, `ws.ts`, `links.ts`)
with reconnect in `web-ui/src/lib/net/reconnect.ts`. Wire: `GET /ws/sessions/{id}` (byte
pipe), `POST /api/v1/sessions` (spawn), `POST /api/v1/sessions/{id}/exec`,
`GET /api/v1/sessions/{id}/journal`. Rules: [rules/pty.md](../../.claude/rules/pty.md).

**On Windows.** Terminals run on ConPTY (via portable-pty). The automatic shell is `pwsh.exe` if on
PATH, else Windows PowerShell, else `%COMSPEC%`; [Settings → Terminal → Shell](#choosing-the-shell)
picks another. PowerShell gets shell integration
(`shellint/integration.ps1`: OSC 133, 633;E, OSC 7), so command marks and integrated exec work;
PowerShell loads the user's profiles as usual, and the integration script then puts the shim dir
back in front of PATH and loads the [Environment](environment.md#windows-powershell-preludes)
prelude, as a Unix terminal does after the rc files. Both scripts are read as text and run as script
blocks, so the person's own execution policy never refuses them (`-ExecutionPolicy Bypass` is only for
the user's own `$PROFILE`). When a Group Policy allows only signed PowerShell scripts (`AllSigned`, or
`Restricted`), Chimaera respects it: a PowerShell terminal starts as a plain `powershell -NoLogo`
(or `pwsh`), with no integration script, so it has no command marks or cwd reports from it, the shim
dir stays where the spawn put it on PATH (a profile may move it), and no prelude runs
([Environment](environment.md#windows-powershell-preludes) says why). The terminal row still says
PowerShell, so Run buttons and dropped paths quote for it, and an agent's exec there uses the
sentinel mode, as in cmd.exe. Settings → Terminal → Shell lists that PowerShell as "(no
integration)". The policy is read from the registry (`chimaera_core::win::powershell_policy_refuses`:
`HKLM`, then `HKCU`, `SOFTWARE\Policies\Microsoft\Windows\PowerShell` for Windows PowerShell and
`…\PowerShellCore` for PowerShell 7) at each terminal's start, never by starting PowerShell; a
person's own `Set-ExecutionPolicy` does not count. A program stopped
with Ctrl+C reports exit 130 there, as in a POSIX shell, so it is not listed as a failed command;
`cmd.exe` has no command marks and uses the sentinel exec mode, but its `PROMPT` starts with an
OSC 7 (`$E]7;file://localhost/$P$E\`, ahead of the user's own `PROMPT` or the default `$P$G`),
so its folder follows `cd` like the other shells'. The daemon answers ConPTY's startup cursor query
while no client is attached, and the queries a ConPTY passes on (which ones depends on the Windows
build; conhost answers the cursor report and DA itself) while no client shows the terminal: a
parked tab shows nothing, so a TUI started in a background tab still gets its answers, and a tab
unparked after one went by repaints instead of answering it again (`chimaera_pty::View`). A terminal is named after its program, in lower case without `.exe`
("powershell"; "ping" for `PING.EXE`). A terminal starts with the daemon's environment, which
follows the user's variables in Windows settings while the daemon runs, the same environment chat
agents and plugin jobs get; the terminal does not read the registry itself. What a closed terminal ends, and what outlives it, is in
[Kill & last words](#kill--last-words).

**A terminal that runs one program.** `POST /api/v1/sessions` `{"argv": [...]}` (kind "shell")
runs that program in the terminal in place of the user's shell: no shell integration, no
startup text of its own (a `prelude` in the same request is refused), and the session ends
when the program exits. On Windows the workspace's [Environment](environment.md) prelude still
applies, as it does to every session there: it is run apart and only the variables it sets are
laid over the program's environment. The native app's login-node terminal uses it on Windows,
where no shell sources a startup text; no UI offers it otherwise.

## Choosing the shell

- **What & when.** Settings → Terminal → **Shell** (`terminal.shell`) sets the shell new terminals
  start. Automatic (the default, an empty value) is the login shell: `$SHELL`, else the passwd
  entry, on macOS and Linux; PowerShell 7, else Windows PowerShell, else cmd.exe, on Windows. Use it
  for Git Bash, cmd or WSL on Windows, or fish or a Homebrew bash on a Mac.
- **How it's used.** The menu lists Automatic (naming the shell it starts), the shells found on
  the host, and **Custom path…**, which takes a path or a name on PATH (the login shell's PATH on
  macOS and Linux, since a daemon started by launchd or systemd has a short one of its own). The
  line under the menu shows the chosen program and says when it gets no integration. A saved path
  the host doesn't have, or a file that is not a program, reads "Not found on this host";
  terminals then start the automatic shell. The lookup runs off the daemon's reactor. A choice applies
  to terminals opened from then on. An open terminal keeps its shell, and a restart restores each
  terminal with the shell it ran (the ledger records it; a shell since removed falls back to the
  setting).
- **Where it lives.** `crates/chimaera-server/src/terminal_shell.rs` (`terminal_program`, read per
  spawn by `spawn.rs`; detection and `GET /api/v1/terminal/shells`), `settings.rs`
  `terminal_shell`; the launch per shell is `chimaera_core::shellint::Flavor` and
  `shell_launch_for`. Client: `web-ui/src/lib/settings/TerminalShellPicker.svelte` (a schema row,
  `control: "terminal-shell"`) and `terminalShells.ts`.
- **Key behaviors.** Detection runs on the daemon's host, so a remote workspace offers that
  host's shells. macOS and Linux: `/etc/shells` (no `nologin`, `false`, `git-shell`), plus bash,
  zsh and fish in `/opt/homebrew/bin`, `/usr/local/bin` and Linuxbrew, at most 32. Windows: pwsh
  (PATH, then `Program Files\PowerShell\7`), Windows PowerShell, `%COMSPEC%`, Git Bash
  (`<Git>\bin\bash.exe`, found beside the `git.exe` on PATH or in the usual install folders), and
  `wsl.exe` only when a distribution is registered (`HKCU\…\Lxss` has a subkey; Windows ships
  `wsl.exe` without one). Integration per shell:
  - bash, zsh, fish (macOS, Linux) and PowerShell (Windows): marks, integrated exec, OSC 7 cwd,
    shim dir and prelude, as before.
  - Git Bash (the one Claude Code itself would use is listed first, then any other; any MSYS2 or Cygwin `bash.exe` outside the Windows directory): its own init file
    (`bash-init-msys.sh`: the login files, the integration, the shim dir back first through
    `cygpath`). The cwd report is the Windows path: `integration.bash` turns `/c/x` into `/c:/x`
    and asks `cygpath -m` for any other folder. The prelude arrives as the captured environment,
    as for cmd.exe, since it is PowerShell on Windows. The terminal is named "bash" (naming looks
    past Git's `bin\bash.exe` launcher to the `usr\bin\bash.exe` it starts, and ignores the
    `UCRT64:/c/…` title Git Bash's prompt sets).
  - cmd.exe: no marks, sentinel exec; its folder follows `cd` through the OSC 7 in its `PROMPT`
    (above; its share form `file://localhost/\\srv\s` is read as `//srv/s`). Its console title (`…\cmd.exe - <command>`, which ConPTY never reports going back) is
    not used as the name.
  - WSL (`wsl.exe`, or WSL's `bash.exe` in the Windows directory) and any other shell: plain. No
    marks and no cwd tracking; exec uses the sentinel mode. A WSL shell's own startup is the
    distribution's.
  - pwsh on macOS or Linux: plain (no integration there yet).
  - **A reported folder is vetted.** Any program's output can print an OSC 7, so a printed folder
    becomes the cwd only when `chimaera_core::paths::may_touch` allows it against the session's
    trusted folders (`Marks::trust`: the spawn folder and the workspace root, at most four); one
    naming another machine's share, in any spelling, is ignored and the previous cwd stays, since
    looking it up would sign in to that server.
- **How to extend it.** Teach `Flavor::of` the new shell and give `shell_launch_for` its launch;
  add its install folders to `detect` in `terminal_shell.rs`.
- **Acceptance checks.** `cargo test -p chimaera-core shellint` (`flavor_per_shell_and_os`,
  `windows_launch_shapes`, `git_bash_reports_a_windows_cwd` with Git installed),
  `cargo test -p chimaera-server terminal_shell`, `web-ui` `settings/terminalShells.test.ts`.
  Live: in the isolated preview pick each listed shell, open a terminal, and check that `cd` moves
  the tab name (integrated shells) and that Automatic starts the login shell again.

## Persistent sessions & server-side state

- **What & when.** Every terminal is a long-lived daemon child. Reopen a window/tab and the
  terminal is exactly where it was; run with zero attached clients and it keeps going.
- **How it's used.** The server calls `SessionManager::spawn(SpawnOpts{cwd,name,cols,rows,
  command,id,env,…})`; a plain terminal gets the argv of `shellint::shell_launch`, the user's
  shell as a login shell with shell integration (see
  [what a terminal's shell reads](#what-a-terminals-shell-reads)). The browser opens
  `GET /ws/sessions/{id}`: first frame `{type:auth,token,cols,rows,parked?}` → `ready` → a
  binary **snapshot** → the live byte stream. A `parked:true` auth (a hidden pooled terminal
  reconnecting) gets `ready` only — no snapshot, no stream, and its dims are NOT adopted —
  until an `unpark` frame repaints it.
- **Where it lives.** `chimaera-pty/src/lib.rs` (`SessionManager`, `SpawnOpts`, `SessionInfo`),
  `session.rs` (`Session::spawn` — reader/writer/reaper threads), `snapshot.rs`
  (`render_snapshot`). Daemon: `spawn.rs`, `ws.rs::session_ws`.
- **Key behaviors.** The full screen (scrollback, colors, cursor, title, private modes) lives
  in a headless `alacritty_terminal::Term`. On attach the server re-emits a self-contained
  **ANSI escape snapshot** that rebuilds the exact grid — **never serialize the `Term` grid
  across the wire.** The snapshot must round-trip (`snapshot_replay_matches_live_grid` in
  `tests.rs` is the contract). Accepted gap: a resync while on the *alternate* screen can't
  restore the *primary* screen's scrollback. Default scrollback 10,000 lines
  (`daemon.scrollbackLines`). Exited children unregister themselves (tmux semantics).
  `SessionInfo` **is** the daemon↔UI wire contract — don't drift its shape.

## What a terminal's shell reads

- **What & when.** A zsh or bash terminal is an interactive **login** shell, as in Terminal.app,
  iTerm and tmux: it reads the login profile and then the interactive rc, so what the profile
  sets (Homebrew's `brew shellenv`, macOS `path_helper` and `/etc/paths.d`, a `PATH` line in
  `.zprofile` or `.bash_profile`) is there. It has to run in the terminal: the daemon's own
  environment is often one no profile ever ran in (launchd under the native app,
  `chimaera serve` over ssh, a batch job).
- **How it's used.** Nothing to do. Order, both shells: profile → rc → shell integration → the
  shim dir back in front of `PATH` → the [environment prelude](environment.md), once.
- **Where it lives.** `chimaera-core/src/shellint.rs` (`shell_launch_for`, `BASH_INIT`,
  `SHIMS_SNIPPET_POSIX`, the zsh `ZDOTDIR` shim), called by `spawn.rs`.
- **Key behaviors.**
  - **zsh** starts with `-l` behind the `ZDOTDIR` shim, which forwards `.zshenv`, `.zprofile`,
    `.zshrc`, `.zlogin` and `.zlogout` to the user's own, in zsh's own order. The shim dir and
    the prelude run at the end of `.zlogin`, the last file a login zsh reads; the `.zshrc` shim
    runs them itself only for a zsh that is not login (one typed in the terminal) or whose rc
    re-homed `ZDOTDIR`.
  - **bash** ignores `--init-file` under `--login`, so it starts interactive with the init file
    and the init file reads what a login bash reads: `/etc/profile`, then the first readable of
    `~/.bash_profile`, `~/.bash_login`, `~/.profile`. `~/.bashrc` follows unless that profile
    already sourced it, so it runs once. That is read off the profile's text: a `.` or `source`
    of a path ending in `/.bashrc`, outside a comment and outside a quoted string, in the
    profile or in the `~/.profile` it sources. A mention that sources nothing (an alias, a
    comment, an `echo` of a tip, `/etc/bashrc`, `~/.bashrc.d`) does not count, because the wrong
    guesses are not equal: an rc read twice is what a shell opened inside a login session does,
    an rc never read is a terminal without its aliases. Text cannot tell a `source` on a branch
    the profile does not take; that rc is then not read. Where this differs from a real login
    bash: `shopt login_shell` stays off (where `/etc/bashrc` re-reads `/etc/profile.d` for a
    shell that is not login, those scripts run twice, as in any nested bash); bash has already
    read its system rc where it is built with one (Debian's `/etc/bash.bashrc`), and
    `/etc/profile` reads it again; `~/.bash_logout` is not run.
  - **PATH.** A login profile reorders the `PATH` the spawn started with (`path_helper` puts the
    system directories first, which would leave the shim dir last), so the shim dir
    (`CHIMAERA_SHIMS`) is moved back to the front after the startup files, listed once. Nothing
    else moves: the rest is the order Terminal.app gives.
  - **A daemon started from a shell** (a dev loop, `chimaera serve` typed in a terminal) already
    carries what the profile set, and each terminal runs the profile again on top, as a tmux
    pane does: a profile's `PATH=…:$PATH` line is listed twice, and on macOS `path_helper` moves
    the system directories ahead of anything that shell had prepended by hand (an activated
    virtualenv).
  - **A profile that replaces the shell** (`exec zsh` in `.bash_profile` on a host where the
    login shell can't be changed, `exec tmux` or `exec zsh -l` in `.zprofile`) now does so in
    a terminal too, as it does over ssh; what it starts has no shell integration, the shim dir
    is not moved to the front, `exec` falls back to sentinel mode and the prelude does not
    run. The same was already true of an rc that `exec`s. A profile can tell a Chimaera
    terminal by `CHIMAERA_SESSION`.
  - **fish** is unchanged, not login: it has no profile file (every fish reads `config.fish`),
    so only code under `status is-login` and fish's own import of macOS `/etc/paths` are left
    out. Other shells start plain.
  - Agents get the same files the other way round: a login shell that is not interactive, plus
    the interactive shell's environment captured once
    ([what an agent starts with](agents.md#the-environment-an-agent-starts-with)).

## Reconnect, resize & resync

- **What & when.** The terminal retries after an unclean socket close (client sleep or a
  network blip) and rebuilds the live session's screen. After a daemon restart, a restored
  terminal is a new process with a fresh screen — see
  [lifecycle-and-persistence.md](lifecycle-and-persistence.md). Resizing reflows the PTY and
  the headless Term together.
- **How it's used.** Invisible in the happy path. On reconnect the screen is wiped and rebuilt
  from a fresh snapshot; a visible client sends its current grid in the `auth` frame so the
  server adopts client dims *before* rendering (a parked reconnect sends none — its first
  adopt resyncs through a fresh visible attach that carries them).
- **Where it lives.** `web-ui/src/lib/terminal/ws.ts` (`SessionSocket`), `net/reconnect.ts`
  (`Reconnector`), server `ws.rs` (`resync`, `authenticate`), `session.rs::resize`.
- **Key behaviors.** The snapshot must render at the grid it was captured at — resize *before*
  `term.reset()` or every soft-wrapped row re-wraps wrong. `resize` rejects 0×0, no-ops on
  unchanged dims, and resizes the PTY first (the only fallible step). Server-driven grid
  adoption never echoes a resize request: crossed events from multiple clients would otherwise
  send old dimensions back to the daemon and keep reflowing indefinitely. Real pane/font fits
  and the reconnect size reconciliation still send requests. A *foreign* resize (another
  window on the same session) repaints after a `RESYNC_DEBOUNCE = 120ms` window; the resize
  *initiator* is skipped (its xterm already reflowed — resyncing it is the "terminal resets when
  I change font size" bug). `unknown_session` is retried a bounded number of times (mid
  view-switch race) before going fatal. A broadcast-lagged client is `Lagged` → resynced, never
  buffered without bound (login-node RSS discipline; `OUTPUT_CHANNEL_CAPACITY = 2048` chunks
  of ≤8 KiB, 16 MiB per session worst case — the ring only serves catch-up, but it is also the
  burst absorber for a visible attachment on a slow link, whose `Lagged` costs an uncapped
  scrollback repaint down that same link).

## Find in scrollback

`Mod+F` or the pane's magnifier searches the terminal's retained screen and
scrollback with literal text, optional case matching, match counts, highlights,
and wrapping previous/next navigation. It works on shell and agent TUI sessions.
The search panel belongs to the view and is disposed on close/tab departure;
the pooled terminal and daemon session stay alive. Search-created selections do
not copy to the clipboard or become agent references. A hidden window suspends
the search addon and refreshes the query when shown again. xterm's search addon caps
highlighted/countable matches at 1,000 (the count shows `+` at that threshold).
A TUI's alternate screen exposes only the text it retains; this is not a search
of the agent's full conversation history.

Implementation: `Terminal.svelte`, `termPool.ts` / `termPoolRuntime.ts`, and the
official `@xterm/addon-search`; shared routing is described in
[workbench](workbench.md#find-in-the-current-pane). All search work is client-side.

## Warm terminal pool (client)

- **What & when.** Each session keeps one long-lived xterm instance + open socket that survive
  tab switches and pane moves, so switching back reuses warm scrollback without reconnecting or
  rebuilding the terminal buffer (the newly attached pane may still need a fit).
- **Where it lives.** `web-ui/src/lib/terminal/termPool.ts` (lazy facade) and
  `termPoolRuntime.ts` (`pool`, `attach`/`show`/`release`, hidden `stash`, `POOL_CAP = 12`,
  `evictLru`, `hoistStyles`), plus `Terminal.svelte` and `layout/Pane.svelte` (only an active PTY
  component stays mounted, so inactive instances actually park; structured-chat tabs retain their
  separate DOM).
- **A terminal element never carries a `<style>`.** xterm 6 plants its scrollbar theme sheet inside
  `.xterm-screen` (the DOM renderer, when WebGL is unavailable, two more); an element re-parented
  with a stylesheet inside is a stylesheet removal + insertion, which WebKit answers by rebuilding
  its style resolver and re-resolving the whole document — twice per tab switch. The pool moves the
  sheets to `<head>` after `open()` and, through a per-entry observer on `.xterm-screen`, the moment
  a later one lands; xterm keeps its reference, so theme updates and dispose still reach them. A
  theme is handed to xterm only when its tokens changed (xterm compares by identity, and a theme
  it takes rewrites that sheet).
- **Key behaviors.** Parking is a **wire state**, not just a client one: `release()` sends a
  `park` frame (the server stops forwarding output — the session's bounded broadcast ring is
  the catch-up buffer) and adopt sends `unpark` (ring replay for small backlogs; a repaint —
  `resync` + snapshot — when the grid reflowed, was never sent, or the backlog crossed
  `UNPARK_REPLAY_MAX_CHUNKS`). A hidden terminal therefore costs the tunnel ~nothing; old
  servers ignore the frames and the client's ParkedBuffer still absorbs their stream. On
  high-RTT remotes, `localEcho.ts` ghosts predicted keystrokes as a DOM overlay (never buffer
  writes), armed only at the OSC 133 prompt on a measurably slow link. Up to 12 terminals stay
  warm; the LRU *parked* one is disposed past the cap.
  A visible terminal outlives its dead session on purpose (an agent's last words stay on screen
  until you close the tab). WebGL renderer with DOM fallback on context loss; fonts are awaited
  before first open so glyph metrics measure correctly. Refits are debounced 80ms and suppressed
  during divider/sidebar drags. New sessions spawn at the pane's estimated grid so a TUI never
  boots at 80×24 then visibly reshuffles.

## Clickable path links

- **What & when.** File/dir references printed by any process become underlined links: click a
  file to open it at the referenced line, a directory to reveal it in the Finder + file tree.
- **How it's used.** Hover a path; if the daemon confirms it exists, it underlines. A file opens
  in the **active pane** (reusing an already-open tab) at the line the reference names —
  `src/x.rs:42`, `:42:7`, `:42-60`, `#L42`, `#L42-L60`, `#L42C7`, tsc's `x.ts(42,7)`, a Python
  traceback's `File "x.py", line 42` — which the file view scrolls to; a locator lands on its spot
  (`paper.pdf#page=3&xywh=72,272,320,220`, `de.tsv#row=40-42`, `book.xlsx#sheet=S&range=D6:E7`,
  `talk.wav#t=12`, `nb.ipynb#cell=7`, `deck.md#slide=3`; see
  [pointing at part of a file](files-and-previews.md#pointing-at-part-of-a-file)). A directory opens/reuses the
  Finder beside the terminal. Cmd/Ctrl+click opens it beside, and so does a plain click when the
  terminal has a neighbor pane ([open beside](workbench.md#splitting-tabs--drag-and-drop)). Clicking a name several files
  answer to opens a menu of the matches.
- **Where it lives.** `web-ui/src/lib/terminal/links.ts` (`PathLinkProvider`), the parser it
  shares with chat `web-ui/src/lib/shared/fileRef.ts` (cases in `fileRefs.fixture.json`), the
  opener `shared/openPath.ts` (registered by `App.svelte`), validation via
  `POST /api/v1/fs/validate` (`fsValidate` in `web-ui/src/lib/previews/files.ts`).
- **Key behaviors.** **Arbitrary web URLs are still deliberately *not* linkified** (no
  `web-links` addon loaded) — only *proxyable* ones are, by a separate provider
  (`urlLinks.ts`): loopback hosts, or any host with an explicit port, i.e. the address a
  local web app prints. `https://github.com/…` stays plain text. See
  [browser-pane.md](browser-pane.md).
  The parser strips wrappers and trailing punctuation (quotes, brackets, backticks, `**`,
  full-width `（）「」。，`) but keeps a bracket balanced inside a name, drops a leading `@` and a
  `file://` prefix, reads Unicode names (`résumé.pdf`), sends `a/`/`b/` diff sides as written (the
  daemon strips the prefix when the path misses) and the tail of a `…/` abbreviation, and unwraps
  tool-call lines (`⏺ Update(src/x.ts)`). A path a TUI hard-wrapped onto the next row (Ink breaks a
  long token at its box width and indents the rest) is re-joined across up to four rows. Versions
  (`1.2.3`), web URLs, globs and bare words stay plain.
  Bare single-segment names (`crates`, `justfile`) link only on hover and only on a line shape
  prose never has (a full `ls`/`ls -l` line) — because the daemon runs on shared login nodes and
  prose must never be mass-validated. Verdicts cached 15s; requests batched + deduped; a
  whole-viewport prefetch, throttled to one pass per 300 ms (a debounce never fired under a TUI
  that animates every frame), keeps hovers instant. One request per candidate carries the
  session's base ladder — live cwd, then the spawn directory (scrollback printed before a `cd`),
  then the workspace root; `./` and `../` resolve against the live cwd, then the spawn directory
  (never the workspace root). When those miss, the daemon strips a diff prefix and falls back to
  the bounded quickopen index: a unique basename (`FIGURE_PLAN.md` about `paper/FIGURE_PLAN.md`)
  or a unique path suffix (`figs/plot.png` about `results/figs/plot.png`), and several matches
  come back as the pick list — so links stay existence-verified. Chat links share the parser, the endpoint and the fallbacks.
- **On a Windows host.** A shell's native paths link as their wire form (`C:\x\a.rs:12` →
  `C:/x/a.rs`, `.\src\a.rs`, `src\a.rs`). Three more shapes link there, and only there:
  - **UNC paths.** `\\server\share\x.txt` and WSL's `\\wsl.localhost\Ubuntu\…` link. A device path
    (`\\.\pipe\x`, `\\?\…`) is never a candidate. The daemon checks a UNC path only on a server
    the session's own folders (cwd, spawn folder, workspace root) stand on, on this machine (a folder share, never a `pipe` or `mailslot` one;
    WSL's server counts only when one of the folders is on it too) (`chimaera_core::paths::may_touch`). Checking a share on any other server would make Windows
    sign in to whatever server the printed text names. So `\\fs\share\x` printed in a terminal
    whose folders are all on `C:` stays plain text.
  - **Paths with spaces, where the line marks where the path ends.** That is PowerShell's
    `Directory: C:\Program Files\x` header, a quoted path (`'C:\Program Files\x'` in an error), or a
    line that holds one path and nothing else (`where.exe`, `Resolve-Path`). Anywhere else a space
    ends a path, as on every host.
  - **`Get-ChildItem` / `ls` tables.** On hover, the Name column (spaces included, a link's
    ` -> target` left off) is joined onto the nearest `Directory:` header above the table. This
    works for PowerShell 7's and Windows PowerShell's layouts, and for the `…\FileSystem::\\srv\share`
    header of a UNC folder.

## Clipboard, selection & copy provenance

- **What & when.** Select and copy terminal text; optionally copy-on-select; agent "copy"
  commands reach the system clipboard; pastes are surfaced so an agent composer can source-tag them.
- **How it's used.** Drag to select → Cmd+C (macOS) / Ctrl+Shift+C (else). Paste: Cmd+V on
  macOS; Ctrl+V or Ctrl+Shift+V on Windows (Windows Terminal's defaults); Ctrl+Shift+V on Linux and
  other platforms, where bare Ctrl+V stays the ^V control character. With
  `terminal.copyOnSelect`, selecting copies immediately. When a terminal owns a selection the pane
  bar grows a quiet "@ reference" action (`⇧⌘R` / `Ctrl+Shift+R`) that sends the selection into a
  target agent.
- **Where it lives.** `termPoolRuntime.ts` (`registerTerminalClipboard`), `web-ui/src/lib/shared/reference.ts`,
  `PaneTabs.svelte`.
- **Copy and typed paths.** On a Windows client bare Ctrl+C also copies, but only while the terminal
  has a selection (`terminalKeys.ts` `copyChord`, as in Windows Terminal); the selection is then
  cleared, so the next Ctrl+C interrupts, and with none it stays ^C, remote Linux shells included.
  A path typed into a terminal (a drag, an upload) is quoted for the shell the row says it runs
  (`shell_flavor`; `shared/reference.ts` `composeShellPathReference`): PowerShell's verbatim
  string in native form, cmd.exe's double quotes (a path holding `"`, `%` or `!` is refused with a
  flash, nothing typed), fish's quotes, POSIX single quotes for bash, zsh, sh and Git Bash. With no
  known shell a Mac or Linux host still gets POSIX single quotes (tcsh, nu and the rest take them);
  a Windows host's path is typed unquoted, since a guess there could let a crafted name run
  commands on Enter. Control characters are dropped either way.
- **Key behaviors.** Bare Ctrl is never intercepted — it stays SIGINT/tmux/EOF for the PTY — except
  Ctrl+V on Windows, which pastes there, and Ctrl+C with a selection (above). A paste chord is the browser's own paste
  (`terminal/terminalKeys.ts` `pasteChord`: the key handler stops xterm from sending ^V and leaves
  the default alone), so it goes through xterm's paste path (bracketed paste when the program asked
  for it), the image-paste upload and the copy-provenance listener; sending ^V instead would
  paste only in PowerShell, through PSReadLine. The chord follows the client,
  not the host: on a Windows client Ctrl+V pastes in every terminal, sessions on remote Linux/HPC
  hosts included, as in Windows Terminal and VS Code. That is intended; the trade-off is that vim's
  visual-block mode and readline's quoted-insert lose ^V there. The Windows menu's Edit → Paste
  accelerator never sees the key (WebView2 gives it to the page), so a paste happens once. OSC 52
  *writes* are honored (a remote agent's only path back to the Mac clipboard), but rejected before
  decode above 1.4M base64 characters (about 1 MiB decoded); OSC 52 *reads* are silently swallowed
  so a process can't exfiltrate the clipboard over the PTY.

## Commands typed in from a chat

- **What & when.** A chat's shell block has a ▶ Run button ([chat mode](chat-mode.md)); a click
  types the block into a terminal and presses Enter.
- **Which terminal.** The shell that chat last ran in, while it lives, reports its prompt (OSC 133
  `ready`) and runs no agent command; never one running something or without the integration,
  whose program could read the text. Otherwise a new shell in the chat's live folder on the chat's
  host, opened beside the chat. A new shell gets the text once it reports its prompt, or after 15 s
  when it has no shell integration; a reused one has its line cleared first, so nothing half-typed
  on it runs glued to the command: Ctrl-U in a POSIX shell, End then Ctrl+Home on a Windows host
  (PSReadLine's Windows edit mode binds no Ctrl-U and would type it in; cmd.exe reads Ctrl+Home the
  same way; `runCommand.ts` `lineClear`). One chat's runs go one after another, in click order.
- **Which shell.** The block's fence language travels with the run and is checked against the
  receiving terminal's `shell_flavor` just before typing, not against the guess the button was
  drawn with: a changed default shell or a busy terminal can put the run in a new terminal with
  another shell. An incompatible pair types nothing and shows one message naming both; a
  terminal the click started for it is closed before it is shown
  (`chat/runFit.ts`; the rule is on the [chat mode](chat-mode.md) page).
- **Where it lives.** App's `runCommandFromPane` (the per-chat queue) / `runOnce` /
  `waitForPrompt`, through the pane controller's `runCommandFrom`; the text goes through
  `sendText`, else a one-shot `typeIntoDetachedSession`.

## Command-line word navigation

- **How it's used.** On macOS, Option+Left/Right moves by word in local and remote shells,
  using the readline Meta-b/f sequences that stock Bash and zsh bind. This does not require
  enabling “Option as Meta”; Option-letter combinations still follow that setting.
- **Where it lives.** `web-ui/src/lib/terminal/terminalKeys.ts`, registered by
  `termPoolRuntime.ts` alongside the terminal clipboard keys.
- **Key behaviors.** Alternate-screen applications and application-cursor mode keep xterm's
  original modified-arrow sequences. Ctrl, Command, Shift combinations, composition, and
  other platforms are unchanged. The remote shell still owns its keymap; custom bindings
  and modal editors can assign different meanings to these sequences.

## Live theming

- **What & when.** Terminal font, size, line height, cursor, scrollback, and a per-theme 16-color
  ANSI palette apply live to every warm terminal on a settings or system-theme change.
- **Where it lives.** `termPool.ts` (`applySettingsToPool`, `themeFromTokens`), palettes in
  `web-ui/src/lib/settings/themes.ts`.
- **Key behaviors.** Default 13.5px JetBrains Mono; min-contrast-ratio 3.0 lifts illegible
  256-color grays without recoloring intended secondary text. Each theme carries its own ANSI
  palette — a UI theme without a terminal palette is "half a theme". Metrics-affecting changes
  trigger a refit.

## Terminal-only window

- **What & when.** A cluster login-node shell opens in a window of its own (`term=` in the
  hash), with no workbench around it ([compute](compute.md)).
- **Where it lives.** `web-ui/src/lib/terminal/TerminalWindow.svelte`, mounted by `main.ts`
  as a lazy chunk so the workbench's entry bundle does not carry it.
- **Key behaviors.** Links are off. In the Windows app it gets the same single-row title bar as
  every other window ([native app](native-app.md#windows-title-bar)): the stage starts below
  the 34px row, which carries the app menu and the window buttons.

## The exec engine and command journal

- **What & when.** Type a command into a live shell and wait for its outcome (exit, output, cwd) —
  the mechanic behind an agent's `run_in_terminal` and the daemon's REST exec. A bounded **command
  journal** records what ran; agents read the journal instead of raw scrollback.
- **How it's used.** `POST /api/v1/sessions/{id}/exec {command, timeout_ms?, queue_timeout_ms?}`;
  `GET /api/v1/sessions/{id}/journal?limit=` reads the journal. Same core drives MCP `run_in_terminal`
  / `read_terminal` (see [linked-terminals.md](linked-terminals.md)).
- **Where it lives.** `chimaera-pty/src/exec.rs` (`ExecOptions`, `ExecOutcome`, integrated vs
  sentinel mode), `marks.rs` (`Marks`, `ShellPhase`, `CommandView` from OSC 133/633;E/7), server
  `exec.rs` (`run_exec`, transport-neutral), `api/exec.rs`.
- **Key behaviors.** Two modes: **integrated** (shell integration active → OSC 133 marks delimit
  output + carry exit code) and **sentinel** (no integration → wrap in printf-emitted marks, zero
  remote install). A busy integrated shell **queues** the exec (bounded by `queue_timeout`) rather
  than typing over a running command. A **half-broken integration** (prompt marks fire but a typed
  command never produces 133;C — e.g. an rc chain that kills bash's DEBUG trap) fails that exec
  once (504 never-started), and the session degrades to sentinel mode for later execs; any
  shell-emitted 133;C restores integrated mode. The bash integration itself re-arms its DEBUG
  trap from PROMPT_COMMAND at every prompt, so audit-shell rc chains (a site's user-audit trap
  on bash 4.2) can't silently revert the hook. Exec refuses agent sessions (409 — typing into a
  claude TUI is chaos; exec is terminals-only). `ExecOutcome` is a wire type. Journal caps:
  `MAX_RECORDS 500`, `TOTAL_OUTPUT_BUDGET 8 MiB`, the scanner runs independent of the alacritty
  grid so journal reads never need the term lock.

## Kill & last words

- **What & when.** Closing a session (closing its tab, `DELETE /api/v1/sessions/{id}`, "close all")
  hangs it up: the shell and the programs running on its terminal end, the way a closed terminal
  window ends them, and a program with windows started from it stays open. A fast-failing process
  still shows its final screen instead of a blank pane.
- **What a closed terminal ends, on each OS.**

  | | macOS, Linux | Windows |
  |---|---|---|
  | The hangup | SIGHUP to the shell (it passes it to its jobs), and the PTY closes; SIGKILL to the shell after 2 s if it is still there | the console closes (`ClosePseudoConsole`): every program attached to it gets `CTRL_CLOSE_EVENT` (Node and other libuv programs see SIGHUP) and is ended by Windows once its handler returns or times out (≤ 5 s); the shell is ended after 2 s if it is still there |
  | Ends | the shell and its foreground and background jobs (`ping`, `npm run dev`, a nested shell) | the shell and every program attached to its console (`ping -t`, `npm run dev`, `Start-Process -NoNewWindow`, a nested shell) |
  | Lives on | a program in a session of its own (`nohup`, `setsid`, `chimaera serve --daemonize`), and apps with windows (`code .`, `open`, `xdg-open`) | programs with windows (`code .`, `notepad`, `start https://…`, `Start-Process notepad`), programs with a console of their own (`Start-Process ping` opens one, `start cmd`, a hidden helper started with `CREATE_NO_WINDOW`), and `chimaera serve --daemonize` |
  | Daemon stops (restart, update) | the same: its PTYs close as it exits | the same: it hangs every terminal up as it exits (`hang_up_all_for_exit`) |
  | Daemon killed or crashed | the PTYs close: as above | everything the terminal started ends, windows included: the terminal's Job Object is kill-on-close until its session hangs up, so nothing is left behind |

  Windows has no process group a hangup can reach, so the terminal's tree is a Job Object. It is
  kill-on-close while the session lives; the hangup clears that first and then closes the console,
  so the job is only the backstop for a daemon that dies without closing its consoles. A program
  that left the console keeps running in the released job. The gap: a console program a terminal
  program starts on a hidden console of its own (`CREATE_NO_WINDOW`) is not attached and outlives
  the tab, unless it exits when its parent's pipes close, as most such helpers do.
  A program still starting as its console closes (a shell a moment old, an agent its launcher is
  starting) attaches without getting the close, and would run hidden for good. So a console host
  still running 5 s after the close (`console.rs` `CLOSE_SETTLE`, the time Windows gives a close
  handler) is ended, and the program exits at its next console read or write.
- **Where it lives.** `session.rs::kill` (`KILL_ESCALATION_GRACE = 2s`; Windows: `hang_up`, also run
  when a session whose shell exited is dropped), `lib.rs::kill_all`, `lib.rs::hang_up_all_for_exit`
  (called last in `lifecycle.rs`' graceful stop), `chimaera_core::proc::ProcessTree::set_end_with_owner(false)`,
  `lib.rs` (`LastWords`, `LAST_WORDS_MAX_BYTES = 2 MiB`). CLI daemon-stop is a different path
  (`crates/chimaera/src/kill.rs`).
- **Acceptance checks.** Windows: `cargo test -p chimaera-pty --lib tests::windows`
  (`a_closed_terminal_ends_its_console_programs_and_spares_windowed_ones`,
  `a_planned_daemon_stop_spares_windowed_programs`,
  `a_killed_daemon_ends_everything_its_terminals_started`). Live: in a PowerShell terminal run
  `notepad`, `Start-Process notepad` and `ping -t 127.0.0.1`, close the tab: both Notepads stay,
  `ping` ends. The same after a daemon restart.
- **Key behaviors.** Escalation is a detached thread (non-blocking) — a caller about to `exit()`
  must wait the grace after `kill_all` for the force-kill to land. The reaper snapshots the final
  screen *before* unregistering (a 60ms drain lets the reader catch the last bytes). The daemon ends
  an attached socket itself once its session is over: `exited`, a 1 s linger for those last bytes,
  then a normal WebSocket close (`ws.rs`, `EXITED_LINGER`); the client keeps the final screen and does
  not reconnect.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Why terminals work this way
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** Replace tmux/zellij nested inside code-server. Server-side terminal state
  with instant lossless reattach is *the* fix for code-server's terminals-die-on-reload; plain
  persistent shells are first-class workspace sessions, so this replaces tmux itself, not just the
  agent chats.
- **Core.** This is core — server-side terminal state (never serialize the grid), daemon-owned
  persistence, and exited-shells-vanish (tmux semantics: no gray corpse rows) are load-bearing bets,
  not conveniences.
- **Do not change:** server-side terminal state and the vanish-on-exit semantic.
- **Incidental (not intent).** The bell being ignored is an implementation detail, not a decision —
  don't treat it as a promise either way.

### Why a Windows terminal chooses its shell, and what a closed tab ends — _Intent pending_

Shipped with the native Windows daemon (2026-12). The maintainer's reasons for the shell choice
(PowerShell first, Git Bash and cmd as options) and for what closing a tab ends have not been
captured yet: run **capture-feature-intent** with them before treating any of it as settled.
