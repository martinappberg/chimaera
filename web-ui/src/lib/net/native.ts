/**
 * Bridge to the native shell (Tauri), when this UI runs inside it.
 *
 * The shell exposes `window.__TAURI__` (withGlobalTauri) to daemon-served
 * pages, so the web bundle stays shell-agnostic: every helper here has a
 * browser fallback, and `isNativeShell()` gates the shell-only affordances
 * (remote hosts, real windows). Command and event names are the contract
 * with crates/chimaera-app — change them in lockstep.
 */

import { writable } from "svelte/store";
import { getHostLabel, getJobContext, getToken } from "./api";
import type { Workspace } from "../workspace/sessions";

interface TauriGlobal {
  core: { invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T> };
  event: {
    listen: <T>(
      event: string,
      handler: (e: { payload: T }) => void,
    ) => Promise<() => void>;
  };
  window: {
    getCurrentWindow: () => {
      close: () => Promise<void>;
      setTitle: (title: string) => Promise<void>;
    };
  };
  webviewWindow: {
    getCurrentWebviewWindow: () => {
      listen: <T>(
        event: string,
        handler: (e: { payload: T }) => void,
      ) => Promise<() => void>;
    };
  };
}

function tauri(): TauriGlobal | null {
  return (window as { __TAURI__?: TauriGlobal }).__TAURI__ ?? null;
}

/** True when running inside the chimaera native shell. */
export function isNativeShell(): boolean {
  return tauri() !== null;
}

/** Connection lifecycle of a saved remote host, as reported by the shell. */
export type HostStatus = "disconnected" | "connecting" | "connected" | "cluster" | "error";

/** A batch scheduler a host's login shell reaches (only Slurm is driven). */
export type Scheduler = "slurm" | "pbs" | "lsf";

/**
 * A host where a batch scheduler was found: chimaera never runs on its login
 * node (unless `login_serve`), workspaces run as jobs instead.
 */
export interface ClusterHostInfo {
  scheduler: Scheduler;
  /** The user allowed a daemon on this cluster's login node (warned). */
  login_serve: boolean;
  /** A daemon an earlier connect left on the login node, if the probe saw it. */
  login_daemon: { node: string; pid: number; alive: boolean | null } | null;
}

export interface HostState {
  alias: string;
  status: HostStatus;
  /** Local end of the tunnel while connected. */
  local_port: number | null;
  last_connected_at: number | null;
  /** Last connect error, while status is "error". */
  error: string | null;
  /**
   * The connected daemon is an older build than this machine's; live
   * sessions kept connect from replacing it (the row offers the update).
   */
  outdated: boolean;
  /** The connected daemon's build id (null = predates build ids). */
  remote_build: string | null;
  /** Live sessions counted when the update decision was made. */
  live_sessions: number | null;
  /**
   * The login node the daemon runs on when the alias names a pool of login
   * nodes and the connection is pinned to one other than where a new ssh
   * connection lands (null = wherever the alias lands).
   */
  node: string | null;
  /**
   * Set when the host is a cluster — from this session's connect, or the
   * scheduler the last connect found (a hint until the next probe).
   */
  cluster: ClusterHostInfo | null;
  /** The user said this host isn't a cluster, though Slurm is on its PATH:
   *  it connects like any remote (its row offers to undo this). */
  not_cluster: boolean;
  /** Absent on older native shells. */
  cluster_setup_complete?: boolean;
}

/** Progress of an in-flight connect, mirrored from chimaera-remote phases. */
export interface ConnectProgress {
  alias: string;
  phase:
    | "probing"
    | "routing"
    | "updating"
    | "downloading"
    | "installing"
    | "starting"
    | "tunneling"
    /** A cluster's binary install finished (or failed): its row's line goes.
     *  (A connect ends with its `host-status` instead.) */
    | "done";
  /** The login node a `routing` phase is reaching (it may ask to authenticate). */
  node?: string;
}

/** Build parity of the local daemon, as decided at app startup. */
export interface LocalDaemonState {
  outdated: boolean;
  build: string | null;
  live_sessions: number | null;
  /**
   * The shell is a dev build (never release-stamped): every connection it
   * makes targets the isolated ~/.chimaera-dev homes on both ends — dev-ness
   * is the build's property, never a per-host choice. Drives the dev badges.
   */
  dev_build: boolean;
}

/** Bounded first-paint palette persisted by the native shell per host. */
export interface AppearanceBootstrap {
  mode: "light" | "dark";
  themeId: string;
  background: string;
  accent: string | null;
}

/**
 * Keep the confirmed palette outside origin-scoped browser storage. Native
 * daemon/tunnel ports are volatile, so the shell carries this snapshot into
 * the next URL before its document is parsed.
 */
export async function cacheAppearanceBootstrap(
  appearance: AppearanceBootstrap,
): Promise<void> {
  await tauri()?.core.invoke<void>("cache_appearance", { appearance });
}

export async function listHosts(): Promise<HostState[]> {
  const t = tauri();
  if (t === null) return [];
  return t.core.invoke<HostState[]>("list_hosts");
}

/**
 * Save a host. Which home a connect targets (real ~/.chimaera vs the
 * isolated ~/.chimaera-dev) is the BUILD's property, not the host's — a dev
 * build always connects dev, so there is nothing dev-related to pass here.
 */
export async function addHost(alias: string): Promise<HostState> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<HostState>("add_host", { alias });
}

export async function removeHost(alias: string): Promise<void> {
  await tauri()?.core.invoke<void>("remove_host", { alias });
}

/**
 * Connect to a saved host (probe, auto-install, start, tunnel). Resolves to
 * the connected state; rejects with the shell's error message on failure.
 * Progress arrives via `onConnectProgress`. `updateDaemon` replaces an
 * outdated remote daemon even when it has live sessions (graceful stop).
 */
export async function connectHost(alias: string, updateDaemon = false): Promise<HostState> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<HostState>("connect_host", { alias, updateDaemon });
}

/** The local daemon's build parity (native shell only; null in a browser). */
export async function localDaemonState(): Promise<LocalDaemonState | null> {
  const t = tauri();
  if (t === null) return null;
  return t.core.invoke<LocalDaemonState>("local_state");
}

/**
 * Replace the local daemon with this app's build (graceful stop, respawn).
 * On success the shell broadcasts `local-daemon-updated` and every window
 * on the local daemon re-homes itself — see `onLocalDaemonUpdated`.
 */
export async function updateLocalDaemon(): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  await t.core.invoke<void>("update_local_daemon");
}

/**
 * The local daemon was replaced: new port + token, old origin gone. Windows
 * on the local daemon navigate themselves to the new one.
 */
export function onLocalDaemonUpdated(
  handler: (p: { port: number; token: string; build?: string }) => void,
): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<{ port: number; token: string; build?: string }>("local-daemon-updated", (e) =>
    handler(e.payload),
  );
}

/**
 * What the Windows app found of its WSL2 beta (`wsl_beta.rs`): the distro
 * the old daemon lived in, and whether WSL still has it. Shown on local Home
 * until dismissed.
 */
export interface WslBetaStatus {
  distro: string | null;
  registered: boolean;
}

/** The WSL2 beta landing's facts; null when there is nothing to say, in a
 *  browser, or on a shell without the command. */
export async function wslBetaStatus(): Promise<WslBetaStatus | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<WslBetaStatus | null>("wsl_beta_status");
  } catch {
    return null;
  }
}

/** The WSL2 beta notice was read: the shell remembers it. */
export async function dismissWslBeta(): Promise<void> {
  const t = tauri();
  if (t === null) return;
  await t.core.invoke<void>("wsl_beta_dismiss");
}

/** Stop the WSL2 beta's daemon in its distro. Rejects with the shell's words. */
export async function stopWslBetaDaemon(): Promise<"stopped" | "not-running"> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<"stopped" | "not-running">("wsl_beta_stop");
}

/**
 * Check GitHub releases for a newer signed app build (native shell only).
 * Returns the new version string, or null when up to date / not in the app.
 * The download+verify happens entirely in the Rust shell.
 */
export async function checkAppUpdate(): Promise<string | null> {
  const t = tauri();
  if (t === null) return null;
  return t.core.invoke<string | null>("check_app_update");
}

/** The shell's signed-update knowledge (`app_update_status`). */
export interface AppUpdateStatus {
  /** This app's own version. */
  current: string;
  /** A dev build never checks (an "update" would swap the build under test). */
  dev: boolean;
  /** Last check attempt, unix seconds (null = never). */
  checked_at: number | null;
  /** A newer signed version, when the last good answer had one. */
  available: string | null;
  /** Why the last attempt failed; null after a success. */
  error: string | null;
  interval_secs: number;
}

/**
 * The shell's answer to "is there an app update?" — cached instantly, or
 * `refresh` to check first. Null in a browser.
 */
export async function appUpdateStatus(refresh: boolean): Promise<AppUpdateStatus | null> {
  const t = tauri();
  if (t === null) return null;
  return t.core.invoke<AppUpdateStatus>("app_update_status", { refresh });
}

/**
 * The one-click update chain: install the signed app update and relaunch;
 * the new process finishes by updating the local daemon (sessions resurrect
 * via the daemon's ledger, windows reopen from the shell's registry). Does
 * not return on success.
 */
export async function beginUpdate(): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  await t.core.invoke<void>("begin_update");
}

/**
 * The anonymous active-install count (crates/chimaera-app/src/telemetry.rs,
 * TELEMETRY.md). The app sends it, never a daemon, so it exists only in the
 * native shell, and only a window on this machine may read or change it.
 */
export interface TelemetryState {
  /** The Settings switch (an env opt-out still wins: see `env_override`). */
  enabled: boolean;
  /** The one-time Home notice is still owed. */
  notice_pending: boolean;
  /** The environment variable that turned the count off, if any. */
  env_override: null | "DO_NOT_TRACK" | "CHIMAERA_TELEMETRY";
  /** The exact JSON body a ping from this install would carry now. */
  payload: string;
  endpoint: string;
  dev_build: boolean;
  /** A dev build without CHIMAERA_TELEMETRY_DEBUG: it never sends, and the
   *  set/answer commands leave the stored state untouched. */
  dev_locked: boolean;
}

/** Null in a browser and in a remote host's window (the shell refuses). */
export async function telemetryState(): Promise<TelemetryState | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<TelemetryState>("telemetry_state");
  } catch {
    return null;
  }
}

export async function setTelemetryEnabled(enabled: boolean): Promise<TelemetryState> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<TelemetryState>("telemetry_set_enabled", { enabled });
}

/** The Home notice's answer: OK keeps the count on, Turn off turns it off. */
export async function answerTelemetryNotice(keepOn: boolean): Promise<TelemetryState> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<TelemetryState>("telemetry_answer_notice", { keepOn });
}

/** This app binary's build id (null in a browser), for skew detection
 *  against the daemon's `/health` build. */
export async function shellBuild(): Promise<string | null> {
  const t = tauri();
  if (t === null) return null;
  return t.core.invoke<string>("shell_build");
}

/**
 * Write text to the OS clipboard through the native shell. WKWebView rejects
 * `navigator.clipboard.writeText` from a non-gesture callback (an agent's OSC 52,
 * copy-on-select) with NotAllowedError, so on a remote (app-only) window those
 * writes silently failed; the shell writes from the Rust process, which has no
 * transient-activation gate. Returns true when the native write happened; false
 * in a plain browser (or on shell error) so the caller can fall back to
 * `navigator.clipboard`.
 */
export async function writeClipboard(text: string): Promise<boolean> {
  const t = tauri();
  if (t === null) return false;
  try {
    await t.core.invoke<void>("write_clipboard", { text });
    return true;
  } catch {
    return false;
  }
}

/**
 * Whether this window can hand the daemon's files to the OS by path: the
 * native shell, on the machine the files live on. A remote window's paths
 * name another machine's files. The shell enforces the same rule; this only
 * decides what to offer.
 */
export function hasLocalFiles(): boolean {
  return tauri() !== null && getHostLabel() === "local";
}

/** What the platform calls showing a file in its file manager. */
export function revealLabel(ua: string = navigator.userAgent): string {
  if (/\bMac/.test(ua)) return "Reveal in Finder";
  return /\bWindows\b/.test(ua) ? "Show in Explorer" : "Show in File Manager";
}

/**
 * The "Reveal in Finder" row for a files menu — empty where this window's
 * files are not this machine's, so a menu spreads it unconditionally.
 */
export function revealEntries(path: string): { label: string; onSelect: () => void }[] {
  return hasLocalFiles() ? [{ label: revealLabel(), onSelect: () => void revealInFileManager(path) }] : [];
}

/**
 * Put a file or folder itself on the OS clipboard (what copying it in the
 * file manager does), through the native shell. True when it is there; false
 * in a browser, on a remote window, or on shell error.
 */
export async function copyFileToClipboard(path: string): Promise<boolean> {
  const t = tauri();
  if (t === null || !hasLocalFiles()) return false;
  try {
    await t.core.invoke<void>("copy_file_to_clipboard", { path });
    return true;
  } catch {
    return false;
  }
}

/** WebView2's channel for handing the shell `File` objects: each reaches it
 *  with its path (`webview_drop.rs` in crates/chimaera-app). */
export interface WebView2Files {
  postMessageWithAdditionalObjects: (message: unknown, objects: readonly File[]) => void;
}

/** The WebView2 file channel, or null in any other web view. */
function webview2Files(): WebView2Files | null {
  const view = (window as { chrome?: { webview?: Partial<WebView2Files> } }).chrome?.webview;
  return typeof view?.postMessageWithAdditionalObjects === "function" ? (view as WebView2Files) : null;
}

/**
 * Whether an OS file drop on this window is referenced where the file is
 * instead of uploaded (`localDrop.ts`): the window's files are this
 * computer's, and the shell can say where a dropped one lives. That is
 * macOS (`dropped_paths` reads AppKit's drag pasteboard) and Windows (the
 * page posts the dropped files to the shell through WebView2), so a Linux
 * window uploads and must not promise otherwise.
 */
export function referencesLocalDrops(): boolean {
  return hasLocalFiles() && (/\bMac/.test(navigator.userAgent) || webview2Files() !== null);
}

/**
 * Where the files of the OS drag that just ended on this window live, as the
 * shell answered (decoded by `localDrop.ts::decodeDroppedPaths`, which loads
 * with the first drop): on macOS its reading of the system drag pasteboard;
 * on Windows the paths of `files`, the drop's own, posted to the shell under
 * a fresh id that the question then names. Call it while the drop event
 * dispatches. Null in a browser, on a remote window, on Linux and on any
 * shell error, so a caller that gets nothing uploads as before.
 */
export async function droppedPaths(files: readonly File[]): Promise<unknown> {
  const t = tauri();
  if (t === null || !referencesLocalDrops()) return null;
  const channel = webview2Files();
  if (channel === null) return t.core.invoke<unknown>("dropped_paths").catch(() => null);
  const dropId = crypto.randomUUID();
  const posts = postDroppedFiles(channel, dropId, files);
  if (posts === 0) return null;
  return t.core.invoke<unknown>("dropped_paths", { dropId, posts }).catch(() => null);
}

/** The most files a drop posts, the shell's own cap (`webview_drop.rs`). */
const POSTED_FILES_MAX = 32;

/**
 * Post a drop's files to the shell under `dropId` and say how many posts
 * went: one with every file, or, when the runtime refuses that (an entry it
 * cannot hand over, a folder say), one a file, skipping each it refuses, so
 * one bad entry uploads alone instead of taking the drop's references with
 * it. An object message, never a string: the shell's IPC owns those.
 */
export function postDroppedFiles(channel: WebView2Files, dropId: string, files: readonly File[]): number {
  const picked = files.slice(0, POSTED_FILES_MAX);
  if (picked.length === 0) return 0;
  const post = (batch: readonly File[]): boolean => {
    try {
      channel.postMessageWithAdditionalObjects({ chimaeraDrop: dropId }, batch);
      return true;
    } catch {
      return false;
    }
  };
  if (post(picked)) return 1;
  if (picked.length === 1) return 0;
  return picked.filter((file) => post([file])).length;
}

/** Show a file or folder in the OS file manager. Only where `hasLocalFiles()`. */
export async function revealInFileManager(path: string): Promise<boolean> {
  const t = tauri();
  if (t === null || !hasLocalFiles()) return false;
  try {
    await t.core.invoke<void>("reveal_in_file_manager", { path });
    return true;
  } catch {
    return false;
  }
}

/**
 * Hand a web URL to the user's real browser through the native shell.
 *
 * In the app there is no other route: the window's navigation guard admits
 * only the daemon origin, and a `target="_blank"` new-window request has
 * nothing wired to receive it — so an external link was silently swallowed
 * (found live). Returns true when the shell took it; false in a plain browser
 * (or on shell error, e.g. a refused non-http scheme) so the caller can fall
 * back to `window.open`. The shell re-validates the scheme regardless of what
 * we send.
 */
export async function openExternal(url: string): Promise<boolean> {
  const t = tauri();
  if (t === null) return false;
  try {
    await t.core.invoke<void>("open_external", { url });
    return true;
  } catch {
    return false;
  }
}

/** A pane's rectangle in CSS px of this window (the window's points). */
export interface ViewRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * Show a page (`/raw/…` or `/proxy/…` on this daemon) in a web view of its
 * own laid over `rect` — its own web process, so a heavy page can't freeze
 * this window (`crates/chimaera-app/src/shell/native_view.rs`). Creates the
 * view on first call; a later call with the same `id` moves it and navigates
 * only if `url` changed. `hidden` creates or navigates it without showing
 * it (a page still loading; `nativeViewPlace` shows it). `opts.agent` marks
 * an agent's own view (the agent browser): the shell records its console
 * and network for `nativeViewDrive`, and treats every gesture in it as the
 * agent's; showing a view again without it hands it to the user. Null
 * outside the app, or from an app build without pane views — the caller
 * falls back to an iframe.
 */
export async function nativeViewShow(
  id: string,
  url: string,
  rect: ViewRect,
  hidden: boolean,
  opts: ViewShowOptions = {},
): Promise<ViewShown | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    const shown = await t.core.invoke<{ fit?: unknown } | null>("native_view_show", { id, url, rect, hidden, ...opts });
    return { fit: shown?.fit === true };
  } catch {
    return null;
  }
}

/** What the shell made of a `nativeViewShow`: `fit` = it honours `ViewFit`
 *  (an app build before embed cards answered nothing, and drops the
 *  arguments without a word). */
export interface ViewShown {
  fit: boolean;
}

/** How a view sits in a scroller (an embed card): `clip` crops it to the
 *  scroller's visible part (the page keeps its place), and `passive` hands
 *  the wheel over it back to this page until the card is clicked into. */
export interface ViewFit {
  clip?: ViewRect | null;
  passive?: boolean;
}

/** `nativeViewShow`'s options: the placement (`ViewFit`) and `agent` (an
 *  agent's own view; absent = a user's pane). */
export interface ViewShowOptions extends ViewFit {
  agent?: boolean;
}

/** Move a pane view (`rect`), or hide it (`null`). */
export async function nativeViewPlace(id: string, rect: ViewRect | null, fit: ViewFit = {}): Promise<void> {
  const t = tauri();
  if (t === null) return;
  try {
    await t.core.invoke<void>("native_view_place", { id, rect, ...fit });
  } catch {
    /* gone with its window or an older app build: nothing to move */
  }
}

/** Close a pane view. */
export async function nativeViewClose(id: string): Promise<void> {
  const t = tauri();
  if (t === null) return;
  try {
    await t.core.invoke<void>("native_view_close", { id });
  } catch {
    /* already gone */
  }
}

/** A pane view's visible viewport as rendered: a PNG (base64) and the
 *  viewport's size in CSS px (the PNG is usually denser). */
export interface NativeViewSnapshot {
  png: string;
  width: number;
  height: number;
}

/** Capture a pane view's viewport. Take it while the view is shown; null
 *  outside the app, from an older build, or when the view is gone. */
export async function nativeViewSnapshot(id: string): Promise<NativeViewSnapshot | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<NativeViewSnapshot>("native_view_snapshot", { id });
  } catch {
    return null;
  }
}

/** The "reference in agent" pill the shell draws in a pane view next to its
 *  page's text selection (shown only while a selection exists). */
export interface NativeViewChip {
  text: string;
  title: string;
  enabled: boolean;
}

/** Tell a pane view's page API something (web/1: data, visibility,
 *  theme): JSON text, handed to the page as a `chimaera:host` event. */
export async function nativeViewCommand(id: string, command: string): Promise<void> {
  const t = tauri();
  if (t === null) return;
  try {
    await t.core.invoke<void>("native_view_command", { id, command });
  } catch {
    /* gone, or an app build without commands: the page keeps what it had */
  }
}

/** Set (or with `null` remove) a pane view's in-page reference pill. */
export async function nativeViewChip(id: string, chip: NativeViewChip | null): Promise<void> {
  const t = tauri();
  if (t === null) return;
  try {
    await t.core.invoke<void>("native_view_chip", { id, chip });
  } catch {
    /* gone, or an app build without the pill: the chord still references */
  }
}

/** What lies under a rect of a pane view's viewport, and where the page was
 *  scrolled when it was read (document CSS px). `text` is capped by the
 *  shell. */
export interface NativeViewRegion {
  text: string;
  scrollX: number;
  scrollY: number;
  title: string;
}

/** Read the text under `rect` (CSS px of the view's viewport). */
export async function nativeViewRegion(id: string, rect: ViewRect): Promise<NativeViewRegion | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<NativeViewRegion>("native_view_region", { id, rect });
  } catch {
    return null;
  }
}

export type NativeViewNav = "back" | "forward" | "reload" | "stop" | "zoomin" | "zoomout" | "zoomreset";

/** Drive a pane view's own history, or its page zoom. */
export async function nativeViewNav(id: string, action: NativeViewNav): Promise<void> {
  const t = tauri();
  if (t === null) return;
  try {
    await t.core.invoke<void>("native_view_nav", { id, action });
  } catch {
    /* gone with its window or an older app build */
  }
}

/**
 * Act on a pane view for an agent (the agent browser's app engine): an
 * action object as `crates/chimaera-app/src/shell/native_view/drive.rs`
 * defines it (`{type: "eval" | "click" | "move" | "drag" | "scroll" | "key" |
 * "text" | "screenshot" | "rings" | "instrument" | "uninstrument" | "cursor",
 * …}`; an eval's `world` is `"isolated"` or `"page"`). Resolves to the
 * action's result; rejects with the shell's error text (the page's own error
 * message for an eval; one starting `paused by the user:` when the user took
 * the page over mid-action), which the caller hands back to the daemon.
 * Call `{type: "uninstrument"}` when a shared pane is unlinked.
 */
export async function nativeViewDrive(id: string, action: unknown): Promise<unknown> {
  const t = tauri();
  if (t === null) throw new Error("not in the app");
  try {
    return await t.core.invoke<unknown>("native_view_drive", { id, action });
  } catch (e) {
    throw new Error(typeof e === "string" ? e : e instanceof Error ? e.message : String(e));
  }
}

/**
 * What a pane view reports about its page (`native-view`, delivered to the
 * owning window's web view only). Shapes in `shared/paneViewBridge.ts`,
 * which decodes them; this stays the untyped wire.
 */
export function listenNativeView(handler: (payload: unknown) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<unknown>("native-view", (e) => handler(e.payload));
}

// --- the same file in PowerPoint ------------------------------------------------

/**
 * A deck this window handed to PowerPoint (`office_open`). On this machine
 * PowerPoint opens the file itself and there is no trip; for another host's
 * file the shell keeps a working copy, watches it, and uploads each save
 * with the host's hash as the precondition — a trip.
 */
export interface OfficeTrip {
  /** The file on the host. */
  path: string;
  /** "watching": open in PowerPoint, everything uploaded; "uploading";
   *  "conflict": the host's file changed since it was opened, nothing was
   *  overwritten; "error": the last upload failed (`message` says why);
   *  "done": PowerPoint closed the deck with every save on the host, and
   *  the trip is over. */
  state: "watching" | "uploading" | "conflict" | "error" | "done";
  /** When the last save reached the host (ms since the epoch). */
  uploaded_ms: number | null;
  message: string | null;
}

/** What `openInOffice` did. */
export interface OfficeOpened {
  /** The app that opened it ("Microsoft PowerPoint", "Keynote", …). */
  app: string;
  /** A round trip runs for it (another host's file). */
  trip: OfficeTrip | null;
}

/** Office files the shell hands to an app: PowerPoint decks for now. */
const OFFICE_EXT = /\.(pptx|pptm|ppsx|potx)$/i;

/** The shell can open `path` in PowerPoint (or the system's app for it). */
export function canOpenInOffice(path: string): boolean {
  return tauri() !== null && !/\bWindows\b/.test(navigator.userAgent) && OFFICE_EXT.test(path);
}

/** Open `path` in PowerPoint through the native shell. Rejects with the
 *  shell's reason (no app for it, the host unreachable, …). */
export async function openInOffice(path: string): Promise<OfficeOpened> {
  const t = tauri();
  if (t === null) throw new Error("only the app can open files in PowerPoint");
  try {
    return await t.core.invoke<OfficeOpened>("office_open", { path });
  } catch (e) {
    throw new Error(typeof e === "string" ? e : e instanceof Error ? e.message : "PowerPoint couldn't open it");
  }
}

/** The round trip for `path` on this window's host, if one runs. */
export async function officeTrip(path: string): Promise<OfficeTrip | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<OfficeTrip | null>("office_trip", { path });
  } catch {
    return null;
  }
}

/**
 * Settle a trip's conflict: "overwrite" (keep mine) uploads the PowerPoint
 * copy over the host's changed file; "copy" (keep both) uploads it beside it
 * instead (resolves to the new path); "theirs" fetches the host's version
 * into a new copy and opens that. ("done" ends a trip by hand; a trip ends on
 * its own when PowerPoint closes the deck with everything sent.)
 */
export async function resolveOfficeTrip(
  path: string,
  choice: "overwrite" | "copy" | "theirs" | "done",
): Promise<string | null> {
  const t = tauri();
  if (t === null) return null;
  try {
    return await t.core.invoke<string | null>("office_trip_resolve", { path, choice });
  } catch (e) {
    throw new Error(typeof e === "string" ? e : "that didn't work");
  }
}

/** A trip of this window's host changed (`office-trip`, to that host's windows). */
export function listenOfficeTrip(handler: (trip: OfficeTrip) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<OfficeTrip>("office-trip", (e) => handler(e.payload));
}

/**
 * A newer signed app build exists (the shell's periodic updater check).
 * Broadcast to every window; presentation and snoozing are the UI's job.
 */
export function onAppUpdate(handler: (version: string) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<string>("app-update", (e) => handler(e.payload));
}

/**
 * macOS Mission Control opened (`true`) or closed (`false`). Broadcast to
 * every window by the shell's watcher (`shell/mission_control.rs`); the page
 * itself sees no sign of it. Never fires outside the macOS app.
 */
export function onMissionControl(handler: (open: boolean) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<boolean>("mission-control", (e) => handler(e.payload === true));
}

export async function disconnectHost(alias: string): Promise<void> {
  await tauri()?.core.invoke<void>("disconnect_host", { alias });
}

/**
 * End every session on a connected host; its daemon and the tunnel stay up.
 * "Kill everything running here" without the teardown — reconnect not needed.
 */
export async function endHostSessions(alias: string): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  await t.core.invoke<void>("end_host_sessions", { alias });
}

/**
 * Shut a connected host down: end every session AND stop its daemon, then drop
 * the tunnel. The real off switch (disconnect leaves the daemon running);
 * reconnecting later starts a fresh daemon.
 */
export async function shutdownHost(alias: string): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  await t.core.invoke<void>("shutdown_host", { alias });
}

/** The connected host's registered workspaces (proxied through the shell). */
export async function remoteWorkspaces(alias: string): Promise<Workspace[]> {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t.core.invoke<Workspace[]>("remote_workspaces", { alias });
}

// --- Clusters: jobs, and workspaces open inside them ----------------------
//
// On a cluster nothing of ours keeps running on the login node: the shell
// runs short ssh commands (squeue/sbatch/scancel + the read-only `chimaera
// browse`), and Chimaera runs inside Slurm jobs the user starts. Workspaces
// open inside a job; a workspace keeps its chats in its own folder, so it
// moves between jobs. Ports and tokens never reach JS.

/** What a job asks Slurm for; absent fields = the cluster's default. */
export interface LaunchSpec {
  /** Slurm time limit (`2-00:00:00`, `04:00:00`). Required. */
  time: string;
  partition?: string | null;
  account?: string | null;
  qos?: string | null;
  constraint?: string | null;
  cpus?: number | null;
  /** Memory per node, Slurm's spelling (`16G`). */
  mem?: string | null;
  gpus?: number | null;
}

export interface ClusterWorkspace {
  id: string;
  name: string;
  path: string;
  created_ms: number;
}

export interface ClusterSetup {
  name: string;
  spec: LaunchSpec;
}

export interface AgentRules {
  /** A file on the cluster holding its published rules for agents. */
  file?: string | null;
  /** Text the user wrote or pasted. */
  text: string;
}

export interface ClusterConfig {
  version: number;
  workspaces: ClusterWorkspace[];
  setups: ClusterSetup[];
  /** What the last job on this cluster started with. */
  last_spec?: LaunchSpec | null;
  agent_rules: AgentRules;
  learned: {
    /** Partitions that refused a batch job (started attached instead). */
    interactive_only?: string[];
    /** Fields the cluster insisted on: "account" | "qos" | "constraint". */
    requires?: string[];
  };
}

export type ClusterJobState = "waiting" | "starting" | "running" | "ended";

export interface ClusterJob {
  id: string;
  /** What the page calls it: a saved setup's name, else partition · time. */
  name: string;
  state: ClusterJobState;
  slurm_job_id?: string;
  node?: string;
  partition?: string;
  cpus?: string;
  mem?: string;
  gpus?: number;
  /** When its time runs out (epoch ms, cluster clock). */
  ends_at_ms?: number;
  /** Why it waits, when it isn't plain priority (Slurm's own word). */
  reason?: string;
  /** Held in the foreground by this app's connection (stops on disconnect). */
  attached: boolean;
  /** How it ended (Slurm's terminal state: TIMEOUT, CANCELLED, …). */
  ended?: string;
  ended_at_ms?: number;
  stopped_by_user: boolean;
  /** Cancellation accepted or Slurm is completing; absent on older hosts. */
  stopping?: boolean;
  /** Its node reaches the internet (agents can work), once probed. */
  egress?: boolean;
  /** Workspaces it opens when it starts. */
  open: string[];
  /** The job it continues. */
  replaces?: string;
  spec: LaunchSpec;
  /** Its own startup commands. */
  startup: string;
  submitted_ms: number;
  /** Slurm's start estimate while it waits (epoch ms), when it has one. */
  start_estimate_ms?: number | null;
}

export type ClusterWorkspaceState = "open" | "queued" | "closed";

export interface ClusterWorkspaceView {
  id: string;
  name: string;
  path: string;
  /** `open` in `job`, `queued` (opens when `job` starts), or `closed`. */
  state: ClusterWorkspaceState;
  job?: string;
  last_open_ms?: number;
  /** Agents working right now, when the app holds its job's connection. */
  working?: number;
  /** Its chimaera exited on its own — the last lines it printed. */
  failed?: string;
  /** Its job is opening it right now (it may be waiting for another job to let go). */
  opening?: boolean;
  /** It is saving its chats and closing (a close or a move). */
  closing?: boolean;
}

export interface ClusterOverview {
  scheduler: Scheduler;
  login_node: string;
  /** The user's home folder on the cluster (paths under it show as `~/…`). */
  home?: string;
  now_ms: number;
  jobs: ClusterJob[];
  workspaces: ClusterWorkspaceView[];
  /** The user's other (non-chimaera) Slurm jobs — a count, no controls. */
  other_jobs: { running: number; waiting: number };
  /** The queue couldn't be read this round; states are carried forward. */
  degraded: boolean;
  /** When the queue was last actually asked (epoch ms). */
  queue_at_ms: number;
  config: ClusterConfig;
  /** Startup commands: the cluster's, and each workspace's (by id). */
  startup: { cluster: string; workspaces: Record<string, string> };
}

export interface PartitionChoice {
  name: string;
  default: boolean;
  /** sinfo's limit, raw (`7-00:00:00`, `UNLIMITED`) and in seconds. */
  max_time: string;
  max_time_secs: number | null;
  cpus_per_node: string;
  mem_per_node: string;
  gpus: boolean;
  preemptible: boolean;
  up: boolean;
  /** Accounts that may submit here (empty when the cluster uses none). */
  accounts?: string[];
}

export interface ClusterFacts {
  scheduler: Scheduler;
  version: string;
  partitions: PartitionChoice[];
  accounts: string[];
  default_account: string | null;
  fetched_ms: number;
}

export type StartResult =
  | { kind: "submitted"; job: string; slurm_job_id: string }
  | { kind: "attached"; job: string }
  | {
      kind: "refused";
      /** The scheduler's own words, cleaned — show verbatim. */
      message: string;
      refusal:
        | "batch_not_allowed"
        | "account_required"
        | "qos_required"
        | "constraint_required"
        | "other";
    };

/** One folder's subfolders, for choosing a workspace. */
export interface ClusterDirListing {
  path: string;
  parent?: string | null;
  /** The folder itself is already a workspace: its id. */
  workspace?: string | null;
  folders: { name: string; git: boolean; workspace?: string | null }[];
  truncated: boolean;
}

function shell(): TauriGlobal {
  const t = tauri();
  if (t === null) throw new Error("not running in the native shell");
  return t;
}

/**
 * The cluster page's data in one ssh exec. The queue itself is asked at most
 * once a minute per host (a cached read fills in between).
 */
export async function clusterOverview(alias: string): Promise<ClusterOverview> {
  return shell().core.invoke<ClusterOverview>("cluster_overview", { alias });
}

/** Partitions, limits and accounts the start sheet offers (cached a day). */
export async function clusterFacts(alias: string, refresh = false): Promise<ClusterFacts> {
  return shell().core.invoke<ClusterFacts>("cluster_facts", { alias, refresh });
}

/** Add a folder on the cluster as a workspace. */
export async function clusterAddWorkspace(
  alias: string,
  path: string,
  name: string,
): Promise<ClusterWorkspace> {
  return shell().core.invoke<ClusterWorkspace>("cluster_add_workspace", { alias, path, name });
}

/** Take a closed workspace off the list (its folder and chats stay put). */
export async function clusterRemoveWorkspace(alias: string, workspaceId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_remove_workspace", { alias, workspaceId });
}

/** One folder's subfolders on the cluster (`~` and `$VARS` expand there). */
export async function clusterListDir(alias: string, path: string): Promise<ClusterDirListing> {
  return shell().core.invoke<ClusterDirListing>("cluster_list_dir", { alias, path });
}

/**
 * Start a job. `open` = workspaces to open when it starts; `runStartup` =
 * startup commands for this job only; `saveAs` names a setup to remember
 * (and names the job). A partition that refuses batch jobs comes back
 * `refused` with `batch_not_allowed` — retry with `attached`.
 */
export async function clusterStartJob(
  alias: string,
  spec: LaunchSpec,
  open: string[],
  runStartup: string,
  name: string | null,
  saveAs: string | null,
  attached: boolean,
): Promise<StartResult> {
  return shell().core.invoke<StartResult>("cluster_start_job", {
    alias,
    spec,
    open,
    runStartup,
    name,
    saveAs,
    attached,
  });
}

/**
 * Continue a running job in a new one (named by `jobId`, or by a workspace
 * open in it): the same setup unless `spec` says otherwise. When the new job
 * starts, it takes this job's workspaces over and this one stops.
 */
export async function clusterContinueJob(
  alias: string,
  target: { jobId: string } | { workspaceId: string },
  spec: LaunchSpec | null = null,
  runStartup: string | null = null,
): Promise<StartResult> {
  return shell().core.invoke<StartResult>("cluster_continue_job", {
    alias,
    jobId: "jobId" in target ? target.jobId : null,
    workspaceId: "workspaceId" in target ? target.workspaceId : null,
    spec,
    runStartup,
  });
}

/** Stop a job (every workspace in it saves its chats first). */
export async function clusterStopJob(alias: string, jobId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_stop_job", { alias, jobId });
}

/** Forget an ended job's line. */
export async function clusterDismissJob(alias: string, jobId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_dismiss_job", { alias, jobId });
}

/**
 * Open a workspace's window: where it's open, else in job `jobId` (which the
 * page chose). Resolves once the window is up.
 */
export async function clusterOpen(
  alias: string,
  workspaceId: string,
  jobId: string | null = null,
): Promise<void> {
  await shell().core.invoke<void>("cluster_open", { alias, workspaceId, jobId });
}

/** Close a workspace in its job (it saves its chats). */
export async function clusterClose(alias: string, workspaceId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_close", { alias, workspaceId });
}

/** Move an open workspace to another running job; its chats and windows follow. */
export async function clusterMove(alias: string, workspaceId: string, jobId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_move", { alias, workspaceId, jobId });
}

/** Open a workspace when a job that is still waiting starts. */
export async function clusterQueueOpen(alias: string, workspaceId: string, jobId: string): Promise<void> {
  await shell().core.invoke<void>("cluster_queue_open", { alias, workspaceId, jobId });
}

/** Save startup commands: the cluster's (`workspaceId` null) or one workspace's. */
export async function clusterSetStartup(
  alias: string,
  workspaceId: string | null,
  text: string,
): Promise<void> {
  await shell().core.invoke<void>("cluster_set_startup", { alias, workspaceId, text });
}

/** Forget a saved setup. */
export async function clusterForgetSetup(alias: string, name: string): Promise<void> {
  await shell().core.invoke<void>("cluster_forget_setup", { alias, name });
}

/** Save what agents on this cluster are told about its rules. */
export async function clusterSetAgentRules(alias: string, rules: AgentRules): Promise<void> {
  await shell().core.invoke<void>("cluster_set_agent_rules", { alias, rules });
}

/** The warned per-host override: allow chimaera on this cluster's login node. */
export async function clusterSetLoginServe(alias: string, on: boolean): Promise<HostState> {
  return shell().core.invoke<HostState>("cluster_set_login_serve", { alias, on });
}

/** Say a host isn't a cluster after all (`on`), or is one again. */
export async function setNotCluster(alias: string, on: boolean): Promise<HostState> {
  return shell().core.invoke<HostState>("set_not_cluster", { alias, on });
}

/** SIGTERM a daemon an earlier connect left on the cluster's login node. */
export async function clusterStopLoginDaemon(alias: string): Promise<void> {
  await shell().core.invoke<void>("cluster_stop_login_daemon", { alias });
}

/** Open a terminal-only window with `ssh <alias>` (the login node). */
export async function clusterOpenTerminal(alias: string): Promise<void> {
  await shell().core.invoke<void>("cluster_open_terminal", { alias });
}

/** A cluster's jobs or workspaces changed — refetch. */
export function onClusterChanged(handler: (alias: string) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<{ alias: string }>("cluster-changed", (e) => handler(e.payload.alias));
}

/** Subscribe to connect progress events. Returns an unsubscribe promise. */
export function onConnectProgress(
  handler: (p: ConnectProgress) => void,
): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<ConnectProgress>("connect-progress", (e) => handler(e.payload));
}

/** Live tunnel identity pushed by the shell (health monitor + every successful
 *  connect, including reuse of an existing healthy tunnel). */
export interface HostStatusEvent {
  alias: string;
  /** "down" = the forward stopped answering (remote daemon or ssh died);
   *  "error" = a connect attempt failed (whoever started it);
   *  "ended" = a job window's job left the queue (its composite
   *  `<alias>#job<id>` key only) — `reason` then carries Slurm's state
   *  (TIMEOUT, CANCELLED, FAILED, PREEMPTED, …) or "stopped" when the user
   *  stopped it. A "down" without "ended" is still just a connection blip;
   *  "cluster" = the host now runs workspaces as jobs (no tunnel). */
  status: "connected" | "down" | "error" | "ended" | "cluster";
  /** Local end of the tunnel (may change across a reconnect). */
  local_port: number | null;
  /** New daemon token, on the window's own host's "connected" only — lets a
   *  window re-home if the remote daemon restarted (a job workspace's own
   *  windows get it too: an update reopens it with a new one). Absent on
   *  every other status, on the health monitor's compute "connected", and on
   *  the copy local windows (Home) get. */
  token?: string;
  /** The connect failure, on "error" only — so a home screen that merely
   *  observed the attempt (startup restore) can surface it instead of
   *  showing "connecting" forever. */
  error?: string;
  /** Why a live connection transitioned down (context for the automatic
   *  reconnect, not a failed attempt) — or, on "ended", how the job ended. */
  reason?: string;
  /** Source build now served through this tunnel. */
  build?: string;
  /** On "connected": the login node the tunnel is pinned to (absent = wherever
   *  the alias lands). Every connected event carries it. */
  node?: string;
}

/**
 * Subscribe to tunnel liveness transitions. Scoped by the shell: a remote
 * window gets only its own host's events; local windows (Home) get every
 * host's, without `token`. A handler still filters on its own alias. A
 * remote window uses `down` to arm its reconnect UI and `connected` to
 * re-home when the port/token moved; the home screen uses it to keep host
 * rows live. Returns an unsubscribe.
 */
export function onHostStatus(
  handler: (e: HostStatusEvent) => void,
): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<HostStatusEvent>("host-status", (e) => handler(e.payload));
}

/**
 * Tell the shell what this window now shows so focus-existing can raise it
 * later (the SPA swaps `ws` client-side, invisible to the shell otherwise).
 * `alias` null = the local daemon. No-op in a browser.
 */
export async function reportWindowScope(
  alias: string | null,
  ws: string | null,
  label: string | null,
  detached = false,
): Promise<void> {
  // `detached` is set-only shell-side: true re-asserts a restored detached
  // window's flag (its blob carries dt:1); false never clears anything.
  await tauri()?.core.invoke<void>("report_window_scope", { alias, ws, label, detached });
}

/**
 * Tell the shell which sessions this window has on screen (each pane's
 * active tab). The shell drops a notification about one of them while this
 * window has focus — the user is already looking — and clears their
 * delivered alerts. No-op in a browser.
 */
export async function reportWindowView(visible: string[]): Promise<void> {
  await tauri()?.core.invoke<void>("report_window_view", { visible });
}

/**
 * Tell the shell how many files hold unsaved edits in this window, whenever
 * that changes. The shell decides a window close or the app's quit from this
 * count without asking the page first, so a window with nothing unsaved
 * closes with no prompt. No-op in a browser (beforeunload guards there).
 */
export async function reportUnsaved(count: number): Promise<void> {
  await tauri()?.core.invoke<void>("report_unsaved", { count });
}

/** Why the shell is asking this window about its unsaved edits. */
export type UnsavedReason = "close" | "quit";

/**
 * The shell held this window's close, or the app's quit, because this window
 * reported unsaved edits. `id` is stable across repeated asks of one prompt;
 * every reply carries it.
 */
export interface UnsavedPrompt {
  id: number;
  reason: UnsavedReason;
}

/**
 * - `shown`: the dialog is up — the page is alive, so the shell waits for the
 *   user instead of treating the window as hung (it proceeds anyway after a
 *   few seconds without this).
 * - `proceed`: every file saved, or Don't save — the close or quit goes ahead.
 * - `cancel`: keep the window; a quit is abandoned.
 */
export type UnsavedReply = "shown" | "proceed" | "cancel";

/** The shell asks about this window's unsaved edits (window-scoped, like onMenu). */
export function onUnsavedPrompt(handler: (p: UnsavedPrompt) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<UnsavedPrompt>("unsaved-prompt", (e) => handler(e.payload));
}

export async function replyUnsaved(id: number, reply: UnsavedReply): Promise<void> {
  await tauri()?.core.invoke<void>("reply_unsaved", { id, reply });
}

/**
 * A notification was clicked and this window should show `sessionId`.
 * Window-scoped: the shell emits to the chosen window's label. No-op
 * unsubscriber in the browser.
 */
export function onFocusSession(handler: (sessionId: string) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<string>("focus-session", (e) => handler(e.payload));
}

/**
 * The session a notification click opened this window for, if any — asked
 * once the `focus-session` listener is live, in case the shell's event beat
 * it. Null in a browser.
 */
export async function takePendingFocus(): Promise<string | null> {
  const t = tauri();
  if (t === null) return null;
  return (await t.core.invoke<string | null>("take_pending_focus")) ?? null;
}

/** OS notification permission as the shell sees it. */
export type NativeNotificationPermission =
  | "granted"
  | "denied"
  | "not_determined"
  | "unsupported";

export async function notificationPermission(): Promise<NativeNotificationPermission> {
  const t = tauri();
  if (t === null) return "unsupported";
  return t.core.invoke<NativeNotificationPermission>("notification_permission");
}

/** Ask the OS for notification permission now (its one-time prompt). */
export async function requestNotificationPermission(): Promise<NativeNotificationPermission> {
  const t = tauri();
  if (t === null) return "unsupported";
  return t.core.invoke<NativeNotificationPermission>("request_notification_permission");
}

/** Open the OS's notification settings for Chimaera (macOS System Settings). */
export async function openNotificationSettings(): Promise<void> {
  await tauri()?.core.invoke<void>("open_notification_settings");
}

/** Post a sample notification (the settings page's "Send test"). */
export async function testNotification(): Promise<void> {
  await tauri()?.core.invoke<void>("test_notification");
}

/**
 * An SSH auth prompt ssh raised while connecting (no tty in the app, so it
 * comes to us via SSH_ASKPASS). `prompt` is ssh's own text — a password ask,
 * or a keyboard-interactive challenge like a Duo passcode/option menu.
 */
export interface AskpassPrompt {
  id: number;
  /** SSH alias of the child that raised this prompt. Null only for legacy or
   *  unscoped helpers, which remain available from the home window. */
  alias?: string | null;
  prompt: string;
}

/** Subscribe to SSH auth prompts. Returns an unsubscribe promise. */
export function onAskpass(handler: (p: AskpassPrompt) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<AskpassPrompt>("ssh-askpass", (e) => handler(e.payload));
}

/**
 * SSH prompts already waiting when this window mounted. The `ssh-askpass`
 * event only reaches windows that exist at emit time — startup window
 * restore starts connecting before the first webview loads, so without this
 * fetch that prompt would be lost and the host stuck "connecting" with
 * nothing to answer.
 */
export async function listAskpass(): Promise<AskpassPrompt[]> {
  const t = tauri();
  if (t === null) return [];
  return t.core.invoke<AskpassPrompt[]>("list_askpass");
}

/**
 * Prompt `id` was resolved somewhere else (answered in another window, or it
 * timed out) — dismiss it here too.
 */
export function onAskpassDone(handler: (id: number) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.event.listen<number>("ssh-askpass-done", (e) => handler(e.payload));
}

/**
 * Whether an SSH auth prompt is currently on screen (set by AskpassModal).
 * The reconnect UI hides while its matching auth prompt owns the interaction,
 * instead of showing a competing status or error beneath the modal.
 */
export const askpassActive = writable(false);

/**
 * Answer prompt `id`. `secret` null cancels it, letting the waiting ssh fail
 * cleanly instead of hanging.
 */
export async function answerAskpass(id: number, secret: string | null): Promise<void> {
  await tauri()?.core.invoke<void>("answer_askpass", { id, secret });
}

/**
 * Native menu actions forwarded to THIS window ("close-view",
 * "new-terminal", "new-agent"). Window-scoped on purpose: the shell emits
 * to the focused window's label, and a window-scoped listener is what
 * receives targeted events. No-op unsubscriber in the browser.
 */
export function onMenu(handler: (action: string) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<string>("menu", (e) => handler(e.payload));
}

/** What the Windows title bar draws for this window (the shell's `menu_state`). */
export interface NativeMenuState {
  /** Settings… is available here (not in a login-node terminal window). */
  settings: boolean;
  /** Edit › Paste may run from the menu (a local window). */
  paste: boolean;
  maximized: boolean;
}

/** This window's menu state; null outside the shell or when it cannot answer. */
export async function nativeMenuState(): Promise<NativeMenuState | null> {
  const t = tauri();
  if (t === null) return null;
  return t.core.invoke<NativeMenuState>("menu_state").catch(() => null);
}

/**
 * Run a shell-owned app menu item or a window button for THIS window
 * (`menu_action`: New Window, Quit, Reload Window, Help's pages, Check for
 * Updates, About, Close Window, Minimize, Maximize, the Edit keys). False when it was refused.
 */
export async function nativeMenuAction(action: string): Promise<boolean> {
  const t = tauri();
  if (t === null) return false;
  try {
    await t.core.invoke<void>("menu_action", { action });
    return true;
  } catch {
    return false;
  }
}

/** Tell the shell whether this window's title bar is showing, so its
 *  caption-button window lies over the buttons only then (Windows;
 *  `title_bar_shown`): never over an HTML fullscreen element or a page
 *  without the bar. */
export async function nativeTitleBarShown(shown: boolean): Promise<void> {
  await tauri()?.core.invoke<void>("title_bar_shown", { shown }).catch(() => {});
}

/** The caption button under the pointer and the one held, as the shell's
 *  caption-button window sees them (Windows; `title_bar.rs`). */
export interface CaptionButtons {
  hover: "minimize" | "maximize" | "close" | null;
  pressed: "minimize" | "maximize" | "close" | null;
}

/** Follow this window's caption buttons (delivered to this window only). */
export function onCaptionButtons(handler: (state: CaptionButtons) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<CaptionButtons>("caption-buttons", (e) => handler(e.payload));
}

/** Close this native window (menu Cmd+W on a home window). */
export function closeThisWindow(): void {
  void tauri()?.window.getCurrentWindow().close();
}

/**
 * Set this native window's OS title. The webview does NOT mirror document.title
 * to the native title, so the SPA pushes it here (workspace + host) as the scope
 * changes. macOS overlay windows keep it as hidden system metadata; browser
 * tabs render document.title normally.
 */
export function setNativeWindowTitle(title: string): void {
  void tauri()?.window.getCurrentWindow().setTitle(title);
}

/**
 * Open a workspace window: a real native window in the shell, a new tab in the
 * browser. `alias` null targets the local daemon; a null `wsId` opens the
 * host's home screen (workspace choice happens there). Unless `newWindow`, an
 * existing window already showing this `(alias, wsId)` is raised instead of
 * duplicated.
 */
export async function openWindow(
  alias: string | null,
  wsId: string | null,
  newWindow = false,
): Promise<void> {
  const t = tauri();
  if (t !== null) {
    await t.core.invoke<void>("open_window", { alias, wsId, newWindow });
    return;
  }
  // Browser: only the local origin is reachable (remote tunnels are the
  // shell's job); compose the fragment the same way `chimaera connect` does.
  const token = getToken();
  const params = new URLSearchParams();
  if (token !== null) params.set("token", token);
  if (wsId !== null) params.set("ws", wsId);
  // `window.open` clones the opener's sessionStorage into the new browsing
  // context. Without an explicit fresh id, both tabs therefore persist into
  // the same daemon-side view-state key and overwrite each other's layouts.
  params.set("win", `w-${crypto.randomUUID()}`);
  const host = getHostLabel();
  if (host !== "local") params.set("host", host);
  const job = getJobContext();
  if (job !== null) {
    params.set("job", job.jobId);
    if (job.node !== null) params.set("node", job.node);
    if (job.cws !== null) params.set("cws", job.cws);
  }
  const hash = params.size > 0 ? `#${params.toString()}` : "";
  // The hash now carries every piece of per-window state, so severing opener
  // access is safe and avoids coupling the two app tabs.
  window.open(`${location.origin}/${hash}`, "_blank", "noopener");
}

/**
 * Navigate the unused native launcher to local Home, a connected remote detail,
 * or a workspace on that daemon. A workspace consumes the launcher and becomes
 * an ordinary workbench; the next New Window can then create a fresh Home.
 */
export async function navigateHome(alias: string | null, wsId: string | null = null): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("Home navigation requires the native shell");
  await t.core.invoke<void>("navigate_home", { alias, wsId });
}

/**
 * Native half of pane detach: a real OS window booting on a PRE-SEEDED
 * window id (the caller PUT the `dt:1` solo layout blob under `winId`
 * first). `at` is the drop point in THIS window's client coords plus the
 * desired inner size — the shell lifts them into screen space itself; it
 * never trusts webview screen coordinates. The shell also derives the host
 * from this window's registered scope, so there is no alias parameter.
 */
export async function openDetachedWindow(
  wsId: string,
  winId: string,
  at: { x: number; y: number; w: number; h: number },
): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not in the native shell");
  // `at` is one nested argument (the command takes a DetachAt struct) — a
  // flat spread would fail Tauri's per-key argument extraction.
  await t.core.invoke<void>("open_detached_window", {
    wsId,
    winId,
    at: { x: at.x, y: at.y, width: at.w, height: at.h },
  });
}

// --- cross-window drag / adopt (shell-routed; see crossWindow.ts) ----------

/** A sibling window tabs can move to (list_scope_windows / the tray). */
export interface ScopeWindow {
  win_id: string;
  label: string;
  detached: boolean;
}

/** An `xdrag` event targeted at THIS window, coords in its client px. */
export interface XdragEvent {
  phase: "over" | "leave" | "drop";
  x?: number;
  y?: number;
  transfer?: number;
  payload?: unknown;
}

/** Track an out-of-window drag: resolves whether a sibling window is under
 *  the pointer (client coords — the shell owns the screen-space math).
 *  `drag` fences late frames: a track for an already-ended drag is ignored
 *  shell-side, so it can never re-light a target a cancel just cleared.
 *  Rejections degrade to "nothing there" — this runs per animation frame. */
export async function dragTrack(x: number, y: number, drag: number): Promise<boolean> {
  try {
    return (await tauri()?.core.invoke<boolean>("drag_track", { x, y, drag })) ?? false;
  } catch {
    return false;
  }
}

/** Route the release. `transfer` is SENDER-minted (see mintTransfer) so the
 *  ledger is armed before this call — the target's ack can never beat the
 *  entry it resolves against. */
export async function dragDrop(
  x: number,
  y: number,
  drag: number,
  transfer: number,
  payload: unknown,
): Promise<{ routed: boolean }> {
  return (
    (await tauri()?.core.invoke<{ routed: boolean }>("drag_drop", {
      at: { x, y },
      drag,
      transfer,
      payload,
    })) ?? { routed: false }
  );
}

export async function dragCancel(drag: number): Promise<void> {
  await tauri()?.core.invoke<void>("drag_cancel", { drag });
}

export async function adoptAck(transfer: number, ok: boolean): Promise<void> {
  await tauri()?.core.invoke<void>("adopt_ack", { transfer, ok });
}

/** Menu-path adopt into the window with stable id `targetWinId`. The
 *  sender-minted `transfer` was armed in the ledger before this call. */
export async function adoptTab(
  targetWinId: string,
  transfer: number,
  payload: unknown,
): Promise<void> {
  const t = tauri();
  if (t === null) throw new Error("not in the native shell");
  await t.core.invoke<void>("adopt_tab", { targetWinId, transfer, payload });
}

export async function listScopeWindows(): Promise<ScopeWindow[]> {
  return (await tauri()?.core.invoke<ScopeWindow[]>("list_scope_windows", {})) ?? [];
}

/** Incoming cross-window drag traffic for THIS window (window-scoped, like
 *  onMenu). No-op unsubscriber in the browser. */
export function onXdrag(handler: (e: XdragEvent) => void): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<XdragEvent>("xdrag", (e) => handler(e.payload));
}

/** Acks for transfers THIS window initiated (drag drops and menu adopts). */
export function onXdragAck(
  handler: (e: { transfer: number; ok: boolean }) => void,
): Promise<() => void> {
  const t = tauri();
  if (t === null) return Promise.resolve(() => {});
  return t.webviewWindow
    .getCurrentWebviewWindow()
    .listen<{ transfer: number; ok: boolean }>("xdrag-ack", (e) => handler(e.payload));
}

/**
 * Browser half of pane detach: a popup window booting on a PRE-SEEDED window
 * id (the caller PUT the solo layout blob under `winId` first — same
 * sessionStorage-clone defense as openWindow, the id just isn't fresh-minted
 * here). Position/size are best-effort screen coords from the drop point.
 * Returns false when a popup blocker ate it, so the caller keeps the tabs —
 * which is why this opens WITH an opener (a `noopener` open always returns
 * null and would make a block undetectable); the handle's opener is severed
 * right after, keeping the two windows as uncoupled as openWindow's.
 */
export function openDetachedPopup(
  winId: string,
  wsId: string,
  at: { x: number; y: number; w: number; h: number },
): boolean {
  const token = getToken();
  const params = new URLSearchParams();
  if (token !== null) params.set("token", token);
  params.set("ws", wsId);
  params.set("win", winId);
  // dt=1 is how the child knows it is a solo window BEFORE its layout blob
  // loads (no workspace-mirror fallback), and what triggers its purge of the
  // chat-draft keys this auxiliary context cloned from us.
  params.set("dt", "1");
  const host = getHostLabel();
  if (host !== "local") params.set("host", host);
  const job = getJobContext();
  if (job !== null) {
    params.set("job", job.jobId);
    if (job.node !== null) params.set("node", job.node);
    if (job.cws !== null) params.set("cws", job.cws);
  }
  const features = [
    "popup=yes",
    `width=${Math.round(at.w)}`,
    `height=${Math.round(at.h)}`,
    `left=${Math.round(at.x)}`,
    `top=${Math.round(at.y)}`,
  ].join(",");
  const popup = window.open(`${location.origin}/#${params.toString()}`, "_blank", features);
  if (popup === null) return false;
  popup.opener = null;
  return true;
}
