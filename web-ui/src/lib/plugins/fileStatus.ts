/**
 * A plugin's status above a file (`status/1`, API 0.5): one short line
 * ("2 changes waiting until PowerPoint closes"), a tone, an optional detail,
 * and up to three buttons, published by a plugin with an action or a file
 * kind for that file. The daemon checks the shape and keeps only its known
 * keys (`plugins/surfaces.rs`); this side reads it again defensively and
 * caps what it draws, so an older or newer daemon can never make the bar
 * draw more than one line and three buttons per plugin.
 *
 * `FileStatusWatch` follows one file: every active plugin's status for it,
 * read on open and on each `surface` frame naming `status/1` and this file
 * (no polling). A frame that lands while the window is hidden only marks
 * it stale; the read happens on return (`setVisible`). Each read has an
 * abort timeout and a newer read supersedes an older one.
 */
import { api, ApiError } from "../net/api";
import { onPlatformFrame, type PlatformFrame } from "./platform";

export type StatusTone = "info" | "ok" | "warn" | "busy";
export type StatusButtonTone = "primary" | "danger" | null;

export interface StatusButton {
  id: string;
  label: string;
  tone: StatusButtonTone;
}

export interface FileStatus {
  plugin: string;
  text: string;
  tone: StatusTone;
  detail: string | null;
  actions: StatusButton[];
}

/** The daemon's caps (`surfaces.rs`), applied again here. */
export const STATUS_TEXT_MAX = 120;
export const STATUS_DETAIL_MAX = 400;
export const STATUS_ACTIONS_MAX = 3;
export const STATUS_LABEL_MAX = 24;
const ID = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const TONES: readonly StatusTone[] = ["info", "ok", "warn", "busy"];

/** Plain one-line text: control and direction-override characters gone,
 *  runs of whitespace one space (the detail keeps its line breaks), capped
 *  in characters (an ellipsis marks the cut). */
export function plainText(v: unknown, max: number, lines = false): string {
  if (typeof v !== "string") return "";
  let s = v.replace(/[‪-‮⁦-⁩]/g, "");
  s = lines
    ? s
        .replace(/\r\n?/g, "\n")
        // eslint-disable-next-line no-control-regex
        .replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/g, " ")
    : // eslint-disable-next-line no-control-regex
      s.replace(/[\u0000-\u001f\u007f-\u009f]/g, " ").replace(/\s+/g, " ");
  s = s.trim();
  const chars = Array.from(s);
  return chars.length > max ? `${chars.slice(0, max - 1).join("")}…` : s;
}

/** One surface item (`{plugin, key, data}`) as a status, or null when it
 *  carries no line to show. Unknown fields are ignored; a malformed button
 *  is dropped, never the whole status. */
export function normalizeStatus(item: unknown): FileStatus | null {
  if (item === null || typeof item !== "object") return null;
  const it = item as { plugin?: unknown; data?: unknown };
  if (typeof it.plugin !== "string" || it.plugin === "") return null;
  const data = it.data;
  if (data === null || typeof data !== "object" || Array.isArray(data)) return null;
  const d = data as Record<string, unknown>;
  const text = plainText(d.text, STATUS_TEXT_MAX);
  if (text === "") return null;
  const tone = TONES.includes(d.tone as StatusTone) ? (d.tone as StatusTone) : "info";
  const detail = plainText(d.detail, STATUS_DETAIL_MAX, true);
  const actions: StatusButton[] = [];
  for (const raw of Array.isArray(d.actions) ? d.actions : []) {
    if (actions.length >= STATUS_ACTIONS_MAX) break;
    if (raw === null || typeof raw !== "object") continue;
    const a = raw as Record<string, unknown>;
    if (typeof a.id !== "string" || !ID.test(a.id) || actions.some((b) => b.id === a.id)) continue;
    const label = plainText(a.label, STATUS_LABEL_MAX);
    if (label === "") continue;
    const bt = a.tone === "primary" || a.tone === "danger" ? a.tone : null;
    actions.push({ id: a.id, label, tone: bt });
  }
  return { plugin: it.plugin, text, tone, detail: detail === "" ? null : detail, actions };
}

/** Statuses from a surface read, one per plugin (the first wins: a key is
 *  one file, so a second item from one plugin is a daemon fault). */
export function statusesFrom(items: unknown): FileStatus[] {
  const out: FileStatus[] = [];
  for (const item of Array.isArray(items) ? items : []) {
    const s = normalizeStatus(item);
    if (s !== null && !out.some((o) => o.plugin === s.plugin)) out.push(s);
  }
  return out;
}

/** Whether a platform frame asks this file's statuses to be read again. A
 *  frame without a key (an older daemon) counts for every file. */
export function namesStatus(f: PlatformFrame, ws: string, rel: string): boolean {
  return (
    f.type === "surface" &&
    f.workspace === ws &&
    f.surface === "status/1" &&
    (typeof f.key !== "string" || f.key === rel)
  );
}

/** What the user sees as the chip's tooltip: "PowerPoint: 2 changes…",
 *  then the detail on its own lines. */
export function statusTooltip(pluginName: string, s: FileStatus): string {
  return s.detail === null ? `${pluginName}: ${s.text}` : `${pluginName}: ${s.text}\n\n${s.detail}`;
}

const READ_TIMEOUT_MS = 8000;
const PRESS_TIMEOUT_MS = 60_000;

async function failure(res: Response): Promise<ApiError> {
  let message = `request failed with status ${res.status}`;
  try {
    const b = (await res.json()) as { error?: unknown };
    if (typeof b.error === "string" && b.error !== "") message = b.error;
  } catch {
    // keep the generic message
  }
  return new ApiError(res.status, message);
}

/** Every active plugin's status above `rel` in `ws`: the surface route
 *  narrowed to that file, so a window never downloads other files'. */
export async function fetchFileStatus(ws: string, rel: string, signal?: AbortSignal): Promise<FileStatus[]> {
  const q = new URLSearchParams({ file: rel });
  const res = await api(`/workspaces/${encodeURIComponent(ws)}/surfaces/status/1?${q}`, { signal });
  if (!res.ok) throw await failure(res);
  const b = (await res.json()) as { items?: unknown };
  return statusesFrom(b.items);
}

export interface StatusAnswer {
  message: string | null;
  open: { view: string; file: string | null } | null;
}

/** A status button: the plugin's `on-action` through the daemon, which
 *  refuses a button the status no longer shows. The answer has a file
 *  action's shape. */
export async function pressStatusAction(ws: string, pid: string, action: string, rel: string): Promise<StatusAnswer> {
  const res = await api(
    `/workspaces/${encodeURIComponent(ws)}/plugins/${encodeURIComponent(pid)}/status-actions/${encodeURIComponent(action)}`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ file: rel }),
      signal: AbortSignal.timeout(PRESS_TIMEOUT_MS),
    },
  );
  if (!res.ok) throw await failure(res);
  const b = (await res.json()) as { message?: unknown; open?: { view?: unknown; file?: unknown } | null };
  const open = b.open && typeof b.open.view === "string" ? { view: b.open.view, file: typeof b.open.file === "string" ? b.open.file : null } : null;
  return { message: typeof b.message === "string" ? b.message : null, open };
}

/**
 * One file's statuses, kept current while it is shown: read now, again on
 * each frame naming it (or on return if hidden then), and on `refresh()`.
 * `onChange` gets each newer read; a failed read keeps the last one (a
 * status is a hint, and the bar never flickers to empty on a network blip).
 */
export class FileStatusWatch {
  private seq = 0;
  private ctrl: AbortController | null = null;
  private stale = false;
  private visible: boolean;
  private readonly read: typeof fetchFileStatus;
  private readonly stop: () => void;

  constructor(
    private readonly ws: string,
    private readonly rel: string,
    private readonly onChange: (s: FileStatus[]) => void,
    opts: { visible?: boolean; read?: typeof fetchFileStatus; subscribe?: typeof onPlatformFrame } = {},
  ) {
    this.visible = opts.visible ?? true;
    this.read = opts.read ?? fetchFileStatus;
    this.stop = (opts.subscribe ?? onPlatformFrame)((f) => {
      if (namesStatus(f, ws, rel)) this.refresh();
    });
    this.refresh();
  }

  /** Read again now, or on return when hidden. */
  refresh(): void {
    if (!this.visible) {
      this.stale = true;
      return;
    }
    this.stale = false;
    this.ctrl?.abort();
    const ctrl = new AbortController();
    this.ctrl = ctrl;
    const n = ++this.seq;
    const timer = setTimeout(() => ctrl.abort(), READ_TIMEOUT_MS);
    this.read(this.ws, this.rel, ctrl.signal).then(
      (s) => {
        if (n === this.seq) this.onChange(s);
      },
      () => {
        // Kept as it was: see the class comment.
      },
    ).finally(() => clearTimeout(timer));
  }

  /** The window's visibility: a frame missed while hidden is read on return. */
  setVisible(on: boolean): void {
    this.visible = on;
    if (on && this.stale) this.refresh();
  }

  destroy(): void {
    this.seq++;
    this.ctrl?.abort();
    this.stop();
  }
}
