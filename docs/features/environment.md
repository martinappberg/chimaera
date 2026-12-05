# Environment preludes

User-configured startup commands (`module load bcftools`, `micromamba activate env`,
`export FOO=bar`) that run **once per new session** — after the user's own rc files, before
the shell prompt or agent takes over. The daemon never parses the text: it is opaque POSIX
shell run in the user's own login shell, which is why every env tool (lmod, conda, spack,
venv, nix) works with zero tool-specific code. Slice 1 of the M5 HPC layer's *environment
axis* — deep design in the
[architecture guide](../agent-guides/architecture.md#environment-prelude--compute-node-sessions).

**Where it lives (shared):** daemon `crates/chimaera-server/src/environment.rs` (store +
route + per-session materialization) and `crates/chimaera-core/src/shellint.rs`
(`PRELUDE_SNIPPET_POSIX` + the rc/fish hooks). UI
`web-ui/src/lib/settings/EnvironmentSettings.svelte` + `environment.ts`. Wire:
`GET/PUT/PATCH /api/v1/environment` (bearer-authed) and the optional `prelude` field on
`POST /api/v1/sessions`.

**On Windows**, preludes do not run: they are POSIX shell snippets and Windows sessions have no
login shell to run them in. (A caller that needs one program in a terminal there sends it as the
session's `argv`; see [terminals](terminals.md).)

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
  - **Wire.** `GET` answers the whole map `{"host"?: {"text"}, "workspaces"?: {"<id>": {"text"}}}`.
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
