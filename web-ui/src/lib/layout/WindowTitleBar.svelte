<script lang="ts">
  /**
   * The Windows app's title bar controls (`windowChrome.ts`): the chimaera
   * mark that opens the app menu at the row's left, and minimize, maximize /
   * restore and close at its right. Both are fixed over the window's first
   * row, which reserves their room (App's `.windows-title-bar` rules) and
   * makes its free space the drag area. Neither takes focus: a press keeps
   * the focused field, so an Edit item acts on it, as a native menu does.
   *
   * Over the buttons the shell lays a caption window of its own
   * (`title_bar.rs`), so Windows 11's snap layouts appear on the maximize
   * button: it then runs the buttons, and tells the page which one the
   * pointer is over or holds (`caption-buttons`). The page's own click is the
   * path when that window is missing.
   */
  import { onMount } from "svelte";
  import BrandMark from "../shared/BrandMark.svelte";
  import {
    nativeMenuAction,
    nativeMenuState,
    nativeTitleBarShown,
    onCaptionButtons,
    type CaptionButtons,
    type NativeMenuState,
  } from "../net/native";
  import { asyncDisposer } from "../shared/asyncDisposer";
  import AppMenu from "./AppMenu.svelte";
  import { appMenuSections, nextAltAlone, opensAppMenu, PAGE_ITEMS, type AppMenuId, type AppMenuItem } from "./appMenu";

  interface Props {
    /** Runs the page's own items (`PAGE_ITEMS`); absent in a terminal-only window. */
    onPageAction?: (id: AppMenuId) => void;
    /** A terminal has focus: F10 and Alt alone stay with it (htop, mc). */
    terminalFocused?: () => boolean;
  }

  let { onPageAction, terminalFocused = () => false }: Props = $props();

  let shown = $state<NativeMenuState>({ settings: false, paste: false, maximized: false });
  let active = $state(typeof document === "undefined" || document.hasFocus());
  let caption = $state<CaptionButtons>({ hover: null, pressed: null });
  let menuOpen = $state(false);
  let menuKeyboard = $state(false);
  let menuSection = $state<number | null>(null);
  /** What held focus when the menu opened; it gets focus back. */
  let invoker: HTMLElement | null = null;

  const sections = $derived(
    appMenuSections({ settings: shown.settings, paste: shown.paste, pageItems: onPageAction !== undefined }),
  );

  function refresh(): void {
    void nativeMenuState().then((next) => {
      if (next !== null) shown = next;
    });
  }

  onMount(() => {
    refresh();
    let frame = 0;
    const onResize = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(refresh);
    };
    // Focus inside a framed page blurs the window but not the document.
    const onFocusChange = () => queueMicrotask(() => (active = document.hasFocus()));
    let altAlone = false;
    const onKeydown = (e: KeyboardEvent) => {
      altAlone = nextAltAlone(altAlone, e);
      if (opensAppMenu(e, false) && !terminalFocused()) {
        e.preventDefault();
        toggleMenu(true);
      }
    };
    const onKeyup = (e: KeyboardEvent) => {
      const alone = nextAltAlone(altAlone, e);
      altAlone = false;
      if (opensAppMenu(e, alone) && !terminalFocused()) {
        e.preventDefault();
        toggleMenu(true);
      }
    };
    // The shell's caption-button window lies over the buttons only while
    // the bar shows: an HTML fullscreen element (a slide show) covers the
    // whole web view, and its top-right corner must not close the window.
    const showBar = () => void nativeTitleBarShown(document.fullscreenElement === null);
    showBar();
    document.addEventListener("fullscreenchange", showBar);
    const breakAlt = () => (altAlone = false);
    window.addEventListener("resize", onResize);
    window.addEventListener("focus", onFocusChange);
    window.addEventListener("blur", onFocusChange);
    window.addEventListener("blur", breakAlt);
    window.addEventListener("pointerdown", breakAlt, true);
    window.addEventListener("keydown", onKeydown, true);
    window.addEventListener("keyup", onKeyup, true);
    const stopCaption = asyncDisposer(onCaptionButtons((next) => (caption = next)));
    return () => {
      document.removeEventListener("fullscreenchange", showBar);
      void nativeTitleBarShown(false);
      cancelAnimationFrame(frame);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("focus", onFocusChange);
      window.removeEventListener("blur", onFocusChange);
      window.removeEventListener("blur", breakAlt);
      window.removeEventListener("pointerdown", breakAlt, true);
      window.removeEventListener("keydown", onKeydown, true);
      window.removeEventListener("keyup", onKeyup, true);
      stopCaption();
    };
  });

  function toggleMenu(keyboard: boolean): void {
    if (menuOpen) {
      closeMenu(keyboard);
      return;
    }
    const held = document.activeElement;
    invoker = held instanceof HTMLElement && held !== document.body ? held : null;
    menuKeyboard = keyboard;
    menuSection = keyboard ? 0 : null;
    menuOpen = true;
    // The per-window states (Settings, Paste) as of now.
    refresh();
  }

  function closeMenu(refocus: boolean): void {
    menuOpen = false;
    const held = invoker;
    invoker = null;
    if (refocus && held !== null && held.isConnected) held.focus({ preventScroll: true });
  }

  function pick(item: AppMenuItem): void {
    // Focus back first: an Edit key lands in the field that had it, and a
    // dialog the item opens returns focus there.
    closeMenu(true);
    if (PAGE_ITEMS.has(item.id) && onPageAction !== undefined) onPageAction(item.id);
    else void nativeMenuAction(item.id);
  }

  /** A press never moves focus out of the field that has it. */
  function keepFocus(e: PointerEvent): void {
    e.preventDefault();
  }

  const maximizeLabel = $derived(shown.maximized ? "Restore" : "Maximize");
</script>

<div class="title-bar-controls start" class:inactive={!active}>
  <button
    class="title-menu-btn"
    class:open={menuOpen}
    tabindex="-1"
    aria-label="App menu"
    aria-haspopup="menu"
    aria-expanded={menuOpen}
    title="Menu (Alt)"
    onpointerdown={keepFocus}
    onclick={() => toggleMenu(false)}
  >
    <BrandMark size={16} />
    <svg class="chev" viewBox="0 0 16 16" width="8" height="8" aria-hidden="true">
      <path d="M4 6l4 4 4-4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
    </svg>
  </button>
</div>

<div class="title-bar-controls end" class:inactive={!active}>
  <button
    class="caption"
    class:hover={caption.hover === "minimize"}
    class:pressed={caption.pressed === "minimize"}
    tabindex="-1"
    aria-label="Minimize"
    onpointerdown={keepFocus}
    onclick={() => void nativeMenuAction("minimize")}
  ><span class="glyph" aria-hidden="true">&#xE921;</span></button>
  <button
    class="caption"
    class:hover={caption.hover === "maximize"}
    class:pressed={caption.pressed === "maximize"}
    tabindex="-1"
    aria-label={maximizeLabel}
    onpointerdown={keepFocus}
    onclick={() => void nativeMenuAction("toggle-maximize")}
  ><span class="glyph" aria-hidden="true">{shown.maximized ? "\uE923" : "\uE922"}</span></button>
  <button
    class="caption close"
    class:hover={caption.hover === "close"}
    class:pressed={caption.pressed === "close"}
    tabindex="-1"
    aria-label="Close"
    onpointerdown={keepFocus}
    onclick={() => void nativeMenuAction("close-window")}
  ><span class="glyph" aria-hidden="true">&#xE8BB;</span></button>
</div>

{#if menuOpen}
  <AppMenu {sections} openSection={menuSection} keyboard={menuKeyboard} onPick={pick} onClose={closeMenu} />
{/if}

<style>
  .title-bar-controls {
    position: fixed;
    top: 0;
    /* Over every surface, a modal's scrim included: a window can always be
       moved, minimized or closed. Under the app menu (1002). */
    z-index: 1001;
    display: flex;
    height: var(--title-bar-height);
    -webkit-app-region: no-drag;
    user-select: none;
  }

  .start {
    left: 0;
    width: var(--title-menu-width);
  }

  .end {
    right: 0;
  }

  button {
    appearance: none;
    border: 0;
    margin: 0;
    padding: 0;
    background: transparent;
    color: var(--fg);
    font: inherit;
    cursor: default;
    display: flex;
    align-items: center;
    justify-content: center;
    transition: background-color 0.08s linear;
  }

  .title-menu-btn {
    width: 100%;
    height: 100%;
    gap: 3px;
    padding-left: 2px;
    border-radius: 0 0 6px 0;
  }

  .title-menu-btn:hover,
  .title-menu-btn.open {
    background: var(--title-button-hover);
  }

  .title-menu-btn:active {
    background: var(--title-button-press);
  }

  .chev {
    color: var(--muted);
  }

  /* Windows 11's caption buttons: 46px wide, the row's full height. */
  .caption {
    width: 46px;
    height: 100%;
  }

  .glyph {
    font-family: "Segoe Fluent Icons", "Segoe MDL2 Assets";
    font-size: 10px;
    line-height: 1;
    /* The glyphs are drawn for whole pixels. */
    -webkit-font-smoothing: antialiased;
  }

  .caption:hover,
  .caption.hover {
    background: var(--title-button-hover);
  }

  .caption:active,
  .caption.pressed {
    background: var(--title-button-press);
  }

  .caption.close:hover,
  .caption.close.hover {
    background: var(--title-close-hover);
    color: var(--title-close-fg);
  }

  .caption.close:active,
  .caption.close.pressed {
    background: var(--title-close-press);
    color: var(--title-close-press-fg);
  }

  /* High contrast: the system's colours, which would otherwise flatten every
     state to the window's background. A held button keeps an outline. */
  @media (forced-colors: active) {
    button {
      forced-color-adjust: none;
      background: Canvas;
      color: CanvasText;
    }

    .title-menu-btn:hover,
    .title-menu-btn.open,
    .caption:hover,
    .caption.hover,
    .caption.close:hover,
    .caption.close.hover {
      background: Highlight;
      color: HighlightText;
    }

    .title-menu-btn:active,
    .caption:active,
    .caption.pressed,
    .caption.close:active,
    .caption.close.pressed {
      background: Highlight;
      color: HighlightText;
      outline: 1px solid CanvasText;
      outline-offset: -2px;
    }
  }

  /* An inactive window's caption: dimmed glyphs, as Windows draws them. */
  .inactive .glyph,
  .inactive .chev {
    opacity: 0.45;
  }

  .inactive .title-menu-btn :global(svg:not(.chev)) {
    opacity: 0.6;
  }
</style>
