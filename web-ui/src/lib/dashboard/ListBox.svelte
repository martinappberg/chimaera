<script lang="ts">
  /**
   * The dashboard's one list container: a bordered box whose rows are
   * separated by hairlines (Open, Running rows, To do, Recent share it).
   */
  import type { Snippet } from "svelte";

  interface Props {
    children: Snippet;
  }

  let { children }: Props = $props();
</script>

<div class="box">
  {@render children()}
</div>

<style>
  .box {
    display: flex;
    flex-direction: column;
    min-width: 0;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: var(--overlay-bg);
    overflow: hidden;
  }
  .box > :global(* + *) {
    border-top: 1px solid var(--edge);
  }
</style>
