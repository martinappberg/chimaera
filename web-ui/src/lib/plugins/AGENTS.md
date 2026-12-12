# web-ui/src/lib/plugins — the Extensions tab + the attach sheet

Orientation for coding agents. The client half of the plugin seam (design:
[docs/design/timeline-knowledge-plugins-plan.md](../../../../docs/design/timeline-knowledge-plugins-plan.md)
§6, §6.2, §6.4, §6.6). Parent map: repo-root [AGENTS.md](../../../../AGENTS.md).
The daemon side is `crates/chimaera-server/src/plugins/`. All detail, by topic:
[REFERENCE.md](REFERENCE.md).

The user sees the **Extensions** tab, three equal segments: **Plugins** ·
**Connections** · **Skills**. Only the words changed: the layout surface id, the
wire (`{v:"plugins"}`, `/api/v1/plugins`), the store and these file names stay
"plugins". Its glyph, a plugin's rail row and tab icon, and the rail's update dot:
[the Extensions tab](REFERENCE.md#the-extensions-tab).

## For extension authors

Use the [workbench-plugin guide](../../../../docs/agent-guides/plugins.md) and its
[API 0.2 starter](../../../../docs/agent-guides/plugins.md#minimal-api-02-plugin).
A plugin returns semantic `ui/1` trees, not a bundle (except a 0.3 `web` node). Keep
the renderer and routing generic; domain behavior belongs in the plugin
repository. A new node or host/client contract updates the SDK/guide, the host
validator, `ui/screen.ts` and `UiNode.svelte` together, verified live
([details](REFERENCE.md#for-extension-authors)).

## File map

One line each; the full ownership per file is in the
[reference](REFERENCE.md#file-map-in-full).

| File | What it owns |
|---|---|
| `store.ts` · `pluginActions.ts` | Wire types, normalizers and fetchers for every plugin route; the workspace's plugin status, the rail mark's inputs, the attach-sheet request. `store.ts` rides the entry bundle (500 kB cap): Extensions-only code goes in `pluginActions.ts`, reached by a dynamic import. |
| `extensionUpdates.ts` | Pure: the rail's update count and tooltip, `agentSideActionable`. Loaded after the first paint. |
| `PluginsView.svelte` · `RefreshButton.svelte` | The tab shell: the fixed header with the segments, one scroller per view; follows agent probes as a `probeFollow.ts` chain. |
| `probeFollow.ts` | Following the daemon's agent probes as they answer (`partial=true`, the `have=` long poll, capped asks); `settleWithin` / `readyToAct` before a primary action. |
| `InstalledView.svelte` · `categories.ts` · `NoticeMark.svelte` · `AgentExtensionControls.svelte` | The Plugins segment: categorised cards, **Add from GitHub…**, policy warnings, one folded **Agent plugins** group per installed agent. |
| `PluginCard.svelte` | One card: a folded row with one primary control and the "…" menu; the `details` snippet; attention callouts; the in-card setup panel; `preview` mode. |
| `TrustDialog.svelte` | The trust prompt for a `TrustNeeded` 409; a curated ask has no warning or typed name. |
| `references.ts` | Plugins' `references/1` as sources of the shared id registry. Its own chunk: App loads it once a plugin is on in the workspace (`referenceSourceLoader`), and it starts with a full read, so a frame before the load is not lost. |
| `platform.ts` | The platform's client half: claims, actions, views, Turn on offers, Open with, the platform fetchers and tools, platform frames, opening views. |
| `ui/` | `ui/1` screens: `UiNode`, `PluginScreen`, `DeckNode` + `deck.ts` (the `slides` node), `PluginTab`, `WebNode` + `webViews.svelte.ts` + `webCalls.ts`, `PluginFileGate` + `FileStatusChip`, `SigninNode` + `signin.ts` (the `signin` node: a job's question and the answer route), `screen.ts`, `icons.ts`. |
| `editorMarks.ts` | A plugin's `diagnostics/1` as editor marks in `previews/CodeView.svelte`. |
| `PluginTools.svelte` | A card's Tools section (program tools and data packs); `compact` in the setup panel. |
| `PluginSettings.svelte` | One plugin's declared settings and output folder, on the card and in `settings/PluginsSettings.svelte`. |
| `ActivityDialog.svelte` · `activityPackage.ts` | "…" → **Activity…**, in words, including `package-write` entries. |
| `fileStatus.ts` | `status/1` lines above a file: read defensively, followed per file, no polling. |
| `requirementsModel.ts` | Pure: `requires` / `recommends` × the agents report → per-agent rows, `agentSideBlocks`, `sheetText`, `hooksAwaitingTrust`. |
| `nextSteps.ts` · `setupPanel.ts` | Pure setup plan (`setupPlan`, `left`, `requiredLeft`); the panel's memory per host + plugin. |
| `agentInstall.ts` · `InstallStop.svelte` · `InstallFailure.svelte` | The ONE path for an agent-side install or update: a background daemon job, per-row state, Stop, failure Details. |
| `installCopy.ts` | Pure: the card's and the sheet's words. |
| `glyph.ts` · `ExtensionsGlyph.svelte` | The pixel-grid Extensions glyph; the component is the only way it is drawn. |
| `SkillsView.svelte` · `skillsModel.ts` | Every skill each agent can use here: grouped, searchable, per-agent badges. |
| `ConnectionsView.svelte` · `connections.ts` · `ConnectionDialog.svelte` | The Connections segment ([reference](REFERENCE.md#connections-segment)). |
| `AttachSheet.svelte` | The one attach sheet App hosts: install, agent plugins, hook trust, workspace setup; re-checks on every open. |

## Invariants / gotchas

- A full `PluginScreen` registers with `shared/visualView.ts` for Kai's on-demand focused preview. Embedded viewers can register their own pixels. `WebNode` delegates to the native view's snapshot while shown. Compact chips and embedded browser frames are excluded.

- **Show only what an agent reports and advertises:** never default an unknown
  agent to Codex or offer actions it did not list ([agent reports](REFERENCE.md#agent-reports)).
- **Connections is second; Plugins is the default.** Its polls read an in-memory
  snapshot only while visible, and no status from before an action overwrites
  its result ([connections](REFERENCE.md#connections-segment)).
- **The header is fixed across views;** hidden views park with `opacity: 0` +
  `inert` and keep their scroll ([header](REFERENCE.md#the-fixed-header)).
- **Plain words on the card;** one primary control per state, state shown not
  said ([words](REFERENCE.md#plain-words-on-the-card)).
- **An agent reports one row per installation.** The same plugin id can come
  back at user and project scope: rows are keyed by index + id, and
  `requirementsModel.ts` lets an enabled copy answer for the plugin.
- **Agent state comes from the agents;** an ambiguous short name stays unknown,
  and setup is never silently skipped ([agent state](REFERENCE.md#agent-state-comes-from-the-agents)).
- **Never list an agent that isn't installed on this host.** A
  recommendation for it says nothing; a requirement none of the listed
  agents here can meet says so once. `requirementsModel.ts` owns this rule —
  change it there, with its test.
- **What a plugin adds is on every card before its Install is clicked**
  ([what it adds](REFERENCE.md#what-a-plugin-adds-before-install)).
- **Install means use it here.** After Install from a workspace's tab,
  `pluginActions.ts::switchOnAfterInstall` switches it on through the switch's own
  path, unless it needs setup (`setup` and not detected), trust, or is held
  or faulted — then it stays off; it never opens a prompt.
- **External links** (the name → `homepage`, "what changed", the agent
  plugin's page, Open on GitHub) go through `openInSystemBrowser` and render
  only for http(s) URLs (`isWebUrl` / `marketplaceUrl`), with
  `rel="noopener noreferrer"`.
- **Keyboard:** every control is a real button or link with the global
  focus ring; the "…" menu opens on Enter, walks with the arrows, and the
  shared context menu hands focus back to the "…" button on a pick or
  Escape (any `aria-haspopup="menu"` opener gets that).
- **Hook trust is never automated.** The sheet lists what codex will run and
  posts only the hashes the user saw; the daemon writes only those whose
  current hash still matches.
- **Agent plugins install through the CLIs' own commands, as background daemon
  jobs;** nothing installs without the user's click, and the agent's report, not
  the exit code, says "installed" ([installs](REFERENCE.md#agent-plugin-installs-run-in-the-background)).
- **Canonical vocabulary**: `/name` for claude, `$name` for codex; plugin ids
  as the agents report them.
- **Versions, sources and verification come from the daemon;** an available
  entry installs the pinned version, and the daemon never downloads on its own
  ([versions](REFERENCE.md#versions-sources-and-verification)).
