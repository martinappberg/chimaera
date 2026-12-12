/**
 * The Windows app's own title bar: the one place that decides it is drawn,
 * its metrics, and the pure parts of its layout and menu.
 *
 * The native Windows window has no title bar and no menu bar
 * (crates/chimaera-app `shell/title_bar.rs`). The page draws one ~34px row
 * instead: the chimaera mark that opens the app menu (top-left), the window's
 * existing first row (the rail's workspace header and the top panes' tab
 * strips, or the focus strip), the free space as a drag area
 * (`app-region: drag`, a real caption through WebView2), and minimize /
 * maximize / close (top-right). macOS keeps its overlay traffic lights,
 * Linux its native frame, and a browser tab stays a browser tab.
 */

import { isNativeShell } from "../net/native";
import { isWindows } from "../shared/keys";
import { topRightPane, type LayoutNode } from "./layout";

/** True in the native Windows app: the page draws the title bar and runs the
 *  menu accelerators WebView2 keeps from the shell. */
export const windowsShell: boolean = typeof window !== "undefined" && isNativeShell() && isWindows;

/** Marks `<html>` with `windows-title-bar` in the native Windows app, which
 *  turns on the row's metrics and drag regions (app.css). */
export function markWindowChrome(): void {
  if (windowsShell) document.documentElement.classList.add("windows-title-bar");
}

/** The title bar's height, in CSS px. Mirrored in the shell's
 *  `title_bar.rs` (`TITLE_BAR_HEIGHT`), whose caption-button window sits
 *  over the page's buttons. */
export const TITLE_BAR_HEIGHT = 34;
/** One caption button's width (Windows 11's), in CSS px; three of them.
 *  Mirrored in `title_bar.rs` (`CAPTION_BUTTON_WIDTH`). */
export const CAPTION_BUTTON_WIDTH = 46;
/** The app-menu button's width at the left of the row, in CSS px. */
export const MENU_BUTTON_WIDTH = 46;

/** A pane's part in the title bar row: its tab strip is in the row
 *  ("top"), and also under the window buttons ("corner"). */
export type TitleBarRole = "top" | "corner" | null;

/**
 * Which panes' tab strips make up the title bar row: every pane touching the
 * stage's top edge, and the one in its top-right corner, under the window
 * buttons. A row split's children both touch the top; a column split's
 * first child does. The corner is `topRightPane`, unless a side panel docked
 * at the window's right edge (kai's, `assistant/AssistantPanel.svelte`) holds
 * it: then no pane is under the buttons, and that panel's header is in the
 * row and leaves the buttons' room as the corner pane's tab bar would (App's
 * `.chipanel` title-row rules).
 */
export function titleBarPanes(root: LayoutNode, sidePanelHoldsCorner = false): { top: Set<string>; corner: string } {
  const top = new Set<string>();
  const walk = (node: LayoutNode): void => {
    if (node.type === "pane") {
      top.add(node.id);
    } else if (node.dir === "row") {
      walk(node.a);
      walk(node.b);
    } else {
      walk(node.a);
    }
  };
  walk(root);
  return { top, corner: sidePanelHoldsCorner ? "" : topRightPane(root).id };
}

/** The role of `paneId` given the title bar's panes. */
export function titleBarRole(panes: { top: Set<string>; corner: string } | null, paneId: string): TitleBarRole {
  if (panes === null || !panes.top.has(paneId)) return null;
  return panes.corner === paneId ? "corner" : "top";
}
