/**
 * Re-read the agent catalog when the window comes back to the person, while a
 * surface that shows it (the rail's new-agent row, Settings → Agents) is on
 * screen. An agent installed in an ordinary terminal is otherwise never
 * noticed until something else asks: on Windows a WebView2 document stays
 * `visible` when its window merely loses and regains focus (it goes hidden
 * only when minimized), so a `$pageVisible` gate alone never fires there.
 *
 * Not a poll: one read per return of focus, and none within `GAP_MS` of the
 * last refresh anyone started (Settings' own load on show, the launcher's
 * open), so a restore that fires both `visibilitychange` and `focus` asks
 * once. The daemon still resolves each agent again at most once per
 * `CATALOG_REFRESH_EVERY` (launcher.rs, 60 s); inside that it answers from
 * its cache.
 *
 * Ref-counted: the one listener exists only while some surface watches.
 */
export const GAP_MS = 5_000;

export interface FocusRefreshDeps {
  target: Pick<EventTarget, "addEventListener" | "removeEventListener">;
  /** Whether the document can be seen (focus without it is not a look). */
  visible: () => boolean;
  /** The catalog read; a failure keeps the last catalog. */
  refresh: () => Promise<unknown>;
  /** When the last catalog refresh (by anyone) started, epoch ms. */
  lastRefreshAt: () => number;
  now?: () => number;
}

export interface FocusRefresher {
  /** Start watching; the returned function stops this watcher (idempotent). */
  watch: () => () => void;
}

export function focusRefresher(deps: FocusRefreshDeps): FocusRefresher {
  const now = deps.now ?? Date.now;
  let watchers = 0;
  const onFocus = (): void => {
    if (!deps.visible() || now() - deps.lastRefreshAt() < GAP_MS) return;
    void deps.refresh().catch(() => {});
  };
  return {
    watch() {
      if (watchers++ === 0) deps.target.addEventListener("focus", onFocus);
      let stopped = false;
      return () => {
        if (stopped) return;
        stopped = true;
        if (--watchers === 0) deps.target.removeEventListener("focus", onFocus);
      };
    },
  };
}
