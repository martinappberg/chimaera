<script lang="ts">
  /**
   * A terminal-only window (the `term=` hash param): one daemon session and
   * none of the workbench around it — no rail, tabs, dashboard or file tree.
   * The cluster page's login-node terminal (an `ssh <cluster>` shell in the
   * app's hidden workspace) opens here; the native app ends that session
   * when this window closes. Links stay off: paths and addresses printed on
   * the login node mean nothing on this machine.
   */
  import { onMount } from "svelte";
  import * as pool from "./termPool";
  import Terminal from "./Terminal.svelte";
  import { listSessions } from "../workspace/sessions";
  import { loadSettings } from "../settings/store.svelte";
  import { closeThisWindow, isNativeShell, nativeMenuAction } from "../net/native";
  import { isMac, isTerminalKeyTarget, windowKey } from "../shared/keys";
  import { reloadWindow } from "../layout/windowReload";
  import { focusOnMount } from "../shared/focusOnMount";
  import ContextMenuHost from "../shared/ContextMenuHost.svelte";
  import type WindowTitleBar from "../layout/WindowTitleBar.svelte";
  import { windowsShell } from "../layout/windowChrome";

  let { sessionId }: { sessionId: string } = $props();

  /** The session's name ("<cluster> · login node"), once listed. */
  let name = $state("");
  /** The session is gone: its shell exited (ssh closed) or never existed. */
  let ended = $state(false);
  /** The macOS overlay titlebar needs its own drag lane beside the lights. */
  const overlayChrome = isNativeShell() && isMac;

  /** The Windows title bar's controls: their own chunk, as in App. */
  let TitleBarView = $state<typeof WindowTitleBar | null>(null);

  onMount(() => {
    if (windowsShell) {
      import("../layout/WindowTitleBar.svelte").then(
        (m) => (TitleBarView = m.default),
        (err: unknown) => console.error("title bar failed to load", err),
      );
    }
    pool.initPool({
      onTitle: () => {},
      onExited: (id) => {
        if (id === sessionId) ended = true;
      },
      onSocketError: (id, message) => {
        if (id === sessionId && message === "unauthorized") ended = true;
      },
      onSelection: () => {},
      onPaste: () => {},
      linkContext: () => ({ cwd: null, root: null, workspaceId: null }),
      onOpenPath: () => {},
      onOpenUrl: () => {},
      onUrlMenu: () => {},
      plainText: true,
    });
    // Theme and terminal font from the daemon's settings, like any window.
    void loadSettings();
    listSessions()
      .then((list) => {
        const session = list.find((s) => s.id === sessionId);
        if (session === undefined || !session.alive) ended = true;
        else name = session.name;
      })
      .catch(() => {
        // An unreachable daemon: the terminal's own socket reports it.
      });
    return () => pool.disposePool();
  });

  $effect(() => {
    document.title = name !== "" ? name : "chimaera";
  });

  /** Reload Window's F5 and Toggle Full Screen's F11, as App runs them
   *  (`windowKey`): no native accelerator carries them, so the page does,
   *  in capture, and only while focus is not in the terminal, which keeps
   *  both for its program. No App gate here, so the reload is plain: this
   *  window holds no edits or drafts to lose. */
  function onWindowKey(e: KeyboardEvent): void {
    if (!isNativeShell()) return;
    const command = windowKey(e, isTerminalKeyTarget(e.target));
    if (command === null) return;
    e.preventDefault();
    e.stopPropagation();
    if (command === "reload-window") reloadWindow();
    else void nativeMenuAction("fullscreen");
  }

  function close(): void {
    if (isNativeShell()) closeThisWindow();
    else window.close();
  }
</script>

<svelte:window onkeydowncapture={onWindowKey} />

<div class="term-window" class:overlay-chrome={overlayChrome} class:windows-chrome={windowsShell}>
  {#if windowsShell}
    <!-- Windows: the page's own title bar row (layout/windowChrome.ts),
         with the session's name in its drag area; the controls follow it
         (WebView2 orders drag regions by the document, see App). -->
    <div class="lane" data-title-drag>
      <span class="title">{name}</span>
    </div>
  {:else if overlayChrome}
    <div class="lane" data-tauri-drag-region>
      <span class="title" data-tauri-drag-region>{name}</span>
    </div>
  {/if}
  <div class="stage">
    <Terminal {sessionId} focused={!ended} />
  </div>
  {#if TitleBarView !== null}<TitleBarView terminalFocused={() => true} />{/if}
  {#if ended}
    <div class="ended" role="status">
      <span class="copy">This session ended.</span>
      <button class="opt primary" use:focusOnMount onclick={close}>Close window</button>
    </div>
  {/if}
</div>

<ContextMenuHost />

<style>
  .term-window {
    position: fixed;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
    color: var(--fg);
  }

  .lane {
    flex: 0 0 32px;
    display: flex;
    align-items: center;
    justify-content: center;
    /* Clear the traffic lights on the left; keep the title centred. */
    padding: 0 82px;
    user-select: none;
  }

  .title {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    font-size: var(--text-sm);
    color: var(--muted);
  }

  .stage {
    position: relative;
    flex: 1;
    min-height: 0;
    margin: 4px 6px 6px 10px;
  }

  .overlay-chrome .stage {
    margin-top: 0;
  }

  /* Leaves the app-menu mark's and the window buttons' room. */
  .windows-chrome .lane {
    flex-basis: var(--title-bar-height);
    justify-content: flex-start;
    padding: 0 var(--title-controls-width) 0 calc(var(--title-menu-width) + 6px);
  }

  .windows-chrome .stage {
    margin-top: 0;
  }

  .ended {
    flex: 0 0 auto;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 12px;
    border-top: 1px solid var(--edge);
    background: var(--bg);
    font-size: var(--text-sm);
  }

  .copy {
    color: var(--muted);
  }
</style>
