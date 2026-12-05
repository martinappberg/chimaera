/**
 * What counts as a turn's "written this turn" file, and the cheap honest
 * signal for the ones no edit tool reported. Pure (artifacts.test.ts): the
 * chat reducer runs it at every turn end, replay included.
 *
 * Edit tools name what they wrote (a tool row's `locations`). Files written
 * by a shell command — a plot saved by a script, an HTML report, a PDF from
 * a notebook run — are named nowhere structured. What the turn does say is
 * text: the command line, its output ("saved figs/umap.png"), the agent's
 * own summary. So the reducer lists the artifact-shaped paths those texts
 * mention, and the gallery keeps only the ones the daemon confirms exist
 * AND were modified inside the turn's time window (the journal stamps both
 * ends; the daemon stamps the mtimes — one clock). A file merely `cat`-ed
 * or mentioned in passing is older than the turn and stays out.
 */

import { viewKindFor } from "../previews/files";
import { isMissing, splitTarget, type TargetResult } from "../shared/embed/embed";
import { isAbsolute } from "../shared/paths";
import { parseLocator } from "../shared/locator";
import { fileUrlPath } from "./fileUrls";

/** What a turn's file is FOR: a `visual` is looked at (a figure, a
 *  rendered report, a PDF, a clip), a `document` is opened (a markdown
 *  note, a table, a notebook, a deck). The turn's gallery line shows both
 *  as chips; a prose embed draws a visual as a card. */
export type ArtifactShape = "visual" | "document";

/** The shape of a path's file, or null when it is not an artifact. Decided
 *  from the workbench's own view kinds (one extension table, so a format
 *  the previews learn is one the gallery knows). Source code, logs and
 *  configs are not artifacts: an edit's diff is already in the tool card. */
export function artifactShape(path: string): ArtifactShape | null {
  switch (viewKindFor(path)) {
    case "image":
    case "html":
    case "pdf":
    case "video":
    case "audio":
      return "visual";
    case "markdown":
    case "table":
    case "xlsx":
    case "notebook":
    case "docx":
    case "pptx":
      return "document";
    default:
      return null;
  }
}

/** Whether a fragment names a slide of the deck at `path`: by place
 *  (`slide=3`) or by the deck's own id (`slide=id:257`), alone or with other
 *  keys (`click=2&slide=3`). The references' own grammar decides
 *  (`shared/locator.ts`), so what draws as a slide is exactly what the card
 *  and the viewer can find: `slide=0` and `slide=abc` name none. */
function namesSlide(fragment: string | null, path: string): boolean {
  if (fragment === null || fragment === "") return false;
  const at = parseLocator(fragment, path);
  return at?.slide !== undefined || at?.slideId !== undefined;
}

/**
 * Whether a prose embed (`![alt](target)`) draws as a document chip rather
 * than a card. A document is read whole or not at all — the opening of a
 * plan is rarely the part that matters — so the prose names it on a chip
 * (a hover previews it, a click opens it), as the turn's gallery shows its
 * documents. Results keep their cards: figures, reports, PDF pages, table
 * slices, notebook outputs, and a deck's slide (`#slide=N`): a Marp deck's,
 * and a PowerPoint deck's at the click the reference names.
 */
export function embedsAsChip(target: string): boolean {
  const { path, fragment } = splitTarget(target);
  switch (viewKindFor(path)) {
    case "markdown":
      return !/^slide=/i.test(fragment ?? "");
    case "pptx":
      return !namesSlide(fragment, path);
    case "docx":
      return true;
    default:
      return false;
  }
}

/** Whether a prose embed draws one slide of a PowerPoint deck: a tile of
 *  fixed shape, several of which share a line (Markdown.svelte). */
export function embedsAsSlide(target: string): boolean {
  const { path, fragment } = splitTarget(target);
  return viewKindFor(path) === "pptx" && namesSlide(fragment, path);
}

// --- files a turn touched that are not its work ----------------------------------------

/** A workspace's folder under a plugin's: its id as the daemon mints it
 *  (`workspaces.rs`: `w-` and eight hex digits), or `_`, what an empty id
 *  becomes (`timeline::sanitize`). Exactly those: a looser match would
 *  take a person's own `…/plugins/<x>/w-notes/` for the daemon's. */
const WORKSPACE_DIR_RE = /^(?:w-[0-9a-f]{8}|_)$/;
/** A session folder of the agent CLI: named by the session's UUID. */
const SESSION_DIR_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/**
 * Whether `path` (absolute) lives where machinery keeps files for itself,
 * so a picture there is not something the turn wrote for the person even
 * when a tool touched it during the turn. Decided by the folder alone,
 * never by the file's name or kind:
 *
 * - a plugin's output folder — the daemon's `<cache>/plugins/<plugin>/
 *   <workspace>/` (`plugins/output.rs` `root_for` + `folder`; the cache is
 *   `~/.cache/chimaera`, `$XDG_CACHE_HOME/chimaera` or `$CHIMAERA_HOME/
 *   cache`): what a plugin rendered so the agent could look at a slide or a
 *   page, made again on demand;
 * - the agent CLI's own copy of a tool's result — claude's
 *   `<config>/projects/<project>/<session>/tool-results/`, where it saves
 *   an image a tool returned before the model reads it.
 *
 * A file the agent saves into the workspace, or anywhere else, is its work
 * wherever a tool first made it.
 */
export function keptByMachinery(path: string): boolean {
  // Either separator: a Windows host's paths come with backslashes.
  const parts = path.split(/[\\/]/);
  // The file itself is the last part: a folder rule needs one after it.
  for (let i = 0; i + 1 < parts.length; i++) {
    if (
      parts[i] === "plugins" &&
      i >= 1 &&
      (parts[i - 1] === "chimaera" || parts[i - 1] === "cache") &&
      i + 3 < parts.length &&
      parts[i + 1] !== "" &&
      WORKSPACE_DIR_RE.test(parts[i + 2])
    ) {
      return true;
    }
    if (parts[i] === "tool-results" && i >= 3 && SESSION_DIR_RE.test(parts[i - 1]) && parts[i - 3] === "projects") {
      return true;
    }
  }
  return false;
}

/** Whether a path is the kind of file a turn's gallery shows. */
export function isArtifactPath(path: string): boolean {
  return artifactShape(path) !== null;
}

/** A drive-rooted path (`C:/…`, a Windows host): its colon is no scheme. */
const DRIVE = /^[A-Za-z]:\//;

/** A URL (`https://…`, `file:`) or a protocol-relative `//host` — never a
 *  local path. */
function isUrlLike(token: string): boolean {
  return (/^[a-z][a-z0-9+.-]*:/i.test(token) && !DRIVE.test(token)) || token.startsWith("//");
}

/** A whitespace/quote/bracket-delimited token. */
const TOKEN = /[^\s"'`<>()[\]{}|,;=]+/g;
/** Characters a path token may hold (letters and digits of any script),
 *  after an optional drive. */
const PATHLIKE = /^(?:[A-Za-z]:\/)?[\p{L}\p{N}_./~@+%-]+$/u;
/** Bytes of one text scanned: a command's head, an output's head and tail. */
const HEAD_BYTES = 4096;
const TAIL_BYTES = 4096;

/** The parts of a long text worth scanning: outputs announce what they
 *  wrote at the end ("saved to …"), commands name it up front. */
function scanned(text: string): string {
  if (text.length <= HEAD_BYTES + TAIL_BYTES) return text;
  return `${text.slice(0, HEAD_BYTES)}\n${text.slice(-TAIL_BYTES)}`;
}

/**
 * Artifact-shaped paths mentioned in `texts` (most relevant first), as
 * written — relative ones resolve later against the session's directories.
 * Deduped, URLs skipped, at most `cap`.
 */
export function artifactMentions(texts: readonly string[], cap = 24): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const text of texts) {
    for (const m of scanned(text).matchAll(TOKEN)) {
      // Trailing sentence punctuation and markdown emphasis come off.
      const raw = m[0].replace(/^[*_]+/, "").replace(/[.:!?*_]+$/, "");
      // A local `file:` URL names the path it carries, as the chat renders it;
      // a Windows shell prints `C:\out\plot.png`, and the daemon speaks `C:/…`.
      const t = fileUrlPath(raw) ?? (/^[A-Za-z]:\\/.test(raw) ? raw.replace(/\\/g, "/") : raw);
      if (t.length < 3 || seen.has(t) || !PATHLIKE.test(t)) continue;
      if (isUrlLike(t)) continue;
      if (!isArtifactPath(t) || (t.startsWith(".") && !t.startsWith("./") && !t.startsWith("../"))) continue;
      seen.add(t);
      out.push(t);
      if (out.length >= cap) return out;
    }
  }
  return out;
}

/** A markdown image/embed in agent prose: `![alt](target)`, the target
 *  either `<…>`-wrapped (spaces allowed) or bare, optionally with a
 *  `#fragment`. */
const PROSE_EMBED = /!\[[^\]]*\]\(\s*(?:<([^>]+)>|([^)\s]+))/g;
/** Fenced and inline code, where an embed is text, not a card. */
const CODE_SPANS = /```[\s\S]*?```|`[^`\n]*`/g;

/**
 * The local files the turn's prose already embeds as cards
 * (`![](figs/plot.png)`, `![](paper.pdf#page=3)`), as written, fragments
 * off. Rendered inline beside the words that describe them, they need no
 * second showing in the gallery. An embed quoted inside code is not one.
 */
export function proseEmbedTargets(texts: readonly string[]): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const text of texts) {
    for (const m of text.replace(CODE_SPANS, "").matchAll(PROSE_EMBED)) {
      const written = m[1] ?? m[2];
      const target = splitTarget(fileUrlPath(written) ?? written).path;
      if (target === "" || seen.has(target) || isUrlLike(target)) continue;
      seen.add(target);
      out.push(target);
    }
  }
  return out;
}

/** A path with any leading `./` and `../` hops removed, for suffix matching. */
function hopless(path: string): string {
  return path.replace(/^(\.\.?\/)+/, "");
}

/**
 * Whether `name`, as the prose wrote it, refers to `path` (absolute from a
 * tool, or as written elsewhere). A relative name matches by suffix on a
 * directory boundary — the same file is named two ways in one turn — and
 * an absolute name matches exactly.
 */
export function namesFile(name: string, path: string): boolean {
  if (name === path) return true;
  if (isAbsolute(name)) return false;
  const rel = hopless(name);
  return rel !== "" && (hopless(path) === rel || path.endsWith(`/${rel}`));
}

/**
 * The files among `paths` that the prose's `names` refer to. Each name
 * claims one file, the shallowest match — a bare `notes.md` is the one at
 * the base, not `docs/notes.md` — so a name covers a file, never a family.
 */
export function proseCovered(paths: readonly string[], names: readonly string[]): Set<string> {
  const out = new Set<string>();
  for (const name of names) {
    let best: string | null = null;
    let bestDepth = Infinity;
    for (const p of paths) {
      if (!namesFile(name, p)) continue;
      const depth = p.split("/").length;
      if (depth < bestDepth) {
        best = p;
        bestDepth = depth;
      }
    }
    if (best !== null) out.add(best);
  }
  return out;
}

/** Slack between the journal's clock and a file's mtime (one host, but
 *  NFS stamps with the file server's clock). */
export const MTIME_SLACK_MS = 3000;

/** Whether a file modified at `mtimeMs` was written during a turn that ran
 *  from `startedAtMs` to `endedAtMs` (journal timestamps). */
export function writtenDuring(
  mtimeMs: number | null,
  startedAtMs: number | null,
  endedAtMs: number | null,
): boolean {
  if (mtimeMs === null || startedAtMs === null) return false;
  if (mtimeMs < startedAtMs - MTIME_SLACK_MS) return false;
  return endedAtMs === null || mtimeMs <= endedAtMs + MTIME_SLACK_MS;
}

/** What a chip can say about its file now, against the turn that wrote
 *  it: still as written, rewritten by a later turn (or by hand), or gone. */
export type FileState = "present" | "changed" | "gone";

/** The state of a resolved file for a turn that ended at `endedAtMs`. A
 *  modification after the turn (past the clock slack) is a change the
 *  reader should know about before opening what this turn wrote. */
export function fileStateAfter(r: TargetResult, endedAtMs: number | null): FileState {
  if (isMissing(r)) return "gone";
  if (endedAtMs !== null && r.mtime_ms !== null && r.mtime_ms > endedAtMs + MTIME_SLACK_MS) {
    return "changed";
  }
  return "present";
}

/**
 * The files a folded chip line shows, in their own order: at most `max`,
 * taken one kind at a time (a figure, a report, a note, a table…), so the
 * report and the notes written beside fourteen panels show before a fifth
 * panel does — the fold hides the tail of a family, never the odd one out.
 */
export function foldedChips<T extends { path: string }>(files: readonly T[], max: number): T[] {
  if (files.length <= max) return [...files];
  const families = new Map<string, T[]>();
  for (const f of files) {
    const kind = viewKindFor(f.path);
    const family = families.get(kind);
    if (family === undefined) families.set(kind, [f]);
    else family.push(f);
  }
  const shown = new Set<T>();
  for (let i = 0; shown.size < max; i++) {
    let took = false;
    for (const family of families.values()) {
      if (shown.size >= max) break;
      const f = family[i];
      if (f === undefined) continue;
      shown.add(f);
      took = true;
    }
    if (!took) break;
  }
  return files.filter((f) => shown.has(f));
}

/**
 * Chip labels for a set of paths: each file's name, widened with parent
 * directories only where two files share one (`a/README.md`, `b/README.md`),
 * one directory at a time until every label is distinct.
 */
export function chipLabels(paths: readonly string[]): Map<string, string> {
  const segments = new Map(paths.map((p) => [p, p.split("/").filter((s) => s !== "")]));
  const depth = new Map(paths.map((p) => [p, 1]));
  for (;;) {
    const groups = new Map<string, string[]>();
    for (const p of paths) {
      const segs = segments.get(p) ?? [p];
      const label = segs.slice(Math.max(0, segs.length - (depth.get(p) ?? 1))).join("/") || p;
      const members = groups.get(label);
      if (members === undefined) groups.set(label, [p]);
      else members.push(p);
    }
    let widened = false;
    for (const members of groups.values()) {
      if (members.length < 2) continue;
      for (const p of members) {
        const d = depth.get(p) ?? 1;
        if (d < (segments.get(p)?.length ?? 0)) {
          depth.set(p, d + 1);
          widened = true;
        }
      }
    }
    if (!widened) {
      const out = new Map<string, string>();
      for (const [label, members] of groups) for (const p of members) out.set(p, label);
      return out;
    }
  }
}
