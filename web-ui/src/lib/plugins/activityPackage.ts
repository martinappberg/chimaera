/**
 * A `package-write` activity entry in words (API 0.5: a plugin changed an
 * Office file through the host): what changed, whether it was written over
 * a file a person had open, the plugin's note, and the file's old and new
 * hash shortened. Pure, beside `installCopy.ts::activityWords`.
 */
import type { ActivityEntry } from "./pluginActions";

const str = (v: unknown): string => (typeof v === "string" ? v : "");
const count = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) && v > 0 ? Math.floor(v) : 0);

/** The office app a file opens in, by its extension (the host's closed
 *  write list), else a neutral word. */
export function officeApp(path: string): string {
  const ext = (path.split("/").pop() ?? "").split(".").pop()?.toLowerCase() ?? "";
  if (["pptx", "ppsx", "potx"].includes(ext)) return "PowerPoint";
  if (["docx", "dotx"].includes(ext)) return "Word";
  if (["xlsx", "xltx"].includes(ext)) return "Excel";
  return "an office app";
}

/** A sha256 as its first 8 hex characters; "" when it is not one. */
export function shortHash(v: unknown): string {
  const s = str(v).toLowerCase();
  return /^[0-9a-f]{8,}$/.test(s) ? s.slice(0, 8) : "";
}

function parts(e: ActivityEntry): string {
  const p = (e.parts ?? {}) as Record<string, unknown>;
  const n = count(p.replaced) + count(p.added) + count(p.removed);
  return n === 0 ? "" : ` (${n} ${n === 1 ? "part" : "parts"})`;
}

/** The source a new file was made from, in words: a template in the
 *  plugin's output folder, or a workspace file. */
function from(source: string): string {
  if (source.startsWith("output:")) {
    const name = source.slice("output:".length).split("/").pop() ?? "";
    return /\.(potx|dotx|xltx)$/i.test(name) ? " from a template" : ` from ${name || "the plugin's files"}`;
  }
  return ` from ${source}`;
}

export interface PackageWriteWords {
  /** "Changed talks/a.pptx (3 parts) while it was open in PowerPoint". */
  text: string;
  /** The plugin's note, as given (plain text), or null. */
  note: string | null;
  /** "1a2b3c4d → 5e6f7a8b", "new 5e6f7a8b", or null. */
  hashes: string | null;
}

export function packageWriteWords(e: ActivityEntry): PackageWriteWords {
  const path = str(e.path) || "a file";
  const source = str(e.source);
  const created = e.old === null || e.old === undefined;
  let text = created
    ? `Created ${path}${source !== "" ? from(source) : ""}`
    : source !== ""
      ? `Rewrote ${path}${from(source)}${parts(e)}`
      : `Changed ${path}${parts(e)}`;
  if (e.over_hold === "office") text += ` while it was open in ${officeApp(path)}`;
  else if (e.over_hold === "app") text += ` while it was open in ${officeApp(path)} on another computer`;
  const note = str(e.note).trim();
  const oldH = shortHash(e.old);
  const newH = shortHash(e.new);
  const hashes = oldH !== "" && newH !== "" ? `${oldH} → ${newH}` : newH !== "" ? `new ${newH}` : null;
  return { text, note: note === "" ? null : note, hashes };
}
