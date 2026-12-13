<script lang="ts">
  import { SvelteMap } from "svelte/reactivity";
  import { MIN_RATIO, type LayoutNode, type SplitNode } from "./layout";
  import type { Session } from "../workspace/sessions";
  import type { DropSpot, LayoutCtrl } from "./dnd";
  import type { LinkCtrl } from "../workspace/agentLinks";
  import type { DashCtx } from "../dashboard/dash";
  import Pane from "./Pane.svelte";
  import { createPaneList, DIVIDER_PX, paneGeometry } from "./paneGeometry";
  import PaneViews from "./PaneViews.svelte";
  import type { PaneHost } from "./viewLayers";
  import { startResizeDrag } from "../shared/resizeDrag";

  interface Props {
    node: LayoutNode;
    focusedPaneId: string;
    zoomedPaneId: string | null;
    dropSpot: DropSpot | null;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    fileNames: Map<string, string>;
    links: Map<string, string>;
    linkCtrl: LinkCtrl;
    /** Active workspace root (touched-files paths relativize against it). */
    wsRoot: string | null;
    /** Active workspace id (the git surfaces query the daemon with it). */
    wsId: string | null;
    /** Panes whose bottom band is armed for the current drag. */
    bandPanes: ReadonlySet<string>;
    /** App-level context for the dashboard surface. */
    dash: DashCtx;
    ctrl: LayoutCtrl;
  }

  let {
    node,
    focusedPaneId,
    zoomedPaneId,
    dropSpot,
    sessions,
    names,
    fileNames,
    links,
    linkCtrl,
    wsRoot,
    wsId,
    bandPanes,
    dash,
    ctrl,
  }: Props = $props();

  const MIN_PANE_PX = 120;
  const hosts = new SvelteMap<string, PaneHost>();
  const geometry = $derived(paneGeometry(node));
  const paneList = createPaneList();
  const panes = $derived(paneList(geometry.cells));
  let dragging = $state<string | null>(null);

  /**
   * Divider resize (`shared/resizeDrag`: pointer capture, rAF-throttled ratio
   * updates, Escape and pointercancel restore the starting ratio) with a 120px
   * minimum pane size. Terminal refits are suppressed for the whole drag
   * via ctrl.dividerDrag and flushed once at pointer-up.
   */
  function onDividerDown(e: PointerEvent, split: SplitNode) {
    if (!(e.currentTarget instanceof HTMLElement) || e.button !== 0) return;
    e.preventDefault();
    const rect = e.currentTarget.parentElement!.getBoundingClientRect();
    const horizontal = split.dir === "row";
    const total = (horizontal ? rect.width : rect.height) - DIVIDER_PX;
    if (total <= 0) return;
    const min = Math.max(Math.min(MIN_PANE_PX / total, 0.5), MIN_RATIO);

    dragging = split.id;
    ctrl.dividerDrag(true);
    startResizeDrag(e, {
      axis: horizontal ? "x" : "y",
      initial: split.ratio,
      compute: (at) => {
        const pos = (horizontal ? at - rect.left : at - rect.top) - DIVIDER_PX / 2;
        return Math.min(Math.max(pos / total, min), 1 - min);
      },
      apply: (ratio) => ctrl.setRatio(split.id, ratio),
      onEnd: () => {
        dragging = null;
        ctrl.dividerDrag(false);
      },
    });
  }
</script>

<div class="stage-layout" class:split={node.type === "split" && zoomedPaneId === null}>
  <!-- Transfer layers before removing a collapsed pane from the DOM. -->
  <PaneViews {panes} {hosts} {zoomedPaneId} {focusedPaneId}
    {sessions} {names} {links} {linkCtrl} {wsRoot} {wsId} {dash} {ctrl} />
  {#each geometry.cells as { pane, inset } (pane.id)}
    {@const zoomed = pane.id === zoomedPaneId}
    {@const hidden = zoomedPaneId !== null && !zoomed}
    <div class="cell" style:inset={zoomed ? "0" : inset} inert={hidden}>
      <Pane node={pane} {hosts} {focusedPaneId} {zoomed} {hidden} {dropSpot} {sessions} {names}
        {fileNames} {links} {linkCtrl} {wsId} {bandPanes} {ctrl} />
    </div>
  {/each}
  {#if zoomedPaneId === null}
    {#each geometry.dividers as { split, bounds } (split.id)}
      <div class="bounds" style:inset={bounds}>
        <div
          class="divider"
          class:col={split.dir === "col"}
          class:active={dragging === split.id}
          style:--size="{DIVIDER_PX}px"
          style:--ratio={split.ratio}
          role="separator"
          aria-orientation={split.dir === "row" ? "vertical" : "horizontal"}
          title="drag to resize · double-click for 50/50"
          onpointerdowncapture={(e) => onDividerDown(e, split)}
          ondblclick={() => ctrl.setRatio(split.id, 0.5)}
        ></div>
      </div>
    {/each}
  {/if}
</div>

<style>
  .stage-layout {
    flex: 1;
    position: relative;
    min-width: 0;
    min-height: 0;
  }

  .cell {
    position: absolute;
    display: flex;
    overflow: hidden;
    overflow: clip;
  }

  .cell[inert] {
    opacity: 0;
  }

  .bounds {
    position: absolute;
    pointer-events: none;
  }

  /* The divider doubles as the visual gap between pane cards; a slim line
     appears on hover/drag so the affordance stays quiet. */
  .divider {
    position: absolute;
    pointer-events: auto;
    top: 0;
    left: calc((100% - var(--size)) * var(--ratio));
    width: var(--size);
    height: 100%;
    cursor: col-resize;
    touch-action: none;
  }

  .divider.col {
    top: calc((100% - var(--size)) * var(--ratio));
    left: 0;
    width: 100%;
    height: var(--size);
    cursor: row-resize;
  }

  .divider::after {
    content: "";
    position: absolute;
    inset: 12px 3px;
    border-radius: 1px;
    background: transparent;
    transition: background-color 0.12s ease;
  }

  .divider.col::after {
    inset: 3px 12px;
  }

  .divider:hover::after {
    background: var(--edge);
  }

  .divider.active::after {
    background: color-mix(in srgb, var(--accent) 55%, var(--edge));
  }
</style>
