<script lang="ts">
  import { MAX_PANES, type PaneNode } from "./layout";
  import type { PaneHost } from "./viewLayers";
  import { sessionLabel, type Session } from "../workspace/sessions";
  import type { DropSpot, LayoutCtrl } from "./dnd";
  import { paneBandFraction, registerPane, REF_BAND_FRAC, unregisterPane, zoneWord } from "./dnd";
  import { dirLabel } from "../previews/files";
  import { referencesLocalDrops } from "../net/native";
  import { agentHue, type LinkCtrl } from "../workspace/agentLinks";
  import { activeModLabel, keyHint, keyHintSuffix, paneFocusHint, paneMoveHint } from "../shared/keybindings";
  import PaneTabs from "./PaneTabs.svelte";
  import { hintsActive, paneHintsActive } from "../shared/chordHints.svelte";
  import { agentBrowser, browserLinks } from "../browser/agentBrowserRuntime";
  import { browserTitles } from "../browser/proxy";
  import { sessionLinkChips } from "../workspace/linkChips";
  import { findTargetsChanged, targetIn } from "../shared/find";

  interface Props {
    node: PaneNode;
    hosts: Map<string, PaneHost>;
    hidden: boolean;
    focusedPaneId: string;
    /** True when this pane is rendered zoomed (fullscreen in the window). */
    zoomed?: boolean;
    dropSpot: DropSpot | null;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    fileNames: Map<string, string>;
    /** terminal session id -> agent session id (linked-terminal edges). */
    links: Map<string, string>;
    linkCtrl: LinkCtrl;
    /** Active workspace id (the git surfaces query the daemon with it). */
    wsId: string | null;
    /** Panes whose bottom band is armed for the current drag. */
    bandPanes: ReadonlySet<string>;
    ctrl: LayoutCtrl;
  }

  let {
    node,
    hosts,
    hidden,
    focusedPaneId,
    zoomed = false,
    dropSpot,
    sessions,
    names,
    fileNames,
    links,
    linkCtrl,
    wsId,
    bandPanes,
    ctrl,
  }: Props = $props();

  const paneId = $derived(node.id);
  const focused = $derived(paneId === focusedPaneId);
  const activeTab = $derived(node.tabs[node.active] ?? null);
  const fileTrail = $derived(activeTab?.surface === "file" ? activeTab.fileTrail : undefined);
  const historyVisible = $derived(fileTrail !== undefined && (
    fileTrail.paths[fileTrail.index - 1] !== undefined || fileTrail.paths[fileTrail.index + 1] !== undefined
  ));
  const paneNumber = $derived(ctrl.paneTargets().find((p) => p.id === node.id)?.number ?? 1);
  let canFind = $state(false);
  $effect(() => {
    void $findTargetsChanged;
    void activeTab;
    void hidden;
    canFind = targetIn(contentEl?.querySelector(".layer.active") ?? null) !== null;
  });
  /** Edge/center drop-zone preview for THIS pane, if a drag hovers it. */
  const zone = $derived(
    dropSpot?.kind === "zone" && dropSpot.paneId === node.id ? dropSpot.zone : null,
  );
  /** Context bridge: the "@ reference" band hovers over this pane's bottom. */
  const refBand = $derived(dropSpot?.kind === "ref" && dropSpot.paneId === node.id);
  /** The "link to agent" band preview (dragging a terminal over this agent). */
  const linkBand = $derived(dropSpot?.kind === "link" && dropSpot.paneId === node.id);
  /** A link-intent drag (from the link icon) hovering anywhere in this agent
   *  pane: the whole view lights up as one target. */
  const linkPane = $derived(dropSpot?.kind === "linkpane" && dropSpot.paneId === node.id);
  /** An OS-desktop file drag hovering this live-session pane: the whole pane
   *  is the upload-and-reference target (HTML5 dnd — no tile gesture to
   *  partition against). */
  const uploadPane = $derived(dropSpot?.kind === "upload" && dropSpot.paneId === node.id);
  /** An upload or in-app transfer hovering a Finder pane: land INTO the folder
   *  under the pointer. The pane only frames itself — the Finder lights the
   *  exact column or dir row `dir` names (see FinderView's dropDir). */
  const folderDrop = $derived(
    (dropSpot?.kind === "uploadDir" || (dropSpot?.kind === "fileOp" && dropSpot.blocked === null)) &&
    dropSpot.paneId === node.id ? dropSpot : null,
  );
  const uploadDir = $derived(folderDrop?.dir ?? null);
  /** The live session this pane shows, named as its tab is — so a drop band
   *  says WHICH session it targets ("@ reference in claude-1"), not just
   *  "this session"; two session panes side by side must read differently. */
  const activeSessionName = $derived(
    activeTab !== null && activeTab.surface === "terminal"
      ? sessionLabel(names, sessions, activeTab.sessionId)
      : null,
  );
  /** This pane's bottom band is reserved for the current drag: the center
   *  (adopt) preview stops above it instead of flashing the full pane. */
  /** This window's files are this computer's: an OS drop is referenced in
   *  place, not uploaded (constant for the window's life). */
  const localFiles = referencesLocalDrops();
  const bandArmed = $derived(bandPanes.has(node.id));
  /** The band's share of this pane for the current drag, as the hit-test
   *  reads it: measured once when the drag arms it (the input area does not
   *  change height under a drag), so the wash and the target cannot differ. */
  const bandShare = $derived(bandArmed ? paneBandFraction(node.id) : REF_BAND_FRAC);
  /** When this pane IS an agent session: its own hue (link band tint). */
  const ownAgentHue = $derived.by(() => {
    if (activeTab === null || activeTab.surface !== "terminal") return null;
    const s = sessions.get(activeTab.sessionId);
    return s !== undefined && s.kind === "agent" ? agentHue(activeTab.sessionId) : null;
  });

  /** When this pane shows a linked terminal: the leash-holder's hue, and
   *  whether that agent is executing here right now (border pulse). */
  /** A shared browser pane counts the same: its agent's hue, and the
   *  border breathes while the agent drives the page. */
  const linkedAgentId = $derived(
    activeTab !== null && activeTab.surface === "terminal"
      ? (links.get(activeTab.sessionId) ?? null)
      : activeTab !== null && activeTab.surface === "browser"
        ? ($browserLinks.get(activeTab.id) ?? null)
        : null,
  );
  const linkHue = $derived(linkedAgentId !== null ? agentHue(linkedAgentId) : null);
  const browserDrive = agentBrowser.driveState;
  /** What the shown session is linked to. The tab bar draws these for a
   *  terminal view; a chat draws them in its own bar (`chatContext` in PaneViews). */
  const linkChips = $derived(
    sessionLinkChips(
      activeTab !== null && activeTab.surface === "terminal"
        ? (sessions.get(activeTab.sessionId) ?? null)
        : null,
      {
        sessions,
        names,
        links,
        browserLinks: $browserLinks,
        browserTitles: $browserTitles,
        browserDrive: $browserDrive,
        linkCtrl,
        paneId: node.id,
      },
    ),
  );
  const agentExec = $derived(
    linkedAgentId !== null &&
      activeTab !== null &&
      (activeTab.surface === "terminal"
        ? sessions.get(activeTab.sessionId)?.exec_stage === "executing"
        : activeTab.surface === "browser" &&
          $browserDrive.get(activeTab.id)?.driving === true &&
          $browserDrive.get(activeTab.id)?.paused !== true),
  );

  let rootEl = $state<HTMLElement | null>(null);
  let contentEl = $state<HTMLDivElement | null>(null);
  let tabbarEl = $state<HTMLElement | null>(null);

  $effect.pre(() => {
    const id = paneId;
    const content = contentEl;
    if (!content) return;
    hosts.set(id, {
      content,
      get linkChips() { return linkChips; },
      get folderDrop() { return folderDrop; },
    });
    return () => { hosts.delete(id); };
  });

  // An obscured pane still has geometry but cannot receive a drop.
  $effect(() => {
    const id = paneId;
    const root = rootEl;
    const content = contentEl;
    if (hidden || root === null || content === null) return;
    registerPane(id, { root, content, tabbar: tabbarEl });
    return () => unregisterPane(id, root);
  });
</script>

<!-- The shell exists solely so the exec ring below can live OUTSIDE .pane:
     the pane clips its descendants (overflow: clip), so a ring inside it
     would have to overlap the outermost content pixels. Layout-transparent —
     it takes over the pane's flex-child contract and the pane fills it. -->
<div class="pane-shell" class:title-row={ctrl.titleBarRole(node.id) !== null}>
<section
  class="pane"
  data-pane-id={node.id}
  class:focused
  class:linked={linkHue !== null}
  class:agent-exec={agentExec}
  aria-label={`Pane ${paneNumber}`}
  style:--hue={linkHue}
  tabindex="-1"
  bind:this={rootEl}
  onpointerdowncapture={() => ctrl.focusPane(node.id)}
>
  <div class="pane-guide" class:shown={hintsActive() || paneHintsActive()} aria-hidden="true" inert>
    <div class="pane-guide-center">
      <span class="pane-guide-label">{focused ? "Current pane" : "Pane"}</span>
      <span class="pane-guide-number">{paneNumber}</span>
      {#if paneMoveHint(paneNumber)}
        <span class="pane-guide-move">{paneHintsActive() ? "Move tab here" : "Focus pane"} <kbd>{paneHintsActive() ? paneMoveHint(paneNumber) : paneFocusHint(paneNumber)}</kbd></span>
      {/if}
    </div>
    {#if focused}
      <div class="pane-guide-actions">
        {#if keyHint("newPane") && ctrl.paneTargets().length < MAX_PANES}
          <span>New empty pane <kbd>{keyHint("newPane")}</kbd></span>
        {/if}
        {#if node.tabs.length > 1 && keyHint("cycleNext")}
          <span>Next tab <kbd>{keyHint("cycleNext")}</kbd></span>
        {/if}
      </div>
    {/if}
  </div>
  <!-- Every pane always has its top bar — orientation, drag handle, and the
       mouse home for zoom/split/close, even single-pane single-tab. -->
  <PaneTabs
    {node}
    {zoomed}
    {sessions}
    {names}
    {fileNames}
    {links}
    {linkCtrl}
    {linkChips}
    {wsId}
    {dropSpot}
    {ctrl}
    bind:el={tabbarEl}
    onFind={canFind ? () => {
      ctrl.focusPane(node.id);
      targetIn(contentEl?.querySelector(".layer.active") ?? null)?.("open");
    } : undefined}
  />
  <div class="content" bind:this={contentEl}>
    <!-- PaneViews places each tab layer here for as long as this pane owns it. -->
    {#if activeTab === null}
      <div class="empty-pane">
        <span class="empty-title">Space for your next view</span>
        <span class="empty-detail">Drag any tab here, or hold <kbd>{activeModLabel()}</kbd> for shortcuts.</span>
        <button class="empty-open" onclick={() => ctrl.quickOpen(node.id)}>Open a file or session {#if keyHint("quickOpen")}<kbd>{keyHint("quickOpen")}</kbd>{/if}</button>
        <div class="empty-foot">
          <span>{#if keyHint("newAgent")}<kbd>{keyHint("newAgent")}</kbd>{/if} new agent</span>
          <span aria-hidden="true">·</span>
          <span>{#if keyHint("newTerminal")}<kbd>{keyHint("newTerminal")}</kbd>{/if} terminal</span>
        </div>
      </div>
    {/if}
  </div>

  <div class="document-nav" class:shown={historyVisible} role="group" aria-label="Document history" aria-hidden={!historyVisible} inert={!historyVisible}>
    <button aria-label="Previous document" title={`Previous document${keyHintSuffix("fileBack")}`} disabled={fileTrail === undefined || fileTrail.index === 0} onclick={() => ctrl.navigateFileHistory(node.id, -1)}>
      <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="m9.5 4-4 4 4 4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" /></svg>
    </button>
    <span class="document-nav-divider" aria-hidden="true"></span>
    <button aria-label="Next document" title={`Next document${keyHintSuffix("fileForward")}`} disabled={fileTrail === undefined || fileTrail.index === fileTrail.paths.length - 1} onclick={() => ctrl.navigateFileHistory(node.id, 1)}>
      <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true"><path d="m6.5 4 4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" /></svg>
    </button>
  </div>

  {#if zone !== null}
    <!-- A zone preview always says what it is: the rectangle alone can't tell
         "split right" from "add as tab" at a glance. Every drop wash here is
         `data-overlay`: a pane view (a native page drawn above the DOM)
         stands down for it, under a still of its page, like for a menu. -->
    <div data-overlay class="drop drop-{zone}" class:banded={bandArmed} style:--band="{bandShare * 100}%">
      <span class="drop-chip">{zoneWord(zone)}</span>
    </div>
  {:else if linkBand}
    <!-- Distinct from the split/adopt zones: a labeled, dashed band over the
         agent's input area. Dropping links the terminal and types its
         @term: reference into the composer (never submits). -->
    <div data-overlay class="drop-link" class:hued={ownAgentHue !== null} style:--band-hue={ownAgentHue} style:--band="{bandShare * 100}%">
      <span class="drop-chip">link to {activeSessionName ?? "this agent"}</span>
    </div>
  {:else if linkPane}
    <!-- Link-intent drag: the whole agent view is one target (no aiming for a
         band). Full-pane wash in the agent's hue, centered label. -->
    <div data-overlay class="drop-linkpane" class:hued={ownAgentHue !== null} style:--band-hue={ownAgentHue}>
      <span class="drop-chip">link to {activeSessionName ?? "this agent"}</span>
    </div>
  {/if}

  {#if refBand}
    <!-- Drag-to-reference: types the path into this session's input, never
         opens a tab, never submits. Visibly distinct from the adopt zone. -->
    <div data-overlay class="drop-ref" style:--band="{bandShare * 100}%">
      <span class="drop-chip"
        ><span class="drop-ref-at">@</span> reference in {activeSessionName ?? "this session"}</span
      >
    </div>
  {/if}

  {#if uploadPane}
    <!-- OS-desktop drop: uploads to the session's host, then types the
         path — same "@ reference" grammar, whole pane as the target. On
         this computer's own daemon the file is referenced where it is
         (net/localDrop.ts), so the wash promises no upload. -->
    <div data-overlay class="drop-upload">
      <span class="drop-chip"
        ><span class="drop-ref-at">@</span> {localFiles ? "" : "upload & "}reference in {activeSessionName ??
          "this session"}</span
      >
    </div>
  {:else if uploadDir !== null}
    <!-- OS-desktop drop onto a Finder pane: a quiet frame says this pane is
         receiving; the Finder's own column/row highlight says WHERE (a
         whole-pane wash hid exactly that). -->
    <div data-overlay class="drop-frame">
      <!-- The destination, named once at the pane's foot (never inside the
           column: an in-flow chip would grow the column mid-drag). -->
      <span class="drop-chip folder">upload into <b>{dirLabel(uploadDir)}</b></span>
    </div>
  {/if}
</section>
{#if agentExec}
  <!-- The agent is executing here: the border breathes in the agent's hue —
       peripheral-vision signal that the leash is being pulled. A STATIC ring
       breathed via opacity (composited) instead of box-shadow keyframes (a
       repaint per frame for the whole turn); centered on the pane's border
       line so it occludes no content or scrollbars. -->
  <div class="exec-ring" style:--hue={linkHue} aria-hidden="true"></div>
{/if}
</div>

<style>
  /* Keep the floating control inside the document area, clear of editor
     status and sheet bars. The same inset works across preview types. */
  .document-nav { position: absolute; bottom: calc(var(--pane-toolbar-height) + 12px); left: 12px; z-index: 3; display: flex; align-items: center; padding: 2px; border: 1px solid var(--edge); border-radius: 7px; background: color-mix(in srgb, var(--bg) 94%, transparent); box-shadow: 0 2px 6px color-mix(in srgb, var(--fg) 4%, transparent); opacity: 0; transition: opacity 140ms ease; }
  .content:hover ~ .document-nav.shown { opacity: 0.7; }
  .document-nav.shown:hover, .document-nav.shown:focus-within { opacity: 1; }
  .document-nav button { width: 22px; height: 22px; display: grid; place-items: center; padding: 0; border: 0; border-radius: 4px; background: transparent; color: var(--muted); cursor: pointer; }
  .document-nav button:hover:not(:disabled) { background: var(--row-hover); color: var(--fg); }
  .document-nav button:focus-visible { outline: 1px solid var(--accent); outline-offset: -1px; }
  .document-nav button:disabled { opacity: 0.3; cursor: default; }
  .document-nav-divider { width: 1px; height: 12px; margin: 0 2px; background: var(--edge); }
  .pane-guide {
    position: absolute;
    inset: 0;
    z-index: 8;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
    border-radius: inherit;
    color: var(--muted);
    background: color-mix(in srgb, var(--accent) 3%, transparent);
    font-size: 11px;
    pointer-events: none;
    opacity: 0;
    transition: opacity 160ms ease;
  }
  .pane-guide.shown { opacity: 1; }
  .pane-guide-center { display: flex; flex-direction: column; align-items: center; gap: 18px; text-align: center; }
  .pane-guide-label { font-size: var(--text-sm); font-weight: 600; color: color-mix(in srgb, var(--fg) 72%, var(--muted)); }
  .pane-guide-number { font-size: clamp(80px, 12vw, 160px); font-weight: 200; line-height: 1; letter-spacing: -0.06em; color: color-mix(in srgb, var(--fg) 12%, transparent); }
  .pane-guide-move { display: flex; align-items: center; gap: 12px; flex-wrap: wrap; justify-content: center; }
  .pane-guide kbd { font: 11px var(--mono); color: var(--text); border: 1px solid var(--edge); border-radius: 5px; padding: 3px 6px; white-space: nowrap; }
  .pane-guide-actions { position: absolute; bottom: 28px; left: 24px; right: 24px; display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 16px 24px; }
  .pane-guide-actions span { display: flex; align-items: center; gap: 10px; }
  @media (prefers-reduced-motion: reduce) { .pane-guide, .document-nav { transition: none; } }
  .empty-pane {
    height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 12px;
    padding: 24px;
    text-align: center;
    color: var(--muted);
    font-size: var(--text-sm);
  }
  .empty-title { color: var(--text); font-weight: 500; }
  .empty-detail { font-size: var(--text-xs); line-height: 1.7; max-width: 270px; }
  .empty-pane kbd {
    font: 10px var(--mono);
    white-space: nowrap;
    border: 1px solid var(--edge);
    border-radius: 4px;
    padding: 2px 4px;
  }
  .empty-open {
    margin: 3px 0;
    padding: 7px 10px;
    display: flex;
    max-width: 100%;
    flex-wrap: wrap;
    justify-content: center;
    gap: 12px;
    align-items: center;
    border: 1px solid var(--edge);
    border-radius: 6px;
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .empty-open:hover { background: color-mix(in srgb, var(--accent) 7%, transparent); border-color: var(--accent); }
  .empty-foot { display: flex; gap: 9px; flex-wrap: wrap; justify-content: center; font-size: 10px; line-height: 1.9; margin-top: 8px; }
  .pane-shell {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    position: relative;
  }

  .pane {
    flex: 1;
    min-width: 0;
    min-height: 0;
    position: relative;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
    border: 1px solid var(--edge);
    border-radius: 10px;
    /* clip, not hidden: a hidden box is still a scroll container, so anything
       a view hangs past the pane's edge lets a focus, a caret or a drag scroll
       the whole pane and carry the tab bar out of sight until a reload. A
       clipped box has no scroll position to lose. hidden stays as the
       fallback for an engine without clip. */
    overflow: hidden;
    overflow: clip;
    transition: border-color 0.12s ease;
    outline: none;
  }

  /* A pane in the Windows title bar row (windowChrome.ts) reaches the
     window's top edge: its tab bar is part of the row, so the card has no
     top border or top corners there. */
  .pane-shell.title-row .pane {
    border-top: none;
    border-top-left-radius: 0;
    border-top-right-radius: 0;
  }
  .pane-shell.title-row .exec-ring {
    top: 0;
    border-top: none;
    border-top-left-radius: 0;
    border-top-right-radius: 0;
  }

  /* The focused pane is unmistakable: hairline accent instead of the edge.
     Only among panes (a split's cell): a window's one pane is always the
     focused one, and a permanent accent frame around the whole page says
     nothing and tints everything inside it. */
  :global(.split > .cell) .pane.focused {
    border-color: var(--focus-edge);
  }

  /* A linked terminal carries its agent's hue as a quiet border tint
     (focus still wins — the accent hairline stays unambiguous). */
  .pane.linked:not(.focused) {
    border-color: color-mix(in srgb, hsl(var(--hue) 50% 55%) 38%, var(--edge));
  }

  /* The exec ring (see the template comment): 2px wide, centered on the
     pane's 1px border — [-1px, +1px] around the border box — so the inner
     half paints over chrome (the border line), never content, and the outer
     half breathes into the surrounding gap where the old box-shadow lived
     (an ancestor that clips at the pane's bounds — a split .cell — clipped
     the old shadow's outer ring identically). */
  .exec-ring {
    position: absolute;
    inset: -1px;
    pointer-events: none;
    border: 2px solid hsl(var(--hue) 60% 55% / 0.35);
    border-radius: 11px; /* the pane's 10px, 1px further out */
    opacity: 0;
    animation: agent-exec-pulse 1.4s ease-in-out infinite;
  }

  @keyframes agent-exec-pulse {
    50% {
      opacity: 1;
    }
  }

  /* Hidden document: nobody sees the breath — stop burning frames (the
     html.app-hidden contract; see app.css). */
  :global(html.app-hidden) .exec-ring {
    animation-play-state: paused;
  }

  @media (prefers-reduced-motion: reduce) {
    .exec-ring {
      animation: none;
      opacity: 1;
      border-color: hsl(var(--hue) 60% 55% / 0.3);
    }
  }

  .content {
    flex: 1;
    position: relative;
    min-height: 0;
    min-width: 0;
  }

  /* Translucent drop-zone preview showing exactly where the drop lands, with
     its action named in the middle (the same band-label chip the ref/link
     bands use — one grammar for every preview). */
  .drop {
    position: absolute;
    z-index: 6;
    margin: 3px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    border: 1px solid color-mix(in srgb, var(--accent) 42%, transparent);
    border-radius: 7px;
    pointer-events: none;
  }

  .drop-center {
    inset: 0;
  }

  /* Drag-to-reference band over the input area (`--band`: the share the dnd
     hit-test uses, ~22% or the whole composer when that is taller): dashed +
     labeled so it can't be mistaken for adopt-as-tab. */
  .drop-ref {
    position: absolute;
    z-index: 7;
    inset: calc(100% - var(--band, 22%)) 0 0 0;
    margin: 3px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--accent) 10%, transparent);
    border: 1px dashed color-mix(in srgb, var(--accent) 60%, transparent);
    border-radius: 7px;
    pointer-events: none;
  }

  .drop-ref-at {
    color: var(--accent);
    font-weight: 600;
  }
  .drop-left {
    inset: 0 50% 0 0;
  }
  .drop-right {
    inset: 0 0 0 50%;
  }
  .drop-top {
    inset: 0 0 50% 0;
  }
  .drop-bottom {
    inset: 50% 0 0 0;
  }

  /* While a bottom band is armed for this drag, the adopt-as-tab preview
     stops above it — the band region is reserved, never flashed over. */
  .drop-center.banded {
    inset: 0 0 var(--band, 22%) 0;
  }

  /* The link band: same quiet recipe as the "@ reference" band (one band
     grammar), tinted in the receiving agent's hue when it has one. */
  .drop-link {
    position: absolute;
    z-index: 7;
    inset: calc(100% - var(--band, 22%)) 0 0 0;
    margin: 3px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--accent) 10%, transparent);
    border: 1px dashed color-mix(in srgb, var(--accent) 55%, transparent);
    border-radius: 7px;
    pointer-events: none;
  }

  .drop-link.hued {
    background: hsl(var(--band-hue) 55% 55% / 0.1);
    border-color: hsl(var(--band-hue) 55% 55% / 0.55);
  }

  /* Link-intent whole-pane target: the same grammar as the band, but the wash
     covers the entire view — the agent is one big drop zone. */
  .drop-linkpane {
    position: absolute;
    z-index: 7;
    inset: 0;
    margin: 3px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border: 1.5px dashed color-mix(in srgb, var(--accent) 60%, transparent);
    border-radius: 8px;
    pointer-events: none;
  }

  .drop-linkpane.hued {
    background: hsl(var(--band-hue) 55% 55% / 0.14);
    border-color: hsl(var(--band-hue) 55% 55% / 0.6);
  }

  /* OS-desktop file drop onto a Finder pane: only a dashed frame at the pane
     edge — no wash, no label — because the Finder column/row under the
     pointer is what says where the file lands, and a wash would cover it. */
  .drop-frame {
    position: absolute;
    z-index: 7;
    inset: 0;
    margin: 3px;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    padding-bottom: 12px;
    border: 1.5px dashed color-mix(in srgb, var(--accent) 45%, transparent);
    border-radius: 8px;
    pointer-events: none;
  }

  /* OS-desktop file drop: the whole pane is the upload-and-reference target
     (HTML5 dnd has no competing tile gesture to partition against), so the
     "@ reference" band recipe washes the entire view instead of a bottom band. */
  .drop-upload {
    position: absolute;
    z-index: 7;
    inset: 0;
    margin: 3px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border: 1.5px dashed color-mix(in srgb, var(--accent) 60%, transparent);
    border-radius: 8px;
    pointer-events: none;
  }
</style>
