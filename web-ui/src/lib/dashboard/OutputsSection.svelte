<script lang="ts">
  /**
   * Outputs: the results agents put in front of the user — the files an
   * answer embedded (`evidence.shown`) and the ones an agent highlighted
   * (`outputs.ts` over the Timeline) — plus what this viewer kept, as a
   * reflowing grid of tiles, at most nine. A file a turn merely wrote is
   * not a tile. Keep and Remove are this viewer's (localStorage per
   * workspace); a file that no longer resolves is left out. The lead tile
   * (`pickHeadline`) spans two by two when the grid has three columns.
   * Absent when nothing shows.
   */
  import { untrack } from "svelte";
  import { embedKind, isMissing, resolveFile, type TargetResult } from "../shared/embed/embed";
  import { lastDiskChange } from "../workspace/diskWatch";
  import { evidencePath, timelineStore, type SeenMark } from "../workspace/timeline.svelte";
  import OutputTile from "./OutputTile.svelte";
  import {
    OUTPUTS_GRID_MAX,
    arrangeOutputs,
    pickHeadline,
    deriveOutputs,
    gridColumns,
    readOutputPrefs,
    removeOutput,
    toggleKeep,
    writeOutputPrefs,
    type OutputPrefs,
  } from "./outputs";

  interface Props {
    wsId: string | null;
    wsRoot: string | null;
    names: Map<string, string>;
    baseline: SeenMark | null;
    now: number;
    onOpenFile: (abs: string) => void;
  }

  let { wsId, wsRoot, names, baseline, now, onOpenFile }: Props = $props();

  /** Tile track minimum and gap — the same numbers the CSS grid uses. */
  const TILE_MIN = 160;
  const GAP = 12;

  let prefs = $state<OutputPrefs>({ keep: [], remove: [] });
  $effect(() => {
    const ws = wsId;
    prefs = ws !== null ? readOutputPrefs(ws) : { keep: [], remove: [] };
  });

  function update(next: OutputPrefs): void {
    prefs = next;
    if (wsId !== null) writeOutputPrefs(wsId, next);
  }

  /** Candidates past the cap, so a missing file's slot is filled. */
  const candidates = $derived(
    timelineStore.available === false ? [] : deriveOutputs(timelineStore.entries, prefs, OUTPUTS_GRID_MAX * 2),
  );

  /** Tiles key on the path as the episode wrote it (relative or absolute);
   *  resolving, opening and the disk check use the absolute one. */
  const absOf = (p: string): string => evidencePath(wsRoot, p);

  /** What the daemon said about each candidate (absolute path → answer;
   *  absent = not asked yet, null = it could not answer: unknown, kept). */
  let resolved = $state(new Map<string, TargetResult | null>());
  const wanted = $derived(candidates.map((t) => absOf(t.path)));
  $effect(() => {
    const paths = wanted;
    const ask = untrack(() => paths.filter((p) => !resolved.has(p)));
    if (ask.length === 0) return;
    let live = true;
    void Promise.all(ask.map((p) => resolveFile(p).then((r) => [p, r] as const))).then((answers) => {
      if (!live) return;
      const next = new Map(resolved);
      for (const [p, r] of answers) next.set(p, r);
      resolved = next;
    });
    return () => {
      live = false;
    };
  });

  // A file deleted on disk leaves the grid; one written again comes back
  // (asked fresh: the resolve cache would answer with the old state).
  $effect(() => {
    let first = true;
    return lastDiskChange.subscribe((change) => {
      // The store replays its last change on subscribe: not news.
      if (first || change === null) {
        first = false;
        return;
      }
      const touched = untrack(() => [...change.removed, ...change.files].filter((p) => resolved.has(p)));
      for (const p of touched) {
        void resolveFile(p, { fresh: true }).then((r) => {
          if (r === null) return;
          const next = new Map(resolved);
          next.set(p, r);
          resolved = next;
        });
      }
    });
  });

  /** Open the file where the daemon resolved it. */
  function openTile(abs: string): void {
    const r = resolved.get(abs);
    onOpenFile(r != null && !isMissing(r) ? r.path : abs);
  }

  const fitting = $derived(
    candidates
      .filter((t) => {
        const r = resolved.get(absOf(t.path));
        return r === undefined ? false : r === null || !isMissing(r);
      })
      .slice(0, OUTPUTS_GRID_MAX),
  );

  let width = $state(0);
  const columns = $derived(gridColumns(width, TILE_MIN, GAP));
  /** The headline (`pickHeadline`: the newest highlight, else the newest
   *  picture an agent showed, else the picture kept last) goes first and
   *  spans 2×2 with three columns to span; every other tile keeps one size
   *  and its order. */
  const isPicture = (p: string): boolean => embedKind({ path: p, kind: "file" }) === "image";
  const headline = $derived(pickHeadline(fitting, prefs.keep, isPicture));
  const tiles = $derived(arrangeOutputs(fitting, headline));
  const leadBig = $derived(columns >= 3 && headline !== null);
</script>

{#if tiles.length > 0}
  <section class="outputs" aria-label="Outputs" bind:clientWidth={width} style:--tile-min="{TILE_MIN}px" style:--gap="{GAP}px">
    {#each tiles as t, i (t.path)}
      {@const abs = absOf(t.path)}
      <OutputTile
        tile={t}
        {abs}
        info={resolved.get(abs) ?? null}
        source={t.sid !== null ? (names.get(t.sid) ?? t.name) : t.name}
        fresh={baseline !== null && t.seq !== null && t.seq > baseline.seq}
        {now}
        big={i === 0 && leadBig}
        headline={i === 0 && leadBig}
        onOpen={() => openTile(abs)}
        onKeep={() => update(toggleKeep(prefs, t.path))}
        onRemove={() => update(removeOutput(prefs, t.path, t.ts ?? Date.now()))}
      />
    {/each}
  </section>
{/if}

<style>
  .outputs {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(var(--tile-min), 1fr));
    gap: var(--gap);
    align-content: start;
    min-width: 0;
  }
</style>
