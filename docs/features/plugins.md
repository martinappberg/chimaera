# Plugins & skills

One **Extensions** tab, in three segments — **Plugins** · **Connections** · **Skills** — for two kinds
of add-on, different in who runs them: **workbench plugins** run in Chimaera (each a WebAssembly
component the daemon runs in a sandbox, installed per host, opt-in per workspace, saying in words
what it adds) and **agent plugins** run inside claude / codex (read from the agents themselves,
installed only through their own plugin managers). Beside them: the **Skills** segment (every
skill each agent can use here) and in-app **codex hook trust**. Agents talking to each other is
built in now, no plugin: Agent communication (Settings → Agents). Design: the WASM host, versions
and updates in [docs/design/plugin-system-plan.md](../design/plugin-system-plan.md); trust — what a plugin can
do and who approved it — in [docs/design/plugin-platform-plan.md](../design/plugin-platform-plan.md) §1–§2
(its phase P6, [below](#trust-what-a-plugin-can-do-and-who-approved-it)); the seam and the tab in
[docs/design/timeline-knowledge-plugins-plan.md](../design/timeline-knowledge-plugins-plan.md) §6–§7. Writing a
plugin: [docs/agent-guides/plugins.md](../agent-guides/plugins.md).

**Where it lives (shared):** daemon `crates/chimaera-server/src/plugins/` — `mod.rs` (the
manifest, the embedded lock, the catalog and its gates, detect, the workspace routes),
`runtime.rs` (the wasmtime host), `hostfns.rs` (every host function, bounded), `tools.rs` (plugin
MCP tools through the runtime), `installed.rs` (the installed directory; install, update,
rollback, remove), `releases.rs` (the release checker), `capabilities.rs` (what a manifest can
do: `[access]`, the atoms, the digest, the tier, the Can list), `trust.rs` (standing, trust
records, admission, the admin policy, holds), `revoke.rs` (the kill switch), `activity.rs` (the
activity log), `retired.rs` (plugins whose job moved into Chimaera,
[below](#agent-notes)) — plus `agent_probe.rs` and `comms.rs` (the post window plugins' Timeline appends share);
the interface `crates/chimaera-plugin-api` (the WIT world and its Rust bindings,
[map](../../crates/chimaera-plugin-api/AGENTS.md)); the first-party plugins in their own
repositories, [chimaera-plugin-mycelium](https://github.com/martinappberg/chimaera-plugin-mycelium), [chimaera-plugin-latex](https://github.com/martinappberg/chimaera-plugin-latex), [chimaera-plugin-typst](https://github.com/martinappberg/chimaera-plugin-typst) and [chimaera-plugin-pptx](https://github.com/martinappberg/chimaera-plugin-pptx), whose releases
`plugins/plugins.lock` pins — the lock is all the daemon carries of them
([map](../../plugins/AGENTS.md)); the CLI `crates/chimaera/src/plugin.rs`; UI
`web-ui/src/lib/plugins/` ([map](../../web-ui/src/lib/plugins/AGENTS.md)) — the `plugins`
singleton tab (`{v:"plugins"}` in `web-ui/src/lib/layout/layout.ts`; the user sees
**Extensions**, while ids, the wire, the store and the file names stay "plugins") and the attach
sheet, hosted once in `web-ui/src/App.svelte`. Wire (all under `/api/v1`, bearer-authed):
`GET /plugins` (the catalog) · `GET /workspaces/{id}/plugins` (the same entries plus `on` /
`detected` / `active` + `requires` / `recommends`) · `PUT /workspaces/{id}/plugins/{pid} {on}` ·
`POST /plugins/install {github, version?}` or `{path}` · `POST /plugins/{pid}/install` ·
`POST /plugins/{pid}/update` · `POST /plugins/{pid}/rollback` · `POST /plugins/{pid}/check` ·
`DELETE /plugins/{pid}` · `GET /plugins/{pid}/details` · `POST /plugins/preview {github}` ·
`POST /plugins/{pid}/trust {caps}` or `{allow_block: true}` · `DELETE /plugins/{pid}/trust` ·
`POST /plugins/{pid}/skip {version}` · `GET /plugins/{pid}/activity` ·
`POST /workspaces/{id}/plugins/{pid}/install {agent, agent_plugin_id?, update?, background?}` ·
`DELETE /agent-plugin-installs/{agent}/{job}` · `POST /agent-plugin-installs/{agent}/{job}/ack` ·
`POST …/{pid}/setup {agent}` · `POST …/{pid}/trust-hooks {hooks:[{key,hash}]}` ·
`GET /workspaces/{id}/agent-plugins?refresh=&partial=&have=` · `GET /workspaces/{id}/skills?refresh=&partial=&have=` ·
`POST /workspaces/{id}/timeline/{seq}/deliver`; plugin tools ride the per-session MCP endpoint
([linked-terminals.md](linked-terminals.md#the-mcp-server)); a plugin's `emit` reaches
`/ws/events` as a `{"type":"plugin","plugin":…,"workspace":…}` frame, sent only to windows
showing that workspace (no UI reads one yet).
The additive `{"type":"agent_plugins","epoch":…}` frame invalidates agent reports after
installation or hook trust and on reconnect; it carries no plugin payload.

**How the agents' lists load** (Agent plugins, Connections, Skills). What the daemon already
knows shows at once for up to six hours. Lists older than a minute refresh in the
background — one probe per agent and workspace however many windows ask — so the page fills
instantly and updates quietly; the refresh icon turns while a newer answer is coming. On a
cold start each agent shows the moment its own answer lands, with a quiet "asking claude…"
line in its place until then (the client's `partial=true` chain, `plugins/probeFollow.ts`;
each section carries `seq`, `pending` or `refreshing`). The refresh icon asks every agent
again and keeps the old lists on screen meanwhile; an install or hook trust drops the old
answers instead. Each agent's commands run in one captured copy of the login shell and the
Environment prelude rather than a login shell per command (on Windows: the daemon's own
environment with what the PowerShell prelude set,
[environment](environment.md#windows-powershell-preludes)), and on a host that isn't a cluster
login node up to three agents are asked side by side
([reference](../../crates/chimaera-server/REFERENCE.md#agent_probers)).

## Connections

- **What & when.** The second segment lists configured MCP servers and installed hosted
  connectors for Claude Code, Codex, Antigravity, Grok Build and Cursor CLI in the current workspace on this host.
  Plugins remains the default. Agent account login is outside this flow.
- **How it's used.** Open Extensions → Connections. Each agent (name · version · count) lists
  one line per connection: a status dot (green connected, amber waiting on you, red failed,
  hollow listed/disabled/available — the word in its tooltip), the name, its source when the
  name doesn't already say it ("ChatGPT", not "MCP server"), the status in words only when it
  needs you (sign-in, approval, failed, disabled), and one action. Rows waiting on you come
  first, then connected, then listed, then disabled. Codex's merely available ChatGPT apps
  sit behind one closed "N more available" row. The refresh icon top right asks again,
  keeping the shown rows until each agent's new answer lands; an agent not yet answered
  reads "asking claude…". **Sign in** opens a dialog with a browser authorization link, progress,
  cancel and retry. Hosted Claude connectors offer **Set up**, with a dialog linking to
  Claude's connector settings and a **Check connection** action after setup in the browser;
  local MCP sign-ins accept the full callback URL from the browser when needed. The agent
  still owns OAuth and credential storage. Hosted authorization is managed by the vendor,
  not stored by chimaera on this host. Hosted connectors also offer **Manage ↗** when
  no setup is needed (shown on the row's hover or focus).
- **Where it lives.** UI `plugins/ConnectionsView.svelte` and `plugins/connections.ts`;
  daemon `agent_probe/connections.rs`. Bearer-authenticated routes:
  `GET /workspaces/{id}/connections?refresh=true&partial=true&have=…` and
  `POST /workspaces/{id}/connections/login {agent,name}`; job status/cancel at
  `GET/DELETE …/login/{attempt}`, callback input at `POST …/{attempt}/callback {url}`,
  and hosted verification at `POST …/{attempt}/check`. Auth jobs live in
  `agent_probe/connections/auth.rs`; the UI is `plugins/ConnectionDialog.svelte`.
- **Key behaviors.** Claude's `mcp list` reports connection health. Codex's `mcp list --json`
  reports configuration and credential status; **Configured** and **Signed in** do not
  promise a live connection. Its `app/installed` snapshot reports effective availability
  of ChatGPT apps; policy restrictions are not treated as expired authentication. Missing
  or unsupported reports show an explicit error. No agent turn is started to list services.
  Claude's statuses are read by the phrase after the glyph, whatever reason follows it:
  "Failed to connect — …", "Connection error" and "Connected · tools fetch failed" are failed,
  "Disabled for this project" disabled, "Pending approval" waits on approval in the agent.
  Probes use the host + workspace Environment, share the daemon's single-flight gate,
  cache for 60 seconds, cap output and rows, and time out: each agent's budget starts once it
  holds the gate, and the list answers within 50 seconds with what is in — an agent still
  answering says so, and its answer shows on the next check. Endpoints, environment values,
  credentials, and raw CLI errors never enter the report. Sign-in revalidates the selected
  server and passes names as literal arguments. Its child process is cancelled on close,
  timeout or daemon shutdown. Claude's terminal requirements use an internal PTY (a ConPTY on
  Windows, `chimaera_pty::PtyProcess`) without a terminal pane or saved output; Codex accepts
  piped input.
  Auth URLs exist only in memory during a bounded job; callback
  input is never persisted or echoed in status. A fresh agent report must confirm completion before
  the dialog says Connected. Existing sessions may need reconnection or reopening.
  Claude's hosted "needs authentication" can also cover configuration errors or a connector
  that hasn't been activated. The UI says **Setup needed in Claude** and opens its settings,
  avoiding a forced OAuth flow for public connectors. Browser errors are only visible in
  the vendor's page; the dialog explains where to review them and retains a settings action
  after expiry or failure.
  This first pass does not add/remove server configurations or implement a connector catalog.

## Workbench plugins

- **What & when.** Opt-in capabilities that change what the UI or the agents get, off by
  default. The first-party ones are WASM plugins in their own repositories at the releases
  `plugins/plugins.lock` pins: **Mycelium** (fills Knowledge and the dashboard's To do rows and Open asks; adds
  `knowledge_search` · `knowledge_get` for every agent here), **LaTeX** and **Typst**
  ([below](#programs-and-tools-the-privileged-tier)), and **PowerPoint** (`render_slides` shows
  agents their slides, `deck_read` gives every slide and shape a stable id with its animation
  timeline and Morph pairs and says what changed in the file since the agent last looked,
  `render_slides` with `builds` shows a slide as it stands after each click,
  `check_deck` finds layout and animation problems, `deck_edit` changes a deck in place
  (slides, text and its formatting, pictures and SVG, icons and drawings as native shapes,
  tables, web and mail links, animation timelines, transitions and Morph) and never over a
  version of the file it has not seen, queueing while PowerPoint has
  the deck open, `deck_icons` searches the icon packs a person chose to download, and plain
  themes or the user's own),
  **Chromium** (a headless `chrome-headless-shell` for the
  [agent browser](agent-browser.md#engines-and-how-one-is-chosen) on a host with none, downloaded
  only from its Tools' Install), **Manimble** (a Manimble deck's slides beside its code in the
  [slide viewer for plugin decks](#plugin-screens-files-and-settings-the-02-platform), and `manimble_slides`
  shows agents the slides they write), and **GenomeSpy** (a `*.genomespy.json` opens as a live
  genome view and BAM, BigWig, BigBed, VCF, GFF3 and FASTA files as generated ones, drawn by its
  own [web view](web-views.md); `genomespy_inspect` reads a data file's header: its build,
  chromosome naming, samples and indexes; `genomespy_check` finds what would break a view, by
  line; `genomespy_where` says where the person is looking; `genomespy_guide` teaches the
  grammar). The daemon carries none of them: each is
  listed as *available* until the user installs it on this host
  ([below](#versions-installs--updates)).
- **How it's used.** Open Extensions from the rail's **Extensions** row or quick-open
  ("Extensions"; "plugins" and "skills" find it too). Its header stays put across segments —
  "Extensions" and a chip naming the host ("Extensions and connections on this host") on the left, the
  segments in the far corner (under the title when the tab is narrow) — and each segment
  scrolls on its own below it, keeping its place when you switch away and back. The **Plugins**
  segment lists the plugins under quiet category labels (**Writing**, **Presentations**,
  **Data**, **Biology**, **Knowledge**, **Agent tools**, then **Other**; empty groups left out,
  Chimaera's own first within a group), one compact card each: a two-letter tile · the name (a
  link to its `homepage`, opened in the system browser) · the summary (two
  lines at most) · on the right **Install** for a plugin not on this host, else the switch for
  *on in this workspace* (no words beside it) · and a quiet **…** menu (click or keyboard):
  Check for updates, Use previous version (x), Set up…, Open on GitHub, Activity…, Withdraw
  trust…, Remove…. Only a plugin outside the curated list is marked, "not verified" (and "runs
  programs" when it does); a curated one says "verified by Chimaera" once, in its details. A click anywhere on a card's top (or Enter / Space on its chevron) opens its
  details, in this order: the author's `description` (three lines, "more"); **For you** and
  **For agents** (its `[adds]`); **Permissions** (what it can do — closed for a curated plugin,
  open for any other); the **Agent-side plugin** (below); an installed plugin's views, Tools and
  Settings; and one quiet line — version · verified by Chimaera · repository · download size. A plugin not installed
  yet reads all of that from its release before anything is installed
  ([below](#versions-installs--updates)). What needs you shows with the card folded: an update,
  a fault, a hold, a refusal, and "2 setup steps left · Continue" while setup is genuinely
  unfinished (warn when a needed agent plugin is missing). A finished install or update
  says nothing — the card changing is the answer — and **Install** from a workspace also
  switches the plugin on there, the switch's own way, unless it needs its setup, your trust, or
  is held or faulted. Then, when anything is left to set up, the card opens **Set up <Name>** in
  place: only the steps that apply, a row each — **Tools** (its downloads, Install, ticked when
  there), **Agent skills** (the author's first sentence, "optional" or "needed", a row per agent
  installed here: "added" or **Add**, the agent's own install, run in the background with "Adding…" on the button), hooks to
  **Review**, and **Set up this workspace** — closed with **Done**, or **Later** while something
  needed is left. Closed, it never opens by itself again; "…" → **Set up…** and **Continue**
  bring it back. The folded line counts a needed agent plugin no agent here has, hooks waiting
  for trust and the workspace setup of a plugin that is on here — and, until the panel was
  first closed, every open step; optional things alone never make a line (the details keep
  their actions). Nothing installs into an agent without your click. Under the list, **Add from GitHub…** reveals an `owner/repo` field whose
  **Look up** shows the release as a card with its own **Install**. Then **Agent plugins**: what
  each agent CLI reports (below). Mycelium's **attach sheet** ("Use Mycelium for Knowledge", reached from
  the card's menu, Knowledge's card and the Mastermind panel's quiet line) runs three
  live-checked steps: 1 install for your agents (in the background: `<agent> plugin
  marketplace add arjunrajlaboratory/mycelium`, then `claude plugin install
  mycelium@mycelium` or `codex plugin add mycelium@mycelium`) · 2 trust codex's hooks (see
  below) · 3 set up this workspace (the plugin's own prompt, "Set up Mycelium in this
  repository.", sent to a new chat session of the agent the user picks — their click, their
  billing). Completing also switches the plugin on here.
- **Where it lives.** `plugins/mod.rs` (`Manifest`, the lock — `Locked` / `lock_entries` —,
  `Catalog` / `resolve` / `gate`, `listing`, `active`, `spawn_allow`, `manifest_json` /
  `available_json`, `workspace_plugins`, `put_workspace_plugin`, `install_requirement`,
  `setup_workspace`), `plugins/tools.rs` (`owner` / `offered` / `call`), the switch on
  `Workspace.plugins_on` (`workspaces.rs`). UI `store.ts`, `PluginsView.svelte`,
  `InstalledView.svelte` (the list, the repository form, the agent plugins), `PluginCard.svelte`
  (one card), `installCopy.ts` (the card's words), `requirementsModel.ts` (the agent-side box),
  `nextSteps.ts` + `setupPanel.ts` (the setup panel and the folded line), `agentInstall.ts` (every agent install click),
  `AttachSheet.svelte`. Tests:
  `crates/chimaera-server/src/tests/plugins.rs`.
- **Key behaviors.**
  - Release manifests must name the repository they were fetched from in `[release] github`.
    Installing the same id from a different publisher is refused until the existing copy is
    removed. Manifests over 64 KiB are refused before activation.
  - **Active = installed AND switched on here AND the footprint is present AND the plugin
    passes its gates** (`detect.any`, workspace-relative; no path component may be a symlink;
    empty = always present, as for LaTeX). An available plugin is never active: switching
    it on answers 409 "<name> isn't installed — install it first". The switch persists in
    `workspaces.json` by plugin id — durable or refused, since a forgotten toggle would silently
    change what agents see (written off the workspaces lock, taken back if the write fails) —
    so reinstalling a first-party plugin that was on here makes it active again. A third-party
    plugin's switches go when it is removed, and a plugin new to this daemon that isn't
    first-party starts off everywhere: a switch kept under its id never binds another
    publisher's plugin. Switching off is accepted for any id, installed or not. Flipping the
    switch drops the plugin's instance there and clears a fault. Detection is a few
    `stat`s off the reactor, cached 30 s per workspace, re-run on every switch and before any
    answer that decides what an agent sees.
  - **A plugin changes what agents see only where it is active.** With none active, the
    plugin integration adds nothing to MCP `tools/list`, `initialize` instructions, generated
    Claude settings or Codex argv; the baseline respects Chimaera's built-in communication
    settings and tools — pinned by `crates/chimaera-server/src/tests/agent_view.rs`. Where
    active, a plugin's tools join `tools/list`, pass the call gate (elsewhere a call is refused,
    JSON-RPC -32602, "… isn't switched on in this workspace …"), and its instruction paragraph
    joins `initialize`, in catalog (id) order, **before** chimaera's own text: Claude Code
    keeps only the first 4096 characters of a server's instructions and Codex shows little but
    their opening, so a paragraph after chimaera's text never reached an agent. A
    plugin that can't answer (refused, faulted) adds nothing.
  - **The plugins' lead is a budget of their own, shared fairly, and a cut is marked**
    (`plugins/lead.rs`, used by `mcp.rs::initialize_result`). All active plugins' paragraphs
    together lead with at most 2048 bytes; a chat's plan paragraph follows and no longer counts
    against it (sharing one budget left a chat about 1000 bytes for every plugin together, and a
    longer paragraph was moved behind chimaera's text, where Claude never saw it: the PowerPoint
    plugin's guidance reached no Claude chat). The budget is split evenly between the plugins
    that have a paragraph, and what a short one leaves goes to the longer ones. A paragraph over
    its share is cut at a sentence end and says so in place, naming the plugin's guide tool (a
    tool called `guide` or `…_guide`): ` [Cut to fit: call deck_guide for all of PowerPoint's
    guidance.]`; the rest follows chimaera's own text as `PowerPoint, continued: …`. With two or
    more plugins on, one host-written line names them and the tool to start with first (at most
    256 bytes on top), which is what Codex shows of the lead. What a full lead pushes past
    Claude Code's window is the end of chimaera's own text, whose tools each carry their own
    description. `chimaera plugin caps <plugin.toml>` (with the built `plugin.wasm` beside it, or
    `--wasm`) and `chimaera plugin add` / `update` (`GET /plugins/{id}/guidance`) print a
    paragraph's size against this budget, the 160 characters Codex shows, and a warning for
    each thing that keeps an agent from reading it
    ([author's guide](../agent-guides/plugins.md#what-agents-read-of-your-guidance)).
  - **Agents get a plugin's tools while it compiles** (`plugins/offers.rs`, `runtime.rs`). A
    plugin's component compiles on this host the first time it is used after an install or a
    daemon start: seconds on a laptop for a large plugin, longer on a busy shared host, 33 to
    67 s on a debug daemon, while Claude Code gives an MCP server 30 s to connect. A session
    that started meanwhile used to get no chimaera tools at all, silently. Now what each
    installed build offers agents (its tools and its instruction paragraph) is kept beside the
    daemon's data (`<data dir>/plugin-offers/<wasm sha256>.json`, at most 512 KiB, written
    atomically), so after a restart a new session gets the plugin's tools at once while the
    build compiles in the background. A session that starts before a newly installed build has
    answered gets its tools after at most 8 seconds, each described as still starting, and the
    full descriptions from its next session on. A tool called while its plugin is still
    compiling waits for it (up to 40 seconds) and then answers; past that it says the plugin is
    still starting and the agent calls again, which is never counted against the plugin. A
    compile is its own task: a client that stops waiting neither cancels nor restarts it, and
    at most two builds compile at once. If an agent's turn starts while a plugin is still
    compiling for the first time on this host, that plugin's note for the start of a session
    or turn waits at most 5 seconds and is otherwise skipped for that turn. The
    kept answer is checked against the plugin's manifest every time it is read (one that does
    not pass is ignored and the plugin is asked), replaced by the plugin's own answer after
    the first compile if the two differ, dropped if the plugin then cannot answer, swept when
    its build is no longer installed, and never served for a build that is untrusted, blocked
    or replaced by an update; the gate is checked again after every compile, before any of the
    plugin's code runs. Compiled components themselves are not kept on disk yet (wasmtime's
    `deserialize` trusts its input; that needs its own review).
  - **Pre-allowed at spawn:** claude — `mcp__chimaera__<tool>` in the generated settings'
    `permissions.allow` (chat and TUI); codex chat — the driver's `mcp_auto_approve`; codex
    TUI — `-c mcp_servers.chimaera.url=…` + `bearer_token_env_var="CHIMAERA_MCP_KEY"` (the key
    in the PTY env, never argv) + per-tool `approval_mode="approve"` (live: a pre-approved
    tool runs with no prompt, a linked-terminal tool still asks — PROTOCOL.md Pass 35). **A
    Codex TUI gets the chimaera MCP server when agent communication is on (default), a
    workbench plugin with tools is active, or a Mastermind is appointed there**. ACP chats
    receive the same tools but retain their native approval requests.
    Pre-allows are baked at spawn: a claude session or codex chat started before the switch
    sees the tools (tools/list is per call) but its agent asks per call, and a codex TUI
    started without any MCP injection needs a respawn to gain it; switching off gates calls at
    once.
  - **A plugin is a manifest plus a sandboxed component.** The manifest (`plugin.toml`) is TOML
    parsed `deny_unknown_fields`; a test fails a locked release that doesn't say what it adds.
    The behaviour is the plugin's `plugin.wasm`, never daemon code
    ([the host](#the-plugin-host)). Built manifest points: `detect`, `requires.agent_plugins`,
    `recommends.agent_plugins`, `requires.summary` / `recommends.summary` (the author's one
    sentence about the agent-side plugin), `requires.chimaera`, `description` (a few plain
    sentences from the author, shown under the summary), `setup.prompt`, `provides.knowledge`,
    `provides.mcp_tools`, `provides.events`, `[release] github`; `provides.views` parses and
    rides the wire but nothing renders it, and `settings` / `commands` are specified in the plan
    only.
  - **Requires and recommends** name agent-side plugins in
    the same shape, `[requires.agent_plugins.<agent>]` / `[recommends.agent_plugins.<agent>]`
    `{id, marketplace}`, and both feed the agent-plugin install route, the attach sheet's
    step 1 and codex hook trust. On the card each is a small titled box, **Agent-side plugin**
    (**· needed** for a requirement), shown only when an agent that could use it is installed on
    this host (or, for a requirement, to say none is): the author's sentence
    (`requires.summary` / `recommends.summary`, or a plain fallback), a link to the agent
    plugin's page ("mycelium on GitHub", from a marketplace that names `owner/repo`), then one
    line per installed agent with its state in words and at most one action — "claude ·
    installed 0.7.2", "codex · not installed [Install]", "codex · 2 hooks not trusted
    [Review]", "claude · installed, disabled"; "asking claude and codex…" while the agents are
    asked. `requires` is a hard requirement ("It needs claude or codex, and neither is installed
    on this host." when none is). `recommends` helps the
    agents the user runs but is never needed — mycelium's `mycelium@mycelium` is the example:
    the Knowledge reader works with no agent plugin at all. Both ride
    `GET /workspaces/{id}/plugins` as lists of `{agent, id, marketplace, version}`, beside
    `requires_summary` / `recommends_summary`.
  - **An agent-side plugin that fell behind is offered its update, never updated unasked.** When
    the plugin's release names the agent-side plugin's `version` and the agent reports an older
    installed copy (claude's `plugin list`, codex's `plugin/installed`), that agent's line reads
    "claude · installed 0.1.0 · 0.2.1 available [Update]" (the attach sheet: "claude has decks
    0.1.0 (0.2.1 available)"). Update runs the agent's own commands in the background,
    refreshing the plugin's marketplace first (claude: `plugin marketplace update`, then `plugin
    update`; codex: `plugin marketplace upgrade`, then `plugin add`), and only on that click.
    Before this an installed agent-side plugin stayed at the version it was first installed at:
    the card offered Install and nothing after.
  - **Agent-plugin installs are the agent's own CLI, run in the background.** One click on
    Install, Add or Update: the control reads "Adding…" / "Updating…" until the job ends,
    nothing opens, and success shows nothing of its own — the row turns into what the agent
    reports ("installed 0.2.1"); the agent's report, not the exit code, is the truth for
    installed. A failure reads **failed** with **Retry** and **Details**, which shows the reason
    and the output the commands printed (plain text, the last 16 KB); closing Details dismisses
    it everywhere. The daemon (`plugins/agent_install.rs`) runs `plugins/install-agent.sh` with
    the same arguments, login shell and Environment as the terminal path, as a bounded job per
    agent: no terminal, its own process group, output capped and stripped of terminal
    controls, stopped after 5 minutes. On Windows, which has no POSIX shell for that script, the
    job runs the same commands itself, one after another (`<agent> plugin marketplace add` or
    `update`, then `plugin install` or `update`), each started directly with its arguments
    inside the job's Job Object, with the same output cap, deadline and cancel; an install
    there is always this background job, never a terminal. A second click for the same install joins it; another
    install for that agent while one runs is refused (409); different agents run at once. The
    jobs ride the agent-plugins report (`installs`), so a reload or another window mid-install
    shows the row busy; a start, a finish and an acknowledgement advance the `agent_plugins`
    epoch (a finish also clears the probe cache), so windows refetch without polling. A
    finished job stays listed until acknowledged, replaced by the agent's next job, or 30
    minutes old. Ids and marketplace sources are charset-gated, never flag-shaped; 409 when the
    agent binary is missing or the Chimaera plugin is held. The script receives metadata as
    arguments, never shell source. It inherits the host + workspace **Settings → Environment**
    commands so module loads and PATH setup apply, and the git **Settings → Git binary path**
    names goes first on its PATH when it is new enough (≥ 2.15) — a login node's stock
    `/usr/bin/git` 1.8.3 can't do Claude's marketplace clone. A failed Claude marketplace fetch
    explains missing Git or lack of `--shallow-submodules` support; an existing cached
    marketplace can still install. Codex's fetcher is independent of this Git requirement.
    The route still opens the old visible `install <plugin> for <agent>` terminal without
    `background` (an older UI), and for Antigravity and Grok, whose installs are their own
    terminal actions; the UI opens such an answer's session as before, so a UI newer than its
    remote daemon keeps working. There the output stays until **Enter** closes the terminal
    and the probe cache is invalidated when the command finishes. Card and sheet select the
    add-on by its manifest id, so a required and recommended plugin for one agent stay distinct.
    Full marketplace ids take precedence over short names. If a short name could refer
    to different marketplaces in the manifest or report, the row says the marketplace
    is unclear and does not confirm installation or infer hook ownership.
    The setup sheet repeats this warning and blocks completion until resolved;
    setup runs only through an agent with known enabled add-ons and all its requirements.
    Omitting the optional id preserves required-first selection for older clients. The
    sheet resumes the existing install → hook review → workspace setup steps; installation
    alone does not trust hooks or initialize a repository. Newly started agent sessions load
    the installed plugin. Setup is a fresh chat plus one Send (502 if the prompt didn't land —
    the session still exists).
    Chimaera never installs or updates anything on its own.
  - **Current platform.** The initial isolated live proof (2026-09-26, stand-in agent,
    nothing billed) covered the WASM host, the two components then present, versions,
    installs, updates, Use previous and Remove
    ([dated plan status](../design/plugin-system-plan.md#status-2026-09-27)). Plugins now live
    in separate repositories and install from locked releases; the daemon carries no plugin
    bytes. Capability trust, both WIT worlds, plugin screens and file views, query routes,
    switch events, program jobs and tool downloads are implemented (sections below).
    LaTeX, Typst, Chromium and Manimble use the 0.2 platform, GenomeSpy the 0.3 one (web views), and PowerPoint the 0.6 one (data packs, with the package writes that arrived in 0.5; it asks for Chimaera 0.79.0 or later).

## The plugin host

- **What & when.** A workbench plugin is a WebAssembly component (first-party plugins use
  Rust compiled for `wasm32-wasip2`) in one portable `plugin.wasm` (the same file on a Mac, an x86 login node or an ARM box) beside its
  `plugin.toml`, run by the daemon's host through the pinned WIT worlds `chimaera:plugin@0.1.0` and `@0.2.0`.
  Both export `tools`, `instructions`, `call-tool`, `knowledge`, `query` and `on-event`.
  A component reaches nothing but the host's imports. The 0.2 world adds platform imports and screen/action
  exports, including declared program jobs; 0.1 remains supported unchanged. Every plugin, a first-party one included, runs from
  an installed copy under `~/.chimaera/plugins/<id>/<version>/`
  ([below](#versions-installs--updates)); the daemon binary carries no plugin bytes, so a daemon
  with nothing installed has nothing to load.
- **Where it lives.** `plugins/runtime.rs` (engine, instances, deadlines, faults; the entry
  points `offer` / `call_tool` / `knowledge` / `on_event`, `hook`, `session_ended`),
  `plugins/hostfns.rs` (the WIT `host` interface), `crates/chimaera-plugin-api/wit/chimaera.wit`
  (the 0.6 world; `wit-0.1/` … `wit-0.5/` retain the older ones; the daemon binds all six, `runtime::v1` … `v6`). Tests:
  `crates/chimaera-server/src/tests/plugin_host.rs`, against `plugins/test-fixture` (embedded
  only by test builds, from `plugins/dist-test`, never shipped).
- **Key behaviors** (every limit is the host's, so no plugin can forget one):
  - **One engine per process** (wasmtime, Cranelift, epoch interruption), built on first use: a
    daemon whose user never switches a plugin on never builds it. Each build compiles once, off
    the reactor, and stays in memory (the last two per plugin across the 32 most recently used plugin ids, keyed by SHA-256, so a moved
    `current` never runs old code).
  - **One instance per (plugin, workspace)**, created lazily, one call at a time, at most 64
    daemon-wide (the least recently used idle slot goes), dropped after 10 min idle or when the
    switch flips. In-flight and queued calls retain their slot; when every slot is busy, new
    instances are refused until one is free. A reset instance still counts until its call ends.
  - **Guest code never runs on the daemon's async workers:** every call runs on two `plugin-guest`
    threads (`runtime::on_guest_threads`), while what its host functions start stays on the
    daemon's runtime, so a busy plugin can't hold up chat streams; a cancelled call keeps its slot
    until its instance is gone (`in_slot`).
  - **Per-call deadlines:** 5 s (30 s for `knowledge`), enforced on a 100 ms epoch tick, plus an
    outer timeout for a host call stuck on a slow filesystem. **Memory:** 64 MiB of linear
    memory across all memories in an instance, 65,536 table elements across its tables,
    and at most 16 memories, 16 tables and 64 core instances. Each memory reserves 64 MiB
    of virtual address space instead of wasmtime's 4 GiB (login nodes run under `ulimit -v`). **WASI grants nothing:** no files, env, args or network; the guest's
    stderr is kept (4 KiB) only to explain a trap.
  - **A trap costs the instance, never the daemon**; five in a minute mark the plugin *faulted*
    in that workspace (the card says why) until the user switches it off and on. A build the
    host can't run at all (it doesn't compile, or its imports don't link) is its fault on the
    card too — never recompiled per call, tried again when the switch flips or the plugin's
    version changes. Traps ride Unix
    signal handlers on macOS too (`macos_use_mach_ports(false)`): wasmtime's Mach-port thread
    aborted the whole process when a caught SIGCHLD from an ending PTY shell interrupted it.
  - **Host functions, each bounded** (`hostfns.rs`): workspace-relative `read` / `stat` /
    `list` walked with `O_NOFOLLOW` on every component (`..`, absolute paths and symlinks
    refused), reads ≤ 8 MiB and listings ≤ 4,096 entries, off the reactor behind the filesystem
    semaphore; `state` — 64 KiB per (plugin, workspace), in memory (a restart clears it;
    `state-keep` keys are written to disk and come back);
    `sessions`; `timeline-append` of `note` entries only (≤ 2 KiB, from a session's call, under
    the per-session posts-per-minute window agent messages share; a plugin's note is shown on the Timeline, never delivered into an agent) and `timeline-recent`;
    `emit` (one JSON object ≤ 16 KiB); `now-ms`; `log` (≤ 64 lines a call). JSON a guest hands
    over is measured against its cap before it is parsed (a parsed value costs many times its
    text). The host serves the
    workspace and session of the call in flight, never the context a guest passes back.
  - **A tool's answer can show the agent pictures**: a line that is exactly
    `![alt](output:<path>)`, naming a PNG, JPEG, WebP or GIF in that plugin's own output
    folder for the workspace, reaches the agent as an MCP image in its place (≤ 8 an answer,
    2 MiB each, 8 MiB in all, read without following links), and the line keeps the file's
    absolute path for an agent whose client drops images; one that can't be shown stays a
    line saying why (`tools.rs::answer_content`).
  - **What a plugin hands back is capped too** — a tool result at 256 KiB, the instruction
    paragraph at 8 KiB, a hook line at 1 KiB, a tool description at 2 KiB; a tool input
    schema must be a JSON object schema (≤ 16 KiB); at most 64 MCP tools per plugin, their
    input schemas ≤ 256 KiB together — and a component whose `tools()` names differ
    from its manifest's `provides.mcp_tools` is refused everywhere (the card's Adds line and the
    call gate come from the manifest). Tool names are unique within a manifest, 1–64 ASCII
    letters, digits, underscores or dashes (dots are refused to keep Codex approval keys literal); built-in tool names are reserved. If active
    plugins share a tool name, the first in catalog order both advertises and handles it.
  - **Events reach only the plugins that declare them** (`provides.events`): a hook never
    instantiates a plugin that ignores hooks.
  - **Measured** (2026-09-26, macOS arm64): the release binary 26.8 → 38.4 MB (Cranelift); a
    release-grade compile of a 135 KB plugin 55–82 ms and of Mycelium (305 KB) about
    200 ms, once per daemon lifetime; release daemon RSS 5.8 MB idle, 10.2 MB with a workspace
    and a session, 28.8 MB after the first plugin call (compile + instantiate, 70 ms end to end)
    and 28.9 MB after 50 more; a warm tool call through the MCP endpoint 1–2 ms (P1's
    measurement), under 10 ms in the live proof.

## Versions, installs & updates

- **What & when.** The daemon ships no plugin bytes. It embeds `plugins/plugins.lock`, the
  curated list of first-party plugins (per plugin: `id`, `name`, `summary`, its `category`, the pinned
  `version`, `repo` and that release's two sha256s), and every plugin — first-party or not — is
  installed per host into `~/.chimaera/plugins`: a first-party one from its own repository at
  the version the lock pins, a third-party one from its latest release (or a tag), a local build
  from a directory. Each copy carries its own version and the WIT version it targets, and the
  card says which version runs and whether the Chimaera maintainers approved the plugin (it is
  in the curated lock). An installed copy updates from its repository on its own cadence, goes
  back to its previous version and is removed — always the user's click. The safety mechanism
  is the daemon's, not the card's: every download is checked against its release's
  `SHA256SUMS` (and a first-party one against the lock too), and every installed copy again
  each time the catalog loads it; a copy that fails is never loaded, and only that failure
  reaches the card, as its fault line.
- **How it's used.** The card's head marks only a plugin outside Chimaera's curated list: a
  quiet "not verified" tag (tooltip "Not checked by the Chimaera maintainers"). The opened
  card's last line says the rest: the version, "verified by Chimaera" for a curated plugin, the
  repository and the download's size ("0.2.4 · verified by Chimaera · github.com/owner/repo ·
  ≈ 8 MB"; the version's
  tooltip "chimaera pins x" when a first-party copy runs another; "local build" for a copy
  installed from a directory). A first-party plugin with nothing installed shows **Install**
  (the version chimaera pins) where the switch would be; its tooltip: "Downloads it from
  github.com/<repo> into this host's ~/.chimaera/plugins". Its top opens it in place — several
  can stay open while the page lives: a quiet "loading…", then the details, read from the
  release chimaera pins, with each agent's state in the **Agent-side plugin** (no actions until
  the plugin is installed). When GitHub can't be reached the body is one line: "couldn't reach
  github.com — the summary above is all we know for now". When a check found a newer release, a
  calm callout says "0.1.2 is available" with a "what changed" link (the release page) and a
  small **Update**. A first-party (curated) plugin's updates follow the lock: when a newer
  Chimaera pins a later version, that version is the card's update at once, with no check, and
  Update installs the pinned release, verified; at or past the pin, a newer release is offered
  only if it would install without asking (a sandboxed one with the lock's digest, or one the
  user already trusts), never a plain Update that ends in a trust prompt. A third-party
  plugin's update may ask (with **Skip this version**). When an update could be taken here — an
  installed plugin's offer that is neither held nor the skipped version, or an agent-side plugin
  an installed agent runs behind the version the plugin names — the sidebar's **extensions** row
  carries one faint muted dot (the count only in its tooltip, "2 updates available"); it goes by
  itself once nothing is left to take. It follows without the tab open: the daemon pushes a
  `plugins` frame when an offer, install, trust or hold changes, and the window re-pulls its
  list (a hidden window on return); the agent half reads only the report the daemon already
  holds, so no agent is asked for the mark. That half is best-effort: it reflects the last time
  something asked the agents (an open Extensions tab) and says nothing otherwise — an
  agent-plugin change empties that cache until the agents are asked again. A held or
  catalog-faulted plugin offers and counts no agent-side update (the daemon would refuse it). Folded, a card whose agent-side plugin is behind
  says so on one quiet line ("decks 0.3.0 for claude" · **Update**), the details row's Update.
  The daemon checks releases once after boot and then daily, under `update.autoCheck`; a curated
  copy behind the lock's pin is offered from the embedded lock without asking anything, so its
  mark shows with the check turned off too. The **…** menu holds **Check for updates** (afterwards a muted "No newer
  version · checked just now" line, which ages — "checked 2 hours ago"), **Use previous version
  (0.1.1)**, **Open on GitHub** and **Remove…** (a dialog naming the versions it deletes). A
  change that worked says nothing: the card changes (Install becomes the switch, the new version
  shows in its meta line). A plugin this daemon can't run shows why in a callout ("needs
  chimaera ≥ x (this is y)", "needs a newer chimaera: …", "needs a newer plugin: …", "The
  downloaded files don't match what the release published — reinstall it", with **Reinstall**
  for that one; a retired plugin's "Built into Chimaera now: …", [below](#agent-notes)) and
  stays off, its switch disabled; a plugin that failed five times in a minute here adds
  "Switching it off and on starts it again." Under the cards, **Add from GitHub…** reveals one
  `owner/repo` field (or its `https://github.com/owner/repo` URL) and **Look up**, which shows
  the latest release as a card — its details with Permissions open, "not verified" unless it is
  a first-party repository, a close button — whose own **Install** installs it (a first-party
  plugin's repository: the pinned version) and, as the list's Install does, switches it on in
  this workspace when nothing needs the user first. Installed, the preview gives way to the new
  card; a refusal is one line under the field. On the
  daemon's host: `chimaera plugin list` · `add <id>` · `add <owner/repo> [--version x]` ·
  `add --path <dir>` · `update <id>` · `remove <id>` — the same routes, one line per change
  ("installed mycelium 0.2.1") and a leading ✓ in the list for Chimaera's own plugins
  ([cli.md](cli.md)).
- **Where it lives.** `plugins/mod.rs` (the lock — `Locked`, `parse_lock`, `lock_entries` —,
  `resolve`, `gate`, `Catalog`, `listing`, `manifest_json` / `available_json`),
  `plugins/installed.rs` (`scan`, which reads each copy and checks its files; `install_route`
  — a release or `{path}` —, `pinned_install_route`, `update_route`, `rollback_route`,
  `remove_route`), `plugins/releases.rs` (`check`, `check_all`,
  `check_route`; run from `update.rs::run_checker`; `announce`, the `plugins` frame's epoch), `plugins/preview.rs` (`details_route`,
  `preview_route`, the `Previews` caches), `crates/chimaera/src/plugin.rs`; UI
  `PluginCard.svelte`, `InstalledView.svelte`, `store.ts`, `extensionUpdates.ts` (the rail's
  count), App.svelte's extensions row. Tests: `crates/chimaera-server/src/tests/plugin_updates.rs`,
  against a fake releases server and the locked releases in `plugins/dist-test`. The wire — one
  entry shape (`manifest_json`) on `GET /plugins`, `GET /workspaces/{id}/plugins` and in the
  `plugin` field of every change answer:
  - **An installed entry:** `id`, `name`, `summary`, `description` (the author's prose, null
    when none), `homepage`, `adds {ui, agents}`, `provides {knowledge, mcp_tools, views}`,
    `setup`, `detect`, `requires_summary` / `recommends_summary` (the author's sentence about
    the agent-side plugin, null when none), then `version` (the installed
    copy's), `api` (the WIT version it targets, `"0.1"` or `"0.2"`), `source: "installed"`,
    `installed: true`, `first_party`, `verified`, `sha256_wasm` (the loaded copy's
    `plugin.wasm`), `path` (the version directory), and only when they hold something: `repo`
    (the `owner/repo` it updates from, its `[release] github`), `pinned_version` (first-party
    only: the lock's version), `local_path` (a local install's source directory), `previous`
    (what Use previous goes back to), `update` (`{version, url, checked_ms}`, when a check found
    a newer release) and `fault` (why it can't run, in the card's words: a gate, files that
    don't match their release, or the runtime's fault in a workspace).
  - **An available entry** (a lock id with nothing installed): `id`, `name`, `summary` from the
    lock; `description: null`, `homepage: null`, `adds {ui: [], agents: []}`,
    `provides {knowledge: null, mcp_tools: [], views: []}`, `setup: null`, `detect: []`,
    `requires_summary: null`, `recommends_summary: null`;
    `version` (the pinned one), `api: null`, `source: "available"`, `installed: false`,
    `first_party: true`, `verified: false`, `repo` and `pinned_version` (the lock's).
  - `GET /workspaces/{id}/plugins` adds per entry `on`, `detected`, `active` (all false for an
    available entry), `requires` and `recommends` (lists of `{agent, id, marketplace}`).
  - **Before an install** — `GET /plugins/{pid}/details` (an installed plugin: its entry plus
    `requires` / `recommends`; 404 for an id that is neither installed nor in the lock) and
    `POST /plugins/preview {github}` answer a release's manifest in the installed entry's shape —
    `description`, `homepage`, `adds`, `provides`, `setup`, `detect`, `requires_summary` /
    `recommends_summary`, `requires` / `recommends`, `version`, `api` — with `source:
    "available"`, `installed: false`, `verified: false`, `first_party` (a lock entry, or the
    lock's repository), `repo`, `pinned_version` (first-party only), `release_url` (the release
    page), `download: {wasm_bytes}` when the releases API gives the component's size, and `fault`
    when this daemon's gates would refuse it. Refusals: 400 (not `owner/repo`), 422 (a
    `plugin.toml` that isn't what the lock or the release's `SHA256SUMS` lists — "<name>'s
    description on GitHub isn't the one chimaera approved" — or doesn't parse), 502 ("couldn't
    reach github.com — the summary above is all we know for now"; a preview: "couldn't read
    <repo>'s releases on github.com — check the name, or try again later").
  - **Change answers:** install (all three kinds) and update →
    `{id, version, previous, sha256: {"plugin.wasm", "plugin.toml"}, plugin}`; rollback →
    `{id, version, previous, plugin}`; remove → `{id, removed: true, plugin}` (the available
    entry for a lock id, else null); check → `{id, update, plugin}`. Refusals are `{error}` with
    400 / 404 / 409 / 422 / 502.
- **Key behaviors.**
  - **Seeing a plugin before installing it writes nothing.** `/details` of a first-party plugin
    with nothing installed reads its pinned release's `plugin.toml` (the direct download Install
    uses; its sha256 must be the lock's `sha256_toml`) and, alongside, the release's asset list
    for the component's size; the answer is kept in memory per (id, version) for the daemon's
    life, so a second open fetches nothing. `/preview` asks the repository's latest release,
    checks its `plugin.toml` against that release's `SHA256SUMS`, and keeps the last 32
    repositories per (repo, tag) — the releases API is still asked each time, since the latest
    tag can move; the lock's own repository previews its pinned release, which is what Install
    installs from it. Nothing is fetched at boot or by the daily checker, a failure is never
    kept, and each fetch rides the same 10 s / 1 MiB fence (the manifest capped again at 64 KiB).
  - **The catalog is the lock's entries plus the installed copies.** A lock entry with no copy
    installed is listed `available`; everything else is an installed copy under
    `<data dir>/plugins/<id>/<version>/`. Only an installed copy loads, can be switched on,
    offers tools or is active. There is no embedded copy, so no precedence between two copies of
    one id.
  - **`first_party`** (the card's "verified by Chimaera"; without it, "not verified"): the id
    is in the lock — the maintainers' curated list — AND the installed copy's
    `[release] github` matches the lock's `repo` (case-insensitive), with either exact pinned
    bytes or a `source-github` marker recorded by the host when installing from that repository.
    This origin test cannot be self-granted by a local build's manifest or copied marker.
    On the wire, `first_party` also requires **Verified** trust standing: an update that grows
    capabilities, or an unpinned privileged build, reads "not verified" and requires trust.
    Available lock entries are verified; eligible official updates stay so.
  - **`verified`** — the integrity check, never shown on the card (only a failure is, as the
    fault line) — checked every time the catalog loads a copy (off the reactor): both files are
    re-hashed against the `SHA256SUMS` kept beside them. A match → `verified`; no `SHA256SUMS`
    (a local build without one, or a copy installed before chimaera kept the file) → unverified,
    no error; a mismatch, or a `SHA256SUMS` that doesn't list both files → listed with the fault
    "the downloaded files don't match what the release published — reinstall it" (the log line
    names the file): it never loads, its switch refuses on, and Use previous to that version is
    refused. **Reinstall** — installing that same version again from its repository — replaces
    such a copy in place (an intact copy at that version still answers 409) — the old copy is
    set aside until the new one is in place, and put back if the move fails. Every change runs
    to its end even when the window that asked for it closes, so the catalog always follows
    the files. A first-party copy at the lock's pinned version
    is `verified` only when its bytes also equal the lock's two sha256s, so a local build at the
    pinned version is unverified, without a fault.
  - **Three install kinds:**
    - **First-party** — `POST /plugins/{pid}/install` for a lock id, or
      `POST /plugins/install {github}` naming the lock's repository (with no `version`, or the
      pinned one): the lock's version, fetched from
      `https://github.com/<repo>/releases/download/v<version>/{SHA256SUMS,plugin.toml,plugin.wasm}`
      (direct download URLs, no API call). Both files must match the release's `SHA256SUMS` AND
      the lock's sha256s (a mismatch with the lock is a 422, "<name> <version> on GitHub isn't
      the release chimaera approved, so it wasn't installed", with the hashes in the log); a
      download that doesn't match its release's list is a 422, "the downloaded files don't
      match what the release published — try again"; the manifest's id must be the lock's, its version the pinned one and its
      `[release] github` the lock's repo, and it must pass the gates. The copy is `verified` and
      `first_party`. 409 when that version is already installed.
    - **Third-party** — `POST /plugins/install {github, version?}`: the latest release, or the
      tag `v<version>`, found through the GitHub releases API and verified against its
      `SHA256SUMS`.
    - **A local build** — `POST /plugins/install {path}` (an absolute directory) or
      `chimaera plugin add --path <dir>`: copies `plugin.toml`, `plugin.wasm` and, when present,
      `SHA256SUMS` (both files must then match it, else 422) into `<id>/<version>/` and records
      the source directory in `local-path`. The manifest is parsed, validated and gated as
      usual. Re-installing the same version from a path replaces it — the development loop:
      rebuild, `chimaera plugin add --path <dir>`, and the next `tools/list` is the new build.
      It is also how a host with no network installs. `verified` only with a matching
      `SHA256SUMS` (and, at a first-party id's pinned version, the lock's sha256s too); either
      way the card notes "local build" (`local_path` is set).
  - **Layout:** `~/.chimaera/plugins/<id>/<version>/{plugin.toml,plugin.wasm,SHA256SUMS[,local-path]}`
    (the daemon's data dir) behind `current` and `previous` links swapped atomically (a symlink
    under a fresh name, renamed over the old). At most two versions stay on disk; **Use
    previous** swaps the two links, so it is reversible; **Remove** deletes the id's directory,
    and a first-party plugin then shows as available again.
  - **Gates before anything loads:** `api` must be a WIT version this host serves (`0.1` or `0.2`) and
    `requires.chimaera` must match this daemon (a dev build matches every requirement). A plugin
    failing one stays listed, off, with its reason; its switch refuses on (409), and a switch
    already on is kept for when the gate passes again.
  - **A release install and an update are one path:** the release's `SHA256SUMS` and
    `plugin.toml` first; the manifest's id, the tag's version and the gates checked; then
    `plugin.wasm` streamed to a temp dir under a 16 MiB cap, verified, renamed into
    `<version>/` with the release's `SHA256SUMS` beside it, links swapped. Any failure leaves the
    old version current. One change at a time daemon-wide, an audit log line each; after it the
    catalog reloads and the plugin's instances go, so a running session's next `tools/list`
    carries the new version's tools.
  - **Update, rollback, check and remove need an installed copy:** on a plugin that isn't
    installed they answer 409 "<name> isn't installed — install it first" (a lock id) or 404
    "unknown plugin".
  - **The checker never downloads.** For each installed plugin whose manifest names
    `[release] github`, it asks the GitHub releases API once after boot and then daily (riding
    the daemon's own update loop, off with `update.autoCheck`; a dev build skips it unless
    `CHIMAERA_PLUGIN_RELEASES_API` is set) and on **Check for updates**, reads only the release's
    `plugin.toml`, and offers a version only when it is strictly newer than the one that runs
    and passes the gates. Offers live in memory. **Update** installs it through the release path
    (its `SHA256SUMS` kept). An update retains checksum integrity (`verified`); a first-party
    update stays "verified by Chimaera" only while it retains Verified trust standing
    (sandboxed with the pinned capabilities, or the exact pinned privileged release); the card names the pin ("chimaera pins 0.1.0") only in a tooltip. What the lock
    pins changes only with a chimaera release, and that follows a plugin release on its own: the
    hourly `plugin-lock` workflow checks the newer release, bumps the lock in a `fix:` PR with
    auto-merge, CI installs it, and the merge requests a patch release, which the next daily batch ships (setup and how to turn a
    version down: `plugins/AGENTS.md`).
  - **Knobs** (tests and live proofs): `CHIMAERA_PLUGIN_RELEASES_API` replaces the GitHub API
    base the checker and third-party installs ask; `CHIMAERA_PLUGIN_DOWNLOADS` replaces
    `https://github.com` in the first-party download URLs.
  - A release is a tag `v<version>` with three assets: `plugin.wasm`, `plugin.toml` (that
    version's manifest) and `SHA256SUMS`. A plugin's state and its per-workspace switch follow
    its id across versions; a first-party plugin's switch survives a remove and a reinstall
    (a third-party plugin's goes with it — see above).

## Trust: what a plugin can do, and who approved it

- **What & when.** Every plugin says what it can do in one list, derived by the daemon from its
  manifest — the card's **Can** list, the trust prompt and what the host enforces are that same
  list. A plugin the Chimaera maintainers verified installs with a click; anything else asks the
  user to trust exactly that list first. An update that asks for more waits for the user, and
  the version that runs keeps running meanwhile. Chimaera can block a bad build everywhere
  (the kill switch), and a host's admin can allow only verified plugins. Shipped as the
  platform plan's phase P6; nothing changed for Mycelium (verified, asking for nothing new).
- **How it's used.**
  - **The Can list** is a row of every card's facts ("Can"), in plain words: "Reads files in this
    workspace" · "Changes *.pptx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links" ·
    "Reads the Timeline and posts notes to it" · "Sees this workspace's sessions" ·
    "Gives agents 2 tools: knowledge_search · knowledge_get" · "Fills the Knowledge view" · "Offers an
    agent-side plugin for claude: …" · "Has a setup prompt it sends to an agent you choose". A
    plugin that runs programs ([below](#programs-and-tools-the-privileged-tier)) carries a "runs
    programs" tag and its program lines in the warning tone.
  - **The trust prompt** (`TrustDialog.svelte`) opens when the daemon refuses an install, an
    update, Use previous, a switch or Trust with 409 and what the plugin can do: who asks and
    from where ("github.com/owner/repo", "a local build in /dir"), for an update "It would also"
    (what it asks beyond the version that runs), then everything it can do. **Trust and install**
    / **Allow update** / **Trust it** send the same request again with the capability digest
    shown; an update also offers **Skip this version** (not offered again). A plugin that runs
    programs is confirmed by typing its name — except a curated one (its id in Chimaera's
    curated list and the release from that list's repository, e.g. a release ahead of the pin
    installed from **Add from GitHub…**): the lead says "X 0.3.0 is from Chimaera's curated list;
    the maintainers checked 0.2.4, not this one", the "It can" list names
    its programs, and a click confirms (no typed name, no separate warning). `chimaera plugin
    add` and `update` print the same list and ask on the terminal (a typed name only where the
    window asks for one; `--trust` answers yes for scripts; without a terminal the answer is
    no).
  - **A card that can't run here** says why in a callout: "X waits for your trust …" with
    **Review and trust**; "Chimaera turned X off: … You can switch it back on anyway." with
    **Use anyway** (a soft block); "Chimaera blocked X: … Update or remove it." (a hard block,
    no override); "Off on this host: this host only allows verified plugins." (the policy). Its
    switch words read "waiting for your trust" or "off on this host".
  - **The card's "…" menu** adds **Activity…** (the log, newest first: installs, updates, Use
    previous, trust given and withdrawn, blocks, skips, and each document a plugin changed
    ([below](#changing-documents-api-05)) — kept after a Remove) and, for a
    plugin the user trusted, **Withdraw trust…** (it goes off everywhere at once and stays
    installed). CLI: `chimaera plugin trust|untrust|activity <id>`, and `chimaera plugin caps
    <plugin.toml>` prints a manifest's tier, digest and Can list with no daemon.
  - **Settings → Extensions → Unverified Plugins** (`plugins.allowUnverified`, on by default):
    off, only verified plugins install and run on this host. An admin's
    `/etc/chimaera/policy.json` (`%ProgramData%\chimaera\policy.json` on Windows) (`{"plugins": {"allowUnverified", "allowPrivileged": "all" |
    "verified" | "none", "blocked": [ids]}}`) can only tighten it; a file that doesn't parse
    fails closed (no unverified and no program-running plugin) and the install form says so. On Windows any user may create `%ProgramData%\chimaera` and own what is in it, so the file counts only when SYSTEM, Administrators or TrustedInstaller own it and its folder, no one else may change or replace either, and neither is a link; otherwise it is ignored with a warning in the log (`plugins/trust.rs`).
    The daemon looks at the file every minute, whatever `update.autoCheck` says, and a change
    applies at once: what it now refuses stops (instances, jobs, offers).
- **Where it lives.** `plugins/capabilities.rs` (`Access`, `Caps`: the atoms, `digest`, `tier`,
  `covers` / `beyond`, `lines`), `plugins/trust.rs` (`Guard` on `AppState` — trust records in
  `<data dir>/plugins/trust.json`, the policy file, the revocations —; `standing`, `hold`,
  `admit` / `after_admit`, `needs_trust`, the trust / untrust / skip routes), `plugins/revoke.rs`
  (the lists, signature checks, `refresh` on the daily checker, `apply`), `plugins/activity.rs`
  (`<data dir>/plugins/.activity/<id>.jsonl`), `hostfns.rs` (`[access]` on every call), the
  lock's `tier` / `caps`, `plugins/revoked.json` + `plugins/revocation-keys.txt` (embedded) and
  `scripts/revocations.mjs` (make a key, sign a list); UI `TrustDialog.svelte`,
  `ActivityDialog.svelte` (a document write's words: `activityPackage.ts`), `store.ts`
  (`TrustNeeded`, `trustChange`), `installCopy.ts` (`holdWords`, `trustWords`, `activityWords`); tests `tests/plugin_trust.rs`, `tests/plugin_curated.rs` (the pin moving under curated copies, past pins), `plugins/plugins.history` + `scripts/plugin-history.mjs`.
- **Key behaviors.**
  - **Capabilities are atoms** (`["access","files","read"]`, `["agent-tool","knowledge_search"]`, …);
    the **digest** is the SHA-256 of the sorted atoms under `chimaera-caps/1`, so a kind added
    later changes no digest of a plugin that doesn't use it. "Asks for more" is set difference;
    "covered" is subset. A 0.1 manifest without `[access]` is read as exactly what 0.1 allowed
    (files, the Timeline with notes, sessions); the host refuses each read a build's
    `[access]` doesn't allow (a file read errors, `timeline-recent` answers nothing,
    `timeline-append` errors, `sessions` answers nothing).
  - **Standing.** *Verified*: the lock covers it — the pinned release byte for byte, or a
    sandboxed first-party update whose digest is the lock's `caps` (the card's verified mark
    follows this, so a first-party update that grew reads "not verified" and is the user's to trust) — or
    is a release the lock pinned before: `plugins/plugins.history`, embedded like the lock,
    lists every past pin (id, version, both sha256s), so a copy installed at the pin stays
    verified and on after a newer Chimaera pins a later version (Use previous back to it,
    or installing it again, asks nothing). Only those exact bytes, from the lock's
    repository: never another release with the same capabilities. Nothing on the host can
    make a build verified — a withdrawn trust, a corrupt `trust.json` or an older daemon's
    rewrite changes nothing about the list; a past pin missing from it costs one click.
    Withdraw trust on a build the lock vouches for answers that there is nothing of the
    user's to withdraw (the card offers it only for a trusted build).
    *Trusted*: a trust record for this id, source (`github:<repo>` or `path:<dir>`) and digest.
    *Untrusted*: installed and off everywhere until trusted. Records cover a digest, not a
    version: an update that asks for nothing new asks nothing. The first daemon with no
    `trust.json` trusts every copy already installed (the user's own installs); one that
    doesn't parse trusts nothing (fail closed) until the user trusts again. Remove forgets the
    records (a later install is a new question) and the plugin's kept state.
  - **Admission** (install, update, Use previous, local build): blocked → 422 before any
    download; the policy → 403; verified, trusted, or asking for no more than the covered build
    it replaces (a record is written, `how: "subset"`) → proceeds; the caller's `trust` equal to
    the digest → proceeds (`how: "prompt"`); else 409 with `trust` (`id`, `name`, `version`,
    `source`, `tier`, `caps`, `can`, `grown`, `from_version`, `confirm`, `curated`,
    `checked_version`; `confirm`, the name to type, only for a privileged plugin that isn't
    curated). The policy still wins over the lock: `allowPrivileged: "verified"` admits the pin
    and past pins and refuses a release past the pin, `"none"`, `blocked` and the kill switch
    refuse even the pinned one. All of it before the
    component is fetched. A local build asks once per id and digest (the rebuild loop asks
    nothing).
  - **Holds** — why a loaded plugin may not run here — are checked by `active`, so a held plugin
    offers agents nothing: blocked (kill switch, or the policy's list), refused by the policy,
    or untrusted. The card wire carries `standing`, `hold` (`{kind, level?, reason?}`) and
    `skipped_version`; every entry carries `tier`, `caps` and `can`; `GET /plugins` and the
    workspace list carry `policy`.
  - **The kill switch.** `plugins/revoked.json` (entries: id, versions and/or `plugin.wasm`
    sha256s — neither is every version —, `hard` or `soft`, a reason) is embedded in every
    build; the live copy on the repository's main branch is fetched with the daily plugin
    check and counts only with Ed25519 signatures (`revoked.sig`) from `threshold` of the keys
    in `plugins/revocation-keys.txt` (none yet: until a maintainer adds one, only the embedded
    list counts). Each list carries a `serial` raised with every change, and a host refuses a
    list older than the one it holds, so an old signed list can't lift a later block. A list
    that newly blocks a loaded build drops its instances and cancels its jobs at once and logs
    a `blocked` entry; a soft block the user allowed (by the build's sha256) runs.
  - **Lock bumps.** The lock records each first-party plugin's `tier` and `caps`; the
    `plugin-lock` workflow writes each bump with the release's own `tier` and `caps`
    (read by the daemon's own code: the `chimaera` CLI built from the checkout, `chimaera plugin caps
    --against`) and auto-merges it only when the pinned release reads as the lock records, the two
    `plugin.toml`s are identical except for words (`plugins::same_behaviour`), and, for a privileged plugin, its
    `plugin.wasm` and `plugin.toml` are in one attestation from the plugin repository's release workflow,
    at the release's tag or on main, from the commit the tag points to, which is on main
    (`gh attestation verify`), so a release run by hand on main counts too. That proves where the files
    were built, not that anyone reviewed the commit: whoever can merge to a privileged plugin's main and
    release it ships without a second look at the lock PR, by the maintainer's choice. Otherwise the PR waits
    for a maintainer, and its body says which condition failed, whether provenance verified, and which
    Can lines the release adds and drops. CI checks only that the lock matches
    the release, which is not an approval: a green bump that waits still needs a person to read the code.
    Each bump also appends the pin it replaces to `plugins/plugins.history` (above), in the same PR;
    that only records the lock's own previous values, so it changes nothing about what merges by itself.

## Plugin screens, files and settings (the 0.2 platform)

When you ask [kai](assistant.md) about a focused extension view, it can request a still
of the visible content. An embedded viewer can supply its own marked image. This uses
Chimaera's existing view and leaves document-specific inspection to the extension's tools.
Compact controls, form fields in rendered panels and sandboxed frames are excluded.

- **What & when.** A plugin built for plugin API 0.2 can add to the app itself, not only to
  agents: screens drawn in Chimaera's own format (a tab, a dashboard panel, a file's view, a
  status chip, a section of its Extensions card), the kinds of files it opens (a `.tex` file
  opens in the LaTeX plugin's view, **Text** always one click away), items in a file's bar
  ("Export PDF"), published data core draws (problems in a file, a build's result), its own
  settings in Settings → Plugins, a folder for what it makes, and state that survives a
  restart. Shipped as the platform plan's phase P7; 0.1 plugins (Mycelium) run unchanged
  beside it.
- **How to use.** Switch the plugin on in a workspace. Its card gains **Open <view>** for each
  tab it offers, its card sections, and **Settings**. A tab view that asks for it (`[[views]]
  rail`, API 0.3; at most two per plugin) also gets a row in the sidebar beside Knowledge, in
  its icon and title, while the plugin is on there: one click opens or focuses the tab
  (`platform.ts::railViews`, App.svelte's rail). A file it claims opens in its view; the
  bar above has **Text** (and, when two plugins claim it, each one — the choice is remembered
  per workspace), its status chips and file actions. A file action may open one of its plugin's
  file views on a file, claimed or not ("View on genome" on a plain VCF): that view joins the
  file's switch for that opening only. Opening such a file where the plugin is
  installed but off offers **Turn on** in that bar (**Not now** is remembered per workspace;
  one waiting for trust is left to its card). The dashboard shows its panels after
  Chimaera's own. Settings → **Plugins** lists every installed plugin's settings (host-wide or
  per workspace), with what its output folder uses and **Clear**.
- **Where it's wired.**
  - **Daemon** (`crates/chimaera-server/src/plugins/`): `runtime.rs` binds every served WIT
    world (`v1` … `v5`) in one linker and picks by the manifest's `api`; `hostfns.rs` serves 0.1's
    `host` through 0.2's and the new `platform` imports; `platform.rs` (the manifest tables,
    their checks, the file patterns, the per-daemon `Platform`), `screens.rs` (the `ui/1`
    check, render / action / file-action / query routes, invalidation at ≤ 4 a second),
    `surfaces.rs` (`diagnostics/1`, `output/1`, `sourcemap/1`, `knowledge/1`, `references/1`), `output.rs`
    (output folders under the cache dir, the 1 GiB quota — each file the plugin writes and each
    large surface charged before it lands, the oldest entries evicted to make room —, Save to
    workspace), `pdata.rs`
    (durable state and setting values, capped JSON under `<data>/plugins/.data/`), `files.rs`
    (file events from every write the daemon knows of via `git::mark_path_dirty`, the save
    mark, per-file debounce, the watch sweep while a view is open, `settings-changed`).
    `switched-on` / `switched-off` are delivered from the switch route. `GET /git/diff?rev=`
    and `GET /git/log?path=` give the `diff` node its bases.
  - **Routes** (bearer-authed): `GET /workspaces/{id}/plugins/{pid}/views/{view}`,
    `POST …/views/{view}/actions`, `POST …/file-actions/{action}`, `GET …/query/{name}`,
    `GET …/output`, `POST …/output/save`, `GET /workspaces/{id}/surfaces/{kind}/{version}`,
    `GET`/`DELETE /plugins/{pid}/output`, `GET`/`PUT /plugins/{pid}/settings`, and from 0.5
    `POST …/status-actions/{action}` (a status chip's button, [below](#changing-documents-api-05)). `/ws/events`
    carries `view`, `surface` and `plugin` frames, each only to windows on that workspace.
  - **UI** (`web-ui/src/lib/plugins/`): `platform.ts` (the wire, the pure matching, the
    fetchers, the frame bus), `ui/UiNode.svelte` (every node), `ui/PluginScreen.svelte` (one
    view: render, actions, built-in actions, re-render on `view` frames), `ui/PluginTab.svelte`
    (the `plugin` tab kind, `layout.ts`), `ui/PluginFileGate.svelte` (inside `FileView`),
    `PluginSettings.svelte` (the card and `settings/PluginsSettings.svelte`),
    `dashboard/PluginPanels.svelte`, `editorMarks.ts` (a plugin's `diagnostics/1` as gutter marks
    and underlines in the editor, errors and warnings only).
- **Rules.**
  - A screen is data: semantic props only (tone, size, icon names), so light, dark and the
    brand hold; markdown goes through chat's sanitizer; links open outside; images and files
    come from the workspace or the plugin's output folder only.
  - A screen draws with the app's own pieces, not a look of its own: a `card` with a head (a
    thing the plugin manages: name, kind, tags, its state as the app's state dot and word, small
    buttons, a "…" menu, folding) uses `shared/ui/Dot`, `shared/ui/Badge`, `shared/MoreButton`
    and `shared/Chevron`; a labelled `markdown` is the dashboard's section label over a
    `Callout`; a list's rows lead with the same dot, a check or an x. A prop an older chimaera
    doesn't know is ignored, so the same tree draws plainer there.
  - A deck a plugin rendered (the `slides` node: pictures, one or more builds a slide) draws in
    the slide viewers' chrome (`ui/DeckNode.svelte`): the picture in the image viewer with its
    area tool, a thumbnail strip, keys that walk a slide's builds and then the slides, **@** for
    the slide's code, **present** (full screen, opening the slide at its first build, a click a
    build, hidden slides skipped, as in the
    PowerPoint viewer: `previews/slideShow.ts`) and **presenter** (this slide, the next click,
    the notes, a timer, and a strip of every slide, hidden ones dimmed, whose click jumps the
    show to that slide's first build). **show in window** opens the same tab again in a new
    window that starts the show by itself (`platform.ts::copyTabToWindow`, the layout's
    `copyTabToWindow`; a short-lived localStorage invite names the deck, and only a window
    opened after it takes it) while this one becomes the presenter's view once the window is open; two windows on a deck keep step while either is in the show: the
    show on the projector, the presenter's view on the laptop. A show swaps a picture in only
    once it is decoded (the next click's is decoded ahead) and draws a clip from its first
    frame, so a click never flashes black. Clicks closer together than 0.4 s flick through: each
    lands on its build's finished picture, the pictures a few clicks on are requested ahead, and a
    click after a pause plays its animation again (as in Keynote). A video frame never looks quite
    like the picture of the same slide (compression, the video colour pipeline), so the show never
    swaps one for the other on unchanged content: a played animation's last frame stays up, as in
    Manimble's own player, and the next animation replaces it frame for frame; a picture takes
    over only when the build moves without an animation to play. The strip's thumbnails load from their own URL, so a picture first
    drawn at thumbnail size never comes back that small in the slide viewer. Browsing's image viewer draws a slide smoothly at
    any zoom (no pixel grid). Paging never calls the
    plugin; the place survives a re-render by the slide's title. A build may carry a `clip`
    (its animation, a video ending on its picture): the show plays it when a click moves on to
    that build and holds the last frame, with the next click's clip fetched ahead; a step back
    shows the picture; browsing plays it from the bar's play button.
  - A plugin's tab wears its own glyph when its view names one (`[[views]] icon`, from the same
    set screens draw icons from, `ui/icons.ts`); without one it wears the Extensions glyph.
  - Code excerpts share the bounded, syntax-highlighted `ExtensionCode` renderer with
    Claude Mods. The existing `ui/1` format, named actions and WASM capabilities stay
    unchanged; [portable Mod authoring](../design/mods-extension-compatibility.md) is a
    separate design proposal.
  - A tree the daemon's check refuses (size, node count, a missing label or alt) is not drawn:
    the view says so and lists each problem with its JSON path.
  - A plugin never writes into the workspace itself: **Save to workspace** is the user's click.
    The one exception is a 0.5 plugin's `package-write` on the document patterns its manifest
    declares ([below](#changing-documents-api-05)): hash-checked, logged, and its own line on
    the **Can** list.
  - Nothing polls: a screen renders on open, on an action and on the plugin's `invalidate`; the
    watch sweep runs only while one of its views was open in the last 10 minutes.
  - Drawing a screen again never takes text you are typing: a form's field you changed and
    have not sent keeps your text (by its `name`) when the view redraws, until the form is
    sent.
  - `watch` needs `[access] files = "read"`: when a path changes is what reading it would tell.
  - A guest call that began before an update, a removal or a block can't write its output
    folder, keep state, publish or post a note once its build is no longer current; a tool
    download or install stops at the next chunk, and before its new version is switched in.
  - Claiming a file kind is on the **Can** list, so a release that claims a new one asks again.
  - The author's guide has every node, prop, surface and limit:
    [docs/agent-guides/plugins.md](../agent-guides/plugins.md#the-platform-api-02).

## Web views (API 0.3)

A 0.3 plugin may ship its own HTML/JS page for a drawing area (a `web` node), and lend libraries to agents' pages; each page, library and host it declares is a line on its card's **Can** list, and web views alone keep it sandboxed. From API 0.4 its tools can ask that page (`web-call`; a headless page answers when no window shows it), open its views beside the agent (`reveal`), and make every match of a `references/1` shape a chip that opens a view. The whole feature: [web views](web-views.md); writing one: [the guide](../agent-guides/plugins.md#web-views-api-03).

## Changing documents (API 0.5)

- **What & when.** A 0.5 plugin may change a person's PowerPoint files (a deck, a show,
  a template) part by part, so an agent can add a slide or fill a template without
  the plugin ever writing the zip itself. It declares which files in `[access] writes`
  (`["*.pptx"]`), and the host reads and writes the package, never over a version the plugin was
  not told about and never leaving a partial file. A person who has the file open in PowerPoint
  is respected: the write waits, and the plugin can ask to hear when the file closes.
- **How it's used.** A tool calls `package-read` (hash, part list, named parts) and then
  `package-write` with the hash it read; the answer is *written*, *changed* (the file moved on:
  read again and retry) or *held* (a person has it open). The card says, in one line,
  "Changes *.pptx files in this workspace, never over a newer version on disk; it can't add macros, embedded objects, run-program actions or links other than web and mail links", and a release
  that adds or changes a pattern asks the user again. A plugin can show one line above a file
  with up to three buttons (a status chip: "2 changes waiting until PowerPoint closes",
  **Apply now**), in the file's bar above the viewer, also over files the core viewer draws.
  Each write is one entry in the plugin's **Activity…** log ("Changed talks/a.pptx (3 parts)",
  "…while it was open in PowerPoint"), and it lands like any outside write: git shows the file
  changed and an open viewer reloads. The author's side:
  [the guide](../agent-guides/plugins.md#changing-a-document-package-reads-and-writes-api-05).
- **Where it's wired.**
  - **Daemon** (`crates/chimaera-server/src/plugins/`): `package.rs` (`package-read` and
    `package-write`, the refusals and caps, the write's descriptor-confined temp-and-rename, the
    activity entry, `git::mark_path_dirty` afterwards), `holds.rs` (what is held and the
    `hold-ended` worker), `capabilities.rs` (`writes`, `WRITE_EXTENSIONS`, `may_write`, the
    `write` atom and its Can line), `surfaces.rs` (`status/1`), `screens.rs`
    (`status_action_route`), `hostfns.rs` (`package_read`, `package_write`, `held`,
    `watch_hold`: who may call what), `runtime.rs` (`host_work`: host time for a read or write
    beyond the guest's budget). The zip itself is `fs/zip_splice.rs`, the same code behind
    `fs/package`.
  - **Routes** (bearer-authed): `POST /api/v1/fs/hold {path, held}` (the native app says a remote
    deck is open on the person's computer; 204, never a 404, because the app reads a 404 as an
    older daemon and stops asking) and `POST /api/v1/workspaces/{id}/plugins/{pid}/status-actions/{action}
    {file}` (a chip's button: the host runs it only while the status shows that button now, and
    calls the plugin's `on-action("", id, {"file", "status": true})`).
  - **App** (`crates/chimaera-app/src/shell/office.rs`, `sync_hold`): while PowerPoint has a
    remote deck's working copy open, the trip tells its host the deck is held, refreshing every
    30 s and releasing on close, "save as a copy" or done; a host without the route stops being
    asked.
  - **UI** (`web-ui/src/lib/plugins/`): `fileStatus.ts` + `ui/FileStatusChip.svelte` (the chip,
    read on open and on a `surface` frame, never polled), `ui/PluginFileGate.svelte` (where it
    shows), `activityPackage.ts` + `ActivityDialog.svelte` (a write's words).
  - **Fixtures and tests**: `plugins/test-package` (every call once), `plugins/test-api-0.4` (a
    0.4 component runs beside 0.5); `tests/plugin_package.rs`, `plugin_status.rs`,
    `plugin_holds.rs`.
- **Key behaviors.**
  - **Manifest.** `writes`: at most 16 glob patterns of at most 128 bytes, each ending in a
    literal extension from the closed list `pptx ppsx potx`, matched against
    the path as written, with no control or direction character. The list is closed because
    other zips (`.jar`, `.whl`, `.xpi`) are executable archives, and the macro-enabled kinds are
    left out for the same reason. Word and Excel kinds (`docx dotx xlsx xltx`) are refused with
    a reason: the host can tell a file is open only for PowerPoint (its owner file was measured),
    so those wait until their owner files are measured and detected. `package-read` still reads
    any zip package. A package that is macro-enabled, Strict Open XML, encrypted or legacy is
    refused to read as well as to write; the macro and Strict checks parse
    `[Content_Types].xml` and `_rels/.rels` as XML (character references decoded, case
    ignored) and refuse what they cannot judge (not UTF-8, a DOCTYPE, malformed). Needs
    `api = "0.5"`.
  - **Tier: sandboxed.** One `["write", "<pattern>"]` atom per pattern, not privileged: the write
    stays in the workspace, runs nothing, and is hash-checked, capped and logged. It is still a
    change to the user's files, so it is on the card, in the digest and asks for trust; a
    first-party update that adds it loses verified standing until the lock records it, and
    `same_behaviour` sees it (patterns are sorted when parsed, so a reorder is not a change).
  - **Never over a newer version.** `expect` is the sha256 of the whole file (the value
    `X-Content-Hash` carries). The host hashes the file it edits and checks again right before
    the rename. A new file is renamed with a no-replace flag where the filesystem has one. The
    one race that remains: an existing file replaced by someone else in the microseconds
    between that last check and the rename loses its version.
  - **Confinement.** Paths are workspace-relative; no component may be a symlink; the write goes
    through a directory handle, so a directory swapped for a link mid-call cannot redirect it;
    the target must be a regular file with one link.
  - **Limits.** One package write at a time daemon-wide and 2 reads at a time; 30 writes and 600
    reads a minute and 1 GiB written per 10 minutes per plugin and workspace; 16 MiB of part
    bytes in memory per write (larger parts stream from a workspace or output file, at most 16
    of them); 256 parts a write, 4,096 parts and 256 MiB a package (the package plus its new
    parts too, from a template as well); a write never from a `render`, and a read there gets
    no extra host time. A plugin switched off mid-write writes nothing. A target named `.…` or
    `~$…` is refused, and so is a new file whose path holds control or direction characters;
    the activity note is cleaned of them (over 800 bytes is refused).
  - **Holds.** A file is held when an office owner file `~$<name>` sits beside it, or when the
    native app has registered a remote deck (kept 120 s past its last refresh, at most 64). A
    write answers *held* and writes nothing unless the edit says `over-hold`, which is recorded
    and shown. `watch-hold` (at most 16 a plugin and workspace) delivers `hold-ended` once,
    checked every 2 s while anything is watched; watches are not kept across a daemon restart.
    A file name of 254 bytes or more has no owner file, so its hold cannot be seen; a symlink
    in the path reads as not held and `held` / `watch-hold` refuse it. A deck open in
    LibreOffice or Keynote is not seen, and a stale owner file left by a crash keeps a deck
    held. The native app holds a deck it has not yet seen open for at most 2 minutes.
  - **Status chip.** `status/1`, published through `platform.publish` keyed by the file: `text`
    1–120 characters, `tone` info / ok / warn / busy, `detail` ≤ 400, ≤ 3 buttons (id
    `^[a-z0-9][a-z0-9_-]{0,31}$`, label ≤ 24, tone primary / danger); plain text only, unknown
    keys dropped, `null` removes. The key must match one of the plugin's `[[actions]]` or
    `[[files]]` patterns, and the manifest needs `api = "0.5"` or later (for publishing and for
    the button route). A danger button asks first.
  - **After a write.** `git::mark_path_dirty` (git status, plugin file events, the broadcast that
    makes an open viewer reload) and one `package-write` entry in the plugin's activity log:
    path, old and new hash, source, part counts and up to 16 names, the session, the plugin's
    note, and which kind of hold it was written over, if any.
  - **No new active content (0.6 hosts, `plugins/active.rs`).** A write may change any text,
    picture, layout or slide, add web links (http and https), mail links and links between slides, repeat
    what the file already does (a duplicated slide keeps its links, actions and embedded
    objects), and give a chart its own macro-free data workbook. It cannot add macros, other
    embedded (OLE) objects or controls, links to files, other presentations or other programs,
    a web or mail address used as a picture, media or data source (a web or mail link is allowed
    only where a click or hover refers to it), run-program or macro actions, or DDE fields; what the file
    already had may stay, and Office still asks before using it. The rule is "what the deck can
    do", not "how many times": a write is refused only when a part it writes holds something
    the starting package holds nowhere (a relationship with the same type, target and target
    mode, an action with the same decoded value and the same relationship target, or an
    embedded object with the same payload bytes by sha256, is a repeat). Two part names Office
    reads as one (a percent-encoded or case-differing alias), a content-types part naming one
    part twice, and a `.rels` part with two relationships sharing an Id are refused outright,
    in the starting package and in the one the write makes, so nothing written is judged
    through a stand-in; an element that places an embedded object must name an embedding
    relationship. Judged on parsed and decoded XML only (UTF-8 and UTF-16;
    attribute values entity-decoded; elements and attributes by local name whatever the prefix;
    both branches of `mc:AlternateContent`; relationship targets percent-decoded and resolved).
    A chart's data workbook is the one embedded package a write may add: the relationship comes
    from a part the content types call a chart, the chart's `c:externalData` refers to it, and
    the workbook's own content (never its name) is a plain spreadsheet with no macro project,
    macro sheets, external links, DDE or OLE links, embedded objects, connections, query
    tables, formulas that reach out (`WEBSERVICE`, `RTD`, `FILTERXML`, `IMAGE`, a `HYPERLINK`
    to anything but a web address), macros assigned to drawings, or web publishing; each
    workbook is judged once and at most 64 a write. A new part that cannot be read is refused; what the baseline scan cannot read,
    scan or hash is left out of the baseline, so the check only gets stricter. A template in
    the plugin's output folder has no baseline; a `source` in the workspace is the baseline for
    a write made from it. Bounded: 16 MiB and 262,144 elements a part, 64 MiB of the write's
    own parts and 64 MiB of baseline scanned, payloads hashed streaming (64 MiB each, 512 MiB
    inflated a write), 4,096 distinct keys (each a hash and a 120-character clip); a workbook
    at most 16 MiB stored, 1,024 entries and 64 MiB inflated.
  - **A mail link may be added** (the maintainer's decision of 2026-11-28; first built refused, like every link that was not http or https). It is accepted exactly where a web link is: an external `hyperlink` relationship that a click or hover refers to, never as a picture, media or data source and never through another relationship type. A mail link is `mailto:` (any case), one or more plain `name@host.domain` addresses (letters, digits and `. _ + -`, comma-separated, at most 32 a list), then at most a `subject`, `cc`, `bcc` and `body`, each once, percent-encoded, at most 1,024 bytes in all, with nothing before or after it but the spaces XML allows around an attribute value. Refused: `attach` and every other field (mail programs have attached the file such a field names), a line break or control character in any field however it is encoded (so a body is one line), a quote mark (`'`, `"`, `` ` ``), `&`, `<`, `>`, `\`, `|`, `$` or an invisible formatting character (bidi, zero-width) in a subject or body once decoded (a mail handler that passed a body to a program was tricked with them: CVE-2020-27748; a typographic apostrophe ’ is fine), a fragment, a space or non-ASCII character that is not percent-encoded, a quoted or non-ASCII address, and a link with no address. Such a target stays an external relationship and is refused with what a mail link may hold; one the starting file already has may be repeated whatever it holds, like any link. The card line says so ("… or links other than web and mail links"); its words are not part of a capability digest (`Caps::digest` hashes the atoms only), so no plugin asks for trust again.
  - **Not guarded.** Kinds the host does not model (Office add-ins, types Office adds later),
    changes inside active content the file already had, non-XML parts (a picture or font
    crafted for a parser), and where an allowed web link points: this refuses the known ways
    to add active content, it does not prove a deck inert. A write-only plugin learns a covered
    file's hash from `changed` and part names from refusals. A killed process leaves its dot-temp. A write hung on a stalled network
    mount holds the single writer until the mount answers.
- **Not verified here.** The owner-file facts (always the full name, decomposed Unicode) were
  measured on one Mac with PowerPoint 16; Word shortens the owner name and Excel's was never
  measured, which is why only PowerPoint's kinds are writable. Other platforms are unmeasured.

## Programs and tools (the privileged tier)

Automatic remote updates wait for running and queued jobs, setup work and any live process
tree kept by a completed job. See [remote connect](remote-connect.md).

- **What & when.** A 0.2 plugin may run programs on your computer (a LaTeX build, a
  formatter) and download the ones it needs. It names each one in its manifest; nothing else
  can run. The host runs them as **jobs** under fixed limits, and downloads a **tool** only
  when you click Install. The locked first-party LaTeX and Typst plugins use this tier
  for document compilation, diagnostics, and agent compilation tools; PowerPoint uses it to
  render slides with LibreOffice, and Manimble to render a deck with the Manimble engine on
  the host.
- **How to use.** Such a plugin's card says **runs programs** and lists every program under
  **Can** ("Runs latexmk"; a shell (`sh`, `bash`, `python`, `node`, `env`, and on Windows `pwsh`, `powershell`, `cmd`, `wsl`, `py`, `wscript`, `cscript`, `mshta`, `rundll32`, `regsvr32`, `msiexec`, `forfiles`, with or without `.exe`) gets "Runs sh: this plugin can run any command on this
  host"; a program that reaches the network says so: "tlmgr uses the network: CTAN mirrors"). Before install, **Downloads** says what its tools would fetch and from where ("TeX
  Live 2026.09 · 152 MB from github.com"). Once installed, its **Tools** section shows each tool
  with **Install**, **Update** (the plugin names a newer version) and **Remove**. A program you
  already have wins over the plugin's copy unless the plugin offers a setting to prefer its own.
  A program can also name the folders it is usually installed in when its installer leaves
  the PATH alone, such as an app bundle ("Looks for soffice in
  /Applications/LibreOffice.app/Contents/MacOS too"); those are looked in after the PATH and
  before the plugin's own tools. The folders are a few, each absolute or under `~/`, written with `/` only (a `\` or `:` is refused on every host, so a manifest means the same folder everywhere); on Windows only `~/` folders apply (a `/opt/…` has no drive) and a folder that could reach another machine's share is never looked at (`chimaera_core::paths::may_touch`). The jobs search them as one list, so the program is found in the second folder as in the first.
- **A program that asks you to sign in.** A program whose manifest entry says `asks = true`
  (ssh) may ask you a question while it runs as a job: a password, a second-factor code, a
  passphrase, or whether to trust a host key. A job has no terminal, so the question shows
  in the plugin's own view, where the plugin placed a `signin` node for that job, under a
  heading that always names the program and says the plugin runs it ("ssh, run by this
  plugin, asks you to sign in"; the plugin's own label sits beside it, never in its place):
  the question's text, a masked field (one that takes a code macOS offers from Mail or
  Messages when the question names no password) and **Submit** / **Cancel** (for a host key or another
  yes/no question, the text unmasked and **Yes** / **No**; a notice, **OK**). Focus moves to
  the field when the question appears, unless you are typing elsewhere (a terminal, an
  editor); Enter submits. Chimaera hands your answer to the program and keeps it off every
  log, the job's output, the Activity log and every WebSocket frame, and the plugin's own
  `job_status` says only `asking`. That doesn't wall the answer off from the plugin: it
  chooses ssh's options, and ssh's options can run any command, so the card says so under
  **Can**: "ssh, run with options this plugin chooses, may ask you to sign in (a password, a
  code or a host key) in this plugin's view; a plugin that runs ssh can run any command, so
  it can see what you answer". Only your own ssh (on the PATH, or a usual folder the plugin
  names) may ask, never a copy the plugin downloaded. **Cancel** ends the program that
  asked, so ssh fails at once instead of asking again. One question at a time; the
  question lasts as long as the job and goes with it, and a daemon that stops cancels it.
  On Windows this needs OpenSSH 8.4 or later (the one Windows 11 ships): an older ssh never
  asks through a helper, and its job runs to its time limit.
- **A program that leaves a connection open.** A program whose entry says `keeps = "…"` may
  leave something running after its job ends, said on the card ("ssh may leave a
  connection open after it ends, outside chimaera's time and CPU limits; it stays when the
  plugin is switched off or chimaera stops"). A job that asks for it (`keep`) runs without
  the CPU limit and low priority, and when it exits by itself with status 0 within its time
  its process group is left alone (an ssh master's `ProxyJump` hop). What it leaves has no
  time or CPU limit. Chimaera remembers up to 4 such groups a plugin (a fifth keep job is
  refused) and ends them when the plugin is blocked, untrusted or removed; switching the
  plugin off in a workspace leaves them (one connection serves every project on the host),
  and so does the daemon stopping (an update must not sign you out), after which they are
  no longer known to it. What leaves the group on its own (`ssh -f` daemonizes the master,
  with or without `keep`) is beyond chimaera's reach in any case, so a program without
  `keeps` is no promise that nothing outlives its job. What it leaves may write up to
  256 MiB into each of the job's two logs and hold them open. On Windows what a keep job
  leaves is its Job Object, which keeps the memory limit and nothing else, and a block,
  untrust or remove ends it at once.
- **A tool as the agent browser's Chromium.** A plugin whose manifest says
  `provides.browser = "<program>"` (one of its tools' programs) supplies the
  [agent browser](agent-browser.md)'s headless browser on a host with none: its card's Can list
  says "Runs chrome-headless-shell on this host as the browser agents' browser tools drive, where
  it is switched on and when this host has no Chrome or Chromium of its own" (in place of the job
  programs' "Runs programs" line: the job limits don't apply to it), and the engine runs it only for sessions in workspaces where the plugin
  is active and its tool is installed (`plugins/browser.rs`). The first-party Chromium plugin
  is the one that does.
- **Data packs: files a plugin only reads (API 0.6).** A plugin can also name data it needs but cannot carry in its 16 MiB component, such as icon sets: a tool with `kind = "data"` and one or more `[[tools.packs]]`, each a platform-independent archive pinned by sha256 in the manifest. A pack is downloaded once, only when you click, checked while it streams, unpacked into the plugin's own folder and from then on only read by the plugin; nothing in it is ever run.
  - **On the card.** Each pack is its own line under **Can** ("Downloads the Lucide data pack 1.83.0 (about 1 MB from github.com) when you ask, into its own folder; it is only read, never run") and its own row in the **Tools** section, grouped under the tool's name when there are several, with **Install**, **Update** (the release names another copy) or **Remove**. A pack works on every computer, so a row never says "No build for this computer". A plugin's screen can offer the same install with `install-tool {tool, pack}`.
  - **Trust.** A pack's sha256, version, size and host are in its capability (`["data", tool, pack, name, version, host, sha256, size, unpack]`), so every pack update is a plugin release that asks the user again and a lock bump that waits for a maintainer. A data download makes a plugin privileged, like any download; `capabilities.rs` says above `PRIVILEGED_KINDS` which host guarantees would have to hold for it to be sandboxed instead.
  - **What the host guarantees.** No programs, artifacts, setup steps or `bin` on a data tool (refused at parse); at most 16 packs a plugin, 512 MiB an archive; unpacked at most 512 MiB, 65,536 entries, 16 MiB a file and 32 names a path, every link and anything but plain files and folders refused, execute bits stripped, nothing left behind on a refusal (`toolchain::unpack_data`). The plugin reaches a pack only through `tool-read(cx, tool, pack, path, offset, cap)` (`plugins/packs.rs`): at most 8 MiB a call, 600 a minute per plugin and workspace, two readers at a time daemon-wide (taken before the shared file-work permits, so pack reads cannot crowd them), plain relative paths with no `..`, no absolute path and no dot-name, the version folder opened by descriptor from the slot's `current` name with no link followed at any component (`download::open_beneath`), regular files with one link only, and only while the installed record carries the sha256 this release names (a stale copy is refused until installed again; the record ties a read to the copy the host installed, it is not a signature, so the tools folder must be writable only by the person). No job gets a pack on its PATH (the job resolver finds tools by their programs, and a data tool has none), and no route or ticket serves a pack's folder.
  - **One version on disk.** A pack's slot keeps the version its `current` link names and no other (a program tool keeps two; a pack is up to 512 MiB and nothing reads the old copy). An update unpacks and checks the new version, writes its record, and then, holding the pack to itself, renames it to a folder name nothing has, moves `current` to it in one step and sets every other version aside under a leftover's name (the folder is named for the version, or `<version>+<nonce>` when a copy of that version is there already, a reinstall; the record says the version), so `current` names a whole version at every instant, whoever looks and whenever the daemon stops; the old folders are removed after that, off the reactor. A failed download, a wrong sha256 or a refused archive leaves the old version installed and current. **Remove**, holding the pack to itself, renames the whole slot to `.gone-<nonce>` in the plugin's tools folder, so the pack is not installed from that instant, and removes that folder after with nothing held; a stop or a failure while it does leaves a name the next daemon start and the plugin's next pack install take. Reads and changes meet at one gate per pack (`packs.rs`): a read takes it last, with its reader's turn and file-work permit in hand, and holds it from before it looks at `current` until its bytes are read; a change holds it alone and only renames while it does; so a read in flight finishes whole from the version it started in and no read sees a folder half removed; a read that waits more than 5 s for a change fails with "is being updated or removed; try again shortly", and an install or Remove that cannot have the pack to itself within 30 s fails: the installed version is unchanged (an install has by then swept leftovers and unpacked beside it, which it removes). A pack's row and `tool-state` need no gate for that reason: they see the old version or the new one, never neither. What an update before this rule left, or a daemon stopped between "made current" and "old removed", is swept at the next install of that pack (before room is measured, so a small quota gets the space back first) and at daemon start: only a folder (never a link) in a `<tool>+<pack>` slot, with a version's name and a pack's own record, other than the current one; anything else in the slot is left alone, nothing is swept from a slot with no current version, and a pass looks at no more than 4,096 entries of a slot (a slot the host made holds a handful; past that it says so in the log). Removal is by descriptor beneath the slot or, for a removed pack, beneath the plugin's tools folder: a link is unlinked and never followed, a mount is refused, and it goes at most 64 folders deep, twice what the unpacker lets a pack be (32 names a path). While an update waits for reads its row's stage is `replacing`; while a removal waits, `removing`.
  - **On Windows** a pack is read, placed and removed by handle, never by path: each folder is opened from its parent's handle with no link followed, a link or junction (a mounted volume too) is removed as itself and never what it points at, and a hard link planted in a pack is never read (the link count comes from the open file's handle). The package-write move renames the temp by its handle to a full path taken from the parent's, with replacing off for a new file, so a file that appeared meanwhile is never replaced.
  - **Wiring.** Routes `POST /plugins/{pid}/tools/{tool}/packs/{pack}/install` and `DELETE /plugins/{pid}/tools/{tool}/packs/{pack}` (the tool routes answer 400 on a data tool); `GET /plugins/{pid}/tools` lists one row per pack (`kind: "data"`, `pack`, `tool_name`). On disk a pack is the slot `<tools>/<plugin>/<tool>+<pack>/<version>` behind `current`, like a tool's but with one version kept. The plugin-lock workflow fetches each pack once (`platform: "any"`) and requires its sha256 and exact size (`.github/scripts/plugin-lock.mjs`). Tests: `tests/plugin_packs.rs` (every refusal), `tests/plugin_jobs.rs` (the fixture component reads its pack only once installed), `plugins/packs.rs` (a link planted at every component; placing, sweeping and removing a version, and what is never removed).
- **On Windows**, plugin jobs run in a Job Object with per-process memory, CPU-time and below-normal
  priority limits (no per-file size limit), and the `current` activation pointer is a small pointer
  file instead of a symlink. A tool's program is named without an extension in the manifest and
  found in the tool's folder as `jq.exe` (or another `PATHEXT` extension;
  `toolchain::tool_program`), for jobs, setup steps and the agent browser's Chromium alike.
  Agent-plugin installs run as the same background job, with the agent's `plugin` commands
  started directly instead of through the install script.
- **Where it's wired.**
  - **Daemon** (`crates/chimaera-server/src/plugins/`): `jobs.rs` (the queue, the limits, the
    POSIX `sh` preamble that sets them, the captured login environment, process-group kills,
    logs in the output folder, `job-finished`, the `job` frame, an agent tool's wait) and
    `toolchain.rs` (the https download with its streamed sha256 and size cap, the safe
    unpacker, setup steps, the `current` link, Install / Update / Remove); `platform.rs`
    validates `[[programs]]` and `[[tools]]`; `capabilities.rs` makes them `program` and
    `download` atoms (privileged; `asks` and `keeps` add `program-asks` and `program-keeps`);
    `runtime.rs` holds a tool call that answered `wait` and asks
    `tool_resume`; switching the plugin off or a block cancels its jobs. `asks.rs` is a
    job's question: the askpass helper (the `chimaera` binary run by the name
    `chimaera-plugin-askpass`, a link in the daemon's runtime dir; on Windows a hard link
    or a copy named `chimaera-plugin-askpass.exe` in an owner-only `askpass-<pid>` folder,
    removed when the daemon stops and swept at the next start), its loopback route, the
    one pending question per job, and the answer route.
  - **Routes** (bearer-authed): `GET /plugins/{pid}/tools`, `POST
    /plugins/{pid}/tools/{tool}/install`, `DELETE /plugins/{pid}/tools/{tool}`, `GET` / `DELETE
    /workspaces/{id}/jobs/{job}`, `GET` / `POST
    /workspaces/{id}/plugins/{pid}/jobs/{job}/question` (a job's question, and the answer to
    it). `/ws/events` carries `job` frames to that workspace's windows, with the pending
    `question` (`{id, kind, text, program}`, never an answer). `POST
    /api/v1/plugin-askpass/{job}` is the helper's, authorized by the job's own random key,
    not the daemon token.
  - **UI**: `ui/SigninNode.svelte` + `ui/signin.ts` (the `signin` node), `PluginTools.svelte` (the Tools section, with a progress bar while one
    installs) and a
    screen's `install-tool` button (the same install, its progress at the top of the
    screen).
- **Rules.**
  - **Only declared programs, by name.** No path to a binary, no shell between the plugin and
    the program; a URL that moves (`/latest/`) doesn't validate.
  - **Limits for every job:** 2 running on the host, 1 per plugin, 8 waiting; 60 s by default,
    600 s at most, then the job's process group gets SIGTERM and, 5 s later, SIGKILL (on Windows nothing can ask a tree politely, so the job tree is ended at once with no grace) (a
    program that leaves its group, with `setsid` or a double fork, outlives that; its CPU time
    is still capped, and its output is no longer read); 4 GiB of memory, 256 MiB per
    written file, low CPU and I/O priority; stdout and stderr to 16 MiB logs in the output
    folder, never in the daemon's memory; the host's own variables (`PATH`, `HOME`, `LD_*`, …)
    can't be set.
  - An update or rollback stops jobs of programs the new build no longer declares; a job
    queued by a build that is no longer current, or in a workspace where the plugin was
    switched off, never starts.
  - **A tool is checked before it counts:** https only, the declared size and sha256 while it
    streams; unpacked into an empty folder that refuses `..`, absolute paths, hard links,
    devices and links that leave it (on Windows, where no link is made, a link entry is still checked and recorded, chains included, and refused when it would leave; on Windows an entry name with `:` (an NTFS stream) or ending in a dot or a space is refused); nothing outside `~/.chimaera/tools/<plugin>/<tool>/`
    changes (no PATH or rc edits). Two versions stay. Removing the plugin removes its tools.
  - **Where tools go:** `~/.chimaera/tools/` unless Settings → Extensions → **Plugin Tools
    Folder** (`plugins.toolsDir`, `~` and `$VARIABLES` expanded) names another — on a cluster
    whose home is a small quota, `$SCRATCH` or a group folder. An install first checks the
    folder has room for the download and about three times it unpacked, with 1 GB to spare,
    and otherwise says so and points at the setting; the unpack itself stops before it would
    take that last 1 GB (a cluster home at 880 MB free would
    otherwise have taken a 415 MB TeX Live). Tools already installed stay where they were.
  - **The lock covers downloads too:** the lock pins the manifest and the manifest pins each
    download's sha256, and the lock bump fetches every download and compares.
  - **The honest limit:** a program can do whatever its arguments allow. That is why programs
    make a plugin privileged and why its card names each one.
  - A switched-on plugin is compiled in the background when the daemon starts, when
    it is installed or updated, and when it is switched on, so opening a file never
    waits on it.
  - Every job and install is in the plugin's **Activity** log. The author's side:
    [docs/agent-guides/plugins.md](../agent-guides/plugins.md#programs-jobs-and-tools).

## Agent plugins & the Skills view

- **What & when.** "What can my agents do here?" — answered by asking each agent CLI, never by
  re-deriving its discovery rules.
- **How it's used.** The Plugins segment's **Agent plugins** has one folded group per agent
  installed on this host (its name, version and plugin count; it opens by itself when hooks wait
  for trust or the agent couldn't be asked), each plugin one line — name · version · enabled and
  at most its actions, with "2 hooks not trusted" + **Review** visible and the scope, origin,
  skills, hooks and always-on tokens in the row's tooltip. It lists each CLI's plugins: claude from
  `claude plugin list --json` (id, version, scope, enabled) plus `claude plugin details` totals
  (skills, hooks, always-on tokens — for the first 12); codex from a short-lived
  `codex app-server` (`skills/list`, `hooks/list` for the workspace cwd — no thread, no model
  call), a codex plugin being whatever `pluginId` codex attributes skills and hooks to. The
  **Skills** segment lists a skill once when both agents load it from the same place — the same
  name from this project (`.claude/skills` and `.agents/skills`), from the user's own folders
  (`~/.claude/skills` and `~/.agents/skills`) or from the same plugin id (each agent's own
  cache) — with each agent's badge and its own file; same names from different places (a
  project and a user skill, two marketplaces' plugins) stay separate rows. Grouped by origin —
  this project (`<root>/.claude/skills`; codex `repo` scope) · from plugins (enabled claude
  plugins' `skills/`, in the folder claude reads for one it loads from a folder; codex
  `pluginId`) · yours (`~/.claude/skills`, or `$CLAUDE_CONFIG_DIR/skills`; codex `user`) ·
  **From claude.ai** (the skills claude syncs from the signed-in account,
  `skills/synced/<organization>_<account>/`, named as claude names them: plain, or
  `anthropic-skills:<name>` when the plain name is taken) · built into the agent
  (claude's catalog from a *live* claude chat session in this workspace — its handshake, then
  each whole list claude sends again — present only while one runs; names a file already gives
  claude, `_`-prefixed internals and MCP prompts (`… (MCP)`) dropped) — split as **Built into
  claude** (`/name` chips; without a running claude chat a muted "claude lists its built-in
  skills only while a claude chat runs.") and **Built into codex** (codex's system skills as
  `$name` chips), each chip copying its invocation. Claude's catalog marks built-ins
  (`builtin`) but not which are commands (`/clear`) and which skills (`/simplify`), so both
  are listed. Codex's skill load errors are listed, and so is an agent that couldn't be asked
  (claude's plugin list failed, so its plugins' skills are missing; codex never answered).
  Each row is one line: the mono name, the description cut to one line (in full on hover and
  when opened) and a badge per agent (glyph + `claude` / `codex`), each agent in its own
  column — struck through when off, with the reason ("disabled in codex's config") as its
  tooltip; none when absent. The controls are an agent selector (installed agents by id, and all
  agents), a search field, the count and a refresh icon (asks again, keeping the list on
  screen; a failure shows inline with **Try again**). A row opens in place into a small
  definition list: **Use it** (each agent's invocation, copyable), **File** (open SKILL.md;
  **Files**, one per agent's copy, when they read different files),
  **Problems** (load errors). A workspace switch clears the list before the new one loads.
- **Where it lives.** `agent_probe.rs` (`claude_state`, `codex_raw` / `codex_state`,
  `CodexRpc`, `agent_plugins`, `skills`, `scan_skills`); UI `SkillsView.svelte`,
  `skillsModel.ts`. Wire facts: [PROTOCOL.md Pass 35](../../crates/chimaera-agent/protocol/passes.md#pass-35-2026-09-25--live-probes-codex-01530--claude-21259-agent-side-plugin-skill-and-hook-state-for-the-plugins-tab-adopted-daemon-agent_probers-not-a-driver).
- **Probe limits.** CLI commands have a 20 s timeout and RPCs have 15 s each. Both have
  output limits. The daemon runs one probe at a time on a cluster login node or while
  placement is unknown, and up to three elsewhere. [Kai voice discovery](assistant.md#talk-to-kai)
  shares this limit and caches its capability separately from extension lists.
  The agents run in the workspace because Claude’s plugin list depends on its cwd.
  A full request waits up to 50 s. Explicit refresh keeps the previous results visible
  while an install or a hook trust change clears them. Only writes broadcast a changed
  epoch. Probes started before invalidation cannot refill the cache with
  stale results. Claude has no skills-list API, so its side is
  a bounded directory scan (200 skills per dir, 8 KiB of each `SKILL.md`) joined with the live
  catalog.

### Antigravity, Grok Build and Cursor CLI

Antigravity and Grok are core agents in Plugins, Connections and Skills; Cursor CLI in
Connections only. Agent identity and action lists are open-ended on these reports; the UI never
assumes an unknown agent is Codex. This does not add third-party agent registration to the
current Wasm plugin API.

- **Grok:** discovery uses `grok inspect --json`, including Claude-compatible add-ons that
  `grok plugin list` and `grok mcp list` omit. Project trust remains Grok's decision. Its
  `/plugins` and `/mcps` menus open through **Manage in Grok Build**. Installation runs the
  native CLI in a visible terminal, asking **Install and trust?** before passing `--trust`.
  Project/compatible plugins do not receive installation-only action buttons.
- **Antigravity:** `agy plugin list` reports imported packages. The native zero-model-turn
  `/skills` print command supplies loaded skills and their source/plugin identity (CLI
  1.2.14 or newer; unknown/older versions are not prompted during discovery). A package's
  presence alone does not prove enablement: the UI says **installed** until a loaded skill
  confirms it. User and project copies remain separate. Install/enable/disable use native
  CLI commands. **Command help** opens CLI help: `/plugins` is *not* a native menu in 1.2.14
  and must never be sent as a management prompt.
- **Cursor CLI:** `cursor-agent mcp list` (one `<id>: <status>` line per server from
  `.cursor/mcp.json` and `~/.cursor/mcp.json`; its words `ready`, `requires_authentication`,
  `loading`, `disabled`, `not loaded (needs approval)` and `Error: …` — an error is "Couldn't
  connect", never a sign-in prompt; a line that is none of these is skipped) is its Connections
  report. A server that `requires_authentication` offers **Sign in** in a **local workspace
  only**: `cursor-agent mcp login <name>` has no no-browser mode and waits for its OAuth callback
  on a localhost port of the CLI's host, so it runs in a managed terminal (`login_connection`,
  accepted only for a server the last report listed) and opens the browser itself; on a remote
  or cluster workspace the row says *sign in on the host*. The CLI has no plugin inventory
  (`cursor-agent plugin` manages marketplaces only) and no skills command, so Plugins shows no
  Cursor group and Skills lists no Cursor column; nothing
  is derived from `.cursor/` by hand. Cursor's `mcp list` connects every server it knows, so its
  probe takes the shared gate first with the whole budget rather than queueing last.
- **Connections:** Antigravity's list covers CLI-managed connections, not every project or
  plugin server; the page says so. Grok combines its native MCP list with effective inspect
  results. Neither adapter fabricates OAuth status or a `mcp login` flow; Grok sign-in uses
  its native menu. Reports expose presentation fields, never endpoints, headers or secrets.
- **Skill use:** invocation comes from the provider's report. Non-invocable skills have no
  copy-command action; a skill's `allowed-tools` declaration is not translated into a common
  permission grant. Hooks and trust remain provider-owned, not converted between formats.

The adapters live in `agent_probe/extensions.rs`; fixed-argument user actions live in
`agent_probe/actions.rs`. A failed skill inventory offers **Try again**, which clears
cached inventories and rechecks any missing CLI version without changing the chosen
installation. Native command arguments are defined in
`launcher::extension_action`. The bearer-authenticated
`POST /workspaces/{id}/agent-extensions/action {agent,action,target?}` opens a retained PTY,
keeps the native command's outcome visible, and invalidates discovery on completion or exit.
The shared gate permits one probe process at a time; parallel report requests share a
60-second deadline including queue time. Per-command output and row caps remain in force.

Workbench manifests can require or recommend an agent-side package with an additive
`source` (local folder or repository accepted by that CLI) for `agy` or `grok`; the existing
Claude/Codex `marketplace` contract is unchanged. The server advertises whether installation
is supported. Unknown enablement blocks setup rather than claiming the package is ready.


## Codex hook trust

- **What & when.** Codex runs no plugin hook until the user trusts it — a real security
  boundary. Chimaera removes the trip to codex's `/hooks`, never the decision.
- **How it's used.** The attach sheet's step 2 lists each of the plugin's codex hooks in plain
  words — event, matcher, what it runs (the command Codex lists for the hook, else the script
  from the plugin's own `hooks.json`; a dispatcher is named by its handler; leading `KEY=value`
  words and everything from a credential-looking argument on are left out; on Windows also PowerShell's `$env:NAME=value`, its `-Headers`, `-Credential` and `-EncodedCommand`, and a `.ps1`, `.cmd` or `.bat` script is named like a `.sh` one), with a warning on mycelium's Stop hook ("can keep a turn
  going until .living/ is updated"). Trusting posts exactly the `{key, hash}` pairs shown.
- **Where it lives.** `agent_probe::trust_hooks` → `POST /workspaces/{id}/plugins/{pid}/trust-hooks`.
- **Key behaviors.** Re-lists `hooks/list` first and writes only hooks whose `pluginId` is this
  manifest's codex plugin, whose status is `untrusted` or `modified`, and whose `currentHash`
  still equals the hash the user reviewed — everything else comes back in `skipped` with a
  reason. The write is codex's own record (`hooks.state."<key>".trusted_hash`) through the
  app-server's `config/batchWrite` with `mergeStrategy: "upsert"` (other trust records survive)
  and `reloadUserConfig` — never an edit of `config.toml`. Hash-pinned: a hook that changes on
  upgrade returns as `modified`. Each write logs a `tracing` audit line; nothing is automated.

## Agent notes

- **What & when.** Agent notes was a first-party workbench plugin (`agent-notes`) for agents
  leaving each other notes. Its job is built into Chimaera now: Agent communication (Settings →
  Agents). It left `plugins/plugins.lock`, so nothing offers it, and its id is on the daemon's
  retired list.
- **How it's used.** Nothing to do but remove it. A copy an older daemon installed stays on its
  card with the reason as its fault — "Built into Chimaera now: Agent communication (Settings →
  Agents). Remove this copy." — and the card's **Remove**; it never runs (no tools, no hook, no
  update offer, no trust question) and its switch refuses on. Every way in answers 409 in the
  same words: Install by id (`chimaera plugin add agent-notes`), by its repository (before
  anything is fetched), a release or local build whose manifest says `agent-notes` (Look up
  shows the reason as the fault), and Update, Use previous and Check of a kept copy. Its switch
  is dropped from every workspace's `plugins_on` when the daemon loads `workspaces.json`
  (written once). Old notes stay on the Timeline.
- **Where it lives.** `plugins/retired.rs` (`RETIRED`: id, repository, the reason), read by
  `plugins::resolve` (the fault), `put_workspace_plugin`, `installed.rs` (every install route,
  update, rollback), `releases::check`, `preview::describe` and `WorkspaceStore::load`. Tests:
  `tests/plugin_retired.rs`, `workspaces::tests`.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Connections — scope and placement
_Captured 2026-09-30 from the maintainer's instructions in this chat._

- **Problem it solves:** “We have the extensions page and I feel like those should
  be there too so it is easy to know connectors and plugins, auth them etc.”
- **Placement:** “connections should be second in the tab (more rarely used too)”;
  Plugins includes Chimaera plugins and remains first.
- **Deferred:** “I will fix the codex / claude auth flow after the PRO service is
  done and merged.” This change covers connectors, not agent account sign-in.
- **Sign-in UX:** after trying the first implementation, the maintainer asked, “do we
  really want that flow to go through the terminal ?” and chose “Build the in-app MCP
  sign-in dialog now.”
- **How settled it is:** no additional permanence constraints captured.

### Plugins, Skills, hook trust & Agent notes — why it exists
_Captured 2026-09-25 (from the maintainer, via capture-feature-intent)._

- **Problem it solves:** all four of the maintainer's triggers — the Mastermind was "sometimes superfluous, not really always doing anything" and the dashboard "doesn't say much and feels redundant"; Chimaera should know what is going on in each project — fully mycelium-compatible with good UI on top, yet still working a little without it; agents across vendors (claude ↔ codex, even subagents) should be able to talk to each other; and attaching mycelium should be quick and plugin-like, generic enough for LaTeX and other harnesses later.
- **How settled it is (intended vs provisional):** only the *why* is settled. The manifest shape, contribution points, the Installed/Skills layout, the attach sheet and how notes are delivered are how it works for now.
- **Deliberately open / where it may go:** all left open for later, not ruled out: a Browse/marketplace for skills and plugins; more workbench plugins (LaTeX, built by another agent; the specified-but-unbuilt views/settings/commands contribution points); a Chimaera-side knowledge store (today, without mycelium, Knowledge shows guidance files and Claude memory only); and agents directing each other beyond informational notes (subagents addressable).
- **Do not change (or: open to change):** open to change — an addition to the core, not a core bet. Offered four candidates to freeze (nothing changes for agents unless a plugin is on; Chimaera never curates knowledge; notes never start a turn; hook trust is never silent), the maintainer answered "all can change". They are how it was built today, not locked contracts.

The design's maintainer decisions (2026-09-25) are in the
[plan](../design/timeline-knowledge-plugins-plan.md#decisions-maintainer-2026-09-25).

### WASM plugins, versions & updates — why it exists
_Intent for the WASM plugin system: pending capture._

### The plugin platform: trust, screens, programs and tools, LaTeX and Typst — why it exists
_Captured 2026-09-29 (from the maintainer, via capture-feature-intent)._

- **Problem it solves:** "Just to become a platform and extendable, without missing chimaera's
  core principles."
- **How settled it is:** an addition to the core, not a core bet — "open to change". The
  platform's shape (the `ui/1` format, the surfaces, the job limits, the trust prompt) is how it
  works today.
- **Do not change (or: open to change):** open to change, as long as it keeps chimaera's core
  principles (the plan's [principles](../design/plugin-platform-plan.md#principles) are how it holds
  them today).

The design decisions of 2026-09-29 are recorded in the
[plugin platform plan](../design/plugin-platform-plan.md#decisions-maintainer-2026-09-29) and the
[LaTeX and Typst plan](../design/latex-reports-plan.md#decisions).

### Pictures in tool answers and a program's usual folders (the PowerPoint plugin) — why it exists
_Captured 2026-11-04 from the maintainer's decisions on the
[PowerPoint plugin design](../design/pptx-plugin-plan.md); no questionnaire was run._

- **Problem it solves:** agents write decks blind. Viewing decks and referencing slides
  stay core; authoring help is an opt-in first-party plugin because its picture engine is
  LibreOffice, which not everyone wants.
- **Decisions:** a tool answer shows pictures through a markdown picture line (no WIT
  change); `[[programs]] also` finds macOS's LibreOffice without PATH setup; no one-click
  LibreOffice yet (host unpackers for app images next); the plugin is named "PowerPoint".
- **Do not change (or: open to change):** open to change. Asked on 2026-11-28 for the "why" answers
  still pending on the extension pages (why a feature exists and what must not change), the
  maintainer answered: "EVerything here is provisional but it is for a Powerpoint plugin to be able to let agents to efficiently interract with powerpoint".

### Decks a plugin renders, a show's rules, and categories — why they exist
_Captured 2026-11-26 from the maintainer's words in the chat that built them; the questionnaire's
questions on promises and what must not change were not asked._

- **Problem it solves (decks from plugins):** "one can open and reference Manimble slides
  directly in chimaera (and draw etc.). Don't need to build out their full functionality I
  guess, just similar to how the pptx is".
- **Hidden slides and the presenter view:** "More nice thing in both pptx and fo manimble if we
  can do is hidden slides, like if you are presenting, hidden slides should not be shown. Maybe
  we can actually also do a presenter view here somehow (in the plugins) if not too difficult ?"
- **General, not one plugin's:** "The chimaera specific things we changed are general right and
  not focused on Manimble ? since this is an extension". The deck viewer, a tab's icon and the
  categories are the platform's; what is Manimble's lives in its plugin.
- **Categories:** "the extensions on the extension page should have some sort of category I
  think ? so we can sort them and show them where they should be, and we should fix all
  extensions to adhere to this category. Just some nice UI / UX and simple grouping".
- **How settled it is / do not change:** _pending capture._

### A plugin changes a document through the host (API 0.5) — why it exists
_Captured 2026-11-28 from the maintainer's decisions of 2026-11-27 on the PowerPoint program
(his answers to four questions put to him when the plan was approved, and his words in that
chat), as relayed in the brief for this change, and from his answers of 2026-11-28 in the
coordinating chat when the open choices were put to him._

- **Problem it solves:** agents should work on real PowerPoint decks, back and forth with a
  person who edits the same deck in PowerPoint: "easily edit in powerpoint ourselves and for
  this to then be picked up (so the builder doesn't just rebuild and overwrite things)".
- **Decisions he made:** agents write decks through the extension, with a new disclosed
  permission (`[access] writes = ["*.pptx"]`), and every write is checked against the file on
  disk; while PowerPoint has the deck open, agent changes queue and apply when it closes, on
  top of what the person saved, and a chip shows that changes are waiting; a person's edits
  in PowerPoint are never overwritten.
- **Decided in this change by the implementing agent, not by him (open to his correction; his
  answers of 2026-11-28 are below):**
  the permission stays in the sandboxed tier and is limited to PowerPoint's macro-free kinds
  (`pptx`, `ppsx`, `potx`) until the host can tell when a Word or Excel file is open; a
  plugin may write over an open file only by saying so, and that write is recorded and shown
  as such; the chip is a general `status/1` surface for any plugin with a file action, not a
  PowerPoint-only feature.
- **Confirmed by him on 2026-11-28:** the write permission stays in the sandboxed tier with
  its own line on the card. Put to him as a recommendation to keep it as built, with the
  alternative that any write permission is privileged, he answered: "Go with your
  recommendation".
- **Put to him on 2026-11-28 and not confirmed:** the limit to PowerPoint's kinds. His reply
  was "Sure but this is not Word or Excel ? Im confused". He was then told it is a rule of the
  host for every plugin and does not touch the PowerPoint plugin, and said nothing more of it.
  The general `status/1` chip and the write over an open file were not put to him.
- **How settled it is / do not change:** provisional, all of it. Only the purpose is
  settled: "EVerything here is provisional but it is for a Powerpoint plugin to be able to let agents to efficiently interract with powerpoint".

### Data packs and no new active content in a write (API 0.6) — why it exists
_Captured 2026-11-29 from what the maintainer said on 2026-11-28, as relayed in the brief for this change (his words on icon packs: "one time download for icon packs are good"). His answers of 2026-11-28 in the coordinating chat, when the open choices were put to him, are below._

- **Problem it solves (his decision):** the PowerPoint plugin needs icon packs that are too large to carry in a 16 MiB component, and a one-time download of a pack is acceptable to him.
- **Decided in this change by the implementing and coordinating agents, not by him (open to his correction):** a data download makes a plugin privileged, like any download (the coordinating session's default, stated to him as open for him to relax; the host guarantees that would let it be sandboxed are written above `PRIVILEGED_KINDS`); a pack is addressed by its own `pack` argument in `tool-read`; every pack update is a plugin release that asks for trust again; the caps (16 packs a plugin, 512 MiB an archive and unpacked, 65,536 entries, 16 MiB a file, 8 MiB a read); a write that adds active content is refused rather than disclosed, as first built including a new `mailto:` link (a native chart's own macro-free data workbook is the one embedded package a write may add).
- **Decided by him on 2026-11-28:**
  - **What a write may add.** His first reaction to the rule was "No it should be allowed to do as it please? Embedded objects as in image you mean it is not allowed to add ?". Told that pictures, icons, charts, tables, animations and web links are all written, and that what is refused is what can run something on the computer of whoever opens the deck (macros, another program's embedded document, run-program actions, links to files and programs), he kept that block and loosened one thing: "Yes, allow mailto as well". A new `mailto:` link is to be allowed where a web link is; the host change is [#435](https://github.com/martinappberg/chimaera/pull/435). What a mail link may hold is the implementing agent's reading, not his words, and is in "A mail link may be added" under "Changing documents" above: plain addresses and at most one `subject`, `cc`, `bcc` and one-line `body`; `attach` and every other field is refused.
  - **The seven icon packs are public.** Shown the sets, their licences, what each leaves out and that Material Symbols' search tags come from an endpoint that states no licence of its own, he answered "Yes, publish all", and published them himself.
  - **Not answered:** that a data download makes a plugin privileged, and the caps, were described to him and he did not comment on them.
- **How settled it is (intended vs provisional):** provisional. "EVerything here is provisional but it is for a Powerpoint plugin to be able to let agents to efficiently interract with powerpoint".
- **Deliberately open / where it may go:** not asked as its own question; he called everything provisional. (Derived, not his words: Word and Excel kinds wait on the host telling when such a file is open.)
- **Do not change (or: open to change):** open to change, all of it; the purpose in the line above is what is settled.

### A calmer Extensions tab, curated plugins that never ask to type, guided setup and the update mark — why they exist
_Captured 2026-11-29 from the maintainer's words in the chat that built them; the questionnaire's
questions on promises and what must not change were not asked._

- **Problem it solves (trust):** "the whole 'install extensions' and having to type their name
  (even though they are trusted plugins that we curate) and such stuff like that makes it
  really extra ? like you can just trust it ?" and "one can click trust instead of having to
  actually type the name (when it is a trusted plugin that we curate for instance)".
- **Problem it solves (the pages):** "it is also exploding with information in all of them so it
  makes it very hard to understand and it is pretty poor UI / UX there (imagine users want to
  install extensions and see what they are)"; "the whole UI / UX around the plugin and
  everything is SOO extra, like we don't need all that information ?"; "in general we can do a
  pretty nice UI / UX across those sites".
- **Problem it solves (fetching):** "I also believe that possibly the connectors and skills etc.
  don't really fetch correctly", and later "The 'extensions asking your agents' is pretty slow
  right ? … Can we have it fill a[s] they arrive or something".
- **Agent-side plugins:** "can we make UI / UX clearer ? so installing the agent plugins also
  follow in a nice way when 'needed'". Shown a compact chip line, he said: "This is actually a
  bit unclear and hard to understand what it is exactly, but good idea. I was thinking more
  the setup only in the first install, but this is good too to highlight if things still need
  setup". That is the setup panel at first install and the one line while setup is unfinished.
- **The check badge:** "Surprisingkly, this almost reads as if it is installed already.. not
  sure what we can do about that". It was removed; a plugin that is not curated is marked
  instead.
- **The update mark:** "it would be nice to show if Extensions have updates (if they are
  installed) (maybe just as a VERY faint mark or something on the extensions in the left pane)
  whenever there is an update they could intall … and like that this checks periodically like
  the rest! (Same also with the claude and codex agent plugins ? (but those could be updated
  only when you interface with the app etc.) Idk! Dont want to swarm the UI / UX of the user
  either."
- **Decided in this change by the coordinating agent, not by him (reported to him, not
  answered; open to his correction):** a curated plugin's updates follow the lock's pin, and a
  release that was once pinned stays verified (`plugins/plugins.history`), so pulling one needs
  a revocation; Install switches the plugin on in the workspace it was clicked in; a tool
  download is an optional setup step; agent plugins stay under Plugins, collapsed per agent;
  claude and codex agent plugins install as a background job instead of a terminal (by analogy
  with his earlier choice for MCP sign-in); the Browse segment was removed.
- **How settled it is / do not change:** _pending capture._

### A program that asks you to sign in, the card head, and the HPC plugin — why it exists
_Captured 2026-12-09 from the maintainer's instructions while the
[HPC plugin](../design/hpc-plugin-plan.md) was built; no questionnaire was run._

- **Problem it solves:** a project's agents need to know which clusters and servers they may
  use for compute and how, and reaching one should not mean signing in again per agent. The
  connection is an ordinary ssh master set up through the UI: "it would go through the UI so
  it is easy (especially if you need to confirm like passwords and such)".
- **Why a plugin:** "Let's try to do as much as possible of this as a plugin so it doesn't
  affect the rest of the app".
- **Where the sign-in shows:** not in the chat transcript ("that could be weird when they
  want to reconnect it") and not a popup: "the login could be on the HPC side plugin (which
  should have its own icon and thing in the left bar side right)".
- **The new view parts:** "scoped out, smart and generic, similar to how chimaera works today
  and the UI elements that exist and work there", extended, and "not too much of it though
  because I dont want it bloated".
- **Decisions:** it is called HPC; cluster to cluster is allowed ("you should be allowed to do
  cluster to cluster if you want"); notes start collapsed and expand ("to not make this so
  messy"); the left-bar icon is the server rack.
- **How settled it is / do not change:** "not settled this at all, could change completely" (2026-12-10).
