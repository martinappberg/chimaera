# Environment preludes

User-configured startup commands (`module load bcftools`, `micromamba activate env`,
`export FOO=bar`) that run **once per new session** — after the user's own rc files, before
the shell prompt or agent takes over. The daemon never parses the text: it is opaque POSIX
shell run in the user's own login shell, which is why every env tool (lmod, conda, spack,
venv, nix) works with zero tool-specific code. Slice 1 of the M5 HPC layer's *environment
axis* — deep design in the
[architecture guide](../agent-guides/architecture.md#environment-prelude--compute-node-sessions).

**Where it lives (shared):** daemon `crates/chimaera-server/src/environment.rs` (store +
route + per-session materialization), `crates/chimaera-server/src/environment/powershell.rs`
(Windows) and `crates/chimaera-core/src/shellint.rs`
(`PRELUDE_SNIPPET_POSIX` + the rc/fish hooks). UI
`web-ui/src/lib/settings/EnvironmentSettings.svelte` + `environment.ts`. Wire:
`GET/PUT/PATCH /api/v1/environment` (bearer-authed) and the optional `prelude` field on
`POST /api/v1/sessions`.

**On Windows**, the text is PowerShell and runs after the user's PowerShell profile, as a Unix
prelude runs after the rc files. A PowerShell terminal dot-sources it itself; everything else
gets the environment of one captured run ([below](#windows-powershell-preludes)), since an agent
has no shell to source it in.

## Windows: PowerShell preludes

- **What & when.** The same scopes and the same editor; the text is PowerShell
  (`$env:FOO = "bar"`, `$env:Path = "C:\tools;" + $env:Path`, `conda activate env`).
  - **A PowerShell terminal** loads the user's profiles itself, then its integration script
    (`shellint/integration.ps1`) puts the shim dir back in front of PATH and dot-sources the
    prelude (`CHIMAERA_PRELUDE`, once per session behind `CHIMAERA_PRELUDE_DONE`): Unix's
    order, with the prelude's functions and aliases kept, its output shown and a `throw`
    reported in the terminal, which goes on. Nothing waits on a capture.
  - **Everything else** (agents, TUI or chat; a `cmd.exe` terminal; a terminal that runs one
    program; extension actions, sign-ins, agent probes, plugin jobs): before it starts, the
    daemon runs the user's profiles and then the composed prelude in one PowerShell and lays
    the **environment variables** they leave over that spawn. Functions, aliases and the
    prompt stay in that PowerShell. (An agent-plugin install there is always the background job,
    which starts the agent's own commands itself: its terminal script runs `/bin/bash`.)
  - So a terminal and an agent of the same workspace start from the same order — daemon
    environment, profiles, prelude — and end with the same variables, except what a profile
    does differently when interactive.
  - `module load` is Linux/HPC only; Settings → Environment says so on Windows
    (`GET /api/v1/environment` answers `"shell": "powershell"` there, `"posix"` elsewhere) and
    shows PowerShell examples.
- **Where it lives.** `crates/chimaera-server/src/environment/powershell.rs`: the capture, its
  cache, and the overlay. `environment::overlay_prelude` is the call every spawn site makes
  after `api::session_env` (a no-op on Unix, where `CHIMAERA_PRELUDE` carries the file); on
  Windows only a terminal whose launch sources the prelude (`ShellLaunch::sources_prelude`,
  `spawn.rs`) gets `CHIMAERA_PRELUDE` instead, and the variable is scrubbed from every other
  spawn. Probes and plugin jobs go through
  `agent_probe::ProbePrelude::write`, which runs the prelude from the home folder and keeps what
  it set for `agent_probe::base_command`, `probe_env` and `plugins::jobs` while the probe lives.
- **The user's profile.** The capture dot-sources the profiles a terminal of the same PowerShell
  loads, in its order — `$PROFILE.AllUsersAllHosts`, `AllUsersCurrentHost`,
  `CurrentUserAllHosts`, `CurrentUserCurrentHost` (pwsh's under `Documents\PowerShell`, Windows
  PowerShell 5.1's under `Documents\WindowsPowerShell`, the all-users ones in `$PSHOME`) — before
  the prelude. What they set (a `conda init` block's `conda`, an `fnm env` line, a PATH tweak)
  is in place for the prelude and carries over like what the prelude sets; nothing in Chimaera
  knows any one tool. With no prelude text, a user with a profile still gets a capture (an
  empty prelude file is written, `environment::write_prelude`), as on Unix every agent gets
  what the rc files set; with neither, nothing runs and spawns are byte-identical. The shell is
  non-interactive with no stdin: a prompt (`Read-Host`) is an error, never a wait; a profile's
  output is discarded with the prelude's. A profile that throws stops there — what it set
  before stays, as in a terminal, where PowerShell prints the error and goes on — its path
  (never the error's words) is logged as a warning, and the next profile and the prelude still
  run. While the profiles run `CHIMAERA_PROFILE_CAPTURE=1` is set, so a profile can skip what
  makes no sense outside a terminal (`if ($env:CHIMAERA_PROFILE_CAPTURE) { return }` at its
  top skips it entirely). There is no setting to turn the profile off, as Unix has none for
  the rc files; that variable is the way out. Unit-tested with fake profiles (a variable, a
  PATH entry, a function the prelude calls, output, a throw, a prompt, `exit`). A terminal and a
  chat agent get the same variables; the prelude can call the profile's function and its value
  wins over the profile's; a profile alone still reaches the agent; an edit is picked up by the
  next spawn; and a profile that throws keeps what it set before and is logged by path.
- **Conda and other tools.** Nothing tool-specific: a user who ran `conda init powershell` has
  `conda` from the profile, in terminals and in the capture. Without `conda init`, run it once,
  or put the hook in the prelude itself:
  `(& "$env:USERPROFILE\miniconda3\Scripts\conda.exe" shell.powershell hook) | Out-String | Invoke-Expression`
  then `conda activate env`. The daemon defines no `conda` function of its own.
- **Variables set in Windows settings while the daemon runs.** A process gets its environment
  once, from whoever started it (Explorer for the app's daemon), so a daemon running for days
  missed a PATH entry or variable the user added in Settings, with `setx`, or by an installer.
  The daemon follows the registry (`environment/registry.rs`): a thread waits on change
  notifications for `HKCU\Environment` and the machine's
  `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`, composes them as
  Explorer does (the user's values win; PATH is the machine's then the user's, `REG_EXPAND_SZ`
  expanded against the registry's own new values first, then the daemon's, in any order they are stored, so an installer that adds `JAVA_HOME` and a `%JAVA_HOME%\bin` PATH entry in one change gets the entry resolved) and lays what changed **since the daemon started** over its own environment. A
  value the daemon's launcher set its own way stays unless that same variable changes in the
  registry; PATH entries added there join the end of the daemon's PATH, removed ones leave it,
  and what the launcher put in front stays in front. Every spawn after it sees the change
  (terminals too: their environment is the daemon's, never the registry read again at the spawn;
  the saved values are read once more only to tell which `CLAUDE*` and `ANTHROPIC_*` names are the
  user's own, and to put back a saved one a surrounding Claude Code session changed,
  `registry::saved`: [agents](agents.md);
  a plugin job's cached environment is keyed on the daemon's, so it is captured again), and
  so do the daemon's own PATH lookups (which PowerShell a terminal gets, where an agent is
  installed). Values are never logged, only how many changed. Unit-tested (`merge`,
  `compose`). A user variable or user PATH entry set with
  `[Environment]::SetEnvironmentVariable(…, 'User')` under a running daemon reaches the next
  terminal and agent within a second, and so does its removal.
- **Which PowerShell.** The one a terminal starts (`chimaera_core::login_shell`): `pwsh.exe` on
  PATH, else Windows PowerShell 5.1, with `-NoProfile -NonInteractive -ExecutionPolicy Bypass`
  (process scope only, and it covers the profiles). `-NoProfile` because the capture dot-sources the profiles
  itself, each in its own `try`, its output discarded.
  The prelude file is written with a UTF-8 byte-order mark, which Windows PowerShell needs to
  read non-ASCII text.
- **When a Group Policy allows only signed PowerShell scripts.** The capture's script is
  Chimaera's own unsigned text, run as an encoded command that no policy governs. Where the
  managed policy for that PowerShell is `AllSigned` or `Restricted` (read from the registry,
  never by starting PowerShell: `chimaera_core::win::powershell_policy_refuses`), the capture is
  not run at all: terminals, agents, probes and plugin jobs start with the environment they
  would have without a prelude (the profiles' variables included: no capture runs them), the
  warning is logged once when the policy is first found, nothing is retried on a timer, and
  Settings → Environment shows "This computer's PowerShell policy allows only signed scripts,
  so the environment setup was not run." (`GET /environment`'s `not_run`). An extension action
  (an agent's own plugin command run in a terminal) is wrapped in Chimaera's script on Windows,
  so under such a policy it is refused with the same reason and nothing starts
  (`agent_probe/actions.rs`). The rule, both
  editions: the machine's key wins over the user's (`HKLM`, then `HKCU`); in each,
  `EnableScripts` 0 is `Restricted`, 1 defers to `ExecutionPolicy`, and without `EnableScripts`
  the key sets nothing; Windows PowerShell reads `SOFTWARE\Policies\Microsoft\Windows\PowerShell`,
  PowerShell 7 `SOFTWARE\Policies\Microsoft\PowerShellCore` (or Windows PowerShell's key of
  that root when it holds `UseWindowsPowerShellPolicySetting` = 1). A person's own
  `Set-ExecutionPolicy` is not a managed policy and changes nothing here. A debug build reads
  `CHIMAERA_TEST_POWERSHELL_POLICY` (`refuse` or `allow`) instead, for a live check.
- **What carries over.** The difference the profiles and the prelude made: the shell dumps its
  environment right before the profiles and right after the prelude, so `PSModulePath`,
  `PSExecutionPolicyPreference` and anything else PowerShell sets for itself never reach a
  session. Names compare
  case-insensitively (`Path` is `PATH`). What a spawn sets itself (`CHIMAERA_*`, the managed-agent
  variables) wins over the prelude. PATH: the shim dir first, then any directory the spawn
  added, then the prelude's PATH, which keeps what it prepended. A variable the prelude removes
  is not carried.
- **PowerShell 7's module path.** A daemon started from a PowerShell 7 window inherits a
  `PSModulePath` of 7's module folders, and Windows PowerShell started with it loads 7's
  modules and fails (`Get-ExecutionPolicy` errors). At start the daemon drops a `PSModulePath`
  that names 7's folders (`chimaera_core::win::drop_powershell7_module_path`), so each
  PowerShell builds its own from the registry; one with Windows PowerShell's folders only is
  kept.
- **Bounds and failure.** 30 seconds for the whole run, profiles included (Windows PowerShell
  alone took 9 seconds to start on a loaded host), and 512 KB of output per run; past either
  the process tree is ended
  (`chimaera_core::proc::ProcessTree`, a Job Object). The profiles' and the prelude's own output
  is discarded (the
  dump is base64 between nonce lines). An ordinary error (a missing command, a failed cmdlet)
  prints to a stderr nobody reads and the next line runs, though a mistyped command costs Windows
  PowerShell a module search of several seconds; a `throw` never reaches the second dump, so the
  prelude applies nothing of its own while what the profiles set still applies (a terminal has it too); `exit` leaves only the dot-sourced prelude, so what ran before it
  applies. A failed prelude is logged with its reason and exit code only, never its output, and
  the spawn starts without it; spawns go on without it for a minute after a quick failure, five
  minutes after a hang (which costs its 30 seconds each try). A plugin job whose prelude failed
  does not start, as on Unix when the login shell fails. A capture is reused for 30 minutes
  while the PowerShell, the folder, the text, each profile file's size and modification time
  and the daemon's own environment stand (a profile edit or a registry change is another
  capture; a file a profile dot-sources is not watched); an edit is another text, and Extensions'
  re-check runs it afresh (plugin jobs' cached environment included). Captured values are
  secrets: kept in memory, never logged. If the shell cannot be put in a Job Object with
  kill-on-close the prelude is not run at all (nothing could end what it starts).
- **What a prelude starts ends with the capture.** A prelude is for setting variables: any
  process it starts is ended when the capture ends, success or not, since it would belong to no
  session and nothing would stop it. (On Unix a process an rc or prelude starts outlives the
  shell; Windows does not carry that over.) A daemon killed mid-capture takes the capture with
  it (the Job Object's kill-on-close); a graceful stop ends every running capture at once rather
  than wait out its budget, and a spawn waiting on one goes on without the prelude.
- **One run per prelude, shared.** Each prelude and folder has at most one run under way, on a
  task of its own: every spawn asking meanwhile waits on that one PowerShell, a spawn that is
  abandoned (a client gone) leaves it to finish and be kept, and preludes for other folders or
  texts run beside it (up to four PowerShells at once). A hung prelude in one workspace never
  holds up another's agents. A re-check that lands while a run is under way ends that run's
  claim: it answers the spawns already waiting on it, is not kept, and a spawn after the
  re-check starts a new run instead of joining it. Past sixteen runs under way a spawn starts
  without its prelude, reported like a failed prelude (in the daemon log; on Windows neither has
  an in-app notice yet).
- **Working directory.** A captured prelude runs from its workspace's own root, for every view
  of a session and whether it runs in a worktree checkout or not
  (`environment::prelude_folder`): one workspace is one capture, and restoring several agents of
  a workspace after a restart costs one run. A PowerShell terminal sources it in its own
  starting folder, as on Unix, so a relative `. .\env.ps1` resolves there, and each terminal
  runs it (a restart's restored terminals each run it again). A probe's runs from the home folder; a sign-in reuses its probe's result, a
  failed one included, so a hung prelude costs a sign-in one budget, not two. Paths reach the
  capturing shell in its environment, never spliced into its script, so a folder named
  `O’Brien` needs no quoting.

## The prelude model

- **What & when.** Three scopes that **concatenate** (never override), in order: **host**
  ("always `ml bcftools` on this machine") ⊕ **workspace** ("this project also
  `conda activate hello`") ⊕ **launch** (one-off text on a single session create).
  Commands run in sequence, which is the HPC mental model; env vars merge last-wins.
- **How it's used.** Settings → **Environment**: a multiline editor for this machine's
  prelude and one for the active workspace's, explicit Save (no autosave). A save sends
  only the scopes the user changed, as a `PATCH`, so a window can't put back its stale copy
  of a scope another window saved since. A saved or hand-edited prelude also drops what
  the agents last reported for the Extensions tab, so its lists are asked again under the
  new environment. The launch
  scope rides `POST /api/v1/sessions` `{"prelude": "..."}` (wire only in slice 1 — no
  launcher UI yet).
- **Where it lives.** Storage: `~/.config/chimaera/env-profiles.json` (`EnvPreludeStore` —
  atomic writes, same never-brick-on-corrupt rule as settings). Vim-over-ssh hand-edits surface
  without a restart: they reach the cache within two seconds (the settings poll), `GET
  /environment` re-reads the file, PUT/PATCH install at once, and a spawn composes its prelude
  from the cache without touching the disk. Injection: `environment::materialize_prelude`
  writes the effective text to `runtime_dir()/preludes/<session-id>.sh` and the spawn env
  carries `CHIMAERA_PRELUDE`; the shell-integration startup (bash `--init-file`, zsh ZDOTDIR
  shim) sources it after the user's startup files — the login profile, the rc and, for zsh,
  `.zlogin` ([what a terminal's shell reads](terminals.md#what-a-terminals-shell-reads)) — and
  after the shim dir is back in front of `PATH`, and the agent login-wrapper
  (`launcher::wrap_login_shell`) sources it before `exec`ing the agent — after the login
  profile has run and the interactive shell's PATH has been restored
  ([what an agent starts with](agents.md#the-environment-an-agent-starts-with)), so a prelude's
  `module load` or `conda activate` lands on top of what the rc files set. All spawn surfaces
  funnel through it: PTY shells and agent TUIs (`spawn.rs`), chat drivers and deliberate
  view-switch respawns (`chat.rs`), and agent-plugin installs (`plugins/mod.rs`),
  each via `api::session_env`. The agent probes behind the Extensions and Skills views
  (`agent_probe.rs`) run under it too, through `materialize_probe_prelude`: the host scope
  for claude's host-wide `plugin list`/`details`, host ⊕ workspace for codex's
  per-directory app-server and hook trust. Runtime bootstrap installers deliberately skip the
  prelude so a broken environment cannot prevent installing the agent itself.
- **Key behaviors / constraints.**
  - **Once per real spawn, never on reconnect** — reattach reuses the live PTY; the
    `CHIMAERA_PRELUDE_DONE` guard additionally stops nested shells from re-running it.
    A daemon started *inside* a chimaera terminal scrubs both vars from spawn env
    (`api::spawn_env_remove`) so children start with a clean slate; the remove-list is
    kept disjoint from the add-list because the two spawn layers apply them in opposite
    orders.
  - **Respawns re-materialize.** View-switch/rewind respawns re-run the current config (the
    `ChatRecipe` carries `workspace_id` + the launch text); daemon-restart resurrection
    re-runs the durable scopes only (launch text is not in the ledger — deliberate).
  - **Wire.** `GET` answers the whole map `{"host"?: {"text"}, "workspaces"?: {"<id>": {"text"}}}`
    plus `"shell"` (`"posix"`, or `"powershell"` on Windows), which a `PUT` sending it back has
    ignored.
    `PUT` replaces the whole map (kept for older clients). `PATCH` takes the same shape with
    per-scope semantics: a scope present replaces it, `null` deletes it, absent leaves it
    alone (`{"host": null, "workspaces": {"w-1": {"text": "ml git"}, "w-2": null}}`);
    unknown top-level keys are refused (400). A PATCH re-reads the file first (a hand-edit
    survives it). The store's `persist::DiskGate` serializes every write (PUT, PATCH, the
    workspace-delete prune) and every route read, so two windows' patches of different
    scopes both land and a delete is never undone by a patch that read the store before
    it; two patches of the same scope are last-write-wins. An unreadable file (not a missing one) answers 503 and is never
    overwritten. Both writes answer 204.
  - **Off the reactor.** Every stat, read and write the routes do runs on the blocking pool,
    one job at a time per store (`persist::DiskGate`), with the store's mutex held only to
    snapshot and to install — a hung home directory never stalls other routes. The
    synchronous `current()` the spawn paths call still stats (and on a change reads) under
    that mutex. Reads are
    bounded by the read itself (`persist::read_bounded`), not by a stat.
  - **Caps:** 32 KB per scope (413), 256 KB whole store — a `PUT` or `PATCH` whose
    resulting file would exceed it is refused (413) rather than written for the next read
    to ignore; NUL bytes rejected (400). Empty
    text deletes the entry. Deleting a workspace prunes its entry (explicit delete only —
    no boot sweep, so a transiently unreadable `workspaces.json` can't wipe preludes).
  - **Zero delta when unused:** no prelude → no env var, byte-identical spawns (on Windows:
    no prelude and no PowerShell profile).
  - **fish:** preludes are POSIX by contract. Fish terminals import the resulting *env*
    via a one-shot bash capture on first prompt (functions/aliases don't transfer); agent
    spawns under a fish login shell exec through a bash trampoline. Both run a **login**
    bash (`-lc`) — `ml`/`module`/conda hooks are profile-defined shell functions a plain
    `bash -c` never sees, which would have silently no-op'd the founding use case
    (caught in the 2026-07-16 review pass). No bash on the host → the prelude is
    skipped, never a broken shell. Syntax-reviewed and guard-tested; not yet exercised
    against a live fish install.
  - **Trust boundary:** a prelude is the user's own commands (same privilege as their rc),
    entering only via the bearer-authed route. Any future "read a prelude from a
    checked-in workspace file" needs an explicit confirmation gate (supply-chain vector).
  - A hanging prelude can stall a PTY startup just like a hanging rc. Chat startup is
    bounded by the shared 60-second watchdog, including the login shell and prelude; a
    failed chat stays in chat when it carries user work, without an automatic TUI fallback.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Environment preludes — why they exist
_Captured 2026-07-15 (from the maintainer; drafted from his design-session words, confirmed by him)._

- **Problem it solves:** on HPC (and locally) every terminal and agent needs environment
  setup — `ml`, `micromamba`, `conda` — that you'd otherwise retype in every session; set it
  once per host/workspace instead. Also the foundation for the bigger placement vision
  (compute-node sessions; eventually the premium synced-workspace idea).
- **How settled (intent grade: the invariants are core to this feature; the rest is
  addition):** the *concepts* are promises — preludes stay opaque shell text (never
  tool-specific), scopes concatenate. The *mechanics* — storage shape, panel design, caps,
  file-injection details — are "how it works for now," improvable.
- **Non-obvious decision / deliberately left out:** the crucial decision is being **not
  specific to any env tool** — opaque commands run in the user's own shell IS the design
  ("should crucially _not_ be in terms of some sort of specific thing"). Deliberately
  deferred: capture mode, named profiles, the per-launch launcher UI.
- **Do not change:** never parse or interpret prelude text — tool-agnosticism is the
  product decision. The host ⊕ workspace ⊕ launch concatenation model and everything else
  are deliberate-today additions, open to improvement.

### Windows PowerShell preludes (capture mode, after the user's profile) — _Intent pending_
_Shipped with #472. The maintainer's why has not been captured yet — run
**capture-feature-intent** for this entry._ Derived note, not intent: on Windows this feature
runs agents and other non-terminal spawns in capture mode (the user's profile and the prelude
run once and only their environment variables reach those sessions), which the entry above
calls deferred. The one tool-specific piece it first shipped with, a lazy `conda` function, was
removed after the maintainer's review of #472 ("this is not just conda specific... could be
anything user wants on path"): the capture now runs the user's PowerShell profile before the
prelude, the way Unix runs the rc files, and PowerShell terminals source the prelude
themselves. Whether capture mode itself is settled, and why, is still to be captured.
