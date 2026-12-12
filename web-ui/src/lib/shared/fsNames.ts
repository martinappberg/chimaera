/**
 * Validation for user-typed file/folder names (the inline create and rename
 * inputs in the tree, Finder, and folder picker). Create mode allows `/` —
 * a nested `a/b/c.txt` creates the intermediate directories server-side —
 * rename never does.
 */

import { isWindowsHost } from "./paths";

const WINDOWS_RESERVED_CHAR_RE = /[\\:*?"<>|]/;

// The names Windows opens as a device. `crates/chimaera-server/src/upload.rs`
// (`windows_device_stem`) holds the same list: keep the two in step. The
// superscript digits are ports too; /i folds ASCII only (`ı` is not `i`).
const WINDOWS_DEVICE_RE = /^(?:con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³]|conin\$|conout\$)$/i;

/**
 * The device a file or folder name stands for on Windows, or null. Windows
 * reads the part before the FIRST dot, ignoring trailing spaces, whatever
 * follows: `nul.tar.zip` is still NUL. Returned as written, trimmed.
 */
export function windowsDeviceStem(name: string): string | null {
  const stem = name.split(".")[0].replace(/ +$/, "");
  return WINDOWS_DEVICE_RE.test(stem) ? stem : null;
}

/**
 * `name` made safe to create on Windows: a reserved device stem gets
 * `suffix` before the first dot (`nul.tar.zip` → `nul-document.tar.zip`);
 * any other name comes back unchanged.
 */
export function avoidDeviceName(name: string, suffix: string): string {
  const stem = windowsDeviceStem(name);
  if (stem === null) return name;
  return `${stem}${suffix}${name.slice(name.split(".")[0].length)}`;
}

/** Windows' extra rules for one path segment, or null when it is allowed. */
function windowsSegmentError(segment: string): string | null {
  if (WINDOWS_RESERVED_CHAR_RE.test(segment)) return 'name cannot contain \\ : * ? " < > |';
  if (/[. ]$/.test(segment)) return "name cannot end with a dot or space";
  const device = windowsDeviceStem(segment);
  if (device !== null) return `“${device}” is a reserved name on Windows`;
  return null;
}

/**
 * null = valid; otherwise a short message for the inline error slot. `dir` is
 * the directory the entry lands in; when it is on a Windows host, Windows'
 * reserved characters, trailing dots/spaces and device names are refused too.
 */
export function validateEntryName(
  name: string,
  opts: { allowSlashes: boolean; dir?: string },
): string | null {
  if (name.trim() === "") return "name is empty";
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x1f]/.test(name)) return "name contains control characters";
  if (!opts.allowSlashes && name.includes("/")) return "name cannot contain /";
  if (name.startsWith("/") || name.endsWith("/")) {
    return "name cannot start or end with /";
  }
  if (name.includes("//")) return "name cannot contain //";
  for (const segment of name.split("/")) {
    if (segment === "." || segment === "..") {
      return "name cannot contain . or .. segments";
    }
  }
  if (opts.dir !== undefined && isWindowsHost(opts.dir)) {
    for (const segment of name.split("/")) {
      const invalid = windowsSegmentError(segment);
      if (invalid !== null) return invalid;
    }
  }
  return null;
}

/**
 * How much of `name` the rename input preselects: the basename minus its
 * extension (last dot), so typing replaces the stem and keeps the extension.
 * Dotfiles (.gitignore) select the whole name.
 */
export function stemLength(name: string): number {
  const i = name.lastIndexOf(".");
  return i > 0 ? i : name.length;
}
