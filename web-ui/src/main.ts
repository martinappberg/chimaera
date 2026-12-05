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
// terminal: none of the workbench around it. Only that window needs its
// code, so it rides its own chunk instead of every window's entry.
const termSession = terminalWindowSession();
if (termSession !== null) {
  const mountPoint = target;
  import("./lib/terminal/TerminalWindow.svelte").then(
    (m) => mount(m.default, { target: mountPoint, props: { sessionId: termSession } }),
    (err: unknown) => {
      console.error("Terminal window failed to load", err);
      mountPoint.textContent = "This terminal couldn't load. Reload the window to try again.";
    },
  );
} else {
  mount(App, { target });
}
