/**
 * The dashboard's Outputs grid, as data: the results agents put in front of
 * the user — the files a turn embedded inline in its answer (each Timeline
 * episode's `evidence.shown`, with its caption) — newest first, one tile per
 * path, minus what this viewer removed, with what this viewer kept listed
 * first; a kept path stays after its episode has rotated out of the
 * Timeline window. A file a turn merely wrote or edited (`evidence.outputs`
 * without being shown) is not a tile: embedding is the agent's own pick of
 * something worth looking at, every written file is not (Martin, 2026-11-30:
 * "a suggestion … to put something interesting, like an interesting result
 * for the project … not all"). Keep/remove live per workspace in this
 * browser's localStorage (the `chimaera.timeline.seen.<wsId>` style: every
 * access wrapped, a failure degrades to "nothing kept"). Nothing here is
 * daemon state, so nothing stored can go stale against the files.
 * An agent may also highlight one result (`highlight_result`, a Timeline
 * entry of kind `highlight`): it is a tile like a shown one, and the newest
 * highlight still on the grid leads it ("they should also be allowed to
 * like highlight something big that is cool maybe? as a suggestion").
 * Unit-tested in outputs.test.ts.
 */
import type { TimelineEntry } from "../workspace/timeline.svelte";

/** Tiles the grid shows at most. */
export const OUTPUTS_GRID_MAX = 9;
/** Each of `keep` / `remove` holds at most this many paths (oldest drop). */
export const OUTPUTS_PREF_MAX = 50;

export interface OutputPrefs {
  /** Workspace-relative paths the viewer pinned, oldest first. */
  keep: string[];
  /** Paths the viewer took off the grid, oldest first, each with the
   *  Timeline `ts` of the version that was showing (or the removal time):
   *  Remove means "I have seen this version", so a LATER episode showing
   *  the path, or a later highlight of it, brings it back (a removed
   *  highlight leads again only when highlighted again). */
  remove: OutputRemoval[];
}

export interface OutputRemoval {
  path: string;
  at: number;
}

export interface OutputTile {
  /** Workspace-relative, as the episode recorded it (the tile's key). */
  path: string;
  /** The newest episode in the window that produced it; null for a kept
   *  path that has rotated out. */
  seq: number | null;
  ts: number | null;
  /** The producing session, when known. */
  sid: string | null;
  /** The producing session's name as the episode recorded it. */
  name: string | null;
  kept: boolean;
  /** The agent embedded it inline in an answer (`evidence.shown`). */
  shown: boolean;
  /** Its caption there, from the newest episode that showed it. */
  caption: string | null;
  /** The seq of the newest `highlight` entry naming it, else null. */
  highlighted: number | null;
}

/**
 * The tiles, at most `max`: the newest highlight, then kept paths (newest
 * production first, then kept paths no longer in the window in the order
 * they were kept, newest kept first), then the rest newest first. A path is
 * a tile when an episode showed it, an agent highlighted it, or the viewer
 * kept it. Each path once — the newest entry that showed (or, for a kept
 * path, produced) it wins.
 */
export function deriveOutputs(
  entries: readonly TimelineEntry[],
  prefs: OutputPrefs,
  max = OUTPUTS_GRID_MAX,
): OutputTile[] {
  const removedAt = new Map(prefs.remove.map((r) => [r.path, r.at]));
  const kept = new Set(prefs.keep);
  /** Path → its tile; null = its newest version was removed. */
  const seen = new Map<string, OutputTile | null>();
  const newest = [...entries].sort((a, b) => b.seq - a.seq);
  /** Path → the caption it was shown with, newest episode first. */
  const shownAs = new Map<string, string | null>();
  /** Path → the seq of the newest highlight naming it. */
  const highlightedAt = new Map<string, number>();
  for (const e of newest) {
    for (const x of shownBy(e)) {
      if (typeof x?.path !== "string" || shownAs.has(x.path)) continue;
      shownAs.set(x.path, typeof x.caption === "string" && x.caption !== "" ? x.caption : null);
    }
    // A highlight the viewer removed stays removed, even when a later turn
    // shows the file again.
    const h = e.kind === "highlight" ? e.highlight?.path : undefined;
    if (typeof h === "string" && !highlightedAt.has(h) && !(e.ts <= (removedAt.get(h) ?? -Infinity))) {
      highlightedAt.set(h, e.seq);
    }
  }
  const shownOf = (p: string): { shown: boolean; caption: string | null; highlighted: number | null } => ({
    shown: shownAs.has(p),
    caption: shownAs.get(p) ?? null,
    highlighted: highlightedAt.get(p) ?? null,
  });
  for (const e of newest) {
    // What this entry showed (an episode's embeds in order, or a
    // highlight's file), then what it produced that the viewer kept (a pin
    // outlives the rule that put it there).
    const paths = [
      ...shownBy(e).map((x) => x?.path),
      ...(e.evidence?.outputs ?? []).filter((p) => kept.has(p)),
    ];
    for (const p of paths) {
      if (typeof p !== "string" || p === "" || seen.has(p)) continue;
      // Newest first: the first sighting is the newest version. Seen and
      // removed unless it is newer than the removal.
      const at = removedAt.get(p);
      if (at !== undefined && e.ts <= at) {
        seen.set(p, null);
        continue;
      }
      seen.set(p, {
        path: p,
        seq: e.seq,
        ts: e.ts,
        sid: e.sid ?? null,
        name: e.name ?? null,
        kept: kept.has(p),
        ...shownOf(p),
      });
    }
  }
  const all = [...seen.values()].filter((t): t is OutputTile => t !== null);
  const keptInWindow = all.filter((t) => t.kept);
  const keptGone: OutputTile[] = [...prefs.keep]
    .reverse()
    // Each path once even if handed a repeat (a repeated key freezes the window).
    .filter((p, i, all) => all.indexOf(p) === i && !seen.has(p) && !removedAt.has(p))
    .map((p) => ({ path: p, seq: null, ts: null, sid: null, name: null, kept: true, ...shownOf(p) }));
  const rest = all.filter((t) => !t.kept);
  // The newest highlight leads the grid, so a cap never cuts it.
  const lead = all.reduce<OutputTile | null>(
    (best, t) => (t.highlighted !== null && (best === null || t.highlighted > (best.highlighted ?? -1)) ? t : best),
    null,
  );
  const ordered = [...keptInWindow, ...keptGone, ...rest];
  return (lead === null ? ordered : [lead, ...ordered.filter((t) => t !== lead)]).slice(0, max);
}

/** What an entry put in front of the user: an episode's embeds, or a
 *  highlight's one file with its caption. */
function shownBy(e: TimelineEntry): readonly { path?: unknown; caption?: unknown }[] {
  if (e.kind === "highlight") return e.highlight !== undefined ? [e.highlight] : [];
  return e.evidence?.shown ?? [];
}

/**
 * The headline: the newest highlight still on the grid, whatever its kind;
 * else the newest picture an agent showed, else the picture the viewer most
 * recently kept. Without a highlight only a picture leads; none → null.
 * "Newest" is the entry's seq.
 */
export function pickHeadline(
  tiles: readonly OutputTile[],
  keep: readonly string[],
  isPicture: (path: string) => boolean,
): OutputTile | null {
  const highlight = tiles
    .filter((t) => t.highlighted !== null)
    .reduce<OutputTile | null>((best, t) => (best === null || (t.highlighted ?? -1) > (best.highlighted ?? -1) ? t : best), null);
  if (highlight !== null) return highlight;
  const pictures = tiles.filter((t) => isPicture(t.path));
  if (pictures.length === 0) return null;
  const shown = pictures
    .filter((t) => t.shown && t.seq !== null)
    .reduce<OutputTile | null>((best, t) => (best === null || (t.seq ?? -1) > (best.seq ?? -1) ? t : best), null);
  if (shown !== null) return shown;
  for (let i = keep.length - 1; i >= 0; i--) {
    const k = pictures.find((t) => t.path === keep[i]);
    if (k !== undefined) return k;
  }
  return pictures[0];
}

/** The headline first; every other tile keeps its order. */
export function arrangeOutputs(tiles: readonly OutputTile[], headline: OutputTile | null): OutputTile[] {
  if (headline === null) return [...tiles];
  return [headline, ...tiles.filter((t) => t !== headline)];
}

function bounded<T>(list: T[]): T[] {
  return list.length > OUTPUTS_PREF_MAX ? list.slice(list.length - OUTPUTS_PREF_MAX) : list;
}

/** Keep toggles; keeping a path also un-removes it. */
export function toggleKeep(prefs: OutputPrefs, path: string): OutputPrefs {
  if (prefs.keep.includes(path)) return { keep: prefs.keep.filter((p) => p !== path), remove: prefs.remove };
  return {
    keep: bounded([...prefs.keep.filter((p) => p !== path), path]),
    remove: prefs.remove.filter((r) => r.path !== path),
  };
}

/** Take a path off the grid (and out of the kept set) until a version newer
 *  than `at` — the showing version's Timeline `ts`, else now — appears. */
export function removeOutput(prefs: OutputPrefs, path: string, at: number): OutputPrefs {
  return {
    keep: prefs.keep.filter((p) => p !== path),
    remove: bounded([...prefs.remove.filter((r) => r.path !== path), { path, at }]),
  };
}

// ---- per-viewer storage --------------------------------------------------------

const PREFIX = "chimaera.dashboard.outputs.";

/** The storage the prefs live in; tests pass their own. */
export interface PrefStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): PrefStorage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** Stored paths, each once (the last mention wins its place): a repeated
 *  path would repeat a tile's `{#each}` key, which freezes the window. */
function strings(v: unknown): string[] {
  if (!Array.isArray(v)) return [];
  const paths = v.filter((p): p is string => typeof p === "string" && p !== "");
  return bounded(paths.filter((p, i) => paths.lastIndexOf(p) === i));
}

/** Only well-formed `{path, at}` entries (nothing older exists), one per
 *  path (the last wins). */
function removals(v: unknown): OutputRemoval[] {
  if (!Array.isArray(v)) return [];
  return bounded(
    v.flatMap((r): OutputRemoval[] => {
      if (r === null || typeof r !== "object") return [];
      const { path, at } = r as { path?: unknown; at?: unknown };
      return typeof path === "string" && path !== "" && typeof at === "number" && Number.isFinite(at) ? [{ path, at }] : [];
    }).filter((r, i, all) => all.findLastIndex((x) => x.path === r.path) === i),
  );
}

export function readOutputPrefs(wsId: string, storage: PrefStorage | null = defaultStorage()): OutputPrefs {
  try {
    const raw = storage?.getItem(PREFIX + wsId) ?? null;
    if (raw === null) return { keep: [], remove: [] };
    const v = JSON.parse(raw) as { keep?: unknown; remove?: unknown };
    return { keep: strings(v.keep), remove: removals(v.remove) };
  } catch {
    return { keep: [], remove: [] };
  }
}

export function writeOutputPrefs(wsId: string, prefs: OutputPrefs, storage: PrefStorage | null = defaultStorage()): void {
  try {
    storage?.setItem(PREFIX + wsId, JSON.stringify({ keep: bounded(prefs.keep), remove: bounded(prefs.remove) }));
  } catch {
    // quota / private mode: the choice holds for this page's life only
  }
}

/** The tile's file name. */
export function outputName(path: string): string {
  const i = path.lastIndexOf("/");
  return i >= 0 ? path.slice(i + 1) : path;
}

/** Grid columns for a width, mirroring `repeat(auto-fill, minmax(min, 1fr))`. */
export function gridColumns(width: number, min: number, gap: number): number {
  if (width <= 0) return 1;
  return Math.max(1, Math.floor((width + gap) / (min + gap)));
}
