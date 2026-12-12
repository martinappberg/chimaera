// Daemon paths as the UI sees them. The daemon sends one form on every
// platform (chimaera_core::paths::wire_path): forward slashes, and a root
// that is `/` on a Unix host, a drive root `C:/` (upper-case letter) on a
// Windows host, or a UNC share root `//server/share/`. Every helper here
// works on that form, so no caller needs to know which OS the daemon runs on.
// The daemon accepts the same form back.

const DRIVE_RE = /^[A-Za-z]:(?:\/|$)/;
const UNC_RE = /^\/\/[^/]+\/[^/]+(?:\/|$)/;

/**
 * The root of an absolute path, always ending in `/`: `/`, `C:/`, or
 * `//server/share/`. `""` for a relative path.
 */
export function rootOf(path: string): string {
  const unc = UNC_RE.exec(path);
  if (unc) return unc[0].endsWith("/") ? unc[0] : `${unc[0]}/`;
  if (DRIVE_RE.test(path)) return `${path.slice(0, 2)}/`;
  return path.startsWith("/") ? "/" : "";
}

/**
 * Whether `path` says its daemon runs on Windows: it has a drive or UNC root
 * (`C:/`, `//server/share/`). A POSIX or relative path says no. The one
 * place the UI reads the host family off a path; which shell a terminal runs
 * is a different question, answered by its row (`shell.ts`).
 */
export function isWindowsHost(path: string): boolean {
  const root = rootOf(path);
  return root !== "" && root !== "/";
}

/** Whether `path` is absolute on the daemon's host. */
export function isAbsolute(path: string): boolean {
  return rootOf(path) !== "";
}

/** Whether `path` names a root itself (`/`, `C:/`, `C:`, `//srv/share`). */
export function isRoot(path: string): boolean {
  const root = rootOf(path);
  return root !== "" && (path === root || `${path}/` === root);
}

/** Drop trailing slashes, but never below the root. */
export function trimSlash(path: string): string {
  const root = rootOf(path);
  let end = path.length;
  while (end > root.length && path[end - 1] === "/") end--;
  return path.slice(0, end) || root;
}

/** The last segment; `""` for a root. */
export function basename(path: string): string {
  if (isRoot(path)) return "";
  const trimmed = trimSlash(path);
  const i = trimmed.lastIndexOf("/");
  return i >= 0 ? trimmed.slice(i + 1) : trimmed;
}

/** The containing directory; a root's parent is the root itself. */
export function dirname(path: string): string {
  const root = rootOf(path);
  if (isRoot(path)) return root;
  const trimmed = trimSlash(path);
  const i = trimmed.lastIndexOf("/");
  if (i < 0) return root || ".";
  return i < root.length ? root : trimmed.slice(0, i);
}

/**
 * The containing directory's name, for a label beside a file name: its last
 * segment, or the root itself (`/`, `C:/`, `//srv/share/`) for a file at a
 * root. A relative name with no folder (a workspace-relative `a.rs` in quick
 * open) sits at its base's top, shown as `/` too.
 */
export function parentName(path: string): string {
  const parent = dirname(path);
  if (parent === ".") return "/";
  return isRoot(parent) ? rootOf(parent) : basename(parent);
}

/** Join a directory and a relative leaf with exactly one `/`. */
export function joinPath(dir: string, leaf: string): string {
  if (dir === "") return leaf;
  return dir.endsWith("/") ? `${dir}${leaf}` : `${dir}/${leaf}`;
}

/**
 * Upper-cases `s` one code point at a time, keeping any character whose
 * upper case has a different length (`ß` → `SS`) as it is, so an index into
 * the folded string is an index into `s`.
 */
function foldCase(s: string): string {
  let out = "";
  for (const ch of s) {
    const up = ch.toUpperCase();
    out += up.length === ch.length ? up : ch;
  }
  return out;
}

/**
 * `dir` (slash-trimmed) as a prefix that ends in `/`, and the two strings to
 * compare. A drive or UNC root is a Windows path, where names match
 * regardless of case: a cwd typed `c:\users\me` reaches the UI as
 * `C:/users/me` (wire_path upper-cases only the drive letter), and must still
 * contain `C:/Users/me/x`. A POSIX path compares exactly. A root is spelled
 * one way (`C:` and `C:/`, `//srv/share` and `//srv/share/` are the same
 * folder: the daemon sends both).
 */
function containment(path: string, dir: string) {
  const norm = (x: string) => (isRoot(x) ? rootOf(x) : trimSlash(x));
  const d = norm(dir);
  const p = norm(path);
  const prefix = d.endsWith("/") ? d : `${d}/`;
  if (!isWindowsHost(d)) return { p, d, prefix, cmpP: p, cmpD: d, cmpPrefix: prefix };
  return { p, d, prefix, cmpP: foldCase(p), cmpD: foldCase(d), cmpPrefix: foldCase(prefix) };
}

/** Whether `path` is `dir` itself or inside it. */
export function isUnder(path: string, dir: string): boolean {
  const { cmpP, cmpD, cmpPrefix } = containment(path, dir);
  return cmpP === cmpD || cmpP.startsWith(cmpPrefix);
}

/**
 * `path` relative to `dir` (`"."` when equal), or `null` when it is not
 * under `dir`. The result keeps `path`'s own case.
 */
export function relativeTo(path: string, dir: string): string | null {
  const { p, prefix, cmpP, cmpD, cmpPrefix } = containment(path, dir);
  if (cmpP === cmpD) return ".";
  return cmpP.startsWith(cmpPrefix) ? p.slice(prefix.length) : null;
}

/**
 * Every directory from the root down to `path`, inclusive, for breadcrumbs:
 * `C:/Users/me` → `["C:/", "C:/Users", "C:/Users/me"]`.
 */
export function ancestors(path: string): string[] {
  const root = rootOf(path);
  const out = root ? [root] : [];
  const rest = trimSlash(path).slice(root.length);
  let acc = root;
  for (const seg of rest.split("/")) {
    if (seg === "") continue;
    acc = acc === "" ? seg : joinPath(acc, seg);
    out.push(acc);
  }
  return out;
}
