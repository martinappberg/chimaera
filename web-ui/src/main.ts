import { mount } from "svelte";
// JetBrains Mono, bundled (woff2 assets ship inside the daemon binary — no
// CDN, air-gapped clusters included). Latin + latin-ext at the three weights
// the terminal and UI accents use; box-drawing glyphs come from xterm's own
// custom-glyph renderer, and other scripts fall back to the system mono.
import "@fontsource/jetbrains-mono/latin-400.css";
import "@fontsource/jetbrains-mono/latin-500.css";
import "@fontsource/jetbrains-mono/latin-600.css";
import "@fontsource/jetbrains-mono/latin-ext-400.css";
import "@fontsource/jetbrains-mono/latin-ext-500.css";
import "@fontsource/jetbrains-mono/latin-ext-600.css";
import "./app.css";
import App from "./App.svelte";
import { markWindowChrome } from "./lib/layout/windowChrome";
import { installReloadHook } from "./lib/layout/windowReload";
import { terminalWindowSession } from "./lib/net/api";

// Before mount: the native Reload Window must still reach a window whose App
// fails to boot.
installReloadHook();
// Before mount: the first paint already leaves the title bar's row free.
markWindowChrome();

// The native Reload Window (menu.rs RELOAD_WINDOW_JS) reads this mount point
// to tell a page that never booted from an older UI without the hook.
const target = document.getElementById("app");
if (!target) {
  throw new Error("missing #app mount point");
}

// A terminal-only window (a cluster's login-node terminal) is just that
// terminal: none of the workbench around it. Its own chunk on every
// platform: the entry bundle is one file for all of them, and with the
// Windows title bar it no longer fit its 500 kB budget with this rare window
// type inside. A chunk that fails to load says so in the window, as App's
// title bar import logs its failure.
const termSession = terminalWindowSession();
const app = termSession !== null ? null : mount(App, { target });
if (termSession !== null) {
  import("./lib/terminal/TerminalWindow.svelte").then(
    (m) => mount(m.default, { target, props: { sessionId: termSession } }),
    (err: unknown) => {
      console.error("terminal window failed to load", err);
      target.textContent = "This terminal window could not load. Reload the window to try again.";
    },
  );
}

export default app;
