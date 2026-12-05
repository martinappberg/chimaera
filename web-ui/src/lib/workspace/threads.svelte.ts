/**
 * Which of the rail's agent groups are folded, and which show their ended
 * threads (grouping itself is `threads.ts`).
 *
 * A fold is the user's arrangement of a workspace, so it is kept per
 * workspace in localStorage, by the head's origin (the id a reopened
 * conversation keeps). Showing a group's ended threads is a glance, kept in
 * memory only. Every storage access is wrapped: a private window or a full
 * store loses the fold, never the rail.
 *
 * App constructs one `ThreadFolds` and calls `trackWorkspace()` once.
 */
const STORAGE_PREFIX = "chimaera.threads.folded.";
/** Folds remembered per workspace; the oldest go first. Origins of
 *  conversations long gone would otherwise pile up for good. */
const MAX_FOLDS = 64;

function read(ws: string): string[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(STORAGE_PREFIX + ws) ?? "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((x): x is string => typeof x === "string").slice(-MAX_FOLDS);
  } catch {
    return [];
  }
}

function write(ws: string, folded: readonly string[]): void {
  try {
    if (folded.length === 0) localStorage.removeItem(STORAGE_PREFIX + ws);
    else localStorage.setItem(STORAGE_PREFIX + ws, JSON.stringify(folded.slice(-MAX_FOLDS)));
  } catch {
    // storage unavailable: the fold holds until the window reloads
  }
}

export class ThreadFolds {
  /** Folded groups, by head origin, oldest fold first. Arrays, replaced on
   *  change: a reactive Set would pull `svelte/reactivity` into the
   *  always-loaded entry for a list this short. */
  #folded = $state<string[]>([]);
  /** Groups whose ended threads are listed. */
  #earlier = $state<string[]>([]);
  #ws: string | null = null;
  readonly #activeWsId: () => string | null;

  constructor(activeWsId: () => string | null) {
    this.#activeWsId = activeWsId;
  }

  /** Declares the workspace-switch effect: load that workspace's folds. */
  trackWorkspace(): void {
    $effect(() => {
      const ws = this.#activeWsId();
      this.#ws = ws;
      this.#folded = ws === null ? [] : read(ws);
      this.#earlier = [];
    });
  }

  isFolded(origin: string): boolean {
    return this.#folded.includes(origin);
  }

  toggle = (origin: string): void => {
    // A new fold goes to the newest end, so the cap sheds stale ones.
    const rest = this.#folded.filter((o) => o !== origin);
    this.#folded = rest.length === this.#folded.length ? [...rest, origin] : rest;
    if (this.#ws !== null) write(this.#ws, this.#folded);
  };

  /** Show a group (a thread was just started in it). */
  unfold = (origin: string): void => {
    if (this.isFolded(origin)) this.toggle(origin);
  };

  showsEarlier(origin: string): boolean {
    return this.#earlier.includes(origin);
  }

  toggleEarlier = (origin: string): void => {
    const rest = this.#earlier.filter((o) => o !== origin);
    this.#earlier = rest.length === this.#earlier.length ? [...rest, origin] : rest;
  };
}
