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

**On Windows**, the text is PowerShell, and it is run once rather than sourced per session
([below](#windows-powershell-preludes)): a Windows session has no login shell to source it in.

## Windows: PowerShell preludes

- **What & when.** The same scopes and the same editor; the text is PowerShell
  (`$env:FOO = "bar"`, `$env:Path = "C:\tools;" + $env:Path`, `conda activate env`). Before
  a new terminal, agent (TUI or chat), extension action, sign-in, agent probe or plugin job
  starts, the daemon runs the composed prelude in one PowerShell and lays the **environment
  variables** it leaves over that spawn. (Agent-plugin installs are not available on Windows
  yet, [native app](native-app.md); their script runs `/bin/bash`.) Functions, aliases and the prompt
  stay in that PowerShell. `module load` is Linux/HPC only; Settings → Environment says so on
  Windows (`GET /api/v1/environment` answers `"shell": "powershell"` there, `"posix"`
  elsewhere) and shows PowerShell examples.
- **Where it lives.** `crates/chimaera-server/src/environment/powershell.rs`: the capture, its
  cache, and the overlay. `environment::overlay_prelude` is the one call every spawn site makes
  after `api::session_env` (a no-op on Unix, where `CHIMAERA_PRELUDE` carries the file; on
  Windows that variable is never set and is scrubbed). Probes and plugin jobs go through
  `agent_probe::ProbePrelude::write`, which runs the prelude from the home folder and keeps what
  it set for `agent_probe::base_command`, `probe_env` and `plugins::jobs` while the probe lives.
- **Which PowerShell.** The one a terminal starts (`chimaera_core::login_shell`): `pwsh.exe` on
  PATH, else Windows PowerShell 5.1, with `-NoProfile -NonInteractive -ExecutionPolicy Bypass`
  (process scope only; a policy pinned by Group Policy still wins and the prelude then fails).
  The prelude file is written with a UTF-8 byte-order mark, which Windows PowerShell needs to
  read non-ASCII text.
- **What carries over.** The difference the prelude made: the shell dumps its environment right
  before and right after dot-sourcing it, so `PSModulePath`, `PSExecutionPolicyPreference` and
  anything else PowerShell sets for itself never reach a session. Names compare
  case-insensitively (`Path` is `PATH`). What a spawn sets itself (`CHIMAERA_*`, the managed-agent
  variables) wins over the prelude. PATH: the shim dir first, then any directory the spawn
  added, then the prelude's PATH, which keeps what it prepended. A variable the prelude removes
  is not carried.
- **Conda.** No `conda init` needed: when conda is installed (`CONDA_EXE`, `conda` on PATH, or
  `miniconda3`/`anaconda3`/`miniforge3`/`mambaforge` under the home, local app data or
  ProgramData folders), a `conda` function stands ready that, on first call, evaluates
  `conda shell.powershell hook` and passes its arguments on. Nothing runs unless the prelude calls
  `conda`; the text is still never parsed. Unit-tested against a fake conda; not yet exercised
  against a real conda install.
- **Bounds and failure.** 30 seconds (Windows PowerShell alone took 9 seconds to start on a loaded
  host) and 512 KB of output per run; past either the process tree is ended
  (`chimaera_core::proc::ProcessTree`, a Job Object). The prelude's own output is discarded (the
  dump is base64 between nonce lines). An ordinary error (a missing command, a failed cmdlet)
  prints to a stderr nobody reads and the next line runs, though a mistyped command costs Windows
  PowerShell a module search of several seconds; a `throw` never reaches the second dump, so the
  prelude applies nothing; `exit` leaves only the dot-sourced prelude, so what ran before it
  applies. A failed prelude is logged with its reason and exit code only, never its output, and
  the spawn starts without it; spawns go on without it for a minute after a quick failure, five
  minutes after a hang (which costs its 30 seconds each try). A plugin job whose prelude failed
  does not start, as on Unix when the login shell fails. A capture is reused for 30 minutes
  while the PowerShell, the folder and the text stand; an edit is another text, and Extensions'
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
  holds up another's terminals. A re-check that lands while a run is under way ends that run's
  claim: it answers the spawns already waiting on it, is not kept, and a spawn after the
  re-check starts a new run instead of joining it. Past sixteen runs under way a spawn starts
  without its prelude, reported like a failed prelude (in the daemon log; on Windows neither has
  an in-app notice yet).
- **Working directory.** A session's prelude runs from its workspace's own root, for every view
  of it (terminal or chat) and whether it runs in a worktree checkout or not
  (`environment::prelude_folder`): one workspace is one capture, a relative `. .\env.ps1`
  resolves there in every view, and restoring several terminals of a workspace after a restart
  costs one run. (On Unix the prelude is sourced by each session's own shell, in that session's
  starting folder.) A probe's runs from the home folder; a sign-in reuses its probe's result, a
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
  - **Zero delta when unused:** no prelude → no env var, byte-identical spawns.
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

### Windows PowerShell preludes (capture mode, the `conda` function) — _Intent pending_
_Shipped with #472. The maintainer's why has not been captured yet — run
**capture-feature-intent** for this entry._ Derived note, not intent: on Windows this feature
does what the entry above calls deferred or out of scope. It runs in capture mode (the prelude
runs once and only its environment variables reach sessions), and it carries one tool-specific
piece: the lazy `conda` function behind `conda shell.powershell hook`. The prelude text is
still never parsed. Whether those departures are settled, and why, is the maintainer's call
and is still to be captured.
