/**
 * Whether this window puts a proxied app on its own origin (`appOrigin.ts`):
 * what the shell said, and for a frame what this window's ping found.
 */

import { shellSaidAppOrigins } from "../net/api";
import { isNativeShell } from "../net/native";
import { appOriginFor, type OriginParts } from "./appOrigin";
import type { ProxySession } from "./proxy";

/** Whether the shell this window runs in lets its pages use app origins:
 *  always in a browser; in the native app only when it said so (`ao=1`). */
export function shellTakesAppOrigins(): boolean {
  return !isNativeShell() || shellSaidAppOrigins();
}

/** Sessions this window's pages have been seen on (`as` + origin + id): the
 *  ticket's cookie is set there, so the pane goes straight to a path instead
 *  of through the enter URL. A frame and a native view keep their cookies
 *  apart (a frame's partition is the workbench's site, a view's the app's). */
const entered = new Set<string>();

export function noteEntered(as: "view" | "frame", origin: string, id: string): void {
  if (entered.size > 256) entered.clear();
  entered.add(`${as} ${origin} ${id}`);
}

export function hasEntered(as: "view" | "frame", origin: string, id: string): boolean {
  return entered.has(`${as} ${origin} ${id}`);
}

type Reach = { at: number; answer: Promise<boolean>; settled: boolean | null };
/** Per kind of page: a "yes" holds for the window's life; a "no" (a daemon
 *  mid-restart, say) is asked again after this long. */
const RETRY_NO_MS = 30_000;
const reach: { view: Reach | null; frame: Reach | null } = { view: null, frame: null };

async function ping(origin: string): Promise<{ cookie?: unknown } | null> {
  try {
    const res = await fetch(`${origin}/.chimaera/ping`, {
      credentials: "include",
      cache: "no-store",
      signal: AbortSignal.timeout(3000),
    });
    return res.ok ? ((await res.json()) as { cookie?: unknown }) : null;
  } catch {
    return null;
  }
}

/**
 * Whether a page shown `as` a native pane view or a frame works on an app
 * origin from this window. Both need the name to reach this daemon (the
 * ping answers, and only while the daemon hands out app origins); a frame
 * also needs a partitioned cookie set there to come back (the enter cookie
 * is one). Asked on the first origin met; the answer holds for every app
 * origin, which differ only by label.
 */
export function appOriginsReach(as: "view" | "frame", origin: string): Promise<boolean> {
  const known = reach[as];
  if (known !== null && (known.settled !== false || Date.now() - known.at < RETRY_NO_MS)) {
    return known.answer;
  }
  const entry: Reach = {
    at: Date.now(),
    settled: null,
    answer: (async () => {
      if ((await ping(origin)) === null) return false;
      if (as === "view") return true;
      return (await ping(origin))?.cookie === true;
    })(),
  };
  void entry.answer.then((ok) => {
    entry.settled = ok;
    entry.at = Date.now();
  });
  reach[as] = entry;
  return entry.answer;
}

/** Forget what the pings found (the daemon may have restarted with app
 *  origins off): the next page asks again. */
export function forgetAppOriginsReach(): void {
  reach.view = null;
  reach.frame = null;
}

/** What this window already knows about pages shown `as` on app origins:
 *  `true` once a ping passed, else `false` (not asked yet, or no). */
export function appOriginsKnownToReach(as: "view" | "frame"): boolean {
  return reach[as]?.settled === true;
}

/**
 * `session` on its app origin when this window can use one for a page shown
 * `as` a native pane view or a frame (`appOriginsReach`), else unchanged:
 * path mode.
 */
export async function withAppOrigin(
  session: ProxySession,
  as: "view" | "frame",
  loc: OriginParts = location,
): Promise<ProxySession> {
  if (!shellTakesAppOrigins()) return { ...session, origin: null };
  const origin = appOriginFor(session.label, loc);
  if (origin === null) return { ...session, origin: null };
  if (!(await appOriginsReach(as, origin))) return { ...session, origin: null };
  return { ...session, origin };
}
