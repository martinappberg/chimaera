# AGENTS.md — the index

Fast orientation for coding agents. This file is a lean **index**: what Chimaera
is, how to run and check it, the handful of conventions you can't infer from the
code, and pointers into the deep docs. Read the pointer for what you're touching
rather than front-loading everything.

> **Docs drift — verify before you trust.** Treat every path, command, and claim
> here as possibly stale: confirm it against the actual repo before relying on it,
> and when you find a doc wrong, **fix it in the same change**. That "verify →
> trust → update" loop is what keeps this orientation trustworthy instead of
> rotting. A Claude Code `Stop` hook nudges when an area's code changed without
> its map or feature page being touched.

## What Chimaera is

**The agentic workspace for your whole project.** Chimaera is an agent
workbench that brings conversations, terminals, files and artifacts, git review,
workspace context, and extensions into one workspace on the host that owns the
work — locally, over SSH, or inside a Slurm allocation. One Rust binary
(`chimaera`, statically linked on Linux) runs the daemon and serves the Svelte UI;
a native Tauri app wraps the same UI in real windows.

Chimaera launches the user’s own Claude Code, Codex, Antigravity, Grok Build and Cursor CLI
runtimes with the account, skills, and connections on the workspace host. Structured
chat adapters drive their native protocols; interactive agent TUIs run in daemon-owned PTYs. Windows are views onto
the daemon: closing a view or losing its connection leaves remote work running
while its host and daemon stay alive. Restart restoration resumes supported
conversations and restarts shells; it does not preserve the old processes.

Lowercase **chimaera** for the binary/product/dock label; "Chimaera" as the
capitalized proper noun in prose.

## Where things are (and what to read next)

A Rust workspace (the daemon) + a Svelte 5 UI it embeds + a separate Tauri app.
Each area carries its own `AGENTS.md` map (file table + the invariants that bite)
— read the most specific one; it wins over this index on local detail.

| Area | What it is | Map |
|---|---|---|
| `crates/chimaera` | the binary: CLI + daemon entrypoint (delegation-only) | [map](crates/chimaera/AGENTS.md) |
| `crates/chimaera-core` | shared types, version/build-id, shell integration | [map](crates/chimaera-core/AGENTS.md) |
| `crates/chimaera-pty` | the persistent PTY / terminal engine | [map](crates/chimaera-pty/AGENTS.md) |
| `crates/chimaera-agent` | the structured-agent engine (drivers, journal) | [map](crates/chimaera-agent/AGENTS.md) · [protocol index](crates/chimaera-agent/PROTOCOL.md) |
| `crates/chimaera-remote` | SSH orchestration for `connect`, deployment, tunnels, and cluster jobs | [map](crates/chimaera-remote/AGENTS.md) |
| `crates/chimaera-server` | the daemon: every route + WS + business logic; embeds `web-ui/dist` and the plugins lock (no plugin bytes) | [map](crates/chimaera-server/AGENTS.md) · [reference](crates/chimaera-server/REFERENCE.md) |
| `crates/chimaera-wire-fixtures` | test-only: the Rust wire tests write the daemon↔UI shapes to `web-ui/src/lib/net/fixtures/wire/`, the web UI's consumer test reads them | [header](crates/chimaera-wire-fixtures/src/lib.rs) |
| `crates/chimaera-plugin-api` | the plugin interface: the `chimaera:plugin` WIT world + the Rust side plugins implement | [map](crates/chimaera-plugin-api/AGENTS.md) |
| `plugins/` | `plugins.lock` (the curated first-party plugins: the release of each that installs, and its sha256s; each plugin lives in its own repository) + the host's test fixture | [map](plugins/AGENTS.md) |
| `crates/chimaera-app` | the Tauri 2 native shell (its own standalone workspace) | [map](crates/chimaera-app/AGENTS.md) |
| `web-ui/` | the Svelte 5 client the daemon serves | [chat](web-ui/src/lib/chat/AGENTS.md) ([ref](web-ui/src/lib/chat/REFERENCE.md)) · [assistant](web-ui/src/lib/assistant/AGENTS.md) · [dashboard](web-ui/src/lib/dashboard/AGENTS.md) · [settings](web-ui/src/lib/settings/AGENTS.md) · [knowledge](web-ui/src/lib/knowledge/AGENTS.md) · [plugins](web-ui/src/lib/plugins/AGENTS.md) · [net](web-ui/src/lib/net/AGENTS.md) · [layout](web-ui/src/lib/layout/AGENTS.md) · [previews](web-ui/src/lib/previews/AGENTS.md) · [terminal](web-ui/src/lib/terminal/AGENTS.md) · [browser](web-ui/src/lib/browser/AGENTS.md) · [workspace](web-ui/src/lib/workspace/AGENTS.md) · [shared](web-ui/src/lib/shared/AGENTS.md) |

The maps above tell you how the code is *structured*. For what the app **does** — feature
by feature, with how each is used and where it's wired — see the **[feature catalog](docs/features/README.md)**
(an index → lean per-feature pages; read the one you're touching, don't front-load them).

To build an extension, read the **[plugin authoring guide](docs/agent-guides/plugins.md)**:
it covers extension boundaries, a compilable starter, local installation, and validation.

Deep docs, read on demand: the **[architecture guide](docs/agent-guides/architecture.md)**
(the source of truth for how it's built and why), the
[UI contracts](docs/agent-guides/ui-contracts.md) (shared web-UI primitives), the design spine
[docs/design/README.md](docs/design/README.md), and the dated [field notes](docs/history/field-notes.md).
Before editing, read each `.claude/rules/*.md` whose frontmatter `paths` match the
files you will touch. Claude Code loads these automatically; other agents must do
this explicitly.

## Run it

Node 26 (`.nvmrc`). The Rust toolchain is pinned in
`rust-toolchain.toml` — **format with `cargo +1.99.1 fmt`** (a differing default
`cargo fmt` can pass locally yet fail CI's pinned check).

```sh
npm --prefix web-ui run check      # svelte-check
npm --prefix web-ui run test       # targeted Vitest suites (not browser/component tests)
npm --prefix web-ui run build      # build before Rust checks: the daemon embeds web-ui/dist (rust-embed)
just check                         # plugin test assets + fmt/clippy/test in daemon and plugin workspaces, and the app's fmt
just win-check                     # cargo check for x86_64-pc-windows-gnu (the native Windows build); needs mingw-w64 + the rustup target
bash scripts/build-plugins.sh      # tests only: the fixture + the locked releases → plugins/dist-test; not needed to build or run the daemon; `just plugins`
node scripts/check-doc-links.mjs   # every relative markdown link + #anchor resolves
node scripts/check-doc-paths.mjs   # no `file:NN` line numbers in living docs; every backticked repo path exists
node scripts/check-site.mjs        # public-site links, search/sharing metadata, and sitemap
node scripts/check-agent-assets.mjs # Claude/Codex skill + agent bridges stay in sync; every skill's and agent's frontmatter is strict YAML (scripts/frontmatter-lint.mjs)
node scripts/check-workflow-security.mjs # immutable Actions pins + explicit permissions
node scripts/check-feature-registry.mjs # docs/features/registry.json: every page has an entry, every owning path/map/rule exists; --write regenerates the README routing table
node scripts/change-impact.mjs     # feature pages + area maps this diff (origin/main...HEAD) touches; CI posts it on the PR and fails unless they changed too or the body says "Docs unaffected: <ids> — <reason>"
node scripts/check-dependency-direction.mjs # crate edges (core depends on nothing internal, server never on app) + shared/ and net/ UI imports against scripts/dependency-direction-exceptions.json
node scripts/check-test-temp.mjs   # no hand-built `temp_dir().join(..)` / `prefix("chimaera-` paths in Rust; tests use `test_support::temp_path`; a deliberate use says `temp-ok: <reason>`
node scripts/check-spawn-flags.mjs # every Windows creation_flags(...) keeps CREATE_NO_WINDOW (or TREE_/DETACHED_CREATION_FLAGS); a deliberate console says `console-ok: <reason>`
node scripts/check-unix-only-tests.mjs # a test module gated to Unix says why (`unix-only: <reason>`): Windows CI never runs it
scripts/worktree-gc                # which worktrees are idle + what cleanup frees (dry run)
bash scripts/worktree-gc.test.sh   # worktree-gc's rules on a throwaway repo; skips real-process cases where ps is denied
```

**Isolated preview — use this in a worktree.** A debug daemon on its own state dir
+ an auto-assigned port, so parallel worktrees don't clobber each other's
`~/.chimaera`: `preview_start` the **chimaerad-isolated** config, read the
`#token=` URL from `preview_logs`, open it. A debug daemon reads `web-ui/dist` from
disk, so after a UI change just rebuild the UI and reload — no daemon restart. Full
loop, manual launcher when preview tools are unavailable, and gotchas:
the **[develop](.claude/skills/develop/SKILL.md)** skill.

**Anthropic-hosted Claude Code cloud sessions** (claude.ai/code, `claude --cloud`) have no browser
pane and no HPC access; a SessionStart hook installs the web-UI deps and builds
`web-ui/dist` for you. Setup + what "verify live" means there:
[cloud sessions guide](docs/agent-guides/cloud-sessions.md).

## Conventions you can't infer from the code

- **Verify live, don't just unit-test.** Terminal state, reconnect, resize, and
  agent integrations have all had bugs that pass tests but break against the real
  thing. Drive the flow (the **[verify-app](.claude/skills/verify-app/SKILL.md)**
  skill); the PR says what you ran and observed. The web UI has targeted Vitest
  coverage, but no browser/component tests — the live preview remains its runtime net.
- **Keep the daemon light on shared hosts.** Target ~150 MB RSS, no unbounded
  buffers, no busy loops, hard preview ceilings. Cluster workspaces default to
  Slurm jobs; a login-node daemon requires `--login-node`. The same resource
  constraints apply in either placement. **No SQLite near NFS/Lustre**; durable logs
  are append-only, size-capped JSONL under `~/.chimaera` (small whole-file state is
  capped JSON rewritten atomically); hot state is reconstructible.
- **Worktrees fill the disk.** Isolated sessions build in their own worktrees, and one
  worktree's cargo `target/` dirs have reached 35–60 GB. Follow the
  **[worktree-lifecycle](.claude/skills/worktree-lifecycle/SKILL.md)** skill: remove
  your worktree once its PR merges, run `scripts/worktree-gc` before a big build when
  disk is low, and never touch a worktree it calls ACTIVE.
- **Feature ownership is data, not prose.** `docs/features/registry.json` maps every
  feature page to its owning code paths, maps, rules and checks; the doc-drift hook, the
  CI change-impact report and the README routing table all read it. Add a path there when
  you add an entry point, never a new hard-coded list.
- **The daemon↔UI wire is a stable public interface.** Core structs serialize
  straight to it — don't let its shape drift as a side effect of a refactor.
  The Rust wire tests write every shape family to
  `web-ui/src/lib/net/fixtures/wire/*.json` (`cargo test` regenerates them;
  `just check` fails on an uncommitted change, CI runs the tests with
  `CHIMAERA_WIRE_FIXTURES=check`), and `web-ui/src/lib/net/wireFixtures.test.ts`
  feeds each fixture through the real client decoders. A shape change rewrites
  a fixture: review that diff as the contract change it is, in the same PR as
  the client side.
- **Agent wire formats are pinned, not trusted** — a driver or agent-CLI change
  needs `just chat-smoke` for Claude/Codex or `just chat-smoke-acp` for ACP
  adapters (live, billed). **Terminal state is
  server-side** (never serialize the `alacritty` `Term` grid). **UI quality is an
  acceptance criterion** (curated light/dark, the brand mark, a real workbench feel).
- **A test never leaves anything in the system temp folder.** Build a test's
  temp path with `chimaera_core::test_support::temp_path("chimaera-<what>-…")`
  (a dev-dependency feature of `chimaera-core`), never
  `std::env::temp_dir().join(…)`: the path is removed when the test ends, pass
  or panic. `CHIMAERA_TEST_KEEP_TMP=1` keeps them to inspect a failure. A test
  that points a process-wide variable (`HOME`, `CHIMAERA_HOME`) at such a path
  puts it back before the test ends. Nor in the developer's runtime dir: daemon
  code reaches it through `state.runtime_dir()`, which a test's state keeps
  under its own data dir.
- **Windows is a native host; its conventions apply in every crate.** Spawn through
  `chimaera_core::proc::command` and start trees with `proc::spawn_tree`; send paths to the UI
  through `paths::wire_path`; use `paths::canonicalize` and `paths::home_dir`; check paths taken
  from text with `paths::may_touch`; keep Win32 helpers in `chimaera_core::win` and confined file
  access in the server's `confined` module. Clippy refuses `Command::new`, std's
  `canonicalize` and `home_dir`. The full list, with the reasons, is the rule
  [windows.md](.claude/rules/windows.md), which covers every crate.
- **Comments state constraints and *why*, not narration.** `cargo +1.99.1 fmt` and
  `clippy -D warnings` must pass clean.
- Area-specific constraints live in `.claude/rules/*.md`; read every rule whose
  frontmatter matches the files being changed. The nested `AGENTS.md` maps carry
  the depth. When you add a substantial subsystem, add its map in the same style.

## Releases

CI + releases are automatic. `ci.yml` (fmt/clippy/test + UI + musl cross-builds)
gates every PR; `app.yml` build-checks the Tauri bundle when the app or server change.
Releases ship in **daily batches**, not per merge: `release.yml` runs on a schedule
(or by hand, `gh workflow run release.yml`), takes the newest `main` commit that
passed CI, and publishes when any unreleased squash-commit subject requests a
release. `main` doesn't require branches to be up to date: a PR merges once its
required checks pass, and `main`'s own CI run is what a release waits on.
Get the prefix right — or add `[skip release]` — via the
**[ship-pr](.claude/skills/ship-pr/SKILL.md)** skill, which owns the exact version
mapping and the no-release path.

## PR checklist

1. Applicable checks green: `just check` for Rust changes; UI checks for UI changes;
   documentation checks for pure docs (+ `app.yml` if you touched the app or `chimaera-server`).
2. Runtime changes verified live — note what you ran and observed; pure docs need documentation checks.
3. Right Conventional-Commit prefix for the version bump, or `[skip release]`.
4. Shipping a `feat:`? Update its [feature-catalog](docs/features/README.md) page
   (**document-feature**) and capture the human's *why* (**capture-feature-intent**).
5. First-time contributors: CLA sign-off ([.github/CONTRIBUTING.md](.github/CONTRIBUTING.md)).

## Skills, rules, subagents, hooks

- **Skills** (`/name`): Codex discovers lightweight bridges in `.agents/skills/`;
  Claude Code discovers the canonical workflows in `.claude/skills/`.
  **audit-repo** (parallel repository health pass), **develop** (run + iterate),
  **verify-app** (drive a change
  live), **debug-live-app** (read daemon/UI logs, reproduce, common failure modes),
  **ship-pr** (open a PR + version bump), **chat-mode** (the structured chat stack),
  **document-feature** (add/update a docs/features page), **capture-feature-intent**
  (the `feat:`-gated intent questionnaire), **worktree-lifecycle** (worktree and
  `target/` cleanup, low disk).
- **Rules**: path-scoped constraints in `.claude/rules/`; see the explicit-read
  requirement above for agents that do not auto-load them.
- **Subagents**: Claude definitions live in `.claude/agents/`; Codex definitions
  live in `.codex/agents/`. Both provide `area-implementer` (scoped edits + live
  verify) and `diff-reviewer` (read-only invariant check vs `origin/main`).
- **Claude hooks**: `.claude/settings.json` — fmt-on-save, destructive-command + generated-
  file guards, session orientation, the cloud-only bootstrap, the doc-drift warn, and
  worktree-gc (low-disk flag + idle-worktree cleanup at start, stale-object sweep at end)
  (personal hooks go in the gitignored `.claude/settings.local.json`).
- **Codex hooks**: `.codex/hooks.json` — the same two worktree-gc hooks. Codex runs
  project hooks only in a trusted project, after each is approved once in `/hooks`.
