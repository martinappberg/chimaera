/**
 * The client half of the plugin platform (docs/design/plugin-platform-plan.md
 * §3–§9): a plugin's 0.2 tables on the wire, the pure rules that pick what
 * a plugin draws where (the file kinds it claims, its file menu items, its
 * panels, cards and status chips), and the fetchers for its screens,
 * actions, queries, data surfaces, output folder and settings.
 *
 * Screens are data (`ui/1`); `ui/UiNode.svelte` draws them and
 * `ui/PluginScreen.svelte` hosts one. `view` and `surface` frames from
 * `/ws/events` reach listeners through `onPlatformFrame`, so a screen
 * re-renders when its plugin says it changed.
 */
import { writable, type Readable } from "svelte/store";
import { api, ApiError } from "../net/api";
import { isAbsolute, joinPath, relativeTo } from "../shared/paths";
import type { WorkspacePlugin } from "./store";
import { pluginIcon } from "./ui/icons";

export type Slot = "tab" | "panel" | "file" | "status" | "card";

export interface ViewDecl {
  id: string;
  title: string;
  slot: Slot;
  icon: string | null;
  /** A `tab` view with a sidebar row of its own (0.3, `[[views]] rail`). */
  rail: boolean;
}

export interface FileKindDecl {
  match: string[];
  view: string;
  label: string;
}

export interface FileActionDecl {
  match: string[];
  label: string;
  action: string;
  icon: string | null;
}

export type SettingType = "bool" | "enum" | "string" | "number" | "path";

export interface SettingDecl {
  key: string;
  type: SettingType;
  default: unknown;
  label: string;
  description: string | null;
  scope: "host" | "workspace";
  options: string[];
  min: number | null;
  max: number | null;
}

/** What a tool kind is: side programs it runs (`programs`, one build per
 *  platform) or data packs it only reads (`data`, API 0.6: one archive for
 *  every computer, each pack installed on its own). An older daemon sends no
 *  kind: programs. */
export type ToolKind = "programs" | "data";

/** One data pack a data tool offers (`[[tools.packs]]`). */
export interface PackDecl {
  id: string;
  name: string;
  version: string;
  download: { host: string; size: number | null } | null;
}

/** A side program the plugin can download (`[[tools]]`, §8), or a set of
 *  data packs (`kind: "data"`: `version` is empty, `programs` and
 *  `download` empty, the packs carry their own). */
export interface ToolDecl {
  id: string;
  name: string;
  kind: ToolKind;
  version: string;
  programs: string[];
  home: string | null;
  /** What Install downloads on this host; null: no build for it. */
  download: { host: string; size: number | null } | null;
  packs: PackDecl[];
}

/** The wire's tool kind: absent is a program tool (an older daemon); a
 *  kind this client doesn't know is null and its row is dropped. */
function toolKind(v: unknown): ToolKind | null {
  if (v === undefined || v === null || v === "programs") return "programs";
  return v === "data" ? "data" : null;
}

function downloadOf(v: unknown): { host: string; size: number | null } | null {
  const d = v as Record<string, unknown> | null | undefined;
  const host = text(d?.host);
  return host !== null ? { host, size: num(d?.size) } : null;
}

export interface PlatformTables {
  views: ViewDecl[];
  files: FileKindDecl[];
  actions: FileActionDecl[];
  settings: SettingDecl[];
  /** The programs it may run (`[[programs]]`, §6). */
  programs: string[];
  tools: ToolDecl[];
}

export const EMPTY_PLATFORM: PlatformTables = { views: [], files: [], actions: [], settings: [], programs: [], tools: [] };

const SLOTS: readonly Slot[] = ["tab", "panel", "file", "status", "card"];
const TYPES: readonly SettingType[] = ["bool", "enum", "string", "number", "path"];

function list(v: unknown): unknown[] {
  return Array.isArray(v) ? v : [];
}
function text(v: unknown): string | null {
  return typeof v === "string" && v.length > 0 ? v : null;
}
function strings(v: unknown): string[] {
  return list(v).filter((x): x is string => typeof x === "string");
}
function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

/** The `platform` key of a plugin's wire entry; empty from an older daemon
 *  or a 0.1 plugin. Malformed rows are dropped, never guessed at. */
export function normalizePlatform(raw: unknown): PlatformTables {
  const r = (raw ?? {}) as Record<string, unknown>;
  const views: ViewDecl[] = [];
  for (const v of list(r.views)) {
    const o = v as Record<string, unknown>;
    const id = text(o?.id);
    const title = text(o?.title);
    const slot = o?.slot as Slot;
    if (id !== null && title !== null && SLOTS.includes(slot)) {
      views.push({ id, title, slot, icon: text(o.icon), rail: o.rail === true && slot === "tab" });
    }
  }
  const files: FileKindDecl[] = [];
  for (const f of list(r.files)) {
    const o = f as Record<string, unknown>;
    const view = text(o?.view);
    const label = text(o?.label);
    const match = strings(o?.match);
    if (view !== null && label !== null && match.length > 0) files.push({ match, view, label });
  }
  const actions: FileActionDecl[] = [];
  for (const a of list(r.actions)) {
    const o = a as Record<string, unknown>;
    const action = text(o?.action);
    const label = text(o?.label);
    const match = strings(o?.match);
    if (action !== null && label !== null && match.length > 0) {
      actions.push({ match, label, action, icon: text(o.icon) });
    }
  }
  const settings: SettingDecl[] = [];
  for (const s of list(r.settings)) {
    const o = s as Record<string, unknown>;
    const key = text(o?.key);
    const label = text(o?.label);
    const type = o?.type as SettingType;
    if (key === null || label === null || !TYPES.includes(type)) continue;
    settings.push({
      key,
      type,
      default: o.default ?? null,
      label,
      description: text(o.description),
      scope: o.scope === "host" ? "host" : "workspace",
      options: strings(o.options),
      min: num(o.min),
      max: num(o.max),
    });
  }
  const tools: ToolDecl[] = [];
  for (const t of list(r.tools)) {
    const o = t as Record<string, unknown>;
    const id = text(o?.id);
    const name = text(o?.name);
    const kind = toolKind(o?.kind);
    if (id === null || name === null || kind === null) continue;
    if (kind === "data") {
      const packs: PackDecl[] = [];
      for (const p of list(o.packs)) {
        const po = p as Record<string, unknown>;
        const pid = text(po?.id);
        const pname = text(po?.name);
        const pversion = text(po?.version);
        if (pid === null || pname === null || pversion === null || packs.some((x) => x.id === pid)) continue;
        packs.push({ id: pid, name: pname, version: pversion, download: downloadOf(po.download) });
      }
      if (packs.length === 0) continue;
      tools.push({ id, name, kind, version: "", programs: [], home: text(o.home), download: null, packs });
      continue;
    }
    const version = text(o?.version);
    if (version === null) continue;
    tools.push({
      id,
      name,
      kind,
      version,
      programs: strings(o.programs),
      home: text(o.home),
      download: downloadOf(o.download),
      packs: [],
    });
  }
  return { views, files, actions, settings, programs: strings(r.programs), tools };
}

// --- matching (the daemon's `platform::matches`, mirrored) -----------------

/** `*` and `?` within one path component. */
function glob(pat: string, name: string): boolean {
  let p = 0;
  let t = 0;
  let star = -1;
  let mark = 0;
  while (t < name.length) {
    if (p < pat.length && (pat[p] === "?" || pat[p] === name[t])) {
      p++;
      t++;
    } else if (p < pat.length && pat[p] === "*") {
      star = p++;
      mark = t;
    } else if (star >= 0) {
      p = star + 1;
      t = ++mark;
    } else {
      return false;
    }
  }
  while (p < pat.length && pat[p] === "*") p++;
  return p === pat.length;
}

/** `pat` against `parts`, row by row from the end (`row[j]`: whether
 *  `pat[i..]` matches `parts[j..]`) — linear, where recursion over many
 *  `**`s is exponential. */
function components(pat: string[], parts: string[]): boolean {
  const n = parts.length;
  let next: boolean[] = new Array<boolean>(n + 1).fill(false);
  next[n] = true;
  for (let i = pat.length - 1; i >= 0; i--) {
    const p = pat[i];
    const row: boolean[] = new Array<boolean>(n + 1).fill(false);
    for (let j = n; j >= 0; j--) {
      row[j] = p === "**" ? next[j] || (j < n && row[j + 1]) : j < n && next[j + 1] && glob(p, parts[j]);
    }
    next = row;
  }
  return next[0];
}

/** Whether workspace-relative `path` matches `pattern`: a pattern without
 *  a `/` matches the file name anywhere (`*.tex`); `**` spans folders. */
export function matchesPattern(pattern: string, path: string): boolean {
  if (!pattern.includes("/")) return glob(pattern, path.slice(path.lastIndexOf("/") + 1));
  return components(pattern.split("/"), path.split("/"));
}

/** `path` relative to `root` (null when outside it). */
export function workspaceRelative(root: string | null, path: string): string | null {
  if (root === null) return null;
  const rel = relativeTo(path, root);
  return rel === "." ? null : rel;
}

/** An active plugin that opens `rel` in one of its views. */
export interface FileClaim {
  plugin: WorkspacePlugin;
  kind: FileKindDecl;
  view: ViewDecl;
}

function claimOf(p: WorkspacePlugin, rel: string): FileClaim | null {
  const kind = p.platform.files.find((f) => f.match.some((m) => matchesPattern(m, rel)));
  const view = kind && p.platform.views.find((v) => v.id === kind.view && v.slot === "file");
  return kind && view ? { plugin: p, kind, view } : null;
}

/** Every active plugin that claims `rel` (`[[files]]`), in the daemon's
 *  order; the first is the default, the rest are the Open with choices. */
export function claimsFor(plugins: readonly WorkspacePlugin[], rel: string): FileClaim[] {
  return plugins.flatMap((p) => (p.active ? (claimOf(p, rel) ?? []) : []));
}

/** Installed plugins that would open `rel` but are switched off in this
 *  workspace: the file's one-click Turn on. Only ones a switch alone makes
 *  active (footprint present, nothing holding them); one waiting for trust
 *  or faulted is left to its Extensions card, which can ask and explain. */
export function offersFor(plugins: readonly WorkspacePlugin[], rel: string): FileClaim[] {
  return plugins.flatMap((p) =>
    p.installed && !p.on && p.detected && p.hold === null && p.fault === null ? (claimOf(p, rel) ?? []) : [],
  );
}

/** The file menu items active plugins add for `rel` (`[[actions]]`). */
export function actionsFor(
  plugins: readonly WorkspacePlugin[],
  rel: string,
): { plugin: WorkspacePlugin; action: FileActionDecl }[] {
  const out: { plugin: WorkspacePlugin; action: FileActionDecl }[] = [];
  for (const p of plugins) {
    if (!p.active) continue;
    for (const action of p.platform.actions) {
      if (action.match.some((m) => matchesPattern(m, rel))) out.push({ plugin: p, action });
    }
  }
  return out;
}

/** An active plugin's views of one slot, as (plugin, view) pairs. */
export function viewsIn(
  plugins: readonly WorkspacePlugin[],
  slot: Slot,
): { plugin: WorkspacePlugin; view: ViewDecl }[] {
  const out: { plugin: WorkspacePlugin; view: ViewDecl }[] = [];
  for (const p of plugins) {
    if (!p.active) continue;
    for (const view of p.platform.views) if (view.slot === slot) out.push({ plugin: p, view });
  }
  return out;
}

// --- `open with`, remembered per workspace ---------------------------------

const OPEN_WITH_KEY = "chimaera.plugins.openWith";

/** What the user picked for files of this kind here: a plugin id, `"text"`,
 *  or null (the default: the first claimant). Per-viewer convenience only. */
export function openWith(wsId: string, label: string): string | null {
  try {
    const all = JSON.parse(localStorage.getItem(OPEN_WITH_KEY) ?? "{}") as Record<string, string>;
    return all[`${wsId}\u0000${label}`] ?? null;
  } catch {
    return null;
  }
}

export function rememberOpenWith(wsId: string, label: string, choice: string | null): void {
  try {
    const all = JSON.parse(localStorage.getItem(OPEN_WITH_KEY) ?? "{}") as Record<string, string>;
    const key = `${wsId}\u0000${label}`;
    if (choice === null) delete all[key];
    else all[key] = choice;
    localStorage.setItem(OPEN_WITH_KEY, JSON.stringify(all));
  } catch {
    // Private windows and blocked storage: the choice lasts this page.
  }
}

const OFFERS_KEY = "chimaera.plugins.offersDeclined";

/** Plugins whose Turn on offer the user answered Not now here. */
export function declinedOffers(wsId: string): string[] {
  try {
    const all = JSON.parse(localStorage.getItem(OFFERS_KEY) ?? "{}") as Record<string, string[]>;
    return Array.isArray(all[wsId]) ? all[wsId] : [];
  } catch {
    return [];
  }
}

export function declineOffer(wsId: string, pid: string): void {
  try {
    const all = JSON.parse(localStorage.getItem(OFFERS_KEY) ?? "{}") as Record<string, string[]>;
    all[wsId] = [...new Set([...(Array.isArray(all[wsId]) ? all[wsId] : []), pid])];
    localStorage.setItem(OFFERS_KEY, JSON.stringify(all));
  } catch {
    // Private windows and blocked storage: the answer lasts this page.
  }
}

// --- the wire ---------------------------------------------------------------

async function body<T>(res: Response): Promise<T> {
  if (!res.ok) {
    let message = `request failed with status ${res.status}`;
    try {
      const b = (await res.json()) as { error?: string };
      if (b.error) message = b.error;
    } catch {
      // keep the generic message
    }
    throw new ApiError(res.status, message);
  }
  return (await res.json()) as T;
}

const base = (ws: string, pid: string): string =>
  `/workspaces/${encodeURIComponent(ws)}/plugins/${encodeURIComponent(pid)}`;

export interface UiTree {
  ui: string;
  root: UiNodeData;
  /** The screen asks its body to take the pane's height, as a file view's
   *  does (a tab whose split holds a viewer). */
  fill?: boolean;
}

/** A screen node: `{type, …props, children?}`; see `ui/UiNode.svelte`. */
export type UiNodeData = { type: string; [prop: string]: unknown };

/** A rendered view, or why it can't be drawn (the plugin failed, or sent a
 *  tree the daemon's check refused — `problems` name what to fix). */
export type RenderResult =
  | { ok: true; title: string; slot: Slot; tree: UiTree }
  | { ok: false; error: string; problems: string[] };

type RenderWire = { title?: string; slot?: Slot; tree?: UiTree | null; error?: string; problems?: string[] };

function renderResult(b: RenderWire, fallbackTitle = ""): RenderResult {
  if (b.tree && typeof b.tree === "object") {
    return { ok: true, title: b.title ?? fallbackTitle, slot: b.slot ?? "tab", tree: b.tree };
  }
  return { ok: false, error: b.error ?? "this screen could not be drawn", problems: strings(b.problems) };
}

export async function fetchView(
  ws: string,
  pid: string,
  view: string,
  opts: { file?: string; width?: "narrow" | "wide"; args?: Record<string, unknown> } = {},
): Promise<RenderResult> {
  const q = new URLSearchParams();
  if (opts.file !== undefined) q.set("file", opts.file);
  if (opts.width !== undefined) q.set("width", opts.width);
  if (opts.args !== undefined && Object.keys(opts.args).length > 0) q.set("args", JSON.stringify(opts.args));
  const qs = q.toString();
  const b = await body<RenderWire>(
    await api(`${base(ws, pid)}/views/${encodeURIComponent(view)}${qs ? `?${qs}` : ""}`),
  );
  return renderResult(b);
}

/** A node's action: the view's new tree, `null` (keep what it shows), or
 *  why it failed. */
/** A page of the plugin's own bundle for a `web` node: its URL under a
 *  grant ticket (`/web/{grant}/{entry}`, `plugins::web`). Asked again while
 *  the node is shown, it answers the same URL and keeps it alive. */
export async function mintWebPage(ws: string, pid: string, entry: string, theme = ""): Promise<string> {
  // The window's theme rides along: a headless page the daemon opens for
  // a plugin's call (no window showing it) wears the same one.
  const b = await body<{ url?: unknown; error?: unknown }>(
    await api(`${base(ws, pid)}/web`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(theme !== "" ? { entry, theme } : { entry }),
    }),
  );
  if (typeof b.url !== "string") throw new Error(typeof b.error === "string" ? b.error : "no page");
  return b.url;
}

export async function postViewAction(
  ws: string,
  pid: string,
  view: string,
  action: string,
  payload: unknown,
  extra: { form?: Record<string, unknown>; value?: unknown } = {},
): Promise<RenderResult | null> {
  const b = await body<RenderWire>(
    await api(`${base(ws, pid)}/views/${encodeURIComponent(view)}/actions`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action, payload: payload ?? null, ...extra }),
    }),
  );
  if (b.tree === null && b.error === undefined) return null;
  return renderResult(b);
}

export interface FileActionAnswer {
  message: string | null;
  /** A view to open: a tab view, or a file view on `file` (workspace-relative;
   *  null: the file the action ran on). */
  open: { view: string; file: string | null } | null;
}

export async function postFileAction(ws: string, pid: string, action: string, file: string): Promise<FileActionAnswer> {
  const b = await body<{ message?: string | null; open?: { view: string; file?: string | null } | null }>(
    await api(`${base(ws, pid)}/file-actions/${encodeURIComponent(action)}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ file }),
    }),
  );
  return {
    message: b.message ?? null,
    open: b.open ? { view: b.open.view, file: typeof b.open.file === "string" ? b.open.file : null } : null,
  };
}

export async function fetchQuery(ws: string, pid: string, name: string, args: unknown): Promise<unknown> {
  const q = new URLSearchParams({ args: JSON.stringify(args ?? {}) });
  const b = await body<{ data: unknown }>(await api(`${base(ws, pid)}/query/${encodeURIComponent(name)}?${q}`));
  return b.data;
}

export interface SurfaceItem {
  plugin: string;
  key: string;
  data: unknown;
}

/** Every active plugin's published data of one surface here (`file`
 *  narrows diagnostics to a file and outputs to a source). */
export async function fetchSurface(ws: string, surface: string, file?: string, key?: string): Promise<SurfaceItem[]> {
  const params = new URLSearchParams();
  if (file !== undefined) params.set("file", file);
  if (key !== undefined) params.set("key", key);
  const q = params.size > 0 ? `?${params}` : "";
  const b = await body<{ items?: SurfaceItem[] }>(
    await api(`/workspaces/${encodeURIComponent(ws)}/surfaces/${surface}${q}`),
  );
  return Array.isArray(b.items) ? b.items : [];
}

export interface Diagnostic {
  file: string;
  severity: "error" | "warning" | "info" | "hint";
  line: number;
  column?: number;
  end_line?: number;
  end_column?: number;
  message: string;
  context?: string;
  source?: string;
  plugin: string;
}

/** The `diagnostics/1` items for `file` (every file when omitted; one
 *  surface key only when `key` is given), errors first, then by line. */
export async function fetchDiagnostics(ws: string, file?: string, key?: string): Promise<Diagnostic[]> {
  const items = await fetchSurface(ws, "diagnostics/1", file, key);
  const out: Diagnostic[] = [];
  for (const it of items) {
    const data = it.data as { items?: unknown };
    for (const d of list(data?.items)) {
      const o = d as Partial<Diagnostic>;
      if (typeof o.file !== "string" || typeof o.line !== "number" || typeof o.message !== "string") continue;
      out.push({ ...(o as Diagnostic), plugin: it.plugin });
    }
  }
  const rank = { error: 0, warning: 1, info: 2, hint: 3 } as const;
  return out.sort((a, b) => rank[a.severity] - rank[b.severity] || a.file.localeCompare(b.file) || a.line - b.line);
}

const outputRoots = new Map<string, Promise<string>>();

/** The plugin's output folder here, absolute (cached for the page). */
export function outputRoot(ws: string, pid: string): Promise<string> {
  const key = `${ws}\u0000${pid}`;
  let p = outputRoots.get(key);
  if (p === undefined) {
    p = (async () => (await body<{ root: string }>(await api(`${base(ws, pid)}/output`))).root)();
    p.catch(() => outputRoots.delete(key));
    outputRoots.set(key, p);
  }
  return p;
}

/** Whether `rel` is a plain relative path: no `..`, not absolute. A Windows
 *  daemon also reads `\` as a separator and `C:x` as drive-relative, so
 *  neither may smuggle a climb or a drive past this check. */
export function plainRelative(rel: string): boolean {
  return (
    rel !== "" &&
    !isAbsolute(rel) &&
    !/^[A-Za-z]:/.test(rel) &&
    !rel.split(/[\\/]/).some((c) => c === "..")
  );
}

/** `ref` (a workspace path, or `output:<path>`) as an absolute path. A
 *  plugin's screen names only those two places: an absolute path or one
 *  that climbs out (`..`) is refused, so no screen opens a host file the
 *  plugin was never given (an editor on `~/.ssh/…`). */
export async function resolvePlace(ws: string, wsRoot: string | null, pid: string, ref: string): Promise<string> {
  if (ref.startsWith("output:")) {
    const rel = ref.slice("output:".length);
    if (!plainRelative(rel)) throw new Error(`${ref}: not a path in the plugin's output folder`);
    const root = await outputRoot(ws, pid);
    return joinPath(root, rel);
  }
  if (!plainRelative(ref) || wsRoot === null) throw new Error(`${ref}: not a path in this workspace`);
  return joinPath(wsRoot, ref);
}

export async function saveOutput(
  ws: string,
  pid: string,
  from: string,
  to: string,
  replace = false,
): Promise<{ path: string; bytes: number }> {
  return body(
    await api(`${base(ws, pid)}/output/save`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ from, to, replace }),
    }),
  );
}

export interface OutputUse {
  bytes: number;
  quota: number;
}

export async function fetchOutputUse(pid: string): Promise<OutputUse> {
  return body(await api(`/plugins/${encodeURIComponent(pid)}/output`));
}

export async function clearOutput(pid: string): Promise<OutputUse> {
  return body(await api(`/plugins/${encodeURIComponent(pid)}/output`, { method: "DELETE" }));
}

/** A tool on this host (`GET /plugins/{pid}/tools`): the card's Tools
 *  section, one row per program tool and one per data pack. `current`: the
 *  installed copy is the declared one (for a pack, the same bytes: a pack
 *  republished under its version reads as not current). */
export interface ToolState {
  tool: string;
  kind: ToolKind;
  /** A data pack's id (its row's own); null for a program tool. */
  pack: string | null;
  /** The row's name: the program tool's, or the pack's. */
  name: string;
  /** The tool's name (a pack's set, "Icon packs"); a program tool's own. */
  toolName: string;
  version: string;
  programs: string[];
  installing: boolean;
  /** While installing: the stage (`downloading`, `unpacking`, `setting
   *  up`; for a data pack also `replacing`, while it waits for reads to
   *  end, and `removing`, while a removal does: it holds the row the same
   *  way) and, downloading, the bytes so far of the declared size. */
  progress: { stage: string; done: number; total: number } | null;
  installed: { version: string; bytes: number; installed_ms: number } | null;
  current: boolean;
  download: { host: string; size: number | null } | null;
}

function toolState(raw: unknown): ToolState | null {
  const o = (raw ?? {}) as Record<string, unknown>;
  const tool = text(o.tool);
  const name = text(o.name);
  const version = text(o.version);
  const kind = toolKind(o.kind);
  if (tool === null || name === null || version === null || kind === null) return null;
  // A pack row without its pack can't be installed or removed by name.
  const pack = kind === "data" ? text(o.pack) : null;
  if (kind === "data" && pack === null) return null;
  const i = o.installed as Record<string, unknown> | null | undefined;
  const iv = text(i?.version);
  const d = o.download as Record<string, unknown> | null | undefined;
  const host = text(d?.host);
  const pr = o.progress as Record<string, unknown> | null | undefined;
  const stage = text(pr?.stage);
  return {
    tool,
    kind,
    pack,
    name,
    toolName: kind === "data" ? (text(o.tool_name) ?? tool) : name,
    version,
    programs: kind === "data" ? [] : strings(o.programs),
    installing: o.installing === true,
    progress: stage !== null ? { stage, done: num(pr?.done) ?? 0, total: num(pr?.total) ?? 0 } : null,
    installed: iv !== null ? { version: iv, bytes: num(i?.bytes) ?? 0, installed_ms: num(i?.installed_ms) ?? 0 } : null,
    current: o.current === true,
    download: host !== null ? { host, size: num(d?.size) } : null,
  };
}

const toolsBase = (pid: string): string => `/plugins/${encodeURIComponent(pid)}/tools`;

/** A row's identity: its tool, and its pack for a data pack. */
export function toolKey(t: Pick<ToolState, "tool" | "pack">): string {
  return t.pack === null ? t.tool : `${t.tool}\u0000${t.pack}`;
}

/** The route's rows, decoded: malformed rows dropped, and a row whose tool
 *  and pack repeat an earlier one dropped too (the card keys rows by them). */
export function toolStates(raw: unknown): ToolState[] {
  const seen = new Set<string>();
  const out: ToolState[] = [];
  for (const r of list(raw)) {
    const t = toolState(r);
    if (t === null || seen.has(toolKey(t))) continue;
    seen.add(toolKey(t));
    out.push(t);
  }
  return out;
}

export async function fetchTools(pid: string): Promise<ToolState[]> {
  const b = await body<{ tools?: unknown[] }>(await api(toolsBase(pid)));
  return toolStates(b.tools);
}

/** A tool's route, or one of its data packs'. */
function toolPath(pid: string, tool: string, pack: string | null): string {
  const t = `${toolsBase(pid)}/${encodeURIComponent(tool)}`;
  return pack === null ? t : `${t}/packs/${encodeURIComponent(pack)}`;
}

/** Install or update: download, check, unpack, set up (a data pack: download,
 *  check, unpack; nothing in it runs). Answers once it is in place (a large
 *  download takes a while); the error is the daemon's. */
export async function installTool(pid: string, tool: string, pack: string | null = null): Promise<void> {
  await body<unknown>(await api(`${toolPath(pid, tool, pack)}/install`, { method: "POST" }));
}

export async function removeTool(pid: string, tool: string, pack: string | null = null): Promise<void> {
  await body<unknown>(await api(toolPath(pid, tool, pack), { method: "DELETE" }));
}

/** An install's progress in words: "Downloading · 84 of 152 MB",
 *  "Unpacking", "Setting up"; and its fraction when it has one. */
export function progressWords(p: ToolState["progress"]): { text: string; fraction: number | null } {
  if (p === null) return { text: "Starting", fraction: null };
  const stage = p.stage.charAt(0).toUpperCase() + p.stage.slice(1);
  if (p.stage === "downloading" && p.total > 0) {
    return { text: `${stage} · ${sizeWords(p.done)} of ${sizeWords(p.total)}`, fraction: Math.min(1, p.done / p.total) };
  }
  return { text: stage, fraction: null };
}

/** A tool's one line before install: "TeX Live 2026.09 · 152 MB from
 *  github.com", or that this host has no build of it. A data tool's packs,
 *  each its own ("Icon packs: Lucide 1.83.0 · 768 KB from example.org;
 *  Tabler 3.31 · 2.1 MB from example.org"), are for every computer. */
export function downloadWords(t: ToolDecl): string {
  const one = (name: string, version: string, d: ToolDecl["download"]): string => {
    if (d === null) return `${name} ${version}`;
    const size = d.size !== null ? ` · ${sizeWords(d.size)}` : "";
    return `${name} ${version}${size} from ${d.host}`;
  };
  if (t.kind === "data") return `${t.name}: ${t.packs.map((p) => one(p.name, p.version, p.download)).join("; ")}`;
  if (t.download === null) return `${t.name} ${t.version} · no build for this computer`;
  return one(t.name, t.version, t.download);
}

/** "about 12 MB": a download's size rounded up to whole megabytes (10^6
 *  bytes, as the daemon counts them in a data pack's Can line), at least 1. */
export function aboutMegabytes(bytes: number): string {
  return `about ${Math.max(1, Math.ceil(bytes / 1_000_000))}\u00a0MB`;
}

/** The Install / Update button's tooltip: what a click does. */
export function installTitle(t: ToolState, plugin: string): string {
  const from = t.download === null ? "" : ` from ${t.download.host}`;
  if (t.kind === "data") {
    const size = t.download?.size != null ? ` (${aboutMegabytes(t.download.size)})` : "";
    return `Downloads ${t.name} ${t.version}${from}${size}, checks it and keeps it in ${plugin}'s own folder. It is only read, never run.`;
  }
  return `Downloads ${t.name} ${t.version}, checks it, and keeps it in ${plugin}'s own folder; nothing else on this computer changes`;
}

/** A group of the card's Tools rows: a program tool alone, or a data tool's
 *  packs, under the tool's name (`title`) when it has more than one. */
export interface ToolGroup {
  key: string;
  title: string | null;
  rows: ToolState[];
}

/** The rows grouped in the daemon's order: a data tool's packs gather at its
 *  first pack's place. */
export function groupTools(rows: ToolState[]): ToolGroup[] {
  const groups: ToolGroup[] = [];
  const data = new Map<string, ToolGroup>();
  for (const t of rows) {
    if (t.kind !== "data") {
      groups.push({ key: `p:${toolKey(t)}`, title: null, rows: [t] });
      continue;
    }
    const g = data.get(t.tool);
    if (g !== undefined) {
      g.rows.push(t);
      continue;
    }
    const fresh: ToolGroup = { key: `d:${t.tool}`, title: null, rows: [t] };
    data.set(t.tool, fresh);
    groups.push(fresh);
  }
  for (const g of data.values()) if (g.rows.length > 1) g.title = g.rows[0].toolName;
  return groups;
}

export interface SettingValue extends SettingDecl {
  value: unknown;
  /** The user set it (else it is the default). */
  set: boolean;
}

export async function fetchPluginSettings(pid: string, ws: string | null): Promise<SettingValue[]> {
  const q = ws !== null ? `?workspace=${encodeURIComponent(ws)}` : "";
  const b = await body<{ settings?: unknown[] }>(await api(`/plugins/${encodeURIComponent(pid)}/settings${q}`));
  const decls = normalizePlatform({ settings: b.settings }).settings;
  return decls.map((d, i) => {
    const raw = (b.settings?.[i] ?? {}) as { value?: unknown; set?: unknown };
    return { ...d, value: raw.value ?? d.default, set: raw.set === true };
  });
}

/** Set one (`null` resets it to the default). */
export async function putPluginSetting(pid: string, key: string, value: unknown, ws: string | null): Promise<SettingValue[]> {
  const res = await api(`/plugins/${encodeURIComponent(pid)}/settings`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ key, value, workspace: ws }),
  });
  await body<unknown>(res);
  return fetchPluginSettings(pid, ws);
}

// --- frames -----------------------------------------------------------------

/** A platform frame from `/ws/events`: a view to render again, a surface
 *  to fetch again, a plugin's own `emit`, or a job that changed state
 *  (queued, running, done: `GET /workspaces/{id}/jobs/{job}`'s shape). Already scoped to the window's
 *  workspace by the daemon. */
export interface PlatformFrame {
  type: "view" | "surface" | "plugin" | "job";
  plugin: string;
  workspace: string;
  view?: string;
  surface?: string;
  key?: string;
  [k: string]: unknown;
}

const listeners = new Set<(f: PlatformFrame) => void>();

export function onPlatformFrame(fn: (f: PlatformFrame) => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Called by the events socket for each platform frame. */
export function platformFrame(f: PlatformFrame): void {
  for (const fn of listeners) {
    try {
      fn(f);
    } catch {
      // one listener's failure never stops the others
    }
  }
}

/** Bytes in words (the card's "Uses 12 MB"). */
export function sizeWords(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB"];
  let n = bytes / 1024;
  let u = 0;
  while (n >= 1024 && u < units.length - 1) {
    n /= 1024;
    u++;
  }
  return `${n < 10 ? n.toFixed(1) : Math.round(n)} ${units[u]}`;
}

// --- a view's tab again in a new window ---------------------------------------

type WindowCopier = (paneId: string) => Promise<boolean>;
let windowCopier: WindowCopier | null = null;

/** App-level wiring (the layout owns windows); null unregisters. */
export function setWindowCopier(fn: WindowCopier | null): void {
  windowCopier = fn;
}

/** Open the tab that holds `el` again in a new window, keeping it here (a
 *  deck's show on the projector while the presenter's view stays). False
 *  when nothing can, or the window did not open (the layer says why). */
export function copyTabToWindow(el: Element): Promise<boolean> {
  const paneId = el.closest("[data-pane-id]")?.getAttribute("data-pane-id");
  if (paneId == null || windowCopier === null) return Promise.resolve(false);
  return windowCopier(paneId);
}

// --- a file view asked for on one file --------------------------------------

/** A plugin's file view, on a file it may not claim by pattern. */
export function viewClaim(plugins: readonly WorkspacePlugin[], plugin: string, view: string): FileClaim | null {
  const p = plugins.find((x) => x.id === plugin && x.active);
  const v = p?.platform.views.find((x) => x.id === view && x.slot === "file");
  return p !== undefined && v !== undefined ? { plugin: p, view: v, kind: { match: [], view: v.id, label: v.title } } : null;
}

/** A plain workspace-relative path: no empty, `.` or `..` segment, no
 *  backslash; the daemon's `workspace_file`, checked again here because an
 *  older daemon passed a plugin's answer through unchecked. */
export function plainWorkspaceFile(f: string): boolean {
  return f.length > 0 && f.length <= 1024 && !/[\\\0]/.test(f) && f.split("/").every((s) => s !== "" && s !== "." && s !== "..");
}

/** Where a file action's `open` goes: a plugin's tab, or one of its file
 *  views on a file of the workspace (`null`: the file the action ran on).
 *  A file that isn't a plain workspace path opens nothing. */
export function fileActionTarget(
  plugins: readonly WorkspacePlugin[],
  plugin: string,
  open: { view: string; file: string | null },
  from: string,
): { kind: "tab"; view: string } | { kind: "file"; view: string; file: string } | null {
  const v = plugins.find((x) => x.id === plugin)?.platform.views.find((x) => x.id === open.view);
  if (v === undefined) return null;
  if (v.slot === "file") {
    if (open.file !== null && !plainWorkspaceFile(open.file)) return null;
    return { kind: "file", view: v.id, file: open.file ?? from };
  }
  return v.slot === "tab" ? { kind: "tab", view: v.id } : null;
}

/** A file view asked for on the file at `path` (absolute), for the one
 *  file gate that shows it, already open or about to open: the first gate
 *  on that path takes it and clears it. `at` is when. */
export interface FileViewRequest {
  path: string;
  plugin: string;
  view: string;
  at: number;
}

/** A request older than this is a stale one a later open must not take. */
export const FILE_VIEW_REQUEST_MS = 10_000;

export const fileViewRequest = writable<FileViewRequest | null>(null);

// --- opening a plugin's tab view --------------------------------------------

type ViewOpener = (plugin: string, view: string) => void;
let viewOpener: ViewOpener | null = null;

/** App-level wiring (the layout owns tabs); null unregisters. */
export function setViewOpener(fn: ViewOpener | null): void {
  viewOpener = fn;
}

/** Open (or focus) a plugin's tab view, with `args` for its `render` in
 *  workspace `ws` when given (a reveal, a reference chip). False when
 *  nothing can open it. */
export function openPluginView(plugin: string, view: string, args?: { ws: string; args: Record<string, unknown> }): boolean {
  if (viewOpener === null) return false;
  if (args !== undefined) setViewArgs(args.ws, plugin, view, null, args.args);
  viewOpener(plugin, view);
  return true;
}

/**
 * The args a view was last opened with (`render`'s `args`): a reveal or a
 * reference chip says what to show ({"locus": …}); the open screen draws
 * again with them. Kept for this page's life only, per workspace, plugin,
 * view and file: a gesture, not layout state.
 */
const viewArgsStore = writable<ReadonlyMap<string, Record<string, unknown>>>(new Map());
export const viewArgs: Readable<ReadonlyMap<string, Record<string, unknown>>> = { subscribe: viewArgsStore.subscribe };
/** How many views' args are kept (the oldest goes first). */
const VIEW_ARGS_MAX = 64;

export function viewArgsKey(ws: string, plugin: string, view: string, file: string | null): string {
  return `${ws}\n${plugin}\n${view}\n${file ?? ""}`;
}

export function setViewArgs(ws: string, plugin: string, view: string, file: string | null, args: Record<string, unknown>): void {
  viewArgsStore.update((m) => {
    const next = new Map(m);
    const key = viewArgsKey(ws, plugin, view, file);
    next.delete(key);
    next.set(key, args);
    while (next.size > VIEW_ARGS_MAX) next.delete(next.keys().next().value as string);
    return next;
  });
}

/** The sidebar rows active plugins ask for (`[[views]] rail`): each a tab
 *  view of a plugin on in this workspace, in the catalog's order. */
export function railViews(
  plugins: readonly WorkspacePlugin[] | undefined,
): { plugin: string; view: string; title: string; icon: string[] | null }[] {
  return (plugins ?? []).flatMap((p) =>
    p.active
      ? p.platform.views
          .filter((v) => v.rail && v.slot === "tab")
          .map((v) => ({ plugin: p.id, view: v.id, title: v.title, icon: pluginIcon(v.icon) }))
      : [],
  );
}

/** A plugin tab's name: its view's title, else the view id. */
export function pluginViewTitle(plugins: readonly WorkspacePlugin[] | undefined, plugin: string, view: string): string {
  const p = plugins?.find((x) => x.id === plugin);
  return p?.platform.views.find((v) => v.id === view)?.title ?? view;
}

/**
 * A plugin tab's own glyph: the paths of the icon its view names
 * (`[[views]] icon`), or null — no icon, or a name outside the set — where
 * the tab draws the Extensions glyph.
 */
export function pluginViewIcon(plugins: readonly WorkspacePlugin[] | undefined, plugin: string, view: string): string[] | null {
  const p = plugins?.find((x) => x.id === plugin);
  return pluginIcon(p?.platform.views.find((v) => v.id === view)?.icon);
}
