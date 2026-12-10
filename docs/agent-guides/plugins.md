# Writing a workbench plugin

A **workbench plugin** is an opt-in add-on that runs in Chimaera (not inside an
agent CLI) and says exactly what it adds. It is a Rust crate compiled to one
portable WebAssembly component, `plugin.wasm`, beside a `plugin.toml` manifest;
the daemon's plugin host runs it in a sandbox through the `chimaera:plugin` WIT
world. This guide is the recipe. Design and rationale:
[plugin-system-plan.md](../design/plugin-system-plan.md) (the host, the limits,
versions and updates) and
[timeline-knowledge-plugins-plan.md §6](../design/timeline-knowledge-plugins-plan.md)
(the seam and the card). What users see: [features/plugins.md](../features/plugins.md).
The maps: the API crate [chimaera-plugin-api](../../crates/chimaera-plugin-api/AGENTS.md),
the lock and the test fixture [plugins/](../../plugins/AGENTS.md). The first-party
plugins, each its own repository and a real example beside the illustration here:
[chimaera-plugin-mycelium](https://github.com/martinappberg/chimaera-plugin-mycelium) (sandboxed), and
[chimaera-plugin-latex](https://github.com/martinappberg/chimaera-plugin-latex) and
[chimaera-plugin-typst](https://github.com/martinappberg/chimaera-plugin-typst) (API 0.2, privileged: file
views, programs, a downloaded tool, long agent tools).

## Start here: choose the extension seam

In the UI, **Extensions** includes workbench plugins, agent-native plugins,
skills and connections. These are different authoring targets:

| You want to add | Use | Start with |
|---|---|---|
| A workbench view, file preview/action, diagnostics, Knowledge provider, or workspace-scoped agent tool | A workbench plugin: `plugin.toml` + a WebAssembly component | The [starter below](#minimal-api-02-plugin), then the [platform reference](#the-platform-api-02) |
| A drawing area an existing JavaScript library draws (a genome track, a molecule, a map), or a library agents' pages may import | A workbench plugin's own page: a `web` node and the `[web]` table (API 0.3); tools that ask it and open it beside the agent (0.4) | [Web views](#web-views-api-03), [calls and reveal](#asking-your-page-and-opening-views-beside-the-agent-api-04) |
| Instructions, skills, hooks or MCP connections inside an existing agent CLI | That agent's native extension package | Its own packaging/install contract; a workbench plugin may declare it in `requires.agent_plugins` or `recommends.agent_plugins` |
| A new agent harness or structured chat driver | Chimaera's agent integration | [Agent engine map](../../crates/chimaera-agent/AGENTS.md) and [protocol](../../crates/chimaera-agent/PROTOCOL.md); a plugin manifest cannot register a harness |
| A tool that changes the user's Office document (add a slide, fill a template, replace a picture) | A workbench plugin with `[access] writes` (API 0.5): read the package, change parts, write it back against the hash it read | [Changing a document](#changing-a-document-package-reads-and-writes-api-05) |
| A general workbench capability unavailable through host imports | A deliberate change to the host API | [API map](../../crates/chimaera-plugin-api/AGENTS.md), [server map](../../crates/chimaera-server/AGENTS.md), and [interface versioning](#versions-and-updates-from-the-authors-side) |

Keep domain parsing, compilation orchestration and UI trees in the plugin's
own repository. Extend the host only with a reusable capability and tests;
the daemon and client must not branch on a new plugin's id or file format.
Workbench plugins use the host's semantic `ui/1` trees and existing viewers.
The one exception is a drawing area that an existing JavaScript library draws:
a 0.3 plugin may ship that page in its bundle ([web views](#web-views-api-03)).
Everything around the drawing area stays `ui/1`.

For an agent implementing a plugin, work in this order:

1. Read the plugin repository's own `AGENTS.md`, manifest, API dependency pin
   and tests. In this repository, read the [API map](../../crates/chimaera-plugin-api/AGENTS.md)
   and [fixtures map](../../plugins/AGENTS.md); if changing the host or renderer,
   also read the most specific map and matching `.claude/rules/` files.
2. Write the promised **For you** / **For agents** behavior and choose the
   smallest access, views, events and programs that implement it.
3. Build and inspect capabilities before installing in an isolated daemon.
   Installing, trusting and switching on are separate operations.
4. Verify the visible flow and tools while on, while off, in another workspace
   and after reinstalling the build. Keep pure parsers/state transitions in
   native tests; exercise host imports through the real daemon.
5. Report commands, observed outcomes and any unverified platform or agent.
   Follow the [author checklist](#author-checklist) before releasing.

The current SDK targets **API 0.6** (0.2, plus a plugin's own web pages in
0.3, plus calls to them and reveal in 0.4, plus package reads and writes and
holds in 0.5, plus data packs and `tool-read` in 0.6); the host also serves
the frozen 0.1, 0.2, 0.3, 0.4 and 0.5 worlds.
For source questions, the authority is the
[WIT](../../crates/chimaera-plugin-api/wit/chimaera.wit),
[Rust SDK](../../crates/chimaera-plugin-api/src/lib.rs),
[manifest parser](../../crates/chimaera-server/src/plugins/mod.rs),
[platform declarations](../../crates/chimaera-server/src/plugins/platform.rs)
and [screen validator](../../crates/chimaera-server/src/plugins/screens.rs).
The linked design plans explain rationale; a plan does not establish that an
API or command has shipped.

## Minimal API 0.2 plugin

This complete starter exposes one agent tool and one workbench tab without
filesystem, Timeline, session or program access. Create these three files in
a separate `chimaera-plugin-hello/` directory. There is no scaffold generator
in this repository. Replace the dependency path with the absolute path to
your Chimaera checkout while developing locally:

`Cargo.toml`:

```toml
[package]
name = "chimaera-plugin-hello"
version = "0.1.0"
edition = "2021"
publish = false

[lib]
crate-type = ["cdylib"]

[dependencies]
chimaera-plugin-api = { path = "/absolute/path/to/chimaera/crates/chimaera-plugin-api" }
```

`plugin.toml`:

```toml
id = "hello"
name = "Hello"
version = "0.1.0"
summary = "A greeting tab and a greeting tool for agents in this workspace."
api = "0.2"

[access]
files = "none"
timeline = "none"
sessions = "none"

[provides]
mcp_tools = ["hello_greet"]

[adds]
ui = ["A Hello tab with a greeting"]
agents = ["The hello_greet tool replies with a greeting"]

[[views]]
id = "greeting"
title = "Hello"
slot = "tab"
```

`src/lib.rs`:

```rust
use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::{ui, Context, Plugin, ToolDef, ToolResult};

struct Hello;

impl Plugin for Hello {
    fn tools() -> Vec<ToolDef> {
        vec![ToolDef::new(
            "hello_greet",
            "Reply with a greeting.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
        )]
    }

    fn instructions() -> Option<String> {
        Some("Use hello_greet when asked to test the Hello plugin.".into())
    }

    fn call_tool(_cx: Context, name: &str, _args: Value) -> ToolResult {
        match name {
            "hello_greet" => ToolResult::text("Hello from this workspace's plugin."),
            other => ToolResult::error(format!("unknown tool {other}")),
        }
    }

    fn render(_cx: Context, view: &str, _args: Value) -> Result<Value, String> {
        match view {
            "greeting" => Ok(ui::tree(ui::stack(vec![
                ui::heading("Hello"),
                ui::text("Hello from this workspace's plugin."),
            ]))),
            other => Err(format!("unknown view {other}")),
        }
    }
}

chimaera_plugin_api::export!(Hello);
```

From the plugin directory, use the same pinned compiler as the current
Chimaera checkout (check `rust-toolchain.toml` when it changes):

```sh
rustup target add --toolchain 1.99.1 wasm32-wasip2
cargo +1.99.1 fmt --all --check
cargo +1.99.1 clippy --all-targets -- -D warnings
cargo +1.99.1 test
cargo +1.99.1 build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/chimaera_plugin_hello.wasm dist/plugin.wasm
cp plugin.toml dist/plugin.toml
```

Do not use a plain native `cargo build` for the component. Keep `dist/` and
`target/` out of version control. For a published plugin, replace the local
SDK path with a git dependency pinned to a real commit that provides API 0.2
(as in [the crate section](#the-crate)), and commit its Cargo lockfile.

Start the isolated daemon from the Chimaera checkout using
[develop](../../.claude/skills/develop/SKILL.md#isolated-per-worktree-run-coding-agents--use-this-in-a-worktree).
Then run these commands **from that checkout**, replacing the install path
with your plugin's absolute `dist/` path:

```sh
target/debug/chimaera plugin caps /absolute/path/to/chimaera-plugin-hello/dist/plugin.toml
CHIMAERA_HOME="$PWD/.chimaera-dev" target/debug/chimaera plugin add --path /absolute/path/to/chimaera-plugin-hello/dist
CHIMAERA_HOME="$PWD/.chimaera-dev" target/debug/chimaera plugin list
```

The CLI reads the daemon manifest under `CHIMAERA_HOME`; omitting it can
target your normal daemon. A local build may ask you to trust its declared
capabilities. Review them as part of the install flow. In the preview's
**Extensions → Plugins**, switch **Hello** on in a test workspace, expand its
card and use **Open** to show the tab. A new agent session in that workspace
should offer and successfully call `hello_greet` (an agent CLI may display its
own MCP-server prefix). Switch it off and verify that the tool and
view are unavailable there and that another workspace remains unaffected.

For the edit loop, rebuild, copy both files to `dist/`, then repeat the same
isolated `plugin add --path` command. Reinstalling the same version replaces
the bytes and resets the live instance; no daemon restart is needed. A
client sees the new tool set on its next `tools/list`; use a fresh agent
session if its CLI caches tool discovery. If staging `SHA256SUMS`, regenerate
it after every edit or the next install will correctly refuse stale hashes.

## The rules that don't bend

- **A workbench plugin's entry point is a WASM component.** A Rust `cdylib`
  built for `wasm32-wasip2` against `chimaera-plugin-api`, loaded through the
  host contract. Native programs are separate declared jobs. No plugin behaviour is daemon
  code; a plugin that needs something the host doesn't offer needs a new host
  import (a WIT change, below), not a special case in the daemon.
- **The host enforces the component's boundaries.** WebAssembly has no
  direct file, process, environment or network access; it asks through host
  imports. The host enforces deadlines, memory, read/listing caps, state size
  and Timeline rate caps. A plugin with declared programs or downloads is
  **privileged**: its native jobs run with the daemon user's access, outside
  the WASM sandbox. Job resource limits are not filesystem or network
  isolation. Never rely on a plugin to enforce a host boundary;
  pre-checking for a friendlier message is fine.
- **The WIT world is the complete contract.** API 0.2 has six exports in
  `plugin` and three in `screens`; the `Plugin` trait supplies defaults for
  all of them. Removing or changing an export or returned record breaks
  components targeting that world. Keep the frozen 0.1 world and its host
  bindings when evolving 0.2; an older compiled component does not acquire
  a new world simply because the Rust trait has defaults.
- **No host call in a native test.** Built natively (tests, clippy), every
  host import is a wit-bindgen stub that aborts the whole test binary. Keep
  pure logic in functions that take data (the example's `src/pad.rs`) or
  behind a trait the test implements (Mycelium's `src/fs.rs`); the
  integration runs in the daemon's tests.
- **JSON for open-ended payloads.** Tool arguments and results, Timeline
  entries, the Knowledge snapshot, UI events and state values cross as JSON
  text: they already have JSON shapes on the daemon↔UI wire, and adding a
  field never breaks the ABI. Small fixed things are typed records.
- **Nothing changes for agents unless a plugin is on.** A plugin is off by
  default and switched on per workspace; it is *active* where it is on, its
  `detect` footprint is present and it passes its gates. Its tools and
  instruction paragraph are offered AND call-gated only there. The
  plugin-free worker view is pinned byte for byte by
  `crates/chimaera-server/src/tests/agent_view.rs`; if that test fails, you
  changed core.
- **It says what it adds.** Every manifest carries `[adds] ui = […]` and/or
  `agents = […]`, the card's "For you: …" / "For agents: …" sentences in
  plain words. A test fails a locked first-party release that adds nothing.
- **Versions are required.** Every manifest carries `version` (the plugin's
  own, plain `MAJOR.MINOR.PATCH`, equal to its crate's) and `api` (the WIT
  version it targets). A new version tolerates whatever an older one stored.
- **Agent-side pieces ride open standards** (MCP, Agent Skills, the agents'
  own plugin managers) so they keep working outside Chimaera. Never
  reimplement `claude plugin` / `codex plugin`.
- **Login-node discipline.** Detection is a few `stat`s off the reactor and
  cached. Use the host's bounded events/watch set for changes; avoid a
  plugin-specific polling loop. A plugin nobody switches on is never compiled.

## The manifest

`plugin.toml` at the crate root, parsed with `deny_unknown_fields` (a typo is
an error, not a silently ignored key) and validated: the id, the version, the
release source.

```toml
id = "mycelium"                 # stable; lowercase letters, digits, dashes; ≤ 64; "install"/"preview" reserved
name = "Mycelium"
version = "0.1.1"               # the plugin's own, MAJOR.MINOR.PATCH; must equal the crate's
summary = "Project memory your agents record as they work — findings, decisions, learnings."
description = "Mycelium is the Arjun Raj lab's living-repository framework: …"   # optional: a few plain sentences
homepage = "https://github.com/arjunrajlaboratory/mycelium"   # optional; the card's name links here
category = "knowledge"          # optional; the Extensions page's group: writing | presentations | data | biology | knowledge | agents
api = "0.1"                     # the chimaera:plugin WIT version it targets (MAJOR.MINOR): "0.1" or "0.2"

[detect]                        # workspace-relative; ANY present ⇒ detected
any = [".living/INDEX.md", "MYCELIUM.md"]   # empty/omitted ⇒ always present (on = active)

[access]                        # optional: what it reads through the host (below)
timeline = "none"               # "none" | "read" | "notes"; files and sessions: "none" | "read"

[requires]
chimaera = ">=0.4.0"            # optional: a semver requirement on the daemon

[recommends]
summary = "Mycelium's own agent plugin gives claude and codex the skills that record findings, decisions and learnings as they work. Install it for the agents you use; the Knowledge view reads .living/ either way."   # optional: one plain sentence

[recommends.agent_plugins.claude]   # an agent-side plugin that helps, per agent; never needed
id = "mycelium@mycelium"
marketplace = "arjunrajlaboratory/mycelium"
version = "0.7.2"               # optional: the agent-side plugin's version this release was written for; the card offers the agent's own update when the installed copy is older
# [requires] summary and [requires.agent_plugins.<agent>] have the same shape, for a genuine hard requirement

[setup]                         # the plugin's OWN documented setup prompt
prompt = "Set up Mycelium in this repository."

[provides]
knowledge = "mycelium"          # a Knowledge provider: its `knowledge` export fills the view
mcp_tools = ["knowledge_search", "knowledge_get"]   # must equal the names `tools()` returns
events = []                     # any of "hook", "session-ended", "switched-on", "switched-off"; 0.2: file, settings and job events; 0.5: "hold-ended"

[adds]
ui = ["Fills Knowledge and “Where things stand”"]
agents = ["2 read tools for every agent here: knowledge_search · knowledge_get"]

[release]                       # optional: where newer versions are published
github = "owner/repo"
```

(Real manifests: the `plugin.toml` at the root of each first-party
repository; each names its own repository in `[release]`, which is where
chimaera installs them from. The host records that source; a manifest alone cannot
grant a copy the maintainers' verified mark.
`[requires] chimaera` above is an illustration; none carries it.
Mycelium v0.1.1 moves its agent plugin from `requires` to `recommends`: the
Knowledge reader works with no agent plugin at all; v0.1.2 adds its
`description` and `[recommends] summary`, the shape above.)

What each part does, and what exists today:

| Part | What it does | Where the host reads it |
|---|---|---|
| `category` | the group the Extensions page lists the plugin under: `writing`, `presentations`, `data`, `biology`, `knowledge` or `agents`; without one, or with a name the daemon doesn't know, it is listed under Other. A first-party plugin's group is the lock's, whatever its manifest says. A daemon older than this key refuses a manifest that has it, so a plugin that sets it also sets `[requires] chimaera` | `plugins::category`, `manifest_fields` |
| `id`, `name`, `summary`, `homepage` | the card; `id` names a directory and a URL segment, so it is charset-gated (and `install` / `preview`, routes' own segments, are taken); the name links to `homepage` (an http(s) URL; opened in the system browser) | `plugins::validate`, `manifest_json` |
| `description` | optional: a few plain sentences from the author — what the plugin is and why a person would switch it on — shown under the summary, clamped to two lines with "more"; blank is omitted (`description: null` on the wire) | `manifest_json` |
| `version`, `api` | which build runs, and the WIT it needs; `api` is a gate | `plugins::gate`, `resolve` |
| `detect.any` | footprint → "active here" (no path component may be a symlink); each path relative, plain components only (no `..`, `.` or absolute path: refused at parse) | `plugins::validate`, `plugins::detect_blocking` |
| `[access]` | what the plugin may read through the host: `files` (`read` / `none`), `timeline` (`none` / `read` / `notes` = read and post notes), `sessions` (`read` / `none`). A 0.1 manifest without it (or a key left out) keeps exactly what 0.1 allowed without saying: files, notes, sessions. From 0.5, `writes`: a list of glob patterns (≤ 16, each ≤ 128 bytes, ending in a literal PowerPoint extension: `pptx`, `ppsx` or `potx`) naming the documents it may change through `package-write` ([rules](#the-manifest-writes-and-hold-ended)). The card lists it; `hostfns` refuses what it doesn't allow. Narrow it to what the plugin uses — a new version that asks for more asks the user again | `plugins::capabilities`, `hostfns` |
| `requires.agent_plugins` | a genuine hard requirement (no plugin has one today): per-agent install state (asked of the agents), "Requires the <agent> plugin <id>" on the card for agents installed here, and an install button running the agent's own installer: for Claude and Codex (the marketplace pipeline) a background job on the daemon whose output shows only if it fails, with a Stop while it runs; for Antigravity and Grok (their native source) a visible terminal; the attach sheet's step 1; codex hook trust | `agent_probe.rs`, `plugins::install_requirement` |
| `recommends.agent_plugins` | the same shape and the same install route, attach-sheet step and hook trust, for an agent-side plugin that makes this one more useful to the agents the user runs but is never needed: the card's **Agent-side plugin** box, one row per agent installed here ("claude · installed 0.7.2", "codex · not installed [Install]") | `agent_probe.rs`, `plugins::install_requirement` |
| `requires.agent_plugins.<agent>.version`, `recommends.agent_plugins.<agent>.version` | optional: the agent-side plugin's version this release was written for, a plain version (`1.2.0`; refused at parse otherwise). When the agent reports an older installed copy (claude's `plugin list`, codex's `plugin/installed`), that agent's row reads "installed 0.1.0 · 0.2.1 available" with **Update**, which runs the agent's own update on that click as a background job, its output shown only if it fails (claude: `plugin marketplace update` then `plugin update`; codex: `plugin marketplace upgrade` then `plugin add`). Changing it is a behaviour change, so a lock bump that moves it waits for a maintainer; it asks the user for no new trust. A daemon older than this field refuses a manifest that carries it, like any unknown key | `plugins::validate`, `agent_probe.rs`, `plugins::install_requirement` |
| `requires.summary`, `recommends.summary` | optional: one plain sentence saying what the agent-side plugin is for; the box and the attach sheet's step 1 say it above the agents' rows (`requires_summary` / `recommends_summary` on the wire; a plain fallback when absent) | `manifest_json` |
| `requires.chimaera` | a gate: this daemon's version must match | `plugins::gate` |
| `setup.prompt` | a new chat session of the user's chosen agent, sent this prompt | `plugins::setup_workspace` |
| `provides.knowledge` | the plugin is the Knowledge provider; its `knowledge` export feeds the view and `GET /workspaces/{id}/knowledge` | `knowledge.rs`, `runtime::knowledge` |
| `provides.mcp_tools` | tools served by the chimaera MCP where active, plus the `instructions` paragraph; pre-allowed at spawn. Unique names, 1–64 ASCII letters, digits, underscores or dashes — no dots (codex pre-approves a tool by a dotted config key a dot would split); built-in names are reserved | `plugins/tools.rs`, `runtime::offer` |
| `provides.browser` | (0.2) one of its `[[programs]]` that one of its `[[tools]]` installs: the agent browser's Chromium engine runs it for sessions where the plugin is active, when the host has no Chrome or Chromium of its own ([below](#programs-jobs-and-tools)) | `plugins/browser.rs`, `agent_browser/chromium.rs` |
| `provides.events` | declared events only (none by default): `hook`, `session-ended`, `switched-on`, `switched-off`; API 0.2 also supports file, settings and job events, and 0.5 `hold-ended` ([events](#events)) | `runtime`, workspace switch handler, `files.rs`, `pdata.rs`, `jobs.rs` |
| `provides.views` | legacy string list; does not declare a platform screen. Use top-level `[[views]]` for screens | `manifest_json`; `platform::validate` for `[[views]]` |
| `[[views]]`, `[[files]]`, `[[actions]]`, `[[settings]]` | API 0.2 screens, file kinds, file actions and declared settings; see the [platform reference](#the-platform-api-02) | `platform.rs`, `screens.rs`, `files.rs`, `pdata.rs` |
| `[[programs]]`, `[[tools]]` | API 0.2 native jobs and optional downloaded tools; either makes the plugin privileged. From 0.6 a tool with `kind = "data"` carries `[[tools.packs]]` instead of programs: archives the plugin only reads ([data packs](#data-packs-files-your-plugin-only-reads-api-06)); also privileged. A program may say `asks = true` (it may ask the user to sign in, in the plugin's view) and `keeps = "…"` (what it may leave running after its job ends): [below](#a-program-that-asks-and-a-connection-that-stays). A daemon older than these keys refuses a manifest that has them, so a plugin that sets one also sets `[requires] chimaera` | `platform.rs`, `jobs.rs`, `asks.rs`, `toolchain.rs`, `packs.rs` |
| `[adds]` | the card's "For you: …" (`ui`) and "For agents: …" (`agents`) sentences | the UI |
| `[release] github` | where the checker and Update look for newer versions; required for release installs and must match the repository being fetched; the verified mark additionally requires a recorded official source or pinned bytes | `plugins/releases.rs`, `plugins/installed.rs`, `plugins/mod.rs` |

What a manifest says is read before anything is installed, too: a card
opened before Install, and a repository previewed from the Extensions tab's
form, show the `description`, `[adds]` and the `[requires]` / `[recommends]`
summaries from the release's own `plugin.toml`, fetched and checksum-verified
by the daemon (`GET /plugins/{pid}/details`, `POST /plugins/preview`) — so
write them for someone deciding whether to install.

Use `[[settings]]` for API 0.2 settings and `[[actions]]` for file actions.
There is no manifest `commands` key; unknown keys are rejected.

### What it can do: the capabilities

The daemon derives one list from the manifest — the plugin's **capabilities**
([platform plan §1](../design/plugin-platform-plan.md#1-capabilities)): its
`[access]`, each agent tool, the hook line (`events = ["hook"]`), being the
Knowledge provider, each agent-side plugin it names (with its marketplace) and
a setup prompt. That list is the card's **Can** row, what a trust prompt asks
about, and (for `[access]`) what the host enforces. Its **digest** (the SHA-256
of the sorted atoms) is what the lock records the maintainers approved and what
a user's trust answer covers. Print both for your manifest, no daemon needed:

```sh
chimaera plugin caps plugin.toml          # tier, digest, the Can list
chimaera plugin caps plugin.toml --json   # the atoms too
chimaera plugin caps new.toml --against old.toml   # what a release adds and drops, and whether only its words changed (JSON)
```

A release whose digest isn't covered asks the user before it installs or
updates (the running version keeps running): so a new tool, a wider
`[access]` (a new `writes` pattern too: each is one `write` atom, sandboxed) or
a new agent-side plugin is a question for your users, and a release that asks
for nothing new is not. A local build (`--path`) asks once
per id and digest, so the rebuild loop asks nothing.

Antigravity and Grok agent-side packages can use `source` instead of `marketplace`:

```toml
[recommends.agent_plugins.agy]
id = "my-agent-kit"
source = "/absolute/path/to/antigravity-kit"

[recommends.agent_plugins.grok]
id = "my-agent-kit"
source = "https://github.com/example/grok-kit.git"
```

`source` is passed as one argument to that agent's native `plugin install`; no shell
expansion or trust flag comes from the manifest. Local sources must exist on the daemon
host. Grok asks the user to trust installation in its visible terminal before executing it.
Do not reuse a Claude/Codex marketplace automatically: publish a compatible package for each
agent you declare. The UI does not offer installation for an unknown provider or a new
provider without a source. Native skills, hooks, permissions and MCP configuration retain
their own semantics. This manifest contribution installs an add-on inside an existing agent;
it does not register a new agent harness with Chimaera.

## The crate

The example throughout is an illustration, a small **Scratchpad** plugin:
one agent tool that adds a line to a per-workspace list, and a hint on the
hook the agent already fires. The first-party repositories are the real
thing.

```
chimaera-plugin-scratchpad/       its own repository
  Cargo.toml          [lib] crate-type = ["cdylib"]; depends on chimaera-plugin-api
  plugin.toml         the manifest
  rust-toolchain.toml the pinned toolchain, with the wasm32-wasip2 target
  src/lib.rs          impl Plugin for Scratchpad { … } + chimaera_plugin_api::export!(Scratchpad)
  src/pad.rs          the pure logic (the line's checks, the kept length, the texts), unit-tested natively
  .github/workflows/  ci.yml (fmt, clippy, tests, the wasm build) · release.yml (the three assets)
```

```toml
[package]
name = "chimaera-plugin-scratchpad"
version = "0.1.0"               # plugin.toml's `version` must equal this (and the tag)

[lib]
crate-type = ["cdylib"]

[dependencies]
chimaera-plugin-api = { git = "https://github.com/martinappberg/chimaera.git", rev = "<commit>" }
```

A plugin crate is its own cargo workspace, never a member of the daemon's: a
component `cdylib` does not link for the native target on macOS (its export
names contain `#`, which Apple's linker reads as a comment), and the daemon's
lockfile stays free of the guest-side tooling. `cargo check`, clippy and
`cargo test` are fine natively, since the test harness links the rlib.
Nothing publishes `chimaera-plugin-api` to crates.io yet: a plugin takes it as
a git dependency on the chimaera repository, pinned to a commit so a release
is reproducible.

## The `Plugin` trait and `export!`

`chimaera_plugin_api` wraps the generated bindings: implement `Plugin` for a
unit struct, override only what the plugin offers (`tools`, `instructions`,
`call_tool`, `knowledge`, `query`, `on_event`; each has a default), and wire
it with `export!` once at the crate root. JSON arrives parsed
(`serde_json::Value`), and `serde_json` is re-exported. The example's
`src/lib.rs`:

```rust
use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::{host, Context, Event, Plugin, ToolDef, ToolResult};

mod pad;

struct Scratchpad;

impl Plugin for Scratchpad {
    fn tools() -> Vec<ToolDef> {
        vec![ToolDef::new(
            "pad_add",
            "Add a line to this workspace's scratchpad, for you and the other \
             agents here to read later.",
            json!({
                "type": "object",
                "required": ["text"],
                "properties": {
                    "text": {"type": "string", "description": "The line (under 500 characters)"},
                },
                "additionalProperties": false,
            }),
        )]
    }

    fn instructions() -> Option<String> {
        Some(INSTRUCTIONS.to_string())
    }

    fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
        match name {
            "pad_add" => add(&cx, &args),
            other => ToolResult::error(format!("unknown plugin tool {other}")),
        }
    }

    fn on_event(cx: Context, event: Event) -> Option<String> {
        match event {
            // A one-line hint on a carrier that already fires, never a new
            // turn (the manifest declares `events = ["hook"]`).
            Event::Hook(hook) if hook.name == "SessionStart" => pad::hint(lines(&cx).len()),
            _ => None,
        }
    }
}

chimaera_plugin_api::export!(Scratchpad);

/// pad_add {text}
fn add(cx: &Context, args: &Value) -> ToolResult {
    let line = match pad::line_text(args) {
        Ok(line) => line,
        Err(err) => return ToolResult::error(err),
    };
    let mut all = lines(cx);
    all.push(json!({"text": line, "at": host::now_ms(), "by": cx.session}));
    pad::keep_newest(&mut all);
    match host::state_put(cx, "lines", &Value::Array(all)) {
        Ok(()) => ToolResult::text(pad::added(&line)),
        Err(err) => ToolResult::error(err),
    }
}

/// The kept lines; none yet is an empty list.
fn lines(cx: &Context) -> Vec<Value> {
    match host::state_get(cx, "lines") {
        Ok(Some(Value::Array(all))) => all,
        _ => Vec::new(),
    }
}
```

`INSTRUCTIONS` is in the same file (the paragraph an agent gets at
`initialize`). A `SessionStart` hook reaches a plugin when a Claude session
starts or resumes, never after a compaction or a `/clear`: the event names the
hook, not its source, so the line would otherwise repeat after each one. Note what the plugin does not do: cap its state or the hint
line, or fill in which workspace a line belongs to. The host does (state is
per plugin and workspace, 64 KiB; a hook line ≤ 1 KiB); `keep_newest` is the
plugin's own choice of how much to keep.

The other exports: `knowledge(cx, known)` returns `Ok(None)` when `known` (the
stamp the host holds) is still current, else `Snapshot::new(&stamp, &data)`
(Mycelium's `src/lib.rs` is the example); `query` serves the authenticated UI
query route and paginated `ui/1` lists/tables.
`Context` carries `workspace`, `session` (absent for workspace-level asks such
as `knowledge`) and `mastermind`. The host ignores the `cx` a plugin passes
back and serves the workspace and session of the call in flight, so a plugin
cannot speak for another.

## What agents read of your guidance

The paragraph `instructions()` returns is the only thing that tells an agent your tools exist before it reaches for something generic, so write it for what agents really read. Measured on 2026-11-28: Claude Code (2.1.331) keeps the first 4096 characters of an MCP server's instructions and drops the rest; Codex (0.164.0) shows the instructions only as the start of each chimaera tool's description and usually prints the first 160 characters. In sixteen Claude chat runs where the PowerPoint plugin's paragraph did not reach the agent, it mostly loaded a generic skill or unpacked the deck by hand, and one run passed its task; with a paragraph that led, all sixteen passed (`tests/evals/RESULTS.md` in the PowerPoint plugin's repository).

The host therefore puts active plugins' paragraphs first, inside a budget that is theirs alone (`plugins/lead.rs`):

- **2048 bytes for all active plugins' paragraphs together**, a blank line after each included. Chimaera's own text (a chat's plan paragraph, then the rest) follows and takes none of it.
- **An even split, and a short paragraph gives up what it does not use.** One plugin alone may use 2046 bytes. Two are each sure of 1022, three of 680, four of 510; a 300-byte paragraph beside a long one leaves the long one 1744. Order is catalog order (by plugin id).
- **A paragraph over its share is cut at a sentence end, never dropped.** The cut says so in place and names your guide tool: ` [Cut to fit: call deck_guide for all of PowerPoint's guidance.]`. The rest follows chimaera's own text as `PowerPoint, continued: …`, where an agent that reads the whole instructions still finds it and Claude does not. A guide tool is a tool named `guide` or ending in `_guide` (or `-guide`); without one the mark can only point to that tail. A plugin's name appears in these host-written lines without brackets or commas.
- **With two or more plugins on, one line names them all first**: `Plugins on here: PowerPoint (deck_guide), LaTeX (latex_guide). Use their tools for their kinds of file; call a guide tool first.` It is what Codex shows of the lead, and it costs your budget nothing (at most 256 bytes on top).

What to do with that:

- Open with one sentence, inside the first 160 characters, that says which files or tasks are yours and names the tool to call first. That sentence is all Codex is likely to show, and it is what survives the smallest share.
- Keep the paragraph under about 1000 bytes so it leads whole beside one other plugin, and order it most important first: a cut removes the end.
- Offer a guide tool (`<name>_guide`) that returns everything else. Detail belongs there, not in the paragraph.
- For Codex, the paragraph is a weak lever whatever its length. What Codex has in context from the start is its skill list, so a plugin that must steer Codex also ships an agent-side skill (`[recommends.agent_plugins.codex]`).

`chimaera plugin caps plugin.toml` measures it. With the built component beside the manifest (`plugin.wasm`, or `--wasm <path>`) it runs the component's `tools` and `instructions` exports in the sandbox with nothing granted, no daemon needed, and prints the size against the budget, the opening Codex shows, and a warning for each thing that will keep an agent from reading it:

```text
pptx 0.2.2 · privileged
caps 4fef10d5…
  - …
guidance: 1626 of 2046 bytes (whole while it is the only plugin with guidance on; 1022 beside one other, 680 beside two)
  opens: PowerPoint (.pptx) work in this workspace goes through the PowerPoint plugin's tools, INSTEAD of a generic pptx skill or a deck built from scratch (pptxgenjs, b
  warning: at 1626 bytes it leads whole only while no other plugin with guidance is on in the workspace; beside one it may be cut to 1022 bytes (beside two, 680)
  warning: its first 160 characters name none of its tools: that opening is all Codex usually shows of it
```

`--json` carries the same under `guidance` (`bytes`, `alone`, `beside_one`, `beside_two`, `whole_with`, `guide_tool`, `opening`, `warnings`). `chimaera plugin add` and `chimaera plugin update` print the same lines for the build they installed (`GET /api/v1/plugins/{id}/guidance`; a build that is not trusted yet is not run, and says so). The first-party plugins on 2026-11-28: PowerPoint 0.2.4 949 bytes (0.2.2, the example above, was 1626), GenomeSpy 0.2.1 848, Manimble 0.1.2 629, Mycelium 0.2.1 365, Typst 0.1.0 195, LaTeX 0.1.1 178, Chromium none.

An agent-side skill you ship has one rule of its own: its frontmatter must be YAML a strict loader accepts. A description with an unquoted `word: word` in it (`description: … (or a curated one: Academic, …)`) is listed by Claude Code but refused by PyYAML ("mapping values are not allowed here"), and a loader that refuses the frontmatter never offers the skill. Quote any value that holds a colon followed by a space, ` #`, or a leading `*`, `&`, `!`, `%`, `@` or `` ` ``. `node scripts/frontmatter-lint.mjs skills/*/SKILL.md` (from a chimaera checkout, any folder's files) checks it; this repository's own skills and agents are held to it by `scripts/check-agent-assets.mjs`.

## The host functions and their limits

Every import in `crates/chimaera-plugin-api/wit/chimaera.wit`'s `host`
interface, through the `host::` wrappers (JSON in and out; fallible calls
return the host's reason as a `String`). The limits are in
`crates/chimaera-server/src/plugins/hostfns.rs`:

| Call | What | Limit |
|---|---|---|
| `host::read(&cx, path, cap)` | a workspace file's bytes | workspace-relative only (`..` and absolute paths refused), `O_NOFOLLOW` on every component (no symlink anywhere in the path), at most `cap`, clamped to 8 MiB; off the reactor behind the filesystem semaphore |
| `host::read_at(&cx, path, offset, cap)` (0.3) | the same, from `offset` | the same limits; empty at or past the end — a header past the first 8 MiB, the records an index points at |
| `host::stat(&cx, path)` | size, `mtime_ms`, `is_dir` | the same path rules |
| `host::list(&cx, path, cap)` | a directory's entries (`name`, `is_dir`, `is_symlink`) | the same path rules; at most `cap`, clamped to 4,096 |
| `host::state_get` / `state_put(&cx, key, &value)` | small per-(plugin, workspace) state; `null` removes a key | 64 KiB per plugin per workspace, keys and values; in memory, so a daemon restart clears it; kept across a switch off and on and across versions |
| `host::sessions(&cx)` | the workspace's sessions: `id`, `kind`, `name`, `chat`, `alive`, `mastermind` | at most 256 |
| `host::timeline_append(&cx, &entry)` | appends a Timeline entry; returns its seq | only from a session's call; `{"kind":"note","to":…,"text":…}` and no other kind or field; text ≤ 2 KiB; `to` a session in this workspace, `"mastermind"` or null; 10 posts per session per minute (the window agent messages share); shown on the Timeline, never delivered into an agent |
| `host::timeline_recent(&cx, &kinds, limit)` | the newest entries of `kinds`, newest first | looks through the newest 200 entries; at most 16 kinds |
| `host::emit(&cx, &event)` | a `{"type":"plugin","plugin":…,"workspace":…, …event}` frame on `/ws/events` | one JSON object ≤ 16 KiB; the host's keys win; a ring of 64; routed to the client's platform-frame listeners. Prefer `invalidate` or `publish` for standard screen/surface updates |
| `host::now_ms()` | wall-clock ms since the epoch | |
| `host::log(level, message)` | a daemon log line tagged with the plugin | 64 lines per call, 2 KiB each |

And around every call (`crates/chimaera-server/src/plugins/runtime.rs`): a
deadline of 5 s (30 s for `knowledge`; a `package-read` or `package-write`
is granted host time beyond it, 30 s and 90 s, and 120 s is the most one call
gets in all, so hashing and splicing a large deck spends none of the guest's
budget), 64 MiB of linear memory across all
memories, 65,536 table elements in total, at most 16 memories, 16 tables and
64 core instances per component, WASI with
nothing granted (no files, env, args or network; stderr kept, 4 KiB, only to
explain a trap), one call at a time per (plugin, workspace) instance. A trap
costs the instance, not the daemon; five traps in a minute mark the plugin
faulted in that workspace until the user switches it off and on. What a
plugin returns is capped too: a tool result at 256 KiB, the instruction
paragraph at 8 KiB, a hook line at 1 KiB, a tool description at 2 KiB. A
component whose `tools()` names differ from its manifest's
`provides.mcp_tools` is refused, and so is one whose tool input schema isn't a
JSON object schema (`"type": "object"`, ≤ 16 KiB): agents' MCP clients
validate the whole tool list, so one bad schema would cost them every
chimaera tool. A call whose caller stops waiting (a hook the agent gave up on,
a closed window) drops its instance; the next call starts a fresh one and
nothing counts as a failure.

Knowledge stamps and Timeline baselines are scoped to the provider id and
component digest: an update, rollback or provider change gets a fresh snapshot
even when its input files are unchanged.

A snapshot's ids may repeat — real `.living/` repositories reuse numbers.
The UI keys its lists by a client-side `key` (never the id), and Timeline
attribution takes the first entry with an id as the one meant, so a provider
need not dedupe. An addendum (`### F-027 addendum:` under F-027) is part of
its finding, not another one: Mycelium (≥ 0.1.3) lists it in the finding's
optional `addenda: [{label, title, text, line}]`, which the Knowledge view
renders under the finding.

## Build and test

In the plugin's repository:

```sh
cargo build --release --target wasm32-wasip2   # the component, target/wasm32-wasip2/release/<crate>.wasm
cargo clippy --all-targets -- -D warnings
cargo test                                     # the plugin's own native unit tests
cargo fmt --all
```

To run a build in a daemon before it has a release, put `plugin.wasm` (the
component, renamed) and `plugin.toml` in a directory and install it from there
on the daemon's host:

```sh
mkdir -p /tmp/scratchpad-dev
cp target/wasm32-wasip2/release/chimaera_plugin_scratchpad.wasm /tmp/scratchpad-dev/plugin.wasm
cp plugin.toml /tmp/scratchpad-dev/plugin.toml
# From the Chimaera checkout, after starting its isolated daemon:
CHIMAERA_HOME="$PWD/.chimaera-dev" target/debug/chimaera plugin add --path /tmp/scratchpad-dev
```

The authenticated REST equivalent is `POST /api/v1/plugins/install` with
`{"path": "/tmp/scratchpad-dev"}`. The directory must exist on the daemon's
host, including when the UI connects remotely. The daemon copies both files
(and a `SHA256SUMS`, when the directory has one: both files must then match it)
into `<CHIMAERA_HOME>/plugins/<id>/<version>/` (`~/.chimaera` by default),
notes the directory in `local-path`, and gates the manifest like any other.
Installing the same version again replaces it in place, so the loop is:
rebuild, copy, `chimaera plugin add --path <dir>`, and a running session's
next `tools/list` is the new build. Switch the plugin on in a workspace to see
it; the card notes the copy as a "local build". A debug daemon has no plugins until one is
installed (from the Extensions tab, `chimaera plugin add <id>`, or `--path`),
and its first call into a plugin is slow (debug Cranelift compiling the
component: seconds for Mycelium, against about 200 ms in release).

In the chimaera repository, only the tests need plugin builds:

```sh
bash scripts/build-plugins.sh      # or `just plugins`: the fixture (and its v2) and the locked releases → plugins/dist-test
just check                         # the daemon workspace and the fixture's; runs the script first
```

The script builds the test fixture into `plugins/dist-test/`, and downloads
each locked release's `plugin.wasm`, `plugin.toml` and `SHA256SUMS` into
`plugins/dist-test/<id>/`, verified against the lock and kept there (a second
run re-verifies them and fetches nothing). The daemon's tests install those by
path. Building or running the daemon doesn't need the script: the daemon
embeds no plugin bytes, only `plugins/plugins.lock`.

The integration runs in the daemon's tests:

- `crates/chimaera-server/src/tests/plugin_host.rs` — the host itself: the
  deadline trap, the memory cap, panic survival, refused symlinks and `..`,
  the state cap, the append caps and kind allowlist, the fault counter, the
  manifest/tools mismatch refusal, emit frames. It runs against
  `plugins/test-fixture` (one tool per host limit), which the script builds
  into `plugins/dist-test/`; only the daemon's test builds embed it.
- `tests/plugins.rs` (Mycelium as the installed plugin: available until
  installed, tools offered and call-gated only where it is on and its
  footprint is present),
  `tests/knowledge.rs` (Mycelium: the route JSON and tool texts against
  fixtures), `tests/plugin_updates.rs` (the three install kinds, update,
  rollback, remove and the checker, against a fake releases server),
  `tests/plugin_retired.rs` (a plugin built into Chimaera now: listed with
  why, never run, never installed again),
  `tests/agent_view.rs` (the plugin-free view, unchanged).

## What the card says about a plugin

What the card shows is the daemon's, never the plugin's own claim:

- **"verified by Chimaera"** (the opened card's meta line; `first_party`
  on the wire — a plugin without it wears a "not verified" tag instead): the plugin's id is in `plugins/plugins.lock` — the curated
  list the maintainers keep, whose versions follow each repository's releases
  automatically (CI-gated) — and the installed copy's `[release] github`
  matches the lock's `repo` (case-insensitive). The bytes must also match the
  lock or come from a release install whose source the host recorded in
  `source-github`. Its standing must also remain `verified`: a sandboxed
  update needs the lock's approved capability digest; a privileged build
  needs the pinned version and verified bytes. Local installs do not copy
  that marker, so a rebuilt copy cannot assert it.
- **"local build"**: the copy was installed from a directory (`--path`;
  `local_path` on the wire).
- **Can**: what it can do, in the daemon's words (`can` on the wire), for
  every plugin, verified or not — and, when it can't run on this host, why
  (`hold`: waiting for the user's trust, blocked by Chimaera, or the host's
  policy). A sandboxed first-party update stays verified only while its
  capability digest is the one the lock recorded (`caps`); one that asks for
  more is the user's to trust, and reads "not verified". Privileged builds require
  the lock's pin even when their capability digest stays the same.
- **Nothing about checksums.** The safety mechanism is the daemon's: it
  checks every download against the release's `SHA256SUMS` (and a
  first-party one against the lock's two sha256s), keeps that file beside the
  installed copy and re-checks the copy every time it loads the catalog
  (`verified` on the wire). Only a failure reaches the card, as its fault
  line: the copy is listed, never loaded.

## Shipping it

**First-party** plugins live in their own repositories and are named, with
one pinned release each, in `plugins/plugins.lock`. They are the worked
examples: [chimaera-plugin-mycelium](https://github.com/martinappberg/chimaera-plugin-mycelium), [chimaera-plugin-latex](https://github.com/martinappberg/chimaera-plugin-latex) and [chimaera-plugin-typst](https://github.com/martinappberg/chimaera-plugin-typst). Each is the crate and its `plugin.toml` (naming
the repository as `[release] github`), a CI workflow (fmt, clippy, tests, the
wasm build) and a release workflow that, on a `v<version>` tag whose version
equals `Cargo.toml`'s and `plugin.toml`'s, builds `plugin.wasm` and publishes
it with `plugin.toml` and `SHA256SUMS`. The lock names, per plugin, `id`,
`name` and `summary` (what the card shows before anything is installed), the
pinned `version`, `repo`, and the release's two sha256s (`sha256_wasm`,
`sha256_toml`). The daemon embeds the lock, never a plugin's bytes: it lists
each lock entry as available, and **Install** (or `chimaera plugin add <id>`)
downloads that release from `https://github.com/<repo>/releases/download/v<version>/`
and checks both files twice, against the release's `SHA256SUMS` and against
the lock, refusing any other bytes.

A first-party bump:

1. In the plugin's repository, bump `version` in `Cargo.toml` and
   `plugin.toml` together, merge, and push the tag `v<version>`: the release
   workflow publishes the three assets.
2. Daemons that have it installed offer it: the checker asks every
   installed plugin whose manifest names `[release]`, and **Update** (or
   `chimaera plugin update <id>`) installs it. A first-party copy updated past
   the pin stays verified only when sandboxed and its capabilities
   still match the lock; privileged updates require review/trust until pinned.
3. The chimaera repository follows on its own: within the hour, the
   `plugin-lock` workflow checks the new release (`SHA256SUMS` against the
   downloaded bytes; the manifest's id, version and `[release] github`
   against the lock), rewrites the entry in `plugins/plugins.lock` and opens
   `fix: update <Name> to <version>`. Auto-merge is limited to sandboxed
   releases whose capability declarations match the pinned release; other
   bumps wait for a maintainer to approve `tier` and `caps`. CI installs the
   release against the new lock, and the merge requests a patch release: from
   that release (the next daily batch), **Install** fetches that version. Details, the one-time token and how to
   turn a version down: [plugins/AGENTS.md](../../plugins/AGENTS.md).

To add a first-party plugin: a repository shaped like the examples, its first release, a
`[[plugin]]` in the lock, the daemon-side tests (above), a feature page and
this guide if it adds a manifest part, and a live check (install it in the
isolated preview, switch it on, watch a new session get exactly the
advertised tools, switch it off, watch them go).
`plugins::tests::every_locked_release_is_what_the_lock_says` checks each
locked release the script downloaded against the lock: both sha256s, the id,
the version, the name, `[release] github` equal to the lock's `repo`, the
gates, and that it says what it adds. The `requires.chimaera` gate is checked
against the test's `NEWEST_RELEASED`: when a plugin's release needs a newer
chimaera, raise that constant in the bump PR, and only to a published version.

**Third-party** plugins live in their own repository and install on a daemon's
host:

- If it also ships agent-side pieces, package them for each supported agent's
  own plugin manager (for Claude/Codex, their marketplace metadata, skills
  and hooks). A workbench-only plugin needs no agent marketplace package.
- Its manifest names `[release] github = "owner/repo"`, so the daemon can
  check it and the card can offer **Update**.
- Each release is tagged `v<version>` and carries three assets:
  `plugin.wasm` (`cargo build --target wasm32-wasip2 --release`, renamed),
  `plugin.toml` (that version's manifest; its `version` must equal the tag),
  and `SHA256SUMS` in `sha256sum` format listing both.
- The user installs it with `chimaera plugin add owner/repo [--version x]` on
  the daemon's host, **Install from a repository** in the Extensions tab, or
  `POST /api/v1/plugins/install {github, version?}`. The daemon fetches
  `SHA256SUMS` and `plugin.toml`, checks the id, the tag's version and the
  gates, streams `plugin.wasm` (16 MiB cap), verifies both checksums, and
  only then makes it current under `~/.chimaera/plugins/<id>/<version>/`,
  with the release's `SHA256SUMS` beside the two files (re-checked each time
  the catalog loads it). It then runs under the same host and limits as a
  first-party plugin, off until switched on. It always reads "not verified".

## Versions and updates, from the author's side

- **Bump `version` in `Cargo.toml` and `plugin.toml` together**, and tag
  that version; the first-party release workflow refuses a tag, crate and
  manifest that disagree rather than injecting one, and chimaera refuses to
  install a first-party release whose manifest isn't the lock's version.
- **Tolerate old state.** Host state and the per-workspace switch follow the
  plugin id, not the version: a new version reads what an older one stored
  (the example's `lines` key). A plugin that wants a clean slate writes a new
  key.
- **The gates decide who gets it.** `api` must be a WIT version the daemon
  serves (0.1 and 0.2 here), and `requires.chimaera` (optional) must match the
  daemon. A release that fails either is never offered, and an installed copy
  that stops passing is listed off with its reason ("needs a newer chimaera",
  "needs a newer plugin", "needs chimaera ≥ x"). Set `requires.chimaera` when
  the plugin needs a host import a later daemon added.
- **Updates are never automatic.** The daemon checks the release source of
  each installed plugin whose manifest names `[release]` once after boot and
  daily (and on **Check for updates**), reads only the release's `plugin.toml`, and
  offers a version only when it is strictly newer than the one that runs and
  passes the gates. Installing it is the user's click (or
  `chimaera plugin update <id>`). The old version stays as `previous` for
  **Use previous**; at most two versions stay on disk. **Remove** deletes
  every installed version; a first-party plugin is then listed as available
  again.
- **Changing the interface.** The WIT package version is the contract. Adding
  a host import needs a new package version; changing or removing an export
  requires a new compatible host binding/world strategy, served beside the
  old one for a transition. API 0.2 is implemented (see the
  [platform plan](../design/plugin-platform-plan.md#11-the-interface-wit-02) for its
  design). With any WIT change, bump the package version, the
  API crate's version with it, and the host's `plugins::API`, adding the new
  version to `plugins::SERVED_APIS` beside those it still serves.

## The platform: API 0.2

A plugin that says `api = "0.2"` gets the platform
([plan](../design/plugin-platform-plan.md) §3–§9): screens in Chimaera's own format,
file kinds and file actions, data surfaces core draws, file events, an output
folder, declared settings and durable state. The host serves 0.1 beside it
unchanged (its own bindings, `wit-0.1/`), so moving is a choice: bump the
`chimaera-plugin-api` dependency and `api`, and **declare `[access]`** — in 0.2
a key left out means none (0.1 implied files, the Timeline with notes, and
sessions). The new trait methods have defaults, so existing 0.1 source can
often be rebuilt against 0.2 without new method implementations; the rebuilt
component must declare `api = "0.2"`. Existing 0.1 components keep using
the frozen world. Programs, side-program downloads and long agent tools are in
[their own section](#programs-jobs-and-tools); they make a plugin privileged.

```toml
api = "0.2"

[access]
files = "read"

[provides]
events = ["file-saved", "file-changed", "settings-changed", "switched-on", "switched-off"]

[[views]]                  # a screen: slot tab | panel | file | status | card
id = "document"
title = "Document"         # required: every view has a name
slot = "file"
icon = "book"              # optional: a tab view's glyph, a name from the `icon` node's set
# rail = true              # 0.3, a tab view: a sidebar row (its icon and title) while the plugin is on here

[[files]]                  # files matching `match` open in `view` (Text one click away)
match = ["*.tex", "*.ltx"] # a pattern without `/` matches the name anywhere; `**` spans folders
view = "document"          # must be a `slot = "file"` view
label = "LaTeX"
debounce_ms = 300          # how long a burst of changes settles (≤ 5000)

[[actions]]                # a file toolbar item; its click calls on_action("", action, {"file"}),
                           # which answers {"message"?, "open"?: {"view", "file"?}}: a tab view, or
                           # a file view on `file` (workspace-relative; default: this file): one a
                           # [[files]] kind claims, or one any of your [[actions]] match
match = ["*.md"]
label = "Export PDF"
action = "export-pdf"      # never a built-in action's name (below)

[[settings]]               # drawn in Settings → Plugins and on the card
key = "engine"
type = "enum"              # bool | enum | string | number | path
options = ["pdflatex", "xelatex"]
default = "pdflatex"
label = "Engine"
scope = "workspace"        # workspace (default) | host
```

Claiming a file kind is on the card's **Can** list ("Opens *.tex files in its own
view"), so a release that claims a new kind asks its users again.

### The exports and imports

`Plugin` gains `render(cx, view, args)` (the view's tree; `args` carries
`file` for a file view, `width` `narrow`/`wide`, `slot`, and from 0.4 `args`:
what a reveal or a reference chip opened the view with), `on_action(cx, view,
action, payload)` (the new tree, or `None` to keep it) and `tool_resume` (a
long agent tool's final answer, [below](#programs-jobs-and-tools)). `platform::`
has what 0.2 adds:

| Call | What |
|---|---|
| `output_read(cx, path, offset, cap)` · `output_list` · `output_write` · `output_remove` | the plugin's output folder for this workspace (`output:<path>`), outside the repository; reads ≤ 8 MiB a call from an offset, its own writes ≤ 8 MiB a file, 1 GiB per plugin (each write charged before it lands; the oldest top-level entries go to make room, else the write is refused); never through a link |
| `publish(cx, surface, key, &data)` · `unpublish` | a data surface (below); checked, kept, announced to this workspace's windows |
| `invalidate(cx, view)` | windows showing the view render it again (≤ 4 a second; a burst is one) |
| `watch(cx, &paths)` | up to 256 workspace paths heard as `file-changed`; swept every 5 s only while one of its views was rendered in the last 10 minutes; needs `[access] files = "read"` |
| `setting(cx, key)` | a declared setting: the user's value, else its default |
| `state_keep(cx, key, &value)` | durable state, read back with `host::state_get`; within the same 64 KiB. `state_put` stays memory-only (and makes a kept key memory-only again) |
| `roots(cx)` | the absolute workspace root and output folder (for arguments a program will need, and for mapping printed paths back) |
| `job_start(cx, &spec)` · `job_status` · `job_cancel` | run a declared program as a job ([below](#programs-jobs-and-tools)) |
| `tool_state(cx, tool)` | a declared tool: its version, whether (and which version) is installed here, what Install would download, `installing` and its `progress` (`{stage, done, total}`) while it installs |

### Screens: `ui/1`

A view's tree is `{"ui": "1", "root": <node>}` (and optionally `"fill": true`, below); a node is `{"type": …,
props…, "children": […]}` (`chimaera_plugin_api::ui` has helpers). Props are
semantic, never visual: `tone` is `neutral | accent | good | warn | bad`, `size`
`small | large`, `gap` `small | large`. The daemon checks every tree before a
window sees it (≤ 256 KiB, ≤ 5,000 nodes, ≤ 200 rows a list or table); a bad one
is not drawn, and the view says so with each problem's JSON path (also in the
daemon log).

What a node holds on screen (a card or section opened or closed, a form's typed
text) stays with its place among its siblings, so a node added or moved above
would take it over. Give a node that can come and go or move (one card a host,
one form an item) an `id` string and its state follows the `id` instead; a
repeated `id` among siblings, or none, goes by place. A node whose `id`
changes is a new node (a `web` page loads again).

| Node | Props (required in bold) |
|---|---|
| `stack`, `row`, `grid`, `card` | `children`; `gap`; row `align` (`center`, `end`, `between`); grid `columns` (1–6); card `title` |
| `card` with a head | any of `subtitle` (quiet, after the title), `badges` `[{text, tone?}]`, `status` `{text, state?}` (its words, after the app's state dot when it has a `state`: `ok`/`busy` the accent dot, `warn`, `bad`, `idle` a hollow ring), `actions` (buttons in the head, small unless they say a `size`), `menu` `[{label, action, payload?, tone?}]` (a "…" button with the app's menu; `tone: "bad"` marks a destructive row), `collapsible` (a chevron and the title open and close it), `collapsed` (start closed, only with `collapsible`; the user's toggle holds while you keep sending the same value, a different one wins), `id` (keeps it open or closed through a reorder, above) — a badge without `text` is refused, and a long `status` is cut short with an ellipsis — one thing you manage: a host, a connection, a dataset. The head stays one line while the title, cut short, keeps room for about seven characters (its kind and badges drop first); past that its state and buttons take a line of their own. Without them a card stays the plain titled box |
| `split` | **`children`** (two); `ratio` (0.1–0.9) — stacked in a narrow window |
| `tabs` | **`tabs`**: `[{title, children}]` |
| `section` | **`title`**, `children`, `collapsed`, `id` (keeps it open or closed through a reorder, above); `level: 2` draws it as a quiet line with a chevron after it ("and 31 more ›") |
| `divider` | — |
| `text` | **`text`**, `tone`, `size`, `emphasis`, `mono` |
| `heading` | **`text`**, `level` (1–3) |
| `markdown` | **`text`** (chat's renderer and its sanitizing); `label` makes it a note: the app's section label over the text in a tinted block |
| `code` | **`text`**, `language`; syntax colors through the shared extension/Mod code renderer, bounded to 100,000 characters or 2,000 lines with a truncation notice |
| `keyvalue` | **`items`**: `[{key, value, tone?}]` |
| `badge` | **`text`**, `tone` |
| `status` | **`text`**, `state` (`idle busy ok warn bad`: a spinner for busy, a check for ok), `detail` (muted, beside it) — one pill for a process's state, a build's |
| `icon` | **`name`** (`check x alert info clock file folder play stop refresh download external grid list book bolt settings search plus cpu server slides`), `label`, `tone` |
| `progress` | `value` (0–1; absent: indeterminate), `label` |
| `empty` | **`title`**, `text`, `action` `{label, action, payload}` |
| `callout` | **`text`**, `title`, `tone`, `actions` (buttons beside it: a notice with its fix) |
| `list` | **`items`**: `[{title, subtitle?, meta?, mono?, state?, badges?, actions?: [nodes], action?, payload?, file?, line?}]` (`meta`: quiet words after the title, an id; `mono`: title and meta in the code face; `state` leads the row with a mark: `busy` the accent dot (running), `idle` a ring (waiting), `warn` its dot (needs attention), `ok` a check (finished), `bad` an x (failed); a screen reader hears the word); `label` (the app's section label above the rows, which are then ruled, their buttons going under the text in a narrow pane); `more` `{query, args}` pages through `query` (it answers `{items, more?}`). A row's title runs its `action`, or without one opens its `file`; with both, the title runs the action and the subtitle opens the file |
| `table` | **`columns`** `[{key, title, align?}]`, **`rows`** `[{<key>: text}]`; `more` as for a list (`{rows, more?}`) |
| `file` | **`path`** (a workspace path or `output:<path>`), `label`, `line` — a card that opens it |
| `link` | **`text`**; `href` (http/https, opens outside) or `file` + `line` |
| `image` | **`src`**, **`alt`** |
| `slides` | **`slides`**: `[{title, builds: [{src, notes?, clip?}], hidden?, notes?, file?, line?, tag?}]` (a build is a picture: a workspace path or `output:<path>`; ≤ 600 slides, 40 builds each; a build's `clip` `{src, loop?, auto?, rate?}` is the video that ends on that picture: the show plays it when a click moves on to the build and holds its last frame, `loop` plays it round until the next click, `auto` moves on when it ends); `id` (names the deck: two windows on it keep step in a show), `start` (the title of the slide to open on, the first of that title when titles repeat; a new `startKey` opens on it again, for a "show this slide" action), `width` + `height` (the slides' shape, 16:9 without), `label` — a deck of pictures you rendered, in the app's slide viewer: the picture in the image viewer (zoom, the area tool that points an agent at part of a slide), a thumbnail strip, keys that walk a slide's builds and then the slides, **@** (the slide's `file` and `line` to an agent), **present** (full screen, a click a build, `hidden` slides skipped; each picture swaps in once decoded and a clip shows from its first frame, so a click never flashes) and **presenter** (this slide, the next click, the notes, a timer, a strip of every slide, hidden ones too, that jumps the show; **show in window** opens the show in a new window that follows it, for the projector). Paging is the viewer's own: no action comes back to you. It keeps its place by `title` when you draw again |
| `button` | **`label`**, **`action`**, `payload`, `tone`, `icon`, `disabled`, `title` (its tooltip), `size: "small"` |
| `toggle` | **`label`**, **`name`**, `value`, `action` (sends `{value}` beside the payload) |
| `select` | **`label`**, **`name`**, **`options`** (`[{value, label}]` or strings), `value`, `action` |
| `segmented` | **`name`**, **`options`** (`[{value, label, icon?, title?}]` or strings), `value`, `action` (sends `{value}` beside the payload), `label` — the app's own switch (Split · Source · PDF) |
| `textfield` | **`label`**, **`name`**, `value`, `placeholder`, `multiline` (takes the full width and grows with its text up to a cap, then scrolls) |
| `form` | **`action`**, `children` (its fields), `submit`, `cancel` `{label, action, payload?}` (a quiet button beside the submit that runs its own action and sends no field values: Cancel, Discard); sends `{form: {name: value}}` beside the payload; `id` (keeps its typed text through a reorder, above). A field the user changed keeps their text when the view draws again (by `name`) while the tree's `value` for it stays the same; a different `value` (a Reset or Fill button, a pushed update) wins, as does any of your actions run from inside the form (a built-in such as `copy` or `open-url` leaves the text), and a kept `select` choice you no longer offer is dropped |
| `editor` | **`path`** — the file in the app's own editor (saves, merges) |
| `pdf` | **`src`** — the app's PDF viewer |
| `log` | **`src`** — the app's viewer for that file (a `.log` streams from its tail) |
| `diagnostics` | `file`; `key` (one of your surface keys only: a document's problems); `mine` (only yours); `quiet` (draws nothing while there is nothing to say); `compact` (a shorter list); `title` — the problems list from every active plugin's `diagnostics/1`: counts in its head, each row opens its place (**Go to**) with **Ask agent**, `info`/`hint` items (a LaTeX box) behind a "Show N layout notes" toggle |
| `diff` | `before` + `after`, or `path` + `base` (`head`, `index`, `rev:<ref>`, `output:<path>`); `mode` `prose` (default: words within a changed line) or `code` |
| `signin` | **`job`** (one of your jobs started with `ask`), `label` (≤ 200 characters shown beside the heading, never in its place: the heading always reads "ssh, run by this plugin, asks you to sign in"), `fallback` — draws nothing until that job's program asks, then its question: the text, a masked field with **Submit** and **Cancel**, **Yes** / **No** for a yes/no question, or **OK** for a notice. The host hands the answer to the program, not to you; [programs that ask](#a-program-that-asks-and-a-connection-that-stays). Give it a `fallback` (the terminal command to run): a chimaera before this node draws that instead |

A node this chimaera doesn't know draws its `fallback` (a node, or `"drop"`),
else a quiet "needs a newer chimaera" with its children. A prop it doesn't
know is ignored, by the daemon's check and by the window alike: an older
chimaera draws a `card` with a head as the plain titled box with all its
children (no head buttons, no menu, never folded), a labelled `markdown`
as plain text, a `list` without its marks, meta and label, a minor
`section` as a plain one, a `form` without its `cancel`. Set `[requires] chimaera` to the release that
added a prop your view can't do without. Actions a plugin names
but never handles (the app carries them out): `open-file {file, line?}`,
`open-view {view}`, `open-url {url}`, `copy {text}`, `save-to-workspace {from,
to}` (the user's click copies an output file into the workspace; asks before
replacing), `ask-agent {file?, line?, text}`, `install-tool {tool, pack?}` (the user's
click installs one of your `[[tools]]`, as the card's Install does: a progress
bar with its stage and megabytes sits at the top of your screen meanwhile, the
view draws again at once — `tool_state` then says `installing` — and when it is
done).

Where a view draws: `tab` (its own tab: the card's **Open**, `open-view`, a file action's `open`, and with `rail = true` (0.3) a row in the sidebar beside Knowledge, in its icon and title, while the plugin is on in the workspace — for an app people come back to; at most two per plugin, and a view that opens from a file or an agent needs none), `panel` (the dashboard, after core's sections), `file` (a
claimed file; the view owns the pane: the screen is at least the pane's height,
the root stack's last child takes what is left, and an `editor` or `pdf` first
in a split pane, a stack or a tab fills it; a root whose last child is a split
is exactly the pane's height, the split side by side one row whose sides
scroll on their own (stacked, the split scrolls), so a long list beside a
viewer never stretches it — an embedded viewer shows no path bar), `status` (a chip in a claimed file's bar), `card` (inside its
Extensions card). Any other view takes the same layout when its tree says
`"fill": true` beside `ui` and `root` (a tab whose split puts an `image`, `slides` or `pdf`
first in a pane: the PowerPoint plugin's Slides and Themes); otherwise a viewer
keeps its fixed box. The UI renders only on open, on an action, and on
`invalidate`; nothing polls.

### Data surfaces

Data core draws with its own views; `publish` checks the shape:

| Surface | Shape |
|---|---|
| `diagnostics/1` | `{items: [{file, severity (error warning info hint), line (from 1), column?, end_line?, end_column?, message, context?, source?}]}`, ≤ 200 per file, ≤ 2,000 per key |
| `output/1` | `{source, output, state (building ok errors failed), label?, finished_ms?, changed_pages?, log?}` |
| `sourcemap/1` | `{output, files: [path], records: [[file, line, page, x, y, width, height]]}`, ≤ 4 MiB, kept in the output folder |
| `knowledge/1` | the Knowledge snapshot (see the [coordination section](../design/plugin-platform-plan.md#coordination-the-knowledge-redesign-2026-09-29)), ≤ 4 MiB |
| `status/1` | (0.5, `api = "0.5"` or later) one line above a file the plugin acts on, with up to three buttons: `{text, tone?, detail?, actions?: [{id, label, tone?}]}`; [below](#a-status-above-a-file-status1) |
| `references/1` | ids it answers for: `{shapes: [{kind, pattern, view?: {view, args_from_match}}], ids: [{id, key, kind, title, span?: {path, line, end_line}, view?}]}` — 1–16 shapes, each a regex source of ≤ 80 bytes with no groups or anchors and at most two unbounded repeats in an alternative (bound the rest: `chr[0-9XYM]{1,2}:[0-9,]{1,13}-[0-9,]{1,13}`); ≤ 5,000 ids a key; ≤ 4 MiB, kept in the output folder. Every id with a `span` or a `view` becomes a chip where its shape matches in chats and Knowledge: hover previews the span, a click opens it (or the plugin's view). `end_line` 0 means to the end of the file. A shape with a `view` (0.4) makes **every** match a chip, with no id listed: a click opens that tab view with `args_from_match` (≤ 8 strings of ≤ 200 bytes; `"<match>"` is the matched text), so a locus in chat opens the genome view there |

Paths are workspace-relative or `output:<path>`. A window asks
`GET /workspaces/{id}/surfaces/{kind}/{version}?file=` and hears a `surface`
frame when one changes.

### Events

`file-saved(path)` (the editor saved a file you claim), `file-changed(path)` (a
claimed or watched file changed: an agent's write, a file operation, a
`package-write` (yours too), or the sweep), `settings-changed(key)`,
`switched-on`, `switched-off` (on the instance it had, before it goes) — each
only if declared in `provides.events`, and file events debounced per file.
Declaring one of the 0.2 events needs `api = "0.2"`. 0.5 adds
`hold-ended(path)`: a file you asked to wait for with `watch-hold` is no
longer open elsewhere ([holds](#holds-a-file-a-person-has-open)); it needs
`api = "0.5"`.

### Programs, jobs and tools

A plugin may run programs on the host, and download the ones it needs
([plan](../design/plugin-platform-plan.md) §6, §8). Either makes it **privileged**: the
card says "runs programs" and lists each one, a shell (`sh`, `bash`, `python`,
`node`, `env`, …) gets "Runs sh: this plugin can run any command on this host",
and a first-party privileged plugin is verified only at the lock's pin, since
every release is reviewed.

```toml
[[programs]]               # only declared names run, by name, never a path
name = "latexmk"
version = ["-v"]           # the arguments that print its version

[[programs]]
name = "tlmgr"
network = "CTAN mirrors (TeX Live packages)"   # what it reaches: said on the card, not enforced

[[programs]]
name = "soffice"
also = ["/Applications/LibreOffice.app/Contents/MacOS"]   # ≤ 4 folders (absolute or ~/…) looked in after the PATH, before your tools; on the card

[[programs]]
name = "ssh"
asks = true                # it may ask the user (password, code, host key) in your view; on the card
keeps = "a connection open after it ends"   # what it may leave running (one short line); on the card

[[tools]]                  # a side program the host downloads on the user's click
id = "tinytex"
name = "TeX Live (TinyTeX)"
version = "2026.09"
programs = ["latexmk", "pdflatex"]   # each also a [[programs]] entry; no extension: on Windows `bin`'s latexmk.exe (any PATHEXT extension) runs
home = "https://github.com/rstudio/tinytex-releases"

[[tools.artifacts]]        # one per platform: linux-x86_64 linux-aarch64 macos-x86_64 macos-aarch64 windows-x86_64 windows-aarch64
platform = "linux-x86_64"
url = "https://github.com/…/releases/download/v2026.09/TinyTeX-1.tar.xz"  # https, a fixed release
sha256 = "…"               # required; checked while it streams
size = 159_000_000         # the download stops past it (and past 2 GiB)
unpack = "tar.xz"          # tar | tar.gz | tar.xz | zip | none (the file is the program, named after the tool's first program; `.exe` added on Windows)
bin = "TinyTeX/bin/x86_64-linux"     # where its programs are, inside the folder

[[tools.setup]]            # run once after unpacking, as jobs; this tool's programs only
program = "tlmgr"
args = ["install", "latexmk"]

[provides]
events = ["job-finished"]
```

A URL that moves (`/latest/`, `/daily/`, `/nightly/`, `/main/`, …) doesn't
validate: the manifest's sha256 must stay true.

**A job** is `platform::job_start(cx, &json!({…}))` with `program` (declared),
`args` (a list; there is no shell), `cwd` (a workspace path, or `output:` for
the output folder), `env` (added variables, portable names in either case; never `PATH`,
`HOME`, `SHELL`, `USER`, `LD_*`, `DYLD_*`, `CHIMAERA_*`), `stdin` (≤ 4 MiB,
else closed), `wall_s` (60 by default, ≤ 600), `label` (the UI's words),
`priority` (`user`, `agent`, `background`), `prefer` (`"tool:<id>"`: this
plugin's own copy even when the user has one; otherwise the user's copy on the
PATH their terminals get, host and workspace prelude included, wins), `ask`
(`true`: the program may ask the user, only for a program that declares `asks`)
and `keep` (`true`: it may leave something running, only for a program that
declares `keeps`; [below](#a-program-that-asks-and-a-connection-that-stays)). It answers
the job's id at once; the host runs it:

| Limit | What |
|---|---|
| Queue | 2 jobs running daemon-wide, 1 per plugin, 8 waiting per plugin (a 9th is refused), by priority then age |
| Time | `wall_s`, then SIGTERM to the whole process group and SIGKILL 5 s later |
| Memory, CPU, files | `ulimit -v` 4 GiB, `-t` the wall time plus slack, `-f` 256 MiB per written file; `nice -n 10`, idle I/O where there is `ionice` (a `keep` job: no `-t`, no `nice`/`ionice`) |
| Output | `output:.jobs/<id>/stdout.log` and `stderr.log`, 16 MiB each (a `keep` job writes them directly, up to the 256 MiB file limit) |
| Switched off, blocked | its jobs are cancelled |

`job_status(cx, id)` answers `{id, state (queued running done), program,
from (`path`: the user's copy; `tool:<id>`: one of yours), label, exit, timed_out, cancelled, error, queued_ms, started_ms, finished_ms,
duration_ms, stdout, stderr, asking}` for this plugin's jobs in this workspace
(`asking`: its program waits on the user's answer now; never the question or the answer). When
one ends the plugin hears `job-finished {id, exit, timed_out, duration_ms}`
(with the 30 s budget, so it can digest a large output), and windows get a
`job` frame.

#### A program that asks, and a connection that stays

A job has no terminal, so a program can't ask the user anything there. Two
manifest keys on a `[[programs]]` entry, each a capability with its own line on
the card and its own atom (`program-asks`, `program-keeps`), so a release that
adds one asks for trust again:

- **`asks = true`**: "ssh, run with options this plugin chooses, may ask you
  to sign in (a password, a code or a host key) in this plugin's view; a plugin
  that runs ssh can run any command, so it can see what you answer". A job spec
  with `ask: true` (refused for a program that doesn't declare it, and for one
  that would run from your plugin's own tools: only the user's copy on the PATH
  or a declared usual folder may ask) runs with `SSH_ASKPASS` pointing at
  chimaera's helper and `SSH_ASKPASS_REQUIRE=force` (and, when the environment
  has no `DISPLAY`, the never-resolving placeholder `chimaera-askpass.invalid:0`
  for OpenSSH before 8.4), set on that child only; `CHIMAERA_*` variables tell
  the helper where its daemon is and carry the job's own key, which no plugin can
  set in a spec. When the program asks, the question waits on the job and shows
  in your view where you put a `signin` node for that job ([the node](#screens-ui1)),
  under a heading that always names the program and says your plugin runs it.
  One question at a time: a second asked while one waits is refused (409) and
  its helper ends the program, as a cancel does. The host hands the answer to
  the program and keeps it out of your plugin's reach (`job_status` says only
  `asking`), the job's logs, the Activity log and every frame. That is not a
  wall around the answer: you choose ssh's arguments, and its options run
  commands (`ProxyCommand`, `LocalCommand`, `KnownHostsCommand`) that inherit the
  job's environment, the helper's key included, so a plugin that runs ssh is
  trusted like one that runs a shell, which is what the card says. **Cancel**
  ends the program that asked (OpenSSH would otherwise ask again). OpenSSH's
  `SSH_ASKPASS_PROMPT` is honoured: `confirm` is a yes/no question answered by the
  helper's exit status, `none` a notice with an OK (it goes when ssh stops
  waiting for it); a prompt that asks "(yes/no…)" itself (an unknown host key) is
  drawn with **Yes** / **No** and answered with the word. The question lasts as
  long as the job: its wall time, a cancel or a switch-off ends both, and the
  daemon stopping cancels it at once. Start such a job from the user's click (a
  **Connect** button), never on your own, and keep `wall_s` long enough for a
  person to answer (a second factor on a phone takes a minute).
- **`keeps = "<what>"`**: "ssh may leave <what>, outside chimaera's time and CPU
  limits; it stays when the plugin is switched off or chimaera stops" (one short
  line, ≤ 120 bytes). A job spec with `keep: true` (refused otherwise, and while
  your plugin already keeps 4 things running) runs without `ulimit -t` and
  `nice`/`ionice`, writes its output straight to its two log files, and when the
  program exits by itself with status 0 within `wall_s` the host does not kill
  its process group, so the `ProxyJump` hop of an ssh master stays. A timeout, a
  nonzero exit, a cancel, a switch-off, a block or the daemon stopping while the
  job runs still end the job's group as for any job.
  - **What happens to it later.** It has no wall time and no CPU limit. The
    host remembers its process group (at most 4 a plugin) and ends it
    (SIGTERM, then SIGKILL 5 s later) when your plugin is blocked, untrusted or
    removed. Switching your plugin off in a workspace leaves it: one connection
    serves your views in every project on the host, and turning a view off must
    not sign the user out. The daemon stopping leaves it too (an update or a
    restart must not sign the user out), and a daemon started later doesn't
    know it, so a block after a restart doesn't reach it. In a Slurm job, the
    job's end reaches all of it.
  - **Its logs.** What it leaves may keep writing to the job's two log files,
    up to 256 MiB each (the `ulimit -f` it inherits), and holds them open: on
    NFS a removed old log stays as `.nfs*` until it exits, and what it wrote
    counts against your output quota at your next job.
  - **What leaves the group can't be reached.** `ssh -f` daemonizes the master
    into a session of its own after signing in, with or without `keep`: the
    host's group kill never reaches it, and with `ProxyJump` only ending the
    hop (which stays in the group) ends its connection. So the absence of a
    `keeps` line is no guarantee that nothing runs after a job ends; it is a
    promise about the job's own process group. Ending a master is yours to
    offer (`ssh -O exit`, as another job).

```rust
// On the user's Connect click: a master that may ask, and stays.
let id = platform::job_start(&cx, &json!({
    "program": "ssh", "ask": true, "keep": true, "wall_s": 300,
    "label": "Connect to hpc-a",
    "args": ["-o", "ControlMaster=yes", "-o", "ControlPersist=yes",
             "-o", format!("ControlPath={control}"), "-fN", "hpc-a"],
}))?;
// In the view: the question while it asks; an older chimaera draws the fallback.
ui::signin(&id, Some("Sign in to hpc-a"),
    ui::text("Run `ssh hpc-a` in a terminal to sign in."))
```

**Pictures in a tool's answer.** A line of the answer's text that is exactly
`![alt](output:<path>)`, naming a PNG, JPEG, WebP or GIF the plugin wrote into its
output folder, reaches the agent as an MCP `image` block in that place; the line stays
as its caption with the file's absolute path (an agent whose client drops images can
still open it). At most 8 pictures an answer, 2 MiB each and 8 MiB in all; a missing,
oversized, linked or mislabelled one stays a line saying why. Any other text is
untouched, so a plugin that never writes such a line answers exactly as before. The
PowerPoint plugin's `render_slides` is the worked example: slides LibreOffice rendered,
rasterized in the component, shown to the agent in the same answer.

**A long agent tool** starts a job and answers `ToolResult::wait(job_id,
"still building")`. The host holds the agent's call until the job ends (at most
45 s) and calls `tool_resume(cx, name, job)` for the final answer; past that
the agent gets the `text` given with `wait`, so say how to check back.

**Tools** install only on the user's click (the card's **Tools** section:
Install, Update, Remove; before install its **Downloads** line says what and
from where). The host downloads over https, checks the size and sha256 while it
streams, unpacks into an empty folder (refusing absolute paths, `..`, hard
links, devices, links that leave the folder, and writes through a link; ≤ 4 GiB
and 200,000 entries), runs the setup steps as jobs, and keeps
`~/.chimaera/tools/<plugin>/<tool>/<version>/` behind a `current` link (two
versions at most; the host setting `plugins.toolsDir` moves that root, and an
install first checks for room: the download, about three times it unpacked,
and 1 GB to spare). The host confines unpacking to that folder and adds its
`bin` only to this plugin's jobs' PATH. Setup steps and later native jobs are
privileged processes: they can access files and network as the daemon user,
and a `programs.network` description is disclosure, not an enforced network
allowlist. Removing the plugin removes its managed tools.

**A browser for the agent browser.** `provides.browser = "<program>"` names a
program one of the plugin's tools installs; the manifest is refused otherwise
(and on API 0.1). Where the plugin is active, the agent browser's Chromium
engine launches that program when `browser.path`, the PATH and the macOS app
bundles found nothing; it runs as the engine's headless browser (its own
process group, a node-local profile, never on a login node), not as a job, so
the job limits above don't apply to it. The card's Can list says so. The
first-party [Chromium plugin](https://github.com/martinappberg/chimaera-plugin-chromium)
is the example: its repository holds a manifest, an empty component and a
`pin.sh` script, which pins a Chrome for Testing version's four downloads by
sha256 and size.

### Web views (API 0.3)

A 0.3 plugin may ship its own HTML and JavaScript page for a **drawing area**:
a genome track, a molecule, a map, drawn by an existing JavaScript library.
Only the drawing area is web. Lists, forms, settings and every control around
the page stay `ui/1`. Design and reasons: [rich views, Part 2](../design/rich-views-plan.md#part-2-plugin-web-views).

**The manifest.**

```toml
api = "0.3"

[access]
files = "read"            # what `chimaera.url` may read; without it, only `output:`

[web]
pages = ["genome.html"]   # pages of the bundle a `web` node may show (≤ 16)
libraries = ["genome-spy"] # top-level bundle folders lent to agents' pages (≤ 8)
network = ["data.genomespy.app"] # bare https hosts its pages may reach (≤ 16)
```

Each declared page, library and host is on the card's **Can** list
("Draws its own views (web pages in a sandbox)", "Lends its genome-spy
library to agents' pages where it is switched on", "Its pages reach
data.genomespy.app"), so a release that adds one asks its users again.
Web views alone keep a plugin sandboxed.

**The bundle.** `Plugin::web_bundle()` returns a plain tar of the pages,
libraries and assets: files and folders only, no links, no `..`, at most
64 MiB and 4,096 entries unpacked. Pack it in the plugin's build and
`include_bytes!` it (`plugins/test-web/build.rs` packs `web/` with no
dependency). The host asks once per build and unpacks it under its cache.
The bundle never ships in Chimaera.

**The node.**

```json
{"type": "web", "entry": "genome.html", "id": "tp53", "label": "Genome view of TP53",
 "data": {"spec": "results/tp53.genomespy.json"}, "key": 3,
 "fallback": {"type": "callout", "text": "This chimaera cannot draw this view."}}
```

`entry` (one of `pages`) and `label` are required. `data` (≤ 64 KiB) reaches
the page as `chimaera.data`. A new `key`, or new `data`, reaches the running
page without a reload. The page fills its slot with no chrome of the host's
around it: no head, no frame (the tab or screen already names it; `label` is
its accessible name). A host that doesn't know `web` draws `fallback`.

**The page.** The host appends `window.chimaera` to the page; read it from
`DOMContentLoaded` or later. Link `chimaera:web.css` for the app's look on
your own buttons, inputs, toolbars (`.ch-toolbar`) and tables (`.ch-table`).

| Call | Does |
|---|---|
| `chimaera.data`, `onData(fn)` | The node's `data`; `fn` runs now (if it came) and on each change. |
| `chimaera.theme`, `onTheme(fn)` | `{mode, vars}`; the `--ch-*` variables are already on the root. Feed your library's own theme from them and re-draw on a change; never re-colour it token by token. |
| `chimaera.visibility`, `onVisibility(fn)` | Whether the page is shown. **Stop drawing while hidden.** |
| `await chimaera.url(path)` | A URL your page `fetch`es, by Range too: a workspace path (needs `[access] files = "read"`; never `..` or a link) or `output:<path>`. It stays valid while the page keeps using it. |
| `chimaera.act(action, payload)` | Your plugin's `on_action` for the view, or a built-in action. At most ten a second. |
| `chimaera.status({state, text})` | A small line under the page, only while it says something: `warn` and `bad` at once, `busy` once it lasts past 0.6 s; `ok` and `idle` show nothing. Report a state, never narrate what the page did. |
| `chimaera.reference({text, file?, line?, crop?})` | A draft for the agent the person works with, with a picture: `crop` is a Blob, a canvas, or a rect of the page. Honoured only right after a press in the page; never sent on its own. |
| `await chimaera.save(name, blob)` | Writes `output:<name>` (≤ 8 MiB, within the output quota). |
| `chimaera.handle(method, fn)` | 0.4: answers your plugin's `web_call` to `method` with `fn(args)` (a value or a Promise, ≤ 64 KiB). Returns a function that stops it. [Below](#asking-your-page-and-opening-views-beside-the-agent-api-04). |

**What the page may reach.** The page has no origin. Its CSP: scripts,
styles and fonts from the daemon (its own bundle), `'unsafe-eval'` and
`'wasm-unsafe-eval'`, images and media from the daemon, `data:` and
`blob:`, and requests to the daemon, `data:` URLs (the page's own bytes, such
as a library's built-in WebAssembly) and the hosts in `network` only.
Workers only from `blob:` (fetch a worker script from the bundle and start it from a `blob:` URL, so it keeps the page's CSP). No forms, no popups, no navigating away: a framed
page sits inside a guard that stops its navigation, and the app's own view
refuses it. Every file of the bundle is served with
`Access-Control-Allow-Origin: *`, so ES modules load from it.

**Limits.** At most four web views run in a window; the least recently
shown closes first and shows its last picture. A view hidden for two
minutes closes. A page must stop drawing while hidden.

**Libraries for agents' pages.** An agent's page in a workspace where
your plugin is on may import a declared library as
`chimaera:lib/<name>/<file>` (a `<script src>` or an `import`). Where the
plugin is off the import fails and the page's host offers to turn it on.
A page that imports it may also reach your declared hosts.

### Asking your page, and opening views beside the agent (API 0.4)

0.4 adds three `platform` imports to 0.3's world (the host serves 0.3
beside it, frozen in `wit-0.3/`). They let a tool look at, query and open
the view the person sees — and look even when nobody has it open.
`plugins/test-web` uses each one.

**A call to your page.** The page answers a method with
`chimaera.handle(method, fn)`: `fn(args)` returns a JSON value or a
Promise of one (≤ 64 KiB; a throw is the call's error). Register handlers
as soon as you can answer; a call that arrives first waits up to 15 s for
its handler.

```js
chimaera.handle("look", async ({ width }) => {
  const png = await api.exportPng(width);           // your library's own export
  return { picture: await chimaera.save("look.png", png), region: api.region() };
});
```

The tool names the `web` node by its view and `id` (and a file view's
file), answers `wait_call`, and reads the answer in `tool_resume`:

```rust
fn call_tool(cx: Context, name: &str, args: Value) -> ToolResult {
    match platform::web_call(&cx, "genome", "genome", "look", &json!({"width": 1200})) {
        Ok(call) => ToolResult::wait_call(call, "the view is still drawing"),
        Err(e) => ToolResult::error(e),
    }
}

fn tool_resume(cx: Context, _name: &str, call: &str) -> ToolResult {
    match platform::web_call_result(&cx, call) {
        Ok(Some(v)) => ToolResult::text(format!("![the view]({})\n{}", v["picture"].as_str().unwrap_or(""), v["region"])),
        Ok(None) => ToolResult::text("the view is still drawing"),
        Err(why) => ToolResult::error(why),
    }
}
```

- **Who answers.** The window that shows that node on screen (focused
  first). When none does, or the call says `fresh: true`
  (`platform::web_call_with`), the daemon opens the same page in its own
  headless Chromium — your view rendered as a window would render it, its
  node's `data` and the window's last theme — and asks it there. Its
  `act`, `status` and `reference` go nowhere: what the person's view
  reports stays the person's, and it can't navigate away from its page. A
  call to a file view names its `file`. A window that can't ask its page
  (it stopped showing it) hands the call to the headless page; what your
  page answered, a thrown error too, is the answer.
- **Answer `wait_call`; never poll.** Your instance is busy while your
  tool runs, and the headless host renders your view in it, so a tool
  that loops on `web_call_result` blocks the very render it waits for.
  A `render` can't call a page.
- **Where no browser may start.** On a cluster login node (or where the
  daemon can't tell) the headless host refuses, and the call's error says
  so plainly: no window shows the view, open it, or open the workspace as a
  cluster job. With no Chrome or Chromium on the host, the error names the
  Chromium plugin and `browser.path`.
- **Limits.** A call waits at most 45 s; an answer is at most 64 KiB (a
  picture or a table goes through `chimaera.save` and comes back as an
  `output:` path, which `![…](output:…)` in the answer shows the agent);
  8 calls per plugin wait at once; at most 2 headless pages run, each
  closed after 2 idle minutes. A finished call's answer is kept 2 minutes.

**Reveal: a view beside the agent.** `platform::reveal(cx, &json!({"view":
"genome", "args": {"locus": "chr17:7,668,402-7,687,550"}}))`, or
`{"file": "reads/tp53.bam", "args": …}` for a file you claim, opens it
beside the session whose tool call you are answering (never from a hook,
an event or a render), as `browser_show`
hands a page over: in a pane beside the session (one already showing
your view, else an empty one, else a split), never taking the person's
focus; a view already open shows where it is. `args` (a JSON object
≤ 4 KiB) reach your `render` as `args.args`: put the locus in the node's
`data`, and the running page gets it without a reload. Only from a
session's own call, at most 4 a minute per session, each in your
activity log; with no window connected it says so (tell the agent to
give the person the view's name).

### Changing a document: package reads and writes (API 0.5)

0.5 adds four `platform` imports to 0.4's world (the host serves 0.4
beside it, frozen in `wit-0.4/`): `package-read`, `package-write`, `held`
and `watch-hold`, one event, `hold-ended`, and a data surface, `status/1`.
Together they let a tool change a PowerPoint file (a deck, a show or a
template) part by part without ever writing over a version it was not told
about. Reading works on any Office zip package (a Word document or a
workbook too); writing is limited to PowerPoint's kinds for now, for the
reason given under the extension list below. `plugins/test-package` uses each one; the PowerPoint plugin is the
first author.

An Office file is a zip of XML parts (`ppt/slides/slide1.xml`,
`ppt/media/image1.png`). The host reads and writes that zip itself, so a
plugin never unzips, never recompresses and never touches a part it does not
name: untouched parts are copied byte for byte. Parsing the XML and
deciding what a slide should look like stays in the plugin.

#### The manifest: `writes` and `hold-ended`

```toml
api = "0.5"

[access]
files = "read"                          # package-read, held and watch-hold need this (or a covering writes pattern, for the last two)
writes = ["*.pptx", "decks/**/*.potx"]  # the documents it may change

[provides]
events = ["hold-ended"]                 # only if it calls watch-hold
```

- **`writes`** is a list of glob patterns, matched by the same rules as a
  file kind's `match` (a pattern without `/` matches the name anywhere;
  `**` spans folders) against the path **as the plugin wrote it**: paths
  are never resolved through a symlink, so there is only one spelling to
  match. At most 16 patterns, each at most 128 bytes, no `..` or `.`
  folder, no leading `/`, no backslash, no empty folder name, no control
  character or text-direction character (the pattern is printed on the
  card's Can line, where a direction override would read misleadingly: the
  manifest is refused with "has a control or direction character"), none
  listed twice. `writes` needs `api = "0.5"` or later; an older manifest
  that sets it is refused when it is parsed.
- **The last component must end in a literal document extension**: one of
  `pptx`, `ppsx`, `potx` (so `*.pptx` and `decks/q?.potx` pass; `*.p*` and
  `*.*` are refused). The list is closed on purpose. A `.jar`, `.whl` or
  `.xpi` is a zip too, and a host that writes zips at a plugin's request
  must never make a file something runs; the macro-enabled kinds (`pptm`,
  `docm`, `xlsm`) are left out for the same reason. **Word and Excel kinds
  (`docx`, `dotx`, `xlsx`, `xltx`) are left out for a different reason:** a
  write must never land on a file a person has open, and the host can tell
  that a file is open (see [holds](#holds-a-file-a-person-has-open)) only
  for PowerPoint, whose owner file was measured. Word shortens the owner
  file's name for longer names, and Excel's was never measured, so an open
  `.docx` or `.xlsx` would read as not open. A pattern naming one is refused
  with "names a Word or Excel file: those can't be written yet, because
  chimaera can't tell when one is open (PowerPoint's .pptx, .ppsx and .potx
  can be)". A kind joins the list once its app's owner file is measured and
  detected; it is a host change, not a manifest choice, and `package-read`
  still reads any zip package, a Word document or a workbook included. The
  extension of the file actually written is checked again at the call, in
  any case.
- **Tier.** Sandboxed: each pattern is one `write` atom, not a privileged
  one, because a write through the host stays inside the workspace, is limited
  to macro-free Office packages, is hash-checked, capped and logged, and runs
  nothing. It is still a change to the user's documents, so it has its own
  line on the card (`Changes *.pptx files in this workspace, never over a
  newer version on disk; it can't add macros, embedded objects, run-program
  actions or links other than web and mail links`; several patterns are joined into one line), it is
  part of the digest, and a release that adds or changes a pattern asks the
  user again (a first-party update that adds one loses its verified standing
  until the lock records it). Reordering patterns is not a change: they are
  sorted when parsed.
- **`hold-ended`** is a 0.5 event: declaring it needs `api = "0.5"`, and
  `watch-hold` refuses a plugin that has not declared it.

#### Read, edit, write

```text
package_read(cx, path, &[part names], offset, cap) -> PackageView
package_write(cx, target, source, expect, &PackageEdit) -> WriteOutcome
```

`package_read` answers one consistent version of the file:
`PackageView { sha256, size, parts, data }`. `sha256` is the whole file's
lowercase hex hash, the same value the `X-Content-Hash` header of `fs/file`
carries. `parts` lists every part in the package's own order with its
uncompressed `size` and `crc32` (at most 4,096; a package with more is
refused). `data` holds the contents of the parts you named, in the order you
named them, at most `cap` bytes in all (the host clamps `cap` to 8 MiB); a part longer than what is left is cut there and
`truncated` is true. `offset` applies to the **first** named part only (pass
0 otherwise), so a long part is read in pieces. No names: the list alone,
which is the cheap way to learn what a file holds. At most 64 names a call.
A file that changes while it is read is read once more, then refused. A
package with more than 4,096 parts is refused for a read and for a write,
before its part directory is read. At most **2 package reads run at a time
daemon-wide**, so reads cannot fill the file work every UI file route waits
on: a third waits up to 30 s, then answers "other package reads are still
running; try again shortly". Inside a view's `render` a read gets no extra
host time (see below) and runs on the render's own budget.

`package_write` takes the edit and the hash it is based on:

```rust
let edit = PackageEdit::new()
    .replace("ppt/slides/slide3.xml", new_slide_xml)   // a part the package has
    .add("ppt/slides/slide9.xml", slide9_xml)           // a part it lacks
    .remove("ppt/slides/slide4.xml")                    // a part it has
    .note("Added a results slide");                     // ≤ 200 characters, plain text
let outcome = platform::package_write(&cx, "talks/a.pptx", None, Some(&view.sha256), &edit)?;
```

- **In place** (`source` is `None`): `target` is changed, and `expect` is
  required: the `sha256` of the file as you last read it.
- **A name appears once** across `replace`, `add` and `remove`; replacing or
  removing a part the package lacks, adding one it has, and removing
  `[Content_Types].xml` are refused. The edit is applied as one write: either
  every change lands or none does, and a partial file is never left behind.
- `note` is the one line the activity log shows for this write. Control
  and text-direction characters become spaces, the ends are trimmed, and
  the cleaned note is at most 200 characters. A note over 800 bytes is
  refused before it is cleaned ("a note is at most 200 characters").

**Outcomes.** `package_write` answers `Ok(WriteOutcome)`, or `Err(reason)`
for a refusal (the [table below](#what-the-host-refuses)):

| Outcome | Meaning | What a tool does |
|---|---|---|
| `Written(hash)` | Written. `hash` is the new file's sha256, ready to be the next `expect` | Say what changed; keep the hash if you will write again |
| `Changed(Some(hash))` | Not written: the file on disk is not `expect`; `hash` is what it is now | Read again, re-apply the edit to the new contents, retry **once**, and if what you meant no longer fits (the slide is gone, the text moved), say what no longer fits and stop |
| `Changed(None)` | Not written: the file is gone (in place), or a new file was asked for and one exists (see templates) | In place: tell the person it is gone. New file: read it to learn its hash, or pick another name |
| `Held(by)` | Not written: a person has the file open (`HoldBy::Office` or `HoldBy::App`) and the edit did not say `over_hold` | Queue the edit and `watch_hold`, or say the file is open and stop. Pass `over_hold(true)` only when the person asked you to write anyway |

A retry loop belongs in the tool, bounded: one retry after `Changed`, never
a loop. Another writer that keeps changing the file is a fact to report, not
to fight.

**Creating a file from a template.** Pass a `source` package and the host
reads it, applies the edit, and writes the result to `target`. `source` is
a workspace path (needs `files = "read"`) or `output:<path>` in your output
folder. `expect: None` means `target` must not exist yet: if one does, or
appears meanwhile, the answer is `Changed(None)` and nothing is replaced (a
new file is renamed into place so that one created meanwhile is never
overwritten). `expect: Some(hash)` replaces an existing `target` only if it
still has that hash. An **empty edit** (no parts at all) with a `source` is a
plain copy of the template. The target's folder must already exist; the host
never creates folders. The template must pass the same checks as any
package.

**Where a part's contents come from.** `replace`, `add` and `remove` build
the edit; `replace` and `add` also have `_file` and `_output` forms:

| Builder | Source | Notes |
|---|---|---|
| `.replace(name, bytes)` · `.add(name, bytes)` | bytes in your memory | at most 16 MiB of bytes in all per write (the daemon targets ~150 MB RSS, and a write holds your bytes and their compressed copies at once); `[Content_Types].xml` and `_rels/.rels` at most 1 MiB, because the host reads them to judge the edit |
| `.replace_file(name, path)` · `.add_file(name, path)` | a workspace file (`files = "read"`) | streamed by the host: a large picture or a film never passes through your 64 MiB; at most 16 streamed parts in one write |
| `.replace_output(name, path)` · `.add_output(name, path)` | a file in your output folder (`output:` prefix optional) | streamed the same way |

At most 256 parts changed in one write, of which at most 16 stream from
files. The package (a workspace file or one in your output folder, as a
template) is at most 256 MiB, and so is the package plus every new part's
bytes together, summed from the files' sizes before anything is compressed.
Part names are checked as zip part names (no `..`, no absolute name). A name
that is a `vbaProject.bin` is refused, and so is an edit whose new content
types or root relationships would make the package macro-enabled or Strict.

**How the macro and Strict checks work.** The host reads `[Content_Types].xml`
and `_rels/.rels` (matched under any letter case of their names, as Office
does; two spellings of one in a package are refused) as XML, in the package
and in new bytes for them, and judges the decoded values: every
`ContentType`, and every relationship `Type` and `Target`, compared without
regard to case against `macroenabled`, `vbaproject`,
`vnd.ms-excel.macrosheet`, `intlmacrosheet`, `vnd.ms-office.activex` and
`vnd.ms-excel.addin`; a relationship `Type` under `purl.oclc.org/ooxml` is
Strict. Character references (`&#69;nabled`) are decoded before the
comparison, so they hide nothing. A part that is not UTF-8 (a UTF-16 byte
order mark, NUL bytes, an `encoding=` other than UTF-8), has a DOCTYPE or an
entity declaration, is not well-formed, or has more than 16,384 elements is
refused as "can't be checked", not guessed at. A `vbaProject.bin` part is
still refused by name as well.

**Mapping a PowerPoint-style operation to parts.** One write, whatever the
operation:

| Operation | Parts |
|---|---|
| Add a slide | `add` the slide XML and its `_rels` file; `replace` `ppt/presentation.xml` (the slide id list), `ppt/_rels/presentation.xml.rels` and `[Content_Types].xml` |
| Duplicate a slide | as an add, with the source slide's XML re-sent under the new name: the host cannot copy a part inside the package, so a duplicate carries its own copy of the XML and its relationships file, and keeps pointing at the same `ppt/media/*` parts (pictures are shared, never copied) |
| Delete a slide | `remove` its XML and its `_rels` file (and a notes slide it owns); `replace` the three index parts above. The host removes nothing you did not name, so leave a picture another slide may use |
| Reorder slides | `replace` `ppt/presentation.xml` only (the slide id list's order) |
| Speaker notes | `replace` (or `add`) `ppt/notesSlides/notesSlideN.xml` and, for a new one, the slide's `_rels` file and `[Content_Types].xml` |
| A picture | `add_file("ppt/media/image7.png", "figs/fig3.png")` and `replace` the slide XML and its `_rels` file |
| An animation timeline | `replace` the slide XML (`p:timing`); nothing else changes |

What each part should contain is the plugin's knowledge (the PowerPoint
plugin carries it); the host only checks that the result is a package it
will write.

#### What the host refuses

Every one of these comes back as the `Err` string of the call, in words that
name what to change. Nothing is written when a call is refused.

| Refused | Why |
|---|---|
| a path that is absolute or has `..`; a symlink anywhere on the path | paths are workspace-relative and never followed through a link; the write goes through a directory handle opened without following links, so a directory swapped for a link while the call runs cannot redirect it |
| a target that is not a regular file, or has other hard links | a rename would split a hard link from its other names |
| no `writes` pattern covers the path ("no `[access] writes` pattern of this plugin covers it", or "the manifest doesn't allow changing files") | the manifest is the declaration; patterns are matched as written, case-sensitively |
| an extension outside the closed list (".pptx, .ppsx, .potx packages are written") | see above; this includes `.docx` and `.xlsx` |
| a target whose file name starts with `.` or `~$` ("a file name starting with "." or "~$" is not written (those are hidden, temporary and office lock files)") | a plugin must not make an office owner file, which would make every reader see a deck as open, or a name another write's temporary file could use. A source may carry such a name |
| a new file whose path holds a control or text-direction character ("a new file's path may not hold control or text-direction characters") | the name shows in file lists and the Activity dialog; an existing file with such a name is the person's own and may still be edited |
| a read, a workspace `source` or a `file` part without `files = "read"` | reading is its own permission |
| a file that is not a zip, or is a zip with zip64, several disks, encryption or a method other than stored and deflate | the host's splice supports plain zips only |
| an encrypted or legacy Office file (a compound `.ppt`, `.doc`, `.xls`, or a password-protected package) | not a zip; say so to the person ("save it without a password as .pptx") |
| a package without `[Content_Types].xml` | not an Office package |
| a macro-enabled package (content types or relationships naming macros, ActiveX or an add-in, or a `vbaProject.bin` part), or one that would become so | never written, never read ("makes the package macro-enabled; only macro-free documents are read and written") |
| a Strict Open XML package | not read or written |
| content types or root relationships that can't be checked: not UTF-8, a DOCTYPE, not well-formed, too many elements, over 1 MiB, or two spellings of the part's name | the host refuses what it cannot judge ("can't be checked: …") |
| `expect` that is not 64 lowercase hex digits; an in-place edit with no `expect`; an edit with no parts and no `source` | a plugin must say which version it based the edit on |
| a note over 800 bytes, or over 200 characters once cleaned; more than 64 names in a read; more than 256 parts in a write, or more than 16 streamed from files; more than 16 MiB of in-memory bytes; a package, or a package plus its new parts, over 256 MiB; more than 4,096 parts in a package; a part named twice | the caps |
| more than **600 reads or 30 writes a minute** per plugin and workspace | the rate limits; the message says to try again shortly |
| more than **1 GiB written in 10 minutes** by one plugin to one workspace ("this plugin has written N MiB to this workspace in the last 10 minutes; at most 1024 MiB in 10 minutes; try again later") | a copied 256 MiB template, thirty times a minute, would otherwise fill the disk. Counted when a write lands, checked before the work against the size the write could reach |
| a third package read while two run ("other package reads are still running; try again shortly") | reads are two at a time daemon-wide; a read waits up to 30 s for its turn |
| a plugin switched off, removed, updated, blocked or untrusted while a write waited or ran | checked when the write starts and again right before the rename; nothing is written |
| another package write still running after 30 s | writes are **one at a time daemon-wide**, so two plugin writes never interleave on a file; yours waits up to 30 s for its turn |
| a write from a `render` | a view's render never changes files; change them from a tool or an action |
| the workspace moved or is gone | nothing was written |

A `package_read` or `package_write` is granted host time beyond the
guest's 5 s call budget (30 s for a read, 90 s for a write, at most 120 s
for all host work of one call), so hashing and splicing a large deck does
not count against you. A `package_read` inside a view's `render` gets no
such grant: it runs on the render's own budget, so a view cannot hold the
host for minutes. A call abandoned by its caller still finishes its
write, announces it and logs it (unless the plugin was switched off
meanwhile, see above).

#### The guarantee, and where it ends

A write **never replaces a version the plugin was not told about**, and
never leaves a partial file: the new package is written to a temporary file
in the same folder, synced, and renamed into place. The host hashes the file
it edits, compares it with `expect`, and checks it again just before the
rename (its identity, size and times, re-hashing if any differ), so a file
saved by PowerPoint or an agent between your read and your write answers
`Changed`.

One race remains, and the host cannot close it: for a file that already
exists, a writer that replaces it in the microseconds between that last check
and the rename loses its version. POSIX has no compare-and-rename. A **new**
file is never replaced at all (it is renamed with a no-replace flag where the
filesystem has one; some network filesystems do not, and fall back to the
late check). Do not describe a write as atomic against other writers; it is
atomic against partial files and checked against stale reads.

#### Holds: a file a person has open

`platform::held(&cx, path)` answers `Some(HoldBy::Office)` when an office
app on the same computer has the file open, `Some(HoldBy::App)` when the
Chimaera app has opened it in PowerPoint on the person's own computer (a
remote deck's round trip), else `None`. It needs `files = "read"` or a
`writes` pattern covering the path.

- **How the host knows.** An Office app keeps an owner file `~$<name>` beside
  an open file. On PowerPoint 16 for macOS the owner file always carries the
  full file name, but in decomposed Unicode even for a composed name; the
  host finds it either way. A name of 254 bytes or more has **no owner file**
  (`~$` plus the name passes the 255-byte limit), so the hold on such a deck
  cannot be seen. The host only checks that the owner file exists: it never
  reads it, and the person's name inside it never reaches a plugin. `held`
  and `watch-hold` refuse a path with a symlink at any component, in the
  words of every other path ("<path>: <component> is a symlink — refused
  (no component of a path may be one)"), and a path whose folder does not
  exist is simply not held. The
  Chimaera app tells the daemon about a remote deck it has open
  (`POST /api/v1/fs/hold`, refreshed every 30 s, lapsing 120 s after the last
  refresh; only `.pptx`, `.ppsx` and `.potx`). While the app waits for
  PowerPoint to open a deck it has not yet seen open, it holds the deck for
  at most 2 minutes, then lets go (and claims it again if the owner file
  shows later): a deck that opened in another app, or whose name is too
  long for an owner file, is never held for longer.
- **In a write.** The hold is checked when the write starts and again just
  before it lands. `Held` writes nothing. `over_hold(true)` writes anyway,
  and the write is recorded as one made over an open file and shown that way
  in the Activity dialog. Use it only when the person asked for it: the
  application still has the old version open, and what it does with your
  change on its next save is up to it.
- **Waiting.** `platform::watch_hold(&cx, path)` asks for one
  `Event::HoldEnded(path)` when the file stops being held. A path that is
  not held now is an error (there is nothing to wait for; ask `held`
  first), and so is a plugin that did not declare the event. At most 16
  watches per plugin and workspace (256 daemon-wide). Watches are in memory:
  after a daemon restart they are gone, so a tool that queued work asks `held`
  again. Held files are checked every 2 s, off the reactor, only while a
  watch exists. On `hold-ended`, read the file again (it has changed) and
  apply what you queued against the new hash.
- **What a hold does not see.** A deck open in LibreOffice (its lock file is
  `.~lock.<name>#`) or in Keynote is not held, and neither is a Word or
  Excel document, which is why only PowerPoint's kinds are writable. A stale
  owner file, left by a PowerPoint that crashed or a disk that was
  unplugged, keeps its deck held (a write needs `over_hold`) and its watch
  alive until the person deletes the file or opens and closes the deck;
  every live watch costs one folder walk and one or two `stat`s every 2 s
  (at most 256 watches daemon-wide, on one blocking thread). The hold is a
  courtesy, not the guard: what keeps a person's saved work from being
  overwritten is the hash check against `expect`, which holds whether or
  not a hold was seen.

#### After a write

A package write lands like a write from outside the daemon: the file shows as
changed in git status, `file-changed` goes to plugins that claim or watch it, and a window with the file open in a
viewer reloads it. Every write is recorded in the plugin's activity log
(the card's **Activity…**): one `package-write` entry with the path, the
old and new hashes, the source if any, how many parts were replaced, added
and removed (their names, at most 16), the session that called it, the
`note`, and whether it was made over a hold. A write that answered `Changed`
or `Held` writes nothing and logs nothing.

#### A status above a file (`status/1`)

A plugin shows what it is doing to a file as one line above that file, with
up to three buttons, by publishing `status/1` keyed by the file's
workspace-relative path. `status/1` needs `api = "0.5"` or later: a manifest
that declares an earlier API is refused when it publishes or removes one
(`status/1 needs api = "0.5" or later (<name> declares api "<x>")`), and
its buttons' route answers 400 the same way, so a status chip with buttons
cannot arrive in a release whose capabilities did not change.

```rust
platform::publish(&cx, "status/1", "talks/a.pptx", &json!({
    "text": "2 changes waiting until PowerPoint closes",
    "tone": "warn",
    "detail": "Edits to slides 3 and 5 are queued.",
    "actions": [
        {"id": "apply", "label": "Apply now", "tone": "primary"},
        {"id": "discard", "label": "Discard", "tone": "danger"}
    ]
}))?;
platform::unpublish(&cx, "status/1", "talks/a.pptx")?;   // or publish null
```

| Field | Rule |
|---|---|
| key | a plain workspace file path that one of the plugin's `[[actions]]` or `[[files]]` patterns matches (so the status always has the plugin's action or view beside it in the file's bar); anything else is refused |
| `text` | required, 1 to 120 characters, plain text |
| `tone` | `info` (default), `ok`, `warn` or `busy` |
| `detail` | optional, at most 400 characters, plain text with line breaks allowed; the tooltip and what a click on the line shows |
| `actions` | optional, at most 3 buttons: `id` matching `^[a-z0-9][a-z0-9_-]{0,31}$` and not repeated, `label` 1 to 24 characters, `tone` optional (`primary` or `danger`) |
| text rules | plain text only: control characters (a line break excepted in `detail`) and direction-override characters are refused, so a label cannot pose as another |
| size and unknown keys | at most 8 KiB; a key the host does not know is dropped, not refused, so a plugin written for a later host still shows its line |
| removal | `null` (or `unpublish`) removes it |

Counts in characters, not bytes. A plugin has at most one status per file;
publishing again replaces it.

A click arrives as a call to your `on_action`, with an empty view name, the
button's `id` as the action and a payload `{"file": "<path>", "status":
true}`; it is answered like a file action (`Ok(Some(json!({"message": "…",
"open": {…}})))`, the same `message` and `open` forms). The host runs it only
while the status shows that button now: a chip drawn before the plugin
withdrew the button cannot run what it no longer offers. A `danger` button
asks the person to confirm first. The UI route is `POST
/api/v1/workspaces/{id}/plugins/{pid}/status-actions/{action}` with body
`{"file": "<path>"}`; the chip shows above the file's viewer, including
files the core viewer draws, and updates when you publish (no polling).

#### What the host does not protect against

State this plainly to the person when it matters; the host does not refuse
these.

- **What a write may add, and what it may not (0.6 hosts).** A write may change any text, picture, layout or slide, add web links (http and https), mail links (`mailto:`) and links between slides, repeat what the file already does (a duplicated slide keeps its links, actions and embedded objects), and give a chart its own macro-free data workbook. It cannot add macros, other embedded (OLE) objects or controls, links to files, other presentations or other programs, a web or mail address used as a picture, media or data source (a web or mail link is allowed only where a click or hover refers to it), run-program or macro actions, or DDE fields; what the file already had may stay, and Office still asks before using it. The host reads the parts a write changes as parsed and decoded XML (UTF-8 and UTF-16, entity-decoded attribute values, local names whatever the prefix, both branches of `mc:AlternateContent`) and refuses a write that holds something the starting package holds nowhere: `deck.pptx: the write adds active content Office could run or open: …`. A new part it cannot read as XML 1.0 in those encodings is refused too. What to plan for:
  - **A repeat is not an addition.** The same relationship (type, target and target mode), the same action with the same target, or an embedded object with the same bytes (under any part name) as one the starting package already has is written; a new target, a changed action or one changed byte is refused. So `duplicate`-style edits work on slides that carry a person's links and objects.
  - **A chart's data workbook** is the one embedded package a write may add: the relationship must come from a part the package's content types call a chart, the chart's `c:externalData` must refer to it, and the workbook is judged by its own content, not its name: a zip whose content types name the plain spreadsheet main part, with no macro project (a `vbaProject` part or a macro-enabled or binary type: an `.xlsm` renamed `.xlsx` is refused), no macro or dialog sheets, no external links, no DDE or OLE links, no embedded objects or controls, no data connections or query tables, no formulas that reach out (`WEBSERVICE`, `RTD`, `FILTERXML`, `IMAGE`, a `HYPERLINK` to anything but a web address), no macro assigned to a drawing, no web publishing, at most 16 MiB stored, 1,024 entries and 64 MiB inflated, and at most 64 workbooks a write. The refusal says which: "the workbook embedded for chart ppt/charts/chart1.xml holds a macro project".
  - **A mail link** is added exactly where a web link is: an external `hyperlink` relationship that a click or hover refers to. A mail link is `mailto:` (any case), one or more plain `name@host.domain` addresses (letters, digits and `. _ + -`, comma-separated, at most 32 a list), then at most a `subject`, `cc`, `bcc` and `body`, each once, percent-encoded, at most 1,024 bytes in all, with nothing before or after it but the spaces XML allows around an attribute value. Refused: `attach` and every other field (mail programs have attached the file such a field names), a line break or control character in any field however it is encoded (so a body is one line), a quote mark (`'`, `"`, `` ` ``), `&`, `<`, `>`, `\`, `|`, `$` or an invisible formatting character (bidi, zero-width) in a subject or body once decoded (a mail handler that passed a body to a program was tricked with them: CVE-2020-27748; a typographic apostrophe ’ is fine), a fragment, a space or non-ASCII character that is not percent-encoded, a quoted or non-ASCII address, and a link with no address. One that is refused reads `a link to mailto:… (hyperlink relationship in …; a mail link may hold plain addresses and one subject, cc, bcc and body of one line, nothing else)`.
  - A template in your output folder has no baseline, so anything active in it counts as added, while the same template in the workspace as `source` is the baseline for a write made from it ("can't add" means beyond what the file a write starts from already had). A part with more than 4,096 distinct links, actions or embedded objects is too many to check and is refused. Name each part once: two names Office reads as one (percent-encoded or differing in case), a content-types part naming one part twice, or two relationships sharing an Id are refused, in the file you start from and in the one you make.
- **Still not caught.** Kinds the host does not model (Office add-ins, types Office adds later), changes inside active content the file already had (a kept object's verb, the inside of an embedded package that is not replaced), non-XML parts (a picture or font crafted for a parser), and where an allowed web link points. This refuses the known ways to add active content; it does not prove a deck is inert.
- **A plugin that may only write learns a little about files it cannot
  read:** a covered file's sha256 from `changed`, and part names from
  refusals.
- **A process killed mid-write leaves its temporary file** (a dot-name
  beside the target); the target itself is never partial.
- **A write stuck on a stalled network mount holds the one writer.** Every
  other package write then answers "another package write is still
  running" after 30 s, until the mount answers; if it does, the late checks
  still run before the rename.
- **The remaining race** and the **holds' limits** are stated above
  ([the guarantee](#the-guarantee-and-where-it-ends),
  [what a hold does not see](#holds-a-file-a-person-has-open)).

#### An example

An editing tool built from the real SDK names: change the text of one part,
once through a stale read, and wait for PowerPoint when the deck is open.

```rust
use chimaera_plugin_api::serde_json::{json, Value};
use chimaera_plugin_api::{
    platform, Context, Event, HoldBy, PackageEdit, Plugin, ToolDef, ToolResult, WriteOutcome,
};

struct Editor;

fn by(who: HoldBy) -> &'static str {
    match who {
        HoldBy::Office => "open in an office app on this computer",
        HoldBy::App => "open in PowerPoint on the person's own computer",
    }
}

/// Replace `from` with `to` in `part` of `path`, against the hash just read.
fn retext(cx: &Context, path: &str, part: &str, from: &str, to: &str) -> Result<String, String> {
    for attempt in 0..2 {
        let view = platform::package_read(cx, path, &[part], 0, 4 << 20)?;
        let Some(data) = view.data.first().filter(|d| !d.truncated) else {
            return Err(format!("{part} is too large to edit here"));
        };
        let xml = String::from_utf8_lossy(&data.bytes).replace(from, to);
        let edit = PackageEdit::new()
            .replace(part, xml.into_bytes())
            .note(format!("Changed {from:?} to {to:?} in {part}"));
        match platform::package_write(cx, path, None, Some(&view.sha256), &edit)? {
            WriteOutcome::Written(_) => return Ok(format!("changed {part}")),
            WriteOutcome::Changed(_) if attempt == 0 => continue, // read again, once
            WriteOutcome::Changed(_) => {
                return Err("the file keeps changing; nothing was written".into())
            }
            WriteOutcome::Held(who) => {
                // Ask to hear when it closes (needs `hold-ended` in [provides] events).
                platform::watch_hold(cx, path)?;
                return Err(format!("{path} is {}; try again when it closes", by(who)));
            }
        }
    }
    unreachable!()
}

impl Plugin for Editor {
    fn tools() -> Vec<ToolDef> {
        vec![ToolDef::new("retext", "Replace text in a deck part.", json!({"type": "object"}))]
    }

    fn call_tool(cx: Context, _name: &str, args: Value) -> ToolResult {
        let get = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default();
        match retext(&cx, get("path"), get("part"), get("from"), get("to")) {
            Ok(done) => ToolResult::text(done),
            Err(why) => ToolResult::error(why),
        }
    }

    fn on_event(_cx: Context, event: Event) -> Option<String> {
        if let Event::HoldEnded(path) = event {
            // The deck was closed: re-read it and apply what was queued.
            let _ = path;
        }
        None
    }
}

chimaera_plugin_api::export!(Editor);
```

The manifest for it is the one at the top of this section with
`mcp_tools = ["retext"]` under `[provides]`. For a complete tool per call
(`pkg_read`, `pkg_write`, `pkg_held`, `pkg_status`, `pkg_log`), read
[`plugins/test-package/src/lib.rs`](../../plugins/test-package/src/lib.rs).

### Data packs: files your plugin only reads (API 0.6)

Some data is too large for a component (16 MiB) and too static to compute: icon sets, templates, reference tables. A data pack is an archive the host downloads once, on the person's click, checks against the sha256 in your manifest, and keeps in your plugin's own folder. Your component reads it through one bounded import. Nothing in a pack is ever run.

```toml
api = "0.6"

[[tools]]
id = "icons"
name = "Icon packs"
kind = "data"               # a data tool: no programs, no artifacts, no setup, no version of its own
home = "https://github.com/you/your-packs"

[[tools.packs]]             # one or more; each its own click, its own line on the card
id = "lucide"
name = "Lucide"
version = "1.83.0"
platform = "any"            # the only platform a pack has
url = "https://github.com/you/your-packs/releases/download/lucide-1.83.0/lucide.zip"   # https, a fixed release
sha256 = "…"                # required; checked while it streams
size = 786022               # bytes of the archive, ≤ 512 MiB; say the real size, the card shows it
unpack = "zip"              # tar | tar.gz | tar.xz | zip
```

- **Limits.** At most 16 packs per plugin (across its data tools; a data tool counts as one of the 8 tools). Unpacked, a pack is at most 512 MiB, 65,536 entries and 16 MiB per file, and a path in it has at most 32 names (31 folders and the file). The unpacker refuses every link (symbolic and hard) and anything but plain files and folders, strips execute bits, and leaves nothing behind when it refuses.
- **Reading.** `platform::tool_read(cx, "icons", "lucide", "svg/home.svg", offset, cap)` answers at most 8 MiB a call (`tool_read_all(cx, tool, pack, path, max)` loops for you); `platform::pack_installed(cx, tool, pack)` says whether the installed copy is the one this release names. Paths are plain and relative inside that one pack: `..`, absolute paths, empty components and names starting with a dot are refused, and no link is followed at any component. 600 reads a minute per plugin and workspace, two at a time daemon-wide. Put an index file in the pack (the host offers no listing).
- **`tool_state(cx, "icons")`** for a data tool: `{tool, declared, kind: "data", name, home, packs: [{pack, name, version, installing, progress, installed: {version, bytes, installed_ms} | null, current, download: {host, size}}]}`. `current` is false when the installed copy is not the one this release names (its sha256 differs): reads are refused until the person installs it again.
- **Installing.** Only the person installs: the card's **Tools** section has a row per pack (Install, Update, Remove), and your screen can offer it with the built-in action `install-tool {tool, pack}`. A plugin cannot fetch a pack itself and never chooses the URL at run time.
- **Updating and removing.** A pack's folder holds one version. When the person installs the copy a new release names, the host downloads, checks and unpacks it first, makes it current, and only then removes the old version; a failed download, a checksum that does not match or an archive it refuses leaves the old version installed (though `pack_installed` is false and reads are refused once your release names another copy, as above). **Remove** takes the pack away in one step, every version of it, and deletes its files after. A read never sees a pack half changed: a `tool_read` that is under way finishes from the version it started in, and the old folder is removed after it; a read that arrives while the host is switching versions or removing the pack waits, and if that takes more than 5 s it fails with "… is being updated or removed; try again shortly", which you can show or retry. Read a pack's index again after `pack_installed` turns true: offsets and names from the old version say nothing about the new one.
- **Trust.** Each pack is one capability: `Downloads the Lucide data pack 1.83.0 (about 1 MB from github.com) when you ask, into its own folder; it is only read, never run`. Its sha256 is part of it, so every pack update is a plugin release that asks the user again, by design: fetched content never changes without someone being asked. A data download makes a plugin privileged, like any download (the maintainers may relax this later; `capabilities.rs` lists what would have to hold).
- **What a pack is not.** It is never a program (no `bin`, no setup, never on a job's PATH), never served to a page (no ticket or route reaches its folder; pass bytes to your own page yourself if it needs them), and never shared between plugins.

`plugins/test-privileged` is the worked example (a data tool beside a program tool, `pack_read` and `pack_state`); `crates/chimaera-server/src/tests/plugin_jobs.rs` reads its pack through the component, and `tests/plugin_packs.rs` holds every refusal.

### Testing a 0.2 plugin

`plugins/test-platform` uses every node, import and event once; the daemon's
`tests/plugin_platform.rs` drives it through the routes (render, actions, file
actions, query, settings, output, surfaces, file events, a restart).
`plugins/test-web` covers web views (`tests/plugin_web.rs`: the manifest
and Can list, the bundle, a page's grant and CSP, `url` by Range, `save`,
the refusals, and an agent's page importing its library).
`plugins/test-package` covers 0.5 (`tests/plugin_package.rs`,
`plugin_status.rs`, `plugin_holds.rs`: every package-read and package-write
outcome and refusal, holds and `hold-ended`, the `status/1` chip and its
buttons, the activity entry; `plugins/test-api-0.4` is a frozen 0.4
component that runs beside it).
`plugins/test-privileged` does the same for programs and tools
(`tests/plugin_jobs.rs`: a job and its event, the limits, the queue, a tool
served by a local fake host, a wrong checksum, a waiting agent tool). Copy
their shape: pure logic in functions that take data, the host calls in the
daemon's tests.

## Worked examples and acceptance checks

Choose the smallest example that covers the capability you are adding.
Fixtures are host-test inputs, with intentionally hostile tools for checking
limits; use their API shape rather than publishing a fixture unchanged.

| Task | Concrete reference | What to verify live |
|---|---|---|
| Add a tab, dashboard panel, status chip or card section | [Platform manifest](../../plugins/test-platform/plugin.toml) and [implementation](../../plugins/test-platform/src/lib.rs) | Open each declared slot, trigger an action, resize narrow/wide, check light/dark and keyboard navigation |
| Claim a file kind and add file actions | The platform fixture's `doc` view and `count-words` action | Open a matching file, use Text/Open with, save it, change it from an agent or shell and observe the declared events |
| Publish diagnostics, output or references | The platform fixture's `publish` action; [surface validation](../../crates/chimaera-server/src/plugins/surfaces.rs) | Check editor marks and links, replace/remove a surface, switch off and confirm stale entries disappear |
| Keep durable settings/state | The platform fixture's `keep` action and settings; [data/settings host](../../crates/chimaera-server/src/plugins/pdata.rs) | Reset defaults, switch off/on and restart the isolated daemon; migrate values written by the previous plugin version |
| Change an Office document: read parts, write them back, wait for PowerPoint to close | [Package manifest](../../plugins/test-package/plugin.toml), [implementation](../../plugins/test-package/src/lib.rs) and [package tests](../../crates/chimaera-server/src/tests/plugin_package.rs) | A stale `expect` answers `changed`; a deck open in PowerPoint answers `held`, then `hold-ended` arrives after closing it; the file shows as changed in git and an open viewer reloads; the Activity dialog says what was written; the status chip's button runs your `on_action` |
| Run a program, download a tool or answer a long agent call | [Privileged manifest](../../plugins/test-privileged/plugin.toml), [implementation](../../plugins/test-privileged/src/lib.rs) and [job tests](../../crates/chimaera-server/src/tests/plugin_jobs.rs) | Missing program/tool, explicit install, progress, success/error, timeout/cancel and switching off during a job; check `tool_resume` and the delayed response |
| Read project Knowledge | [Mycelium repository](https://github.com/martinappberg/chimaera-plugin-mycelium), [Knowledge tests](../../crates/chimaera-server/src/tests/knowledge.rs) | Detection, empty/malformed input, duplicate ids and links, changed snapshot, provider update and switch-off |
| Build documents into a preview | [LaTeX repository](https://github.com/martinappberg/chimaera-plugin-latex), [Typst repository](https://github.com/martinappberg/chimaera-plugin-typst) | Source/PDF view, errors, output links, host-program selection and downloaded-tool selection on every claimed platform |

For a change to the host itself, build the fixtures with
`bash scripts/build-plugins.sh`, then run `just check` and the relevant UI
checks. For a plugin-only change, use that repository's native checks and
WASM build, followed by a real isolated-daemon flow. A docs-only edit needs
the doc-link check; it does not require starting a daemon. The
[verify-app workflow](../../.claude/skills/verify-app/SKILL.md) describes
runtime evidence to record when behavior changes.

### When the local build does not appear

| Symptom | Check next |
|---|---|
| Installed on the wrong daemon, or no daemon found | Run the CLI on the daemon host with the preview's `CHIMAERA_HOME`; compare `plugin list` with that preview's Extensions cards |
| Card says on but not active | Check `detect.any`, workspace root, symlink refusal, daemon/API gates, agent requirements and `hold`/`fault`; the workspace switch alone is not activation |
| Import refused after moving from 0.1 to 0.2 | Declare `[access]` explicitly; 0.2 defaults each omitted access to none |
| Component will not load | Confirm `wasm32-wasip2`, SDK WIT version and manifest `api`; copy the renamed component, not a native library or `wasm32-unknown-unknown` module |
| No agent tools offered | Make `provides.mcp_tools` match `tools()` exactly, use unique names prefixed for your plugin, check object schemas, then request a new `tools/list` or start a fresh session |
| Screen rejected, action does nothing | Read the reported JSON-path problems, return a `ui/1` tree, match the declared view/action, and respect built-in action payloads; use `invalidate` when updating another open view |
| Native unit tests abort | A test reached a `host::*` or `platform::*` import; move the logic behind pure inputs or a test adapter |
| Reinstall fails verification | Regenerate or remove a local staging `SHA256SUMS` after changing either file; published checksums must match both assets |
| New version asks for trust | Inspect `plugin caps`: capability growth and privileged updates can require approval even for an existing first-party repository |

## Author checklist

- The extension seam and repository are correct; domain behavior stays in the
  plugin, and a host change is generic, versioned and tested.
- `Cargo.toml`, `plugin.toml`, release tag and compiled WIT agree. The SDK is
  pinned for release builds; a new plugin targets API 0.2 and declares access.
- `[adds]`, descriptions and setup prompts describe actual user/agent
  behavior. Tools have plugin-specific names, object schemas, useful errors
  and matching manifest/export lists.
- Native tests cover pure logic and failure cases without host imports. The
  WASM build succeeds; real host calls and UI behavior have live evidence.
- Activation and call gates work while on/off and across workspaces. Check
  detection, absent/malformed inputs, relevant caps and fault recovery.
- Views use semantic nodes and core viewers; verify narrow/wide, light/dark,
  labels, focus and an understandable empty/error state. Events, watches,
  invalidation and published surfaces are used for updates.
- A plugin that changes documents declares the narrowest `[access] writes`
  pattern (only `pptx`, `ppsx` and `potx` can be written; a Word or Excel
  pattern is refused, and a plugin that publishes `status/1` declares
  `api = "0.5"`), passes the hash it read as `expect` on every write, and handles all
  three outcomes: `changed` (read again, re-apply, retry once, say what no
  longer fits) and `held` (queue and `watch-hold`, or tell the person). It
  never uses `over_hold` unless the person asked for it.
- Programs/downloads are declared and disclosed. Test missing dependencies,
  job limits/cancellation and each claimed platform. Keep reproducible URLs,
  checksums and tool setup; a native job is privileged.
- Updates accept old state and settings, and rollback is usable. Capability
  changes are intentional and checked with `chimaera plugin caps`.
- A release carries `plugin.wasm`, `plugin.toml` and `SHA256SUMS`, with a
  matching `[release] github`. Curated first-party inclusion additionally
  requires the lock review and tests in [plugins/AGENTS.md](../../plugins/AGENTS.md).
- The plugin repository's README/agent instructions explain build, local
  install, supported hosts and usage. Update this guide for an API change,
  the relevant maps for host wiring, and the feature catalog for shipped
  user-facing behavior. Report what was verified and what still needs a host,
  credential or platform you could not exercise.
