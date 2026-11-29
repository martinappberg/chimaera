# web-ui/src/lib/plugins — the Extensions tab + the attach sheet

Orientation for coding agents. The client half of the plugin seam (design:
[docs/design/timeline-knowledge-plugins-plan.md](../../../../docs/design/timeline-knowledge-plugins-plan.md)
§6, §6.2, §6.4, §6.6). Parent map: repo-root [AGENTS.md](../../../../AGENTS.md).
The daemon side is `crates/chimaera-server/src/plugins/`.

The user-facing surface is the **Extensions** tab (page title, pane tab label,
quick-open entry — "plugins" and "skills" still find it — and the dock row),
with four equal segments: **Plugins** · **Connections** · **Skills** · **Browse** (disabled,
"later"). Only the words changed: the layout surface id, the wire
(`{v:"plugins"}`, `/api/v1/plugins`), the store and these file names stay
"plugins". Its glyph (2×2 cells, the top-right a plus) is `glyph.ts`, drawn
only through `ExtensionsGlyph.svelte` by PaneTabs, App's rail row and
QuickOpen — not in `shared/icons.ts`, which `prebuild` regenerates from Tabler.
A tab view that asks for it (`[[views]] rail`, 0.3) gets a sidebar row beside Knowledge while its plugin is on in the workspace (`platform.ts::railViews`, drawn in App.svelte's rail: its icon, its title, opening or focusing the tab). A plugin's own tab wears the icon its view names (`[[views]] icon`, a name
from `ui/icons.ts`, the set `ui/1` screens draw from) and falls back to that
glyph.

Agent plugin/skill/connection reports accept namespaced identities and explicit supported
actions. Never default unknown agents to Codex, synthesize `$skill` syntax for them, or show
management actions they did not advertise. Antigravity/Grok native discovery has its own
limits: `notice` explains partial inventories and `enabled: null` means only installed.
Cursor CLI appears in Plugins (a notice only — its CLI lists no plugins or skills) and in
Connections (`cursor-agent mcp list`); a row with `login_terminal` offers **Sign in**
(`agentExtensionAction(…, "login_connection", name)`, a managed terminal) in a local workspace
only — the CLI waits for its OAuth callback on its own host — and reads *sign in on the host*
on a remote one; never the in-app job.
`AgentExtensionControls.svelte` opens verified native actions in a retained terminal;
Antigravity command help never sends `/plugins` as a model prompt.

## For extension authors

Use the [workbench-plugin guide](../../../../docs/agent-guides/plugins.md)
and its [API 0.2 starter](../../../../docs/agent-guides/plugins.md#minimal-api-02-plugin)
to add a plugin. A plugin declares views/file kinds/actions/settings in its
manifest and returns semantic `ui/1` trees; its component does not ship a
Svelte or JavaScript bundle — except a 0.3 plugin's own page for a drawing
area, the `web` node ([web views](../../../../docs/features/web-views.md)). Keep the renderer and routing generic. Domain
behavior belongs in the plugin repository, with the client reusing the core
viewers and theme tokens.

`ui/1` code nodes and Claude Mods share `shared/ExtensionCode.svelte` for bounded,
syntax-highlighted excerpts. Their input formats, action dispatch and runtime
capabilities remain separate; do not reinterpret native Mod handles as plugin actions.

For a new node or host/client contract, update the SDK/guide and host validator
alongside `ui/screen.ts` and `UiNode.svelte`. Follow existing unknown-node
fallbacks, untrusted-markdown sanitization, built-in action handling and
visibility-aware work. Verify every affected slot live at narrow/wide widths,
in light/dark and with the keyboard; a passing Vitest/type check does not
establish that a screen's layout or interaction works. The guide's
[worked examples](../../../../docs/agent-guides/plugins.md#worked-examples-and-acceptance-checks)
point to the fixtures and expected outcomes.

## File map

| File | What it owns |
|---|---|
| `store.ts` | Wire types + fetchers for every plugin route (workspace plugins, `PUT …/{pid} {on}`, agent-plugins, skills, install / setup / trust-hooks; the plugin routes `POST /plugins/install`, `POST /plugins/{pid}/install` (a first-party plugin at the version chimaera pins), `/plugins/{pid}/update` · `rollback` · `check`, `DELETE /plugins/{pid}`, and the two reads before an install: `fetchPluginDetails` — `GET /plugins/{pid}/details` — and `previewPlugin` — `POST /plugins/preview {github}` —, both answering a `PluginDetails`: the card wire plus `release_url` and `download` (`{wasm_bytes}` or null), normalized by `normalizeDetails`), the active workspace's reactive plugin status (`workspacePlugins`, `knowledgeProviderActive`, `knowledgePlugin` — the installed plugin with `provides.knowledge`, the active one first; core never picks a provider by id —; `changeWorkbenchPlugin` runs one change, `installWorkbenchPlugin` one install from a repository (a `version` too: the card's Reinstall) and `installFirstPartyPlugin` one pinned install, each re-syncing the cards and Knowledge; `checkedAt` — when this page last ran Check for updates per plugin; `expandedPlugins` — the available cards opened, by id, for this page's life only, never localStorage — with `toggleExpanded`, which fetches the details once into `pluginDetails` (keyed by `detailsKey`: id + the version shown; loading / ok / error, an error asked again on the next open)), `isMissingRoute` (a bare 404 — the daemon predates the route — vs a refusal it explains), and the attach-sheet request (`attachRequest` / `openAttachSheet` / `closeAttachSheet`) that App.svelte hosts as ONE modal for every surface. `WorkspacePlugin` carries the catalog wire: `version` (installed, or the pinned one for an available entry), `api` (`""` when null), `source` (`installed` / `available`), `installed`, `first_party`, `verified`, `requires` + `recommends`, and — null when absent — `description`, `homepage`, `requires_summary`, `recommends_summary`, `sha256_wasm`, `repo`, `pinned_version`, `local_path`, `path`, `previous`, `update`, `fault`. `normalizePlugin` defaults all of it for an older daemon (`installed` = `source !== "available"`). Trust (docs/design/plugin-platform-plan.md §2): every entry also carries `tier`, `caps`, `can` (the Can list: `{text, privileged}`), `standing` (`verified` / `trusted` / `untrusted`; an older daemon reads as verified), `hold` (why it can't run on this host: `{kind: blocked, level, reason}` / `{kind: policy, reason}` / `{kind: untrusted}`) and `skipped_version`; the workspace list carries `policy` (`pluginPolicy`). `json()` turns a 409 carrying `trust` into `TrustNeeded` (its `ask`, `normalizeTrustAsk`); install / update / rollback take the confirmed digest as `trust`; `trustChange` runs Trust (`{caps}`), Use anyway (`{allow_block}`), Withdraw trust and Skip this version, re-syncing like the other changes; `fetchPluginActivity`. |
| `PluginsView.svelte` | The tab shell: a fixed header — "Extensions" and the "on <host>" chip ("Extensions and connections on this host"; a long name ellipsizes) on the left, the `Segmented` Plugins · Connections · Skills · Browse in the far corner (equal widths via a `:global(.seg)` grid sized by its widest label; Browse disabled "later"); at a tab width ≤ 720px the bar drops under the title — then one scroller per view below it, each view's lead line at the top of its own body; fetches agent-plugins / connections / skills for the shown segment on show and on return. |
| `InstalledView.svelte` | The Plugins segment's list: **Chimaera plugins** grouped by category (`categories.ts`: the daemon's ids with the page's words and order, Other last, a plain list when nothing is categorised; first-party first within a group, then the daemon's order) as `PluginCard`s — "looking for plugins…" while the first list loads, "Nothing installed yet — pick one above." when nothing is installed — then the **Install from a repository** form (label, an `owner/repo` field, **Preview** (secondary) and **Install** (primary), both enabled once something is typed, one help sentence, the outcome line or the daemon's refusal — a Preview refusal too) and under it the previewed release as a `PluginCard` in `preview` mode (its Install installs the previewed repository; done, the preview gives way to the new card and the outcome line), the one Remove `ConfirmDialog`, and **Agent plugins**: one quiet group per agent (name + its version, cleaned of "(Claude Code)" / "codex-cli"; "claude has no plugins"; "codex isn't installed on this host"), each plugin one row in fixed columns — name + version · scope, what it brings (skills · hooks · tokens) or "2 hooks not trusted" + **Review** (the attach sheet of the chimaera plugin that asks for it), enabled / disabled. Owns the minute tick for the "checked …" lines (only while shown and after a check). |
| `PluginCard.svelte` | One card; **an available card expands to the fetched manifest**. Head: tile · name (a link to `homepage`, via `openInSystemBrowser`) · the check badge when `first_party` ("Verified by the Chimaera maintainers") · version (tooltip "chimaera pins x" when a first-party copy runs another) · "local build" tag · on the right ONE primary control — **Install** (available) or the `Switch` with its state in words ("active here" / "on · not set up here yet" / "off"; disabled while a catalog fault keeps it off) — and the **…** menu (the shared context menu, right-aligned under the button, keyboard-openable): Check for updates · Use previous version (x) · Set up in this workspace… · Open on GitHub · Remove…. Body: summary; the `description` clamped to two lines with "more" (only when it overflows); a `<dl>` — For you / For agents / Here (`hereLine`); the **Agent-side plugin** box per `agentSideBlocks` (the author's sentence, the marketplace page link, one row per agent: state words + at most one action, Install, Update or Review); the update callout ("0.1.2 is available" · "what changed" · **Update**); the fault callout (**Reinstall** when `canReinstall`; "Switching it off and on starts it again." when the fault struck while on); one status line (in-flight words, the outcome, or the error) and "No newer version · checked just now" after a check. An installed card folds the same way (the id in `expandedPlugins`, `toggleExpanded(id, version, false)` — no details fetch): head, summary and chevron, the body — description, For you / For agents / Can, the Agent-side plugin box, the platform block — behind it, while `attentionLines` (the update, fault and hold callouts, the status lines) show either way. An available card is the head and the summary, and its whole top is one button (`.expander`, a chevron right of the summary whose `::before` covers the top out to the card's padded edge; `aria-expanded`, Enter/Space; the Install and "…" buttons, the name's link and the badge sit above the cover) that opens it in place, several at once: "loading…", then the same body through the same snippets (`facts`, `sides`, `faultCallout`) from `/details` — the description in full, For you / For agents, the Agent-side plugin box with each agent's state and no actions (they need the plugin installed) — then `installLine` and a second **Install**; a refusal is its plain sentence. `preview` mode (the repository form's Preview): that body always open, "not installed" where the switch would be, a close button where "…" would be, its own Install at the bottom. |
| `TrustDialog.svelte` | The trust prompt (docs/design/plugin-platform-plan.md §2): opened by whoever caught a `TrustNeeded` (a 409 carrying `trust`) — the card (install from a preview, update, Use previous, the switch, its own **Review and trust**) and the install form. Title and lead from `trustWords` (an update that asks for more is "Allow X to do more?", the running version keeps running), "It would also" (`grown`), then everything it can do ("It can"), a plain warning for a plugin that runs programs (confirmed by typing its name), **Skip this version** for an update. Confirming repeats the change with `ask.caps`; asked again (it changed meanwhile), the dialog shows the new list. |
| `references.ts` | Plugins' `references/1` as sources of the id registry (`shared/references.ts`), beside Knowledge's: `collectReferences` (the surface's items merged per plugin; an id with no span and no view is dropped; a shape with a `view` (0.4) keeps the plugin even with no ids, and `lookup` answers any of its matches with a target opening that view with `argsForMatch`), `pluginSource` (shapes, and `lookup` to targets that preview their span and open it through `openPath`, or open the plugin's view); the wiring re-reads the surface on a workspace or active-plugin change and on a `references/1` surface frame, and unregisters a plugin that stopped publishing. Side-effect import in App. Vitest: `references.test.ts`. |
| `platform.ts` | The 0.2 platform's client half (docs/design/plugin-platform-plan.md §3–§9): `normalizePlatform` (a plugin's `platform` key — `views`, `files`, `actions`, `settings`, `programs`, `tools` — malformed rows dropped; `WorkspacePlugin.platform`), `matchesPattern` (the daemon's `platform::matches`, mirrored), `claimsFor` / `actionsFor` / `viewsIn` (what active plugins draw where), `offersFor` / `declinedOffers` / `declineOffer` (a file an installed plugin switched off here would open: the Turn on offer, Not now per workspace in localStorage), `openWith` / `rememberOpenWith` (the Open with choice per workspace and file kind, localStorage, try/catch), the fetchers (views, actions, file actions, query, surfaces, `fetchDiagnostics`, the output folder and Save to workspace, settings, `fetchTools` / `installTool` / `removeTool`: a tool's `kind` is `programs` (also what an older daemon's kindless rows read as) or `data` (API 0.6), the tools route answers one row per data pack (`pack`, `name` the pack's, `toolName` the tool's), `toolStates` drops a malformed row, an unknown kind and a repeated tool + pack, `toolKey` is a row's identity, and `installTool` / `removeTool` with a pack use `…/tools/{tool}/packs/{pack}[/install]`), `downloadWords` (the card's Downloads line; a data tool's names each pack and never "no build"), `installTitle` (the Install button's tooltip; a pack's says it is only read, never run, with `aboutMegabytes`), `groupTools` (the Tools rows, a data tool's packs together, titled with the tool's name when there are several), `onPlatformFrame` / `platformFrame` (the `view`, `surface`, `plugin` and `job` frames `net/events.ts` routes here), `setViewOpener` / `openPluginView` (App opens the `plugin` tab kind; with `{ws, args}`, a reveal's or a chip's), `viewArgs` / `setViewArgs` (a view's last args per workspace, plugin, view and file, for this page's life: `PluginScreen` renders with them), `mintWebPage` (sends the window's theme for the headless host). Vitest: `platform.test.ts`. |
| `ui/` | Screens in the Chimaera format (`ui/1`). `UiNode.svelte`: every node, recursively (children keyed by position and type); semantic props only; unknown nodes draw their `fallback` or a quiet placeholder; rich nodes reuse the app's viewers lazily (`FileView` with `plugins={false}`, `ImageView`), `diagnostics` reads `diagnostics/1`, `diff` compares two texts or a file with a base (`head`, `index`, `rev:<ref>`, `output:<path>`). `UiNode.svelte` also draws `status` (a process's state as one pill), `segmented` (the app's switch), a callout's `actions`, and the `diagnostics` list's `key` / `mine` / `quiet` / `compact` (counts in its head, rows that open their place, layout notes behind a toggle); rich viewers embed without FileView's path bar (`pathBar={false}`). `PluginScreen.svelte`: one view — render, actions, the built-in actions (`open-file`, `open-view`, `open-url`, `copy`, `save-to-workspace` with its Replace question, `ask-agent` through `referenceNow`, `install-tool`: a progress bar with its stage at the top of the screen, polled from the tools route, a re-render at once and when done), re-render on `view` frames, the width class, `fill` (a file view owns its pane: the screen is at least the pane's height, and exactly it when the root's last child is a split, which takes the rest as one row whose sides scroll on their own (stacked, the split scrolls) — a tall list beside a viewer used to stretch the row and push the viewer's picture off screen — and a viewer alone atop a split pane fills it; any other view when its tree says `fill: true`), "sent a screen chimaera could not draw" with What to fix. `DeckNode.svelte` + `deck.ts` (`deck.ts` re-exports `syncName`, `readSync`, `DeckSync` and `clockText` from `previews/show/showSync.ts`, shared with the PowerPoint viewer's presenter view and show window; the `slides` node: a deck of pictures a plugin rendered, in the slide viewers' chrome — the picture in `ImageView`, a strip whose thumbnails mint their `/raw` ticket as they come near, keys through `previews/slideShow.ts`, **present** (full screen, else a fixed overlay; hidden slides skipped; pictures swap in only once decoded via `steady()`, the show's clips are `layers` (a played clip's last frame stays up; the next clip replaces it once its own first frame is drawn; a picture takes over only on a move with no clip to play, once drawn), never faded or swapped for a picture of the same content, whose colours differ; thumbnails use `thumbUrl` (WebKit keeps one decoded copy per URL, and the strip's 96×54 copy came back as the viewer's 192×108 natural size); clicks under `FLICK_MS` apart land on finished pictures without animating, and pictures `AHEAD` clicks on are minted ahead) and **presenter** (this slide, the next click, notes, a timer that ticks only while the page is visible, the slide strip with hidden slides, whose click jumps the show to a slide's first build); **show in window** copies the tab to a new window (`platform.ts::copyTabToWindow`, App → the layout's `copyTabToWindow`) that finds a localStorage invite for its deck (fresh for 60 s, taken only by a document created after it; cleared when the window fails to open, the presenter's view then unchanged) and starts its own show; the slide's picture is `ImageView` with `pixels={false}` (no pixel grid, smooth past 1:1) and the deck's own decoded URL as `src` (no ticket or disk watch per slide, swapped in place while paging); a build's `clip` (a video that ends on its picture) plays in the show on a forward click, also one a second window relays, and holds its last frame, with the next clip fetched ahead; its place is kept by slide title across a re-render, and two windows on one deck keep step over a `BroadcastChannel` named for the workspace, plugin and node `id` only while in the show; Vitest `deck.test.ts`). `PluginTab.svelte` (the `plugin` tab), `WebNode.svelte` + `webViews.svelte.ts` (a `web` node and the window's live-view limit; `seen`/`drop` read untracked, or two views on screen loop each other's effects) + `webCalls.ts` (0.4: the shown nodes this window answers its plugins' calls for — its hello's `web_views` with their workspace, `dispatch` (a page's failure is the result `{error}`; it refuses only when no node here can be asked, and the daemon then asks a headless page), `PendingCalls`, which take only an answer to a call id they sent; Vitest `webCalls.test.ts`), `PluginFileGate.svelte` (inside `FileView`: a claimed file's view, Text, Open with, status chips, plugins' `status/1` lines (`FileStatusChip.svelte`: a tone dot, the line as text, the detail on click and as the tooltip, up to three buttons — a `danger` one asks first with `ConfirmDialog` — through `fileStatus.ts`; shown only for a plugin that already has a claim or an action in the bar, which the host guarantees, so a status never switches the gate from bare children to the bar), file actions — whose `open` may name one of the plugin's file views on a file, claimed or not: `platform.ts` `fileActionTarget`, then `fileViewRequest` for the gate that shows that file, which adds the view to its switch for that opening only — and Turn on / Not now for a plugin that is off here). `screen.ts`: the context, tones, the node set, `diffLines`; Vitest `screen.test.ts`. |
| `editorMarks.ts` | A plugin's problems as editor marks: `pluginMarks(ws, file)` (lint gutter + wavy underlines in the app's tokens) fetches every active plugin's `diagnostics/1` items for the file on open and on each `diagnostics` surface frame; `toMarks` (pure, `editorMarks.test.ts`) keeps errors and warnings, drops lines past the end. `previews/CodeView.svelte` adds it in its own compartment while a 0.2 plugin is active in the file's workspace. |
| `PluginTools.svelte` | An installed plugin's **Tools** section on its card (docs/design/plugin-platform-plan.md §8): each tool it can download, what is installed here (version, size), and the one action that fits — **Install**, **Update** (the manifest names a newer version; for a pack, also the same version with other bytes: "An update is available"), **Remove**; "No build for this computer" instead of Install (program tools only: a data pack is for every computer). A data tool's packs (API 0.6) are a row each, keyed by tool and pack (`toolKey`), grouped under the tool's name when it has more than one (a lone pack's title reads "Icon packs: Lucide"); progress as a tool's (for a pack the stage may also read Replacing, an update waiting for reads to end, or Removing, a removal doing the same: the row is busy either way, and its Install button keeps its own label while the stage is `removing`, also in a window that did not click Remove). Disabled while the plugin is held or faulted. The daemon does the download, checks, unpacking and setup; this shows the answer. |
| `PluginSettings.svelte` | One plugin's declared settings in core's row language (host / workspace scope, reset, checked by the daemon) and its output folder's use with **Clear** — in the card's **Settings** and in `settings/PluginsSettings.svelte`. |
| `ActivityDialog.svelte` | The card's "…" → **Activity…**: `GET /plugins/{pid}/activity`, newest first, in words (`activityWords`, `activityTime`; a `package-write` entry through `activityPackage.ts`, with the plugin's note under it and the hashes as its tooltip). |
| `activityPackage.ts` | Pure: a `package-write` activity entry (0.5) in words — "Changed talks/a.pptx (3 parts)", "Created decks/new.pptx from a template", "…while it was open in PowerPoint" (`office`) / "…on another computer" (`app`), the app named by the extension — the note, and the old → new hash cut to 8 hex characters. Vitest: `activityPackage.test.ts`. |
| `fileStatus.ts` | A plugin's status above a file (`status/1`, 0.5): `normalizeStatus` / `statusesFrom` (read defensively: unknown fields ignored, a bad button dropped, the line, detail and labels made plain text and cut to the host's caps in characters, at most three buttons, one status per plugin), `fetchFileStatus` (the surface route narrowed with `?file=`, never every file's), `pressStatusAction` (`POST …/plugins/{pid}/status-actions/{action} {file}`, a file action's answer), `namesStatus` (a `surface` frame for this workspace, `status/1` and this file), and `FileStatusWatch` (one file followed: read on open and on each frame naming it, a frame while hidden read on return, an 8 s abort per read, a newer read winning, a failed read keeping the last). No polling. Vitest: `fileStatus.test.ts`. |
| `requirementsModel.ts` | Pure: a plugin's `requires` / `recommends` × the agents report (+ its fetch state) → per-agent rows (`state` words, `tone`, one `action`: "installed 0.7.2", "not installed" + install, "2 hooks not trusted" + review, "installed 0.1.0 · 0.2.1 available" + update (the row's `wanted`, the manifest's `version`, ahead of the agent's own report by `versionBehind`; untrusted hooks still come first, a disabled copy offers nothing), "installed, disabled", "can't check on this daemon", "couldn't ask"), `updateDetected` (the update the card started has landed), the unmet-requirement notice ("It needs claude or codex, and neither is installed on this host."), `agentSideBlocks` (the card's boxes: title, the author's or a fallback sentence, `marketplaceUrl`, rows, "asking claude and codex…"), `sheetText` (the sheet's required-vs-optional wording; "claude has decks 0.1.0 (0.2.1 available)") and `hooksAwaitingTrust`. Vitest: `requirementsModel.test.ts`. |
| `installCopy.ts` | Pure: the card's words — the Install tooltip, the line under an opened card (`installLine`: "Installing downloads it from github.com/<repo> (≈ 305 KB) into this host's ~/.chimaera/plugins. It does nothing until you switch it on in a workspace.", the size only when the daemon gave one; `approxSize` with no-break spaces), the install / update outcome lines ("installed <name> <version>", "updated to <version>" — never a checksum), `stateWords`, `hereLine` ("using .living/ in this workspace · 4 findings · 4 decisions", "found … — switch it on to use it", "not set up in this workspace yet"), `checkedWords` ("checked 2 hours ago"), `canReinstall`, `repoUrl`, `tileLetters` (from the name: two words' initials, else its first two letters); shared by the card and the sheet. Vitest: `installCopy.test.ts`. |
| `glyph.ts` · `ExtensionsGlyph.svelte` | The Extensions glyph, drawn for the pixel grid: a 12-unit box at exactly 12 CSS px (never scaled), 1 px strokes on half-unit centre lines, 5 px cells with 2 px gaps, the plus down column 9 / along row 2 of its cell. The component is the only way it is drawn; its caller places the box on whole pixels (PaneTabs nudges it 1 px down in the 25 px tab). |
| `SkillsView.svelte` | Every skill each agent can use here: the controls in Settings' recipes (`Segmented` All · claude · codex, a search field, the counts), groups in plain words — This project · From plugins (a section per plugin) · Yours · Built into claude · Built into codex (copyable `/name` and `$name` chips; "claude lists its built-in skills only while a claude chat runs." where claude's would be, only when no claude chat runs) — per-agent badges, and a row opened in place as a small list: Use it (each agent's invocation, copyable) · File · Problems. Its blocks sit straight in PluginsView's column, which spaces them. |
| `skillsModel.ts` | Pure grouping (built-ins split per agent by who lists them) / counting / filtering + `invokeSyntax`. Vitest: `skillsModel.test.ts`. |
| `AttachSheet.svelte` | "Use Mycelium for Knowledge" (opened from the card's "Set up in this workspace…", a hook row's Review, Knowledge's card, the Mastermind panel): (when the plugin is only available) install it first — the card's Install flow · the agent plugins it requires or recommends, for the agents installed here (the author's `requires_summary` / `recommends_summary` first, then the model's rows; a recommendation reads "optional: …"; Install → a visible terminal, opened as a session) · trust codex's hooks (each in plain words; the Stop hook's caveat; exactly the `{key, hash}` pairs shown are posted; hooks of required and recommended agent plugins alike) · set up this workspace (agent select → the plugin's own setup prompt in a new chat session, "billed to your <agent> account"). Completing also switches the plugin on here. Re-checks on every open, after the install, when the daemon skipped a hook (it changed after it was shown — nothing past trust runs then) and after a failed step. App.svelte keys it by workspace + plugin (a switch underneath starts it over) and bounds it with its own `<svelte:boundary>`. |

## Invariants / gotchas

- **Connections is second; Plugins is the default.** `ConnectionsView.svelte`
  fetches `GET /workspaces/{id}/connections` on visible entry and agent-report
  invalidation; `connections.ts` owns its wire, status words and fixed vendor
  management links. Each agent has a separate list. `ConnectionDialog.svelte`
  opens an in-app connection job, links to browser authorization and accepts a callback
  URL for local MCP flows. Hosted Claude entries say **Setup needed in Claude** / **Set up**;
  their dialog opens Claude's connector settings and checks completion explicitly.
  Never claim their credentials are local or force OAuth: a hosted connection may
  need configuration or activation without sign-in. Browser errors stay in Claude;
  the dialog explains this and keeps a settings action after expiry/failure.
  Cancel/close destroys the job; a failed job can be retried. Polling reads only
  an in-memory status snapshot and stops while the page/pane is hidden. No
  status response from before an action may overwrite its result; in-flight reads
  are invalidated when starting, submitting a callback, checking or closing. No agent
  account login is added here. The view is keyed by workspace, preserves rows
  while refreshing, and reports missing routes or partial probe failures. At
  widths ≤520px the four header segments form two rows in the same order.
  `connections.test.ts` pins the JSON headers required by the auth routes.

- **The header is fixed across views.** Nothing in it depends on the shown
  view (a view's lead line lives in its body; the stacked layout is chosen
  by the tab's width alone), so a switch never moves or resizes it. Each view
  has its own scroller, all always in the DOM and the hidden one parked with
  `opacity: 0` + `inert` (Pane.svelte's layer idiom; Skills mounts on its
  first show), so a view keeps its scroll position — and Skills its filter
  and search — across switches. The header bar and the scrollers share
  `scrollbar-gutter: stable`, so a classic scrollbar showing in one view only
  can't shift the columns. Measure a change with the bounding boxes of
  `.head` and `.seg` in each view.
- **Plain words on the card.** Section headings carry their meaning without
  hints; no hashes, `SHA256SUMS`, "sandboxed", "manifest", "catalog" or file
  names in visible text (a tooltip on a button may explain what it does).
  One primary control per card state (Install, the switch, Update in its
  callout, Reinstall in the fault's); everything secondary lives in the "…"
  menu — no rows of bare links. The author's own words (`description`, the
  agent-side `summary`) are shown as given, as text, never as HTML.
- **An agent reports one row per installation.** The same plugin id can come
  back at user and project scope: rows are keyed by index + id, and
  `requirementsModel.ts` lets an enabled copy answer for the plugin.
- **Agent state comes from the agents** (the daemon's probes of `claude
  plugin list` / codex `app-server`), never re-derived here. A 404 from a
  route the daemon doesn't have yet renders an honest line, not a spinner.
  `agent_plugins` events (install completion, hook trust, reconnect) advance
  `store.ts`'s local revision. The visible Plugins/Skills segment refetches;
  hidden panes/documents catch up on return. Once the report confirms the
  requested plugin by agent + plugin id (including an installed-but-disabled copy),
  the card's continuation reads "Installed for <agent>";
  hook trust and workspace setup still require the user's action.
  Both card and sheet send that row's `agent_plugin_id` to the install route and
  retain it in the continuation; another add-on for that agent cannot complete it.
  Qualified reported ids take precedence over short names. A short name shared
  by different marketplace ids for the same agent is ambiguous: neither installed
  presence nor hook ownership can be inferred from it. Keep that row unknown.
  An unqualified manifest id does not turn a short report into exact evidence.
  The attach sheet repeats the ambiguity warning and refuses completion until
  resolved; setup choices require known enabled add-ons and all requirements
  for that agent. Use `agentsForSetup` for both the chooser and its default.
  When setup is needed, an empty eligible list blocks the primary action and
  completion before any trust/enable writes; it must never silently skip setup.
- **Never list an agent that isn't installed on this host.** A
  recommendation for it says nothing; a requirement none of the listed
  agents here can meet says so once. `requirementsModel.ts` owns this rule —
  change it there, with its test.
- **What a plugin adds is on every card before its Install is clicked**
  ("For agents" / "For you") — it is what makes opt-in honest. An installed
  card shows it always; an available one when opened, from its release's
  manifest (`/details`), and a repository through Preview (`/preview`). The
  opened body is the installed card's own snippets, never a second
  implementation; agent-side actions stay off until the plugin is installed
  (the daemon's install route needs its manifest).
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
- **Installs and setups of agent plugins are the CLIs' own commands** in a
  visible session; the sheet closes and opens that session. So are their
  updates: a row's **Update** (card and sheet) posts the same install route with
  `update: true`, and its continuation (`update`) reads "Update opened for
  <agent>" until the report no longer shows the copy behind. The install
  terminal keeps its result until Enter. `store.ts::agentInstallContinuation`
  remembers the latest install's workspace/plugin/agent so its card offers
  **continue setup** even when the install began in the sheet. Returns to
  Extensions with this continuation, explicit refreshes, and sheet opens
  bypass the agent-probe cache. A completed sheet or launched setup clears
  its matching continuation; an install response alone never means success.
- **Canonical vocabulary**: `/name` for claude, `$name` for codex; plugin ids
  as the agents report them.
- **Versions, sources and verification come from the daemon** (the lock, the
  installed copies, the SHA256SUMS checks); the card never compares versions
  itself beyond showing `pinned_version` in a tooltip — the one version comparison
  the client makes is `requirementsModel.ts::versionBehind`, a pure function over
  two values the daemon reported (the agent's own report of its plugin and the
  manifest's agent-side `version`), and anything it can't read offers nothing
  (the "checked …" line is
  the only client-side time: when THIS page last asked, `checkedAt`). The check badge is
  `first_party` — approved by the Chimaera maintainers (the curated lock) —
  and nothing else; the integrity check (`verified`) stays silent on the card
  and only its failure shows, as the daemon's `fault` in the fault callout
  (with Reinstall). An available entry
  installs the version chimaera pins — never "the latest". The daemon never
  downloads on its own: Install, Update, Use previous and Remove are the
  user's clicks, each re-syncing the cards. The add row passes what was
  typed through (trimmed); the daemon normalizes the URL form and refuses
  bad input, so the UI never re-validates `owner/repo`.
