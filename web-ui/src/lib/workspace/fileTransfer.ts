/** One transfer policy for clipboard paste and file-manager drops. The daemon
 * remains authoritative for symlinks, permissions, and destination collisions. */
import { basename, dirname, isRoot, isUnder, joinPath, trimSlash } from "../shared/paths";
import { reportFileNotice, reportUploadError, trackFileOp } from "../net/uploads";
import type { FsLinkReport } from "../previews/files";
import { fsCopyOp, fsMoveOp } from "./fsEvents";

export interface FileSource {
  path: string;
  kind: "dir" | "file";
}

export type FileOperation = "copy" | "move";

function withoutTrailingSlash(path: string): string {
  return trimSlash(path) || "/";
}

export function transferBlock(source: FileSource, destDir: string, operation: FileOperation): string | null {
  const from = withoutTrailingSlash(source.path);
  const dir = withoutTrailingSlash(destDir);
  if (source.kind === "dir" && (isRoot(from) || isUnder(dir, from))) {
    return "A folder can't go inside itself";
  }
  if (operation === "move" && dirname(from) === dir) return "Already in this folder";
  return null;
}

function plural(n: number, one: string, many: string): string {
  return `${n} ${n === 1 ? one : many}`;
}

function named(paths: string[], total: number): string {
  const more = total - paths.length;
  return paths.join(", ") + (more > 0 ? ` and ${more} more` : "");
}

/** What to tell the user when a copy or move could not recreate every link
 *  (a Windows host without the symbolic-link privilege), or null when it
 *  could. Names what was left out, so a copy never silently lacks entries. */
export function linkNotice(name: string, operation: FileOperation, links: FsLinkReport | undefined): string | null {
  if (links === undefined || (links.skipped === 0 && links.copied_targets === 0)) return null;
  const done = operation === "move" ? "Moved" : "Copied";
  const parts: string[] = [];
  if (links.skipped > 0) {
    parts.push(`${plural(links.skipped, "link", "links")} left out (${named(links.skipped_paths, links.skipped)})`);
  }
  if (links.copied_targets > 0) {
    const verb = links.copied_targets === 1 ? "is" : "are";
    parts.push(
      `${plural(links.copied_targets, "link", "links")} ${verb} now a copy of ${links.copied_targets === 1 ? "its" : "their"} target (${named(links.copied_target_paths, links.copied_targets)})`,
    );
  }
  return `${done} ${name}, but this host can't make symbolic links: ${parts.join("; ")}`;
}

/** Returns the new path only once the operation succeeds. Moves never replace
 * an existing entry; copies choose a free “name copy” sibling on collision. */
export async function transferInto(
  source: FileSource,
  destDir: string,
  operation: FileOperation,
): Promise<string | null> {
  const from = withoutTrailingSlash(source.path);
  const dir = withoutTrailingSlash(destDir);
  const blocked = transferBlock(source, destDir, operation);
  if (blocked !== null) {
    // Same-parent cuts are an intentional no-op, just like a file-manager drop.
    if (operation !== "move" || dirname(from) !== dir) reportUploadError(blocked);
    return null;
  }
  const name = basename(from);
  const dest = joinPath(dir, name);
  const result = await trackFileOp(`${operation === "move" ? "Moving" : "Copying"} ${name}…`, () =>
    operation === "move" ? fsMoveOp(from, dest) : fsCopyOp(from, dest, "unique"),
  );
  if (result === null) return null;
  const notice = linkNotice(name, operation, result.links);
  if (notice !== null) reportFileNotice(notice);
  return result.path;
}
