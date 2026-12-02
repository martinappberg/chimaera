/**
 * App origins: a proxied app on an origin of its own,
 * `http://<label>.localhost:<the port this window reaches the daemon on>`
 * (the daemon routes it by host, `proxy/app_origin.rs`). There the app owns
 * every path, its own `/api/v1` and `/ws/` included, and its page can't reach
 * this window's DOM or token. The pane enters it once with the proxy ticket
 * (`/.chimaera/enter`, which leaves a cookie on that origin) and navigates it
 * directly after that.
 *
 * Path mode (`/proxy/{id}` on this origin) stays the fallback: a workbench
 * reached by a name other than loopback (`*.localhost` would not reach the
 * daemon), a native shell that didn't say it takes app origins, or a client
 * whose frame keeps no partitioned cookie (`appOriginRuntime.ts` decides).
 * Pure: no DOM, no shell.
 */

const LABEL = /^a[0-9a-f]{24}$/;

/** The parts of `location` this reads. */
export interface OriginParts {
  protocol: string;
  hostname: string;
  port: string;
}

/** Whether a window at `loc` reaches its daemon on a loopback name over
 *  plain http, where `*.localhost` reaches the same daemon. */
export function onLoopbackName(loc: OriginParts): boolean {
  return loc.protocol === "http:" && (loc.hostname === "127.0.0.1" || loc.hostname === "localhost");
}

/** A label's app origin as seen from a window at `loc`, or null when app
 *  origins can't work from there (not plain http on a loopback name, or not
 *  a label at all). */
export function appOriginFor(label: unknown, loc: OriginParts): string | null {
  if (typeof label !== "string" || !LABEL.test(label)) return null;
  if (!onLoopbackName(loc)) return null;
  return `http://${label}.localhost${loc.port !== "" ? `:${loc.port}` : ""}`;
}

/** The label and origin of a URL on an app origin, or null. */
export function appOriginOf(u: { protocol: string; hostname: string; origin: string }): { label: string; origin: string } | null {
  if (u.protocol !== "http:") return null;
  const m = /^(a[0-9a-f]{24})\.localhost\.?$/.exec(u.hostname.toLowerCase());
  return m === null ? null : { label: m[1], origin: u.origin };
}

/** Where the enter redirect of an app origin lives (its query holds the
 *  ticket: never record or show such a URL). */
export const ENTER_PATH = "/.chimaera/enter";

/**
 * The URL that enters `origin` with ticket `id` and lands on `path`
 * (path + query + fragment; the fragment follows the query so it rides the
 * redirect).
 */
export function enterUrl(origin: string, id: string, path: string): string {
  const p = path.startsWith("/") ? path : `/${path}`;
  const hashAt = p.indexOf("#");
  const to = hashAt === -1 ? p : p.slice(0, hashAt);
  const hash = hashAt === -1 ? "" : p.slice(hashAt);
  return `${origin}${ENTER_PATH}?t=${encodeURIComponent(id)}&to=${encodeURIComponent(to)}${hash}`;
}

/**
 * The in-app path (path + query) a frame URL on `origin` lands on: an enter
 * URL's `to`, else its own path. Null for a URL elsewhere. What a pane loaded
 * itself is where its cross-origin frame is, without asking anyone.
 */
export function framePathOf(url: string, origin: string): string | null {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    return null;
  }
  if (u.origin !== origin) return null;
  if (u.pathname === ENTER_PATH) {
    const to = u.searchParams.get("to") ?? "/";
    return to.startsWith("/") && !to.startsWith("//") ? to : "/";
  }
  return `${u.pathname}${u.search}`;
}
