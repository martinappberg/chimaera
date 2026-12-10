<script lang="ts">
  /**
   * The app's one state dot (the rail's vocabulary): accent while something
   * is live or connected (`on`), warn when it needs you, err when it broke,
   * a hollow ring when it's off, waiting or finished, and muted when idle.
   * Never a made-up green. The dashboard's session dot, the Connections
   * rows and `ui/1` cards and rows draw with it.
   */
  import type { DotState } from "./tone";

  interface Props {
    state: DotState;
    /** Px; the rail's rows use 7, a status with its word 8. */
    size?: number;
    /** When the dot alone carries the state (no word beside it). */
    label?: string;
    title?: string;
  }

  let { state, size = 8, label, title }: Props = $props();
</script>

<span
  class="dot {state}"
  style:width="{size}px"
  style:height="{size}px"
  role={label !== undefined ? "img" : undefined}
  aria-label={label}
  aria-hidden={label === undefined ? "true" : undefined}
  {title}
></span>

<style>
  .dot {
    flex: none;
    display: inline-block;
    box-sizing: border-box;
    border-radius: 50%;
    background: var(--muted);
  }
  .on {
    background: var(--accent);
  }
  .warn {
    background: var(--warn);
  }
  .bad {
    background: var(--err);
  }
  .rate {
    background: var(--rate);
  }
  .off {
    background: transparent;
    border: 1.5px solid color-mix(in srgb, var(--muted) 85%, transparent);
  }
  .idle {
    opacity: 0.55;
  }
  .dim {
    opacity: 0.4;
  }
</style>
