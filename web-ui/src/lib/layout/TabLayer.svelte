<script module lang="ts">
  let lastDormantFlipAt = 0;
</script>

<script lang="ts">
  import { untrack, type Snippet } from "svelte";
  import { ownInputAgoMs } from "../shared/ownInput";

  let { register, active, children }: {
    register: (layer: HTMLElement) => () => void;
    active: boolean;
    children: Snippet;
  } = $props();

  let layer = $state<HTMLElement>();
  $effect.pre(() => {
    const el = layer;
    if (!el) return;
    const release = untrack(() => register(el));
    return () => {
      release();
      el.remove();
    };
  });

  /** A 1×1 transparent GIF: the selection stops (see `.sel-stop`). */
  const STOP_SRC = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

  // Parked long enough, a layer goes dormant: visibility:hidden, which drops
  // the backing stores WebKit keeps for a merely transparent scroller. It is
  // an inherited toggle (a restyle + relayout of that whole subtree), so it
  // runs off the switch path, from genuine idle time (never mid-typing), and
  // staggered across parked layers so multiple tabs never stall one frame.
  const DORMANT_AFTER_MS = 30_000;
  const DORMANT_INPUT_IDLE_MS = 2_000;
  const DORMANT_STAGGER_MS = 400;
  let dormant = $state(false);

  $effect.pre(() => {
    if (active) {
      dormant = false;
      return;
    }
    // Release the outgoing caret before inert makes WebKit search through
    // every parked document. Unvisited tabs have nothing to put to sleep.
    const el = layer;
    if (!el?.classList.contains("active")) return;
    const focused = document.activeElement;
    if (focused instanceof HTMLElement && el.contains(focused)) focused.blur();
    const sel = document.getSelection();
    if (sel?.anchorNode && el.contains(sel.anchorNode)) sel.removeAllRanges();

    function sleep() {
      const input = DORMANT_INPUT_IDLE_MS - ownInputAgoMs();
      const stagger = DORMANT_STAGGER_MS - (performance.now() - lastDormantFlipAt);
      if (input > 0 || stagger > 0) {
        timer = window.setTimeout(sleep, Math.max(input, stagger) + 100);
        return;
      }
      lastDormantFlipAt = performance.now();
      dormant = true;
    }
    let timer = window.setTimeout(sleep, DORMANT_AFTER_MS);
    return () => window.clearTimeout(timer);
  });
</script>

<!-- Svelte can reorder or remove this keyed wrapper without ever
     disconnecting a live iframe inside the layer. -->
<div hidden>
  <div class="layer" class:active class:dormant inert={!active} bind:this={layer}>
    <img class="sel-stop" src={STOP_SRC} alt="" aria-hidden="true" />
    {@render children()}
    <img class="sel-stop" src={STOP_SRC} alt="" aria-hidden="true" />
  </div>
</div>

<style>
  /* Keep-alive layers: one per tab, only the active one visible. Parked
     layers hide with opacity — never display:none (unmeasures
     xterm/CodeMirror) and, on the switch path, never visibility:hidden: it
     inherits, so WebKit re-resolves and re-shapes the whole parked subtree.
     inert (also inherited — its toggle restyles the two switched layers, and
     only those) keeps parked layers out of focus, hit-testing, and the AX
     tree. Nothing else toggles here: pointer-events and user-select inherit
     too, and a z-index would trap the views' position:fixed overlays inside
     the layer. Layout, scroll, and decode stay intact. */
  .layer {
    position: absolute;
    inset: 0;
  }

  .layer:not(.active) {
    opacity: 0;
  }

  /* Dormant (parked for a while, applied from idle time): the inherited
     toggle is paid off the switch path, and the reveal pays it once. */
  .layer.dormant {
    visibility: hidden;
  }

  /* Selection stops. macOS WebKit re-derives its editor state on every
     rendering commit while a caret sits in an editable, walking the DOM from
     the caret to the nearest visible selectable position; terminals are
     user-select:none and parked layers inert, so that walk crossed every
     parked node. A selectable 1px image at each end of a layer is the nearest
     such position (an empty block is not one; text would be copied). Its
     empty alt keeps it out of copied text. */
  .sel-stop {
    position: absolute;
    top: 0;
    left: 0;
    width: 1px;
    height: 1px;
    pointer-events: none;
    user-select: text;
    -webkit-user-select: text;
  }
</style>
