import type { MarkedExtension } from "marked";

/**
 * A chat link or embed written as a `file:` URL,
 * `[plot.png](file:///tmp/run/plot.png)` or `![plot](file://localhost/tmp/run/plot.png)`,
 * is the local path it names: its destination becomes `/tmp/run/plot.png`
 * before the HTML is built. Agents that are not Claude (agy, among others)
 * write absolute `file://` URLs where Claude writes a path.
 *
 * Left as a URL, the sanitizer drops it (`file:` is not on DOMPurify's
 * allowed schemes, and stays off them), so the link lost its target and was
 * resolved by its label, often a bare basename, against the chat's folder.
 * As a path it takes the same route as `[x](/tmp/run/plot.png)`: the sanitizer,
 * the daemon's resolver, a click that opens a pane, a local image that
 * becomes an embed card. No `file:` URL ever reaches the DOM as a live href.
 *
 * Only a local file URL is rewritten: no host or `localhost`, an absolute
 * path that does not start with `//` (which a browser reads as another
 * host), holds no character reference (marked leaves `&#x2F;` for the HTML
 * parser to decode, which would make `/&#x2F;host` a `//host`). A Windows
 * drive, `file:///C:/Users/me/x.png` (or `c%3A`), is the drive path in the
 * daemon's own spelling, `C:/Users/me/x.png`: what a Windows host's agent
 * writes, and on another host a path that is simply not there; a bare
 * `/C:` names no file and is left alone. Its percent escapes stay as written and
 * are decoded where a local link's are (`parseFileRef`, the embed card), so
 * an escaped `#` (`%23`) stays part of the name. A query is dropped, as
 * `parseFileRef` drops one; a fragment (`#L12`, `#slide=3`) is kept. Every
 * other destination is untouched: another host, another scheme, anything
 * the sanitizer rules on. Raw HTML (`<a href="file:…">`) is not a token
 * and keeps the old behaviour: the sanitizer drops the href.
 *
 * A token walk, so it sees every link and image token, whichever rule read
 * it (marked's own, an autolink `<file:///…>`, `spacedLinks.ts`'s unencoded
 * spaces), in the streamed segments and the settled parse alike.
 */

const FILE_URL = /^file:(?:\/\/([^/?#]*))?(\/[^?#]*)?(?:\?[^#]*)?(#.*)?$/is;

/** The local path a `file:` URL names (its fragment kept), or null when
 *  `href` is anything else. */
export function fileUrlPath(href: string): string | null {
  const m = FILE_URL.exec(href.trim());
  if (m === null) return null;
  const host = (m[1] ?? "").toLowerCase();
  const path = m[2];
  if (host !== "" && host !== "localhost") return null;
  if (path === undefined || path.startsWith("//")) return null;
  const out = path + (m[3] ?? "");
  if (/&(?:#|[a-z][a-z0-9]*;)/i.test(out)) return null;
  if (/^\/[a-z](?::|%3a)/i.test(out)) {
    const drive = /^\/([a-z])(?::|%3a)(?=\/)/i.exec(out);
    return drive === null ? null : `${drive[1].toUpperCase()}:${out.slice(drive[0].length)}`;
  }
  return out;
}

export const markdownFileUrls: MarkedExtension = {
  walkTokens(token) {
    if (token.type !== "link" && token.type !== "image") return;
    const path = typeof token.href === "string" ? fileUrlPath(token.href) : null;
    if (path !== null) token.href = path;
  },
};
