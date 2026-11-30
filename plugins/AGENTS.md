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
All detail, by topic: [REFERENCE.md](REFERENCE.md).

## Developing an extension

Start with the [API 0.2 starter](../docs/agent-guides/plugins.md#minimal-api-02-plugin)
for a new plugin, or the plugin repository's own instructions for an existing
one. Use this directory for the curated lock and host fixtures; keep a new
plugin in its own repository. The guide's
[worked examples](../docs/agent-guides/plugins.md#worked-examples-and-acceptance-checks)
map each capability to a fixture and a live acceptance check, and its
[author checklist](../docs/agent-guides/plugins.md#author-checklist) covers release readiness.
Fixtures are broad on purpose: copy their API shape, not their capabilities
([why](REFERENCE.md#fixtures-are-broad-on-purpose)).

## Map

One line each; the full detail per path is in the
[reference](REFERENCE.md#the-map-in-full).

| Path | What |
|---|---|
| `plugins.lock` | One `[[plugin]]` per first-party plugin: id, card words, `category`, the pinned `version`, `repo`, both sha256s, and the approved `tier` + `caps`. Embedded by the daemon; bumped by the `plugin-lock` workflow. |
| `plugins.history` | Every release the lock pinned before; a copy that matches one stays verified after the pin moves on. Embedded; appended by each bump. |
| retired plugins | Plugins whose job moved into chimaera: the daemon's `RETIRED` list, never in the lock (`agent-notes`). |
| pre-release pins | A pin may be a GitHub pre-release; `release.yml`'s `plugin-pins` job publishes it once a chimaera release pins it. |
| `revoked.json`, `revocation-keys.txt` | The kill switch: blocked builds plus the Ed25519 keys whose signatures make the live copy count. |
| `Cargo.toml`, `Cargo.lock` | The fixtures' workspace (never the daemon's). |
| `api-0.1/` · `api-0.3/` · `api-0.4/` · `api-0.5/` | **Frozen** guest APIs for the old-version fixtures. Never edit them. |
| `test-api-0.3/` · `test-api-0.4/` · `test-api-0.5/` | Each version's component, the proof it runs beside the next. |
| `test-package/` | The package fixture: reads, writes `*.pptx`, holds, `status/1`. |
| `test-platform/` | The platform fixture: every `ui/1` node and `platform` import. |
| `test-web/` | The web views fixture: a `web` page, its calls, `references/1`. |
| `test-privileged/` | Programs, tool and data-pack downloads, jobs, pictures. |
| `test-fixture/` | The host-limits fixture (and its `v2` for update tests); embedded only by test builds. |
| `dist-test/`, `target/` | Build output (gitignored): the fixtures and each locked release. |

## Build and check

```sh
bash scripts/build-plugins.sh      # or `just plugins`; test-only; needs the wasm32-wasip2 target (and network the first time)
cargo +1.99.1 clippy --manifest-path plugins/Cargo.toml --all-targets -- -D warnings
cargo +1.99.1 test --manifest-path plugins/Cargo.toml
cargo +1.99.1 fmt --all --manifest-path plugins/Cargo.toml --check
```

- **The script is for the tests only;** it checks and builds the fixtures and
  fetches and verifies each locked release into `dist-test/`, which the daemon's
  test builds need ([detail](REFERENCE.md#what-build-pluginssh-does)).
- **A debug daemon starts with no plugins:** `chimaera plugin add <id>` or
  `--path <dir>`, with `CHIMAERA_HOME` set for the isolated preview
  ([detail](REFERENCE.md#installing-a-plugin-into-a-debug-daemon)).

## A first-party release

Tag `v<version>` in the plugin's repository; daemons offer **Update**; within
the hour the `plugin-lock` workflow opens `fix: update <Name> to <version>`,
which auto-merges only when the release keeps the lock's tier and capabilities
(a privileged one also needs a verified attestation) and otherwise waits for a
maintainer ([end to end](REFERENCE.md#a-first-party-release-end-to-end)). The
workflow writes with the **`PLUGIN_LOCK_TOKEN`** secret; its one-time setup, which
the `plugin-lock` and `plugin-pins` workflows point to:
[the token](REFERENCE.md#the-plugin_lock_token-secret).

## Rules

Each in full: [rules](REFERENCE.md#rules-in-full).

- **No host call in a native test** ([why](REFERENCE.md#no-host-call-in-a-native-test)).
- **`provides.mcp_tools` equals the component's `tools()` names, and `api` is a
  WIT version the host serves** ([detail](REFERENCE.md#providesmcp_tools-and-api)).
- **`version` is the manifest's, and it is the crate's** ([detail](REFERENCE.md#version-is-the-manifests-and-the-crates)).
- **A release is three assets,** and a first-party one's `[release] github` is its
  lock `repo` ([detail](REFERENCE.md#a-release-is-three-assets)).
- **Nothing but `test-*` crates here** ([detail](REFERENCE.md#nothing-but-test--crates-here)).
- **A plugin never enforces a host limit itself** ([detail](REFERENCE.md#a-plugin-never-enforces-a-host-limit-itself)).
