# plugins/ — the plugins lock and the host's test fixture

The first-party plugins live in **their own repositories**, each a Rust
`cdylib` crate built for `wasm32-wasip2` into one portable `plugin.wasm` beside
its `plugin.toml`, and each publishing a GitHub release per version:

- Mycelium, the Knowledge provider: [martinappberg/chimaera-plugin-mycelium](https://github.com/martinappberg/chimaera-plugin-mycelium)
- LaTeX (privileged: latexmk, TinyTeX): [martinappberg/chimaera-plugin-latex](https://github.com/martinappberg/chimaera-plugin-latex)
- Typst (privileged: typst): [martinappberg/chimaera-plugin-typst](https://github.com/martinappberg/chimaera-plugin-typst)
- PowerPoint (privileged: LibreOffice; changes `*.pptx` files in place with `[access] writes`; seven icon data packs, downloaded when asked and only read): [martinappberg/chimaera-plugin-pptx](https://github.com/martinappberg/chimaera-plugin-pptx)
- Chromium (privileged: a downloaded chrome-headless-shell, `provides.browser`): [martinappberg/chimaera-plugin-chromium](https://github.com/martinappberg/chimaera-plugin-chromium)
- Manimble (privileged: python3, which drives the Manimble engine installed on the host): [martinappberg/chimaera-plugin-manimble](https://github.com/martinappberg/chimaera-plugin-manimble)
- GenomeSpy (sandboxed: reads files, draws its own web view): [martinappberg/chimaera-plugin-genomespy](https://github.com/martinappberg/chimaera-plugin-genomespy)

This directory holds what the chimaera repository needs of them: the lock
that names them and pins one release of each (the only plugin data the daemon
embeds — never a plugin's bytes), and the host's test fixture (its own cargo
workspace, never the daemon's). Design:
[docs/design/plugin-system-plan.md](../docs/design/plugin-system-plan.md). The API plugins
build on: [chimaera-plugin-api](../crates/chimaera-plugin-api/AGENTS.md).
Writing one: [docs/agent-guides/plugins.md](../docs/agent-guides/plugins.md).

## Developing an extension

Start with the [API 0.2 starter](../docs/agent-guides/plugins.md#minimal-api-02-plugin)
for a new plugin, or the plugin repository's own instructions for an existing
one. Use this directory for the curated lock and host fixtures; keep a new
plugin in its own repository. The guide's
[worked examples](../docs/agent-guides/plugins.md#worked-examples-and-acceptance-checks)
map each capability to a fixture and a live acceptance check, and its
[author checklist](../docs/agent-guides/plugins.md#author-checklist) covers release readiness.

Fixtures are deliberately broad (including traps and privileged commands)
so the host can verify boundaries. Copy their API shape and select only the
capabilities your extension needs. A plugin's native unit tests cannot call
WIT host imports; verify those in an isolated daemon or host integration tests.

## Map

| Path | What |
|---|---|
| `plugins.lock` | One `[[plugin]]` per first-party plugin: `id`, `name` and `summary` (what an available card shows before any install), `category` (the Extensions page's group for it: `writing`, `presentations`, `data`, `biology`, `knowledge` or `agents`; the maintainers' call, which a release bump never changes; all three readers of the lock require it), `version` (the pinned release), `repo` (`owner/name`), `sha256_wasm`, `sha256_toml` (that release's `SHA256SUMS`), and `tier` + `caps` — what the maintainers approved it to do (`sandboxed` / `privileged`, and its capability digest; `chimaera plugin caps plugin.toml` prints both for a release's manifest). A sandboxed update keeps the badge only while its digest is `caps`; a privileged plugin is verified only at the pin or a past pin (`plugins.history`; docs/design/plugin-platform-plan.md §2). The daemon embeds it (`include_str!`, parsed with toml in `crates/chimaera-server/src/plugins/mod.rs`): each entry is listed as available until installed, and a first-party install fetches `https://github.com/<repo>/releases/download/v<version>/{SHA256SUMS,plugin.toml,plugin.wasm}` and refuses bytes that don't match both the release's `SHA256SUMS` and these sha256s. A bump is automatic — `.github/workflows/plugin-lock.yml` (below) — and CI-gated. `plugins::tests::every_locked_release_is_what_the_lock_says` checks each locked release (downloaded into `dist-test/`) against it: both sha256s, id, version, name, `[release] github` equal to `repo`, the gates (`requires.chimaera` against the test's `NEWEST_RELEASED`, raised in the bump PR and only to a published version when a release needs a newer chimaera), that it says what it adds, and that `tier` and `caps` are its manifest's. |
| `plugins.history` | One `[[pinned]]` (`id`, `version`, `sha256_wasm`, `sha256_toml`) per release the lock pinned before its current pins, same one-line-"string" grammar. The daemon embeds it (`parse_history`, `was_pinned` in `crates/chimaera-server/src/plugins/mod.rs`): a first-party copy from the lock's repository whose version and both files are one of these stays verified after the pin moves on, and installing or going back to it asks nothing (docs/design/plugin-platform-plan.md §2). The `plugin-lock` workflow appends the pin each bump replaces in the bump's PR (`appendHistory` in `.github/scripts/plugin-lock.mjs`); `node scripts/plugin-history.mjs [--ref origin/main] [--write]` rebuilds it from every lock on that ref (ids the lock no longer lists, like retired ones, left out). A missing entry fails closed: that copy asks for trust (one click, it is curated). `plugins::trust::tests::the_embedded_history_parses_and_names_only_known_plugins` checks it. |
| retired plugins | A first-party plugin whose job moves into chimaera itself leaves the lock for the daemon's `RETIRED` list (`crates/chimaera-server/src/plugins/retired.rs`: id, repository, the one-line reason). An installed copy stays listed with the reason as its fault and **Remove**, never runs, and every install path refuses the id (409); the workspace registry drops its switch at load. Agent notes (`agent-notes`), 2026-09-30: built in as Agent communication. Archive its repository rather than deleting it — older chimaera releases pin its releases. |
| pre-release pins | A pinned release can be a GitHub **pre-release** that isn't "latest" (Mycelium 0.2.1, 2026-09-29: its `[access]` is a table a released daemon can't parse). This lock downloads it by tag; every daemon's release checker and the lock bot read `releases/latest` and don't see it — the bot only moves a pin forward. Once a chimaera release that pins it is out, `release.yml`'s `plugin-pins` job (`.github/scripts/plugin-pins.mjs`) makes it a full release and its repository's latest (by hand: `gh release edit vX.Y.Z --repo <repo> --prerelease=false --latest`). The plugin repos' release workflow publishes one by hand (`workflow_dispatch`, `prerelease: true`). |
| `revoked.json`, `revocation-keys.txt` | The kill switch (`crates/chimaera-server/src/plugins/revoke.rs`): the list of blocked plugin builds (id, versions and/or `plugin.wasm` sha256s, `hard` or `soft`, a reason), embedded in every build, and the Ed25519 public keys (plus `threshold`) whose signatures make the live copy — this file on `main`, fetched daily — count. With no key listed only the embedded list counts. Block a build: add its entry and raise `serial` (a host refuses a list older than its own), then `node scripts/revocations.mjs sign --key <your private key>` (writes `revoked.sig`), commit both, and ship a release for hosts that never fetch; `keygen` makes a maintainer's key (its private half never enters the repository), `verify` checks the current signatures. |
| `Cargo.toml`, `Cargo.lock` | The workspace: `api-0.1`, `api-0.3`, `api-0.4`, `api-0.5`, `test-api-0.3`, `test-api-0.4`, `test-api-0.5`, `test-fixture`, `test-package`, `test-platform`, `test-privileged`, `test-web`; `chimaera-plugin-api` by path; a small release profile. |
| `api-0.1/` | **Frozen**: the 0.1 guest API (`chimaera-plugin-api-v0-1`, reading `crates/chimaera-plugin-api/wit-0.1`), which `test-fixture` depends on renamed as `chimaera-plugin-api` — the host's proof that a 0.1 plugin still loads. Never edit it. |
| `api-0.3/` | **Frozen**: the 0.3 guest API (`chimaera-plugin-api-v0-3`, the SDK as it was at 0.3.0, reading `crates/chimaera-plugin-api/wit-0.3`), which `test-api-0.3` depends on renamed. Never edit it. |
| `api-0.4/` | **Frozen**: the 0.4 guest API (`chimaera-plugin-api-v0-4`, the SDK as it was at 0.4.0, reading `crates/chimaera-plugin-api/wit-0.4`), which `test-api-0.4` depends on renamed. Never edit it. |
| `api-0.5/` | **Frozen**: the 0.5 guest API (`chimaera-plugin-api-v0-5`, the SDK as it was at 0.5.0, reading `crates/chimaera-plugin-api/wit-0.5`), which `test-api-0.5` depends on renamed. Never edit it. |
| `test-api-0.3/` | A 0.3 component (id `test-api-03`): one tool `echo03` (state, `host.read_at`, a `wait` on no job) and a `board` view — the host's proof that a 0.3 plugin runs beside 0.4 (`tests/plugin_web.rs` `a_0_3_component_runs_beside_0_4`). |
| `test-api-0.4/` | A 0.4 component (id `test-api-04`): tool `echo04` (state, `host.read_at`, the last `file-changed` it heard), a `board` view, `events = ["file-changed"]` — the proof that a 0.4 plugin runs beside 0.5 (`tests/plugin_package.rs` `a_0_4_component_runs_beside_0_5`). |
| `test-api-0.5/` | A 0.5 component (id `test-api-05`, `[access] files = "read"`, `events = ["hold-ended"]`): tool `echo05` (state; with `path`, 0.5's `held` and, with `package: true`, `package-read`'s sha256 and part count; the last `hold-ended` it heard) and a `board` view — the proof that a 0.5 plugin runs beside 0.6 (`tests/plugin_platform.rs` `a_0_5_component_runs_beside_0_6`). |
| `test-package/` | The package fixture (id `test-package`, sandboxed; `api = "0.6"`, its calls are 0.5's): `[access] files = "read"`, `writes = ["*.pptx", "decks/**/*.potx"]`, `events = ["hold-ended"]`, a `*.pptx` file action `pkg-note`; tools `pkg_read`, `pkg_write`, `pkg_held`, `pkg_status` (publishes `status/1`) and `pkg_log` (every `hold-ended` and status button it heard). Every new call once, a worked example for authors. Laid out as `dist-test/test-package/`; driven by `tests/plugin_package.rs`, `plugin_status.rs` and `plugin_holds.rs`. |
| `test-platform/` | The platform fixture (built against the current 0.6 SDK): every `ui/1` node, every `platform` import up to 0.5 (`tool-read` is `test-privileged`'s), the new events, five views (one per slot), a file kind (`*.fixture`), a file action, five settings. Laid out as `dist-test/test-platform/`; driven by `crates/chimaera-server/src/tests/plugin_platform.rs`. |
| `test-web/` | The web views fixture (0.6): `[web] pages = ["view.html"]`, `libraries = ["testlib"]`, `network = ["data.example.org"]`, `[access] files = "read"`; a `board` tab (with a sidebar row, `rail = true`) whose `web` node carries `data` and a `key` (an `on_action` `ping` bumps both); `build.rs` packs `web/` into the tar `web_bundle()` returns (plain ustar, no dependency). Its page reads `sample.csv` by Range, fetches outside (refused), tries to leave (stopped), pings, saves, and references its canvas. 0.4: its page answers `handle` calls (`ping`, `slow`, `big` over the limit, `fail`, and `late`, registered after 2 s); tools `web_ask` (`web_call` → `wait_call` → `tool_resume`; `fresh`, `file`) and `web_show` (`reveal` of the board at an `item`, or a `.webfix` file in its `doc` view); a `references/1` shape `TW-[0-9]+` whose matches open the board at that item. Laid out as `dist-test/test-web/`; driven by `crates/chimaera-server/src/tests/plugin_web.rs`, and installed by path for the live checks ([feature](../docs/features/web-views.md)). |
| `test-privileged/` | The programs-and-tools fixture (0.6, privileged): `[[programs]]` `sh`, `echo`, `sleep` and `fixture-tool`; `[[tools]]` `fixture-tool` 1.0.0, whose archive `fixture-tool-1.0.0.tar.gz` (a `bin/fixture-tool` shell script) sits beside it with its sha256 in the manifest and a setup step; a data tool `icons` (`kind = "data"`) with one pack `shapes` 1.0.0, whose archive `shapes-1.0.0.tar.gz` (plain files only: `pack.json`, `index.json`, `svg/a.svg`, `svg/b.svg`; how it was made is in the manifest's comment) sits beside it too; agent tools `pack_read` (`tool-read`: the bytes as text, or its error) and `pack_state` (`tool-state` as text); a `jobs` view whose actions start jobs, a long agent tool `build` (`wait` → `tool_resume`; `picture: true` writes `output:pictures/one.png` and answers with a picture line, which the host turns into an MCP image block), and `job-finished` recorded for the tests. Laid out as `dist-test/test-privileged/`; driven by `crates/chimaera-server/src/tests/plugin_jobs.rs` (and the data packs tests), which serve the archives from a fake host. |
| `test-fixture/` | The host's test fixture (echo, loop, allocate, panic, read, state, append, recent): each tool pokes one host limit. Built here into `dist-test/`, which only the daemon's **test** builds embed — never shipped. Its `v2` feature (one more tool, `version`) with `plugin-v2.toml` (0.2.0) is its "next release" for the daemon's update tests: the script also lays that out as `dist-test/test-fixture-v2/`, which the tests serve from a fake releases server (`crates/chimaera-server/src/tests/plugin_updates.rs`). |
| `dist-test/`, `target/` | Build output (gitignored). `dist-test/` holds the fixture (and its v2), embedded by test builds, and each locked release as `dist-test/<id>/{plugin.wasm,plugin.toml,SHA256SUMS}`, which tests install by path. |

## Build and check

```sh
bash scripts/build-plugins.sh      # or `just plugins`; test-only; needs the wasm32-wasip2 target (and network the first time)
cargo +1.99.1 clippy --manifest-path plugins/Cargo.toml --all-targets -- -D warnings
cargo +1.99.1 test --manifest-path plugins/Cargo.toml
cargo +1.99.1 fmt --all --manifest-path plugins/Cargo.toml --check
```

The script is for the tests only; building or running the daemon doesn't need
it. It has two jobs. **The fixtures:** each `plugin.toml` checked against its
crate and the WITs (`version` equals the crate's resolved version, `api` a
served WIT package's MAJOR.MINOR — `wit/` or a frozen `wit-*/`), then built
into `dist-test/` (and the 0.1 fixture's v2). **The
locked releases:** for each lock entry, the release's `plugin.wasm`,
`plugin.toml` and `SHA256SUMS` from GitHub into `dist-test/<id>/`, both
sha256s checked against the lock (a mismatch fails the run, naming the
expected and the actual digest) and the manifest's id, version, name and
`[release] github` against the lock's. They stay there and are re-verified on
every run, so a second run fetches nothing (and a run without network needs
them there already). The layout is staged and swapped in at the end, so a
failed run keeps the last good one; a leftover `plugins/dist` or
`plugins/cache` from before the daemon stopped embedding plugins is removed.
Linux `sha256sum` or macOS `shasum`, bash 3.2. `just check` and the CI rust
job run it first: the daemon's test builds embed `dist-test/` and fail to
compile without it.

A debug daemon starts with no plugins. Install one from the Extensions tab,
with `chimaera plugin add <id>` (a first-party one, at the lock's version) or,
for a build of your own, with `chimaera plugin add --path <dir>` (a directory
holding `plugin.wasm` and `plugin.toml`, and optionally `SHA256SUMS`; the same
version again replaces it in place).

For the isolated worktree preview, run the CLI from the Chimaera checkout:
`CHIMAERA_HOME="$PWD/.chimaera-dev" target/debug/chimaera plugin add --path /absolute/path/to/plugin/dist`.
That selects the preview daemon's manifest and state; the default CLI would
select the normal daemon on this host. Local staging paths must exist on the
daemon host, not just on the machine showing its UI. Review any capability
trust prompt, then switch the plugin on in a test workspace; install alone
does not activate it. Rebuild, copy and reinstall the same version to iterate.

## A first-party release, end to end

1. In the plugin's repository: bump `version` in `Cargo.toml` and
   `plugin.toml` together and tag `v<version>`; its release workflow publishes
   `plugin.wasm`, `plugin.toml` and `SHA256SUMS`.
2. Daemons that have it installed offer it on the card (their checker asks
   every installed plugin whose manifest names `[release]`), and **Update**
   installs it. A sandboxed release keeps verified standing past the pin
   only while its capability digest matches the lock. A privileged release
   is verified only at the pin; an unpinned update can require the user's
   trust and may be refused by host policy until maintainers approve it.
3. Here, automatically: within the hour, `.github/workflows/plugin-lock.yml`
   (`.github/scripts/plugin-lock.mjs`, tested by `plugin-lock.test.mjs`)
   sees the newer release, downloads it, checks `SHA256SUMS` against the
   bytes and the manifest's id, version and `[release] github` against the
   lock, fetches every tool download the manifest names (`[[tools.artifacts]]`)
   and compares it with its sha256, rewrites the entry (`version`, both sha256s,
   `name` / `summary`, and the release's own `tier` and `caps`) and
   opens `fix: update <Name> to <version>`. No TOML is read in JavaScript:
   when a newer release exists the workflow builds the `chimaera` CLI from
   the checkout (after the web UI it embeds) and runs `chimaera plugin caps
   <release.toml> --against <pinned.toml> --json` (`describe_bump` in
   `crates/chimaera-server/src/plugins/capabilities.rs`), which reads both
   manifests with the daemon's own code and answers each one's tier, digest,
   Can lines and tool downloads, the Can lines added and dropped, and whether
   the two are the same but for their words (`plugins::same_behaviour`: an
   exhaustive destructure of `Manifest`, `Requires` and `Recommends`, so a
   new field there fails to compile until it is named words or behaviour;
   the nested declarations (programs, tools, views, settings…) are compared
   whole through their derived `Debug`, so a field added to one is compared
   automatically; the words are `name`, `version`, `summary`,
   `description`, `category`, `[adds]` and the two agent-plugin summaries —
   `homepage` is behaviour, a link on a verified card; `[access]` is compared
   whole, so `writes` is behaviour: its patterns are sorted when parsed, so
   a reorder is not a change, and adding, dropping or changing one is, and
   grows the digest; unknown keys are refused by the manifest type at every
   level). The script validates that answer strictly (`bumpFacts`); a
   manifest the daemon refuses is refused like any failed check. It is
   never a downloaded release binary: an older one could ignore a key the
   current daemon reads. The lock is written with the release's own `tier`
   and `caps`. A bump auto-merges (squash) only when (`review` in the
   script) the pinned release reads as the lock records (its `tier` and
   `caps`); the manifests are identical except for words (so the tier and
   digest are the pinned ones too, which the script also checks, for free);
   and, for a **privileged** plugin only, its `plugin.wasm` and `plugin.toml` are covered by one
   attestation from the plugin repository's release workflow, at the
   release's tag or on main, from the commit the tag points to, which is on
   main. The script resolves the tag to its commit through the GitHub API
   (the answer must be for exactly that tag; an annotated tag is
   dereferenced; one that doesn't resolve waits), requires that commit to be
   on `main` (`GET /repos/<repo>/compare/<commit>...main`: `ahead` or
   `identical`, with the commit as the merge base), then tries each accepted
   ref `<ref>` (`refs/tags/v<version>`, then `refs/heads/main`):
   `gh attestation verify plugin.wasm --repo <repo> --cert-identity
   https://github.com/<repo>/.github/workflows/release.yml@<ref> --source-ref
   <ref> --source-digest <commit> --deny-self-hosted-runners --format json`
   (gh gets a minimal environment with the token as `GH_TOKEN` only), and
   checks gh's result again: one attestation, on its own, from the
   repository, the exact signer and ref, GitHub Actions' issuer, the commit,
   a GitHub-hosted runner, SLSA provenance, with both the wasm's and the
   toml's sha256 among its subjects. The workflow path and `main` are
   constants in the script, never read from the release. A release run by
   hand (`workflow_dispatch` on `main`, how these plugins are usually
   released) counts, because the attestation is bound to the commit the tag
   points to, not to a ref name. What that proves: the files were built by
   the repository's release workflow from a commit on `main`. It does not
   prove anyone reviewed that commit: with this rule, whoever can merge to a
   privileged plugin's `main` and release it ships to users without a
   second look at the lock PR, which is the maintainer's chosen trade. The
   check on `main` is only as strong as who can push to it and create `v*`
   tags. The five privileged plugin repositories (pptx, latex, typst, chromium,
   manimble) each have two rulesets: a `refs/tags/v*` tag cannot be updated
   or deleted, by anyone, and `main` cannot be force-pushed or deleted. Who
   may create a `v*` tag is not restricted (GitHub refuses the Actions app as
   a bypass actor on a personal-account repository, and a release run by
   hand creates its tag with the workflow token), so a release tag, once
   made, cannot be moved, and the script's own checks (the tagged commit is
   on `main`, the signer is `release.yml` at that tag or on `main`, both
   files in one attestation) are what stop a tag on a side commit. The only
   collaborator on all five is the maintainer. A sandboxed plugin needs no attestation: the
   sandbox bounds its code. Each plugin repository's release workflow
   builds in a read-only job and attests both files in a separate
   `publish` job that checks them against the build job's SHA256SUMS
   before signing and publishing exactly those (`actions/attest`; only that
   job holds `contents`, `id-token` and `attestations` write). Otherwise the
   PR waits for a maintainer, and its body says which condition failed,
   whether the tier changed, whether provenance verified (the ref it was
   signed at and the commit), and which of the card's Can
   lines the release adds and drops, with links to the release and the
   compare view. Such a PR is
   usually green: CI checks only that the lock matches the release, which is
   not an approval. Read the code and those changes; merge to approve them,
   or close it unmerged to turn the version down. A note that the pinned
   release doesn't read as the lock records means the lock was hand-edited
   or the port and the daemon disagree: check with `chimaera plugin caps`. CI
   installs the release against the new lock; the merge requests a patch
   release, and from that release (the next daily batch) **Install** fetches
   that version. Run it by hand with **Actions →
   plugin-lock → Run workflow**, or locally without writing:
   `cargo build -p chimaera && node .github/scripts/plugin-lock.mjs --chimaera
   target/debug/chimaera` (with `CHIMAERA_BIN=target/debug/chimaera`,
   `node --test .github/scripts/` also runs its end-to-end test against
   that binary). One bump PR at a time: a newer
   release waits for the open one to land, and one that can no longer land
   (it conflicts with a lock edited on `main`, or `main` already has its
   change) is closed as "Superseded:"
   and redone from `main`'s lock. Closing a bump PR unmerged yourself turns
   that version down for good; the workflow never reopens it. A release
   still uploading its files is picked up by the next run. A release that fails a
   check leaves the lock alone and fails the run (every hour, until a good
   release supersedes it). The body ends with a `Docs unaffected:` line only
   when every bump keeps its tier and capabilities; otherwise it says this map
   may need updating, and the change-impact check stays red until it is.

   **One-time setup — the `PLUGIN_LOCK_TOKEN` secret.** A PR opened with the
   workflow's own `GITHUB_TOKEN` triggers no workflows (no CI, no `cla`
   status, so auto-merge never fires) and a merge made with it doesn't start
   `ci.yml`'s run on `main`, which a release waits on, so the workflow writes
   with a token of the maintainer's: a
   fine-grained personal access token on the maintainer's account (so the PR
   author passes the CLA allowlist), repository access `martinappberg/chimaera`
   and every plugin repository in the lock, permissions **Contents: Read and
   write** and **Pull requests: Read and write**, saved as the repository
   secret `PLUGIN_LOCK_TOKEN`. Without it a run only reports the bump it would
   make (a warning). Replace it before it expires. The same secret lets
   `release.yml`'s `plugin-pins` job publish the plugin pre-releases a new
   chimaera release pins (Contents on the plugin repositories; a new plugin
   repository needs adding to the token).

## Rules

- **No host call in a native test.** The wit-bindgen import stubs abort the
  test binary. Keep pure logic in functions that take data, or behind a trait
  the test implements natively (the plugin repositories do both).
- **A manifest's `provides.mcp_tools` equals the component's `tools()` names**
  — the host refuses the plugin otherwise — and `api` names the WIT version
  it was built against (`"0.1"` … `"0.6"`; the script checks it is
  one the host serves).
- **`version` is the manifest's, and it is the crate's.** Every manifest
  carries `version` (plain `MAJOR.MINOR.PATCH`) and `api`; the fixture's must
  equal the plugins workspace's (the script refuses a mismatch), and a locked
  plugin's must equal the lock's (a first-party install refuses anything
  else).
- **A release is three assets.** A plugin that updates on its own names
  `[release] github = "owner/repo"`: releases tagged `v<version>` carrying
  `plugin.wasm`, `plugin.toml` (the same manifest, that version) and
  `SHA256SUMS` (`sha256sum` format, both files), which the daemon keeps beside
  the installed copy and re-checks at every load. The daemon offers a release
  only when it is strictly newer than what runs and passes the gates,
  installs it only on the user's click (or `chimaera plugin add|update`), and
  verifies both checksums first. A first-party plugin's `[release] github`
  must be its lock `repo`, or its copy isn't first-party.
- **Nothing but `test-*` crates here.** A first-party plugin lives in its own
  repository and reaches a host through its release; the script refuses any
  other crate in this workspace.
- **A plugin never enforces a host limit itself** (rate caps, text caps, path
  confinement): the host does, for every plugin.
