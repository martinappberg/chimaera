<script lang="ts">
  /**
   * The Windows title bar's app menu: File, Edit, View, Window and Help
   * (`appMenu.ts`) as a cascading menu hung under the chimaera mark. Drawn as
   * the app's context menu is (`overlay-surface` / `overlay-row`, the same
   * separators and roving active row), with a menu bar's keyboard: ↑/↓ move,
   * → or Enter opens a submenu and ←/Escape leaves it, → and ← in a submenu
   * step to the next or previous one, Home/End, a letter jumps to the next
   * row it starts, Enter or Space picks. Focus goes back to whatever held it
   * at open before a pick runs, so an Edit key lands in that field.
   *
   * Focus stays on the open panel and names its marked row through
   * `aria-activedescendant`, as the context menu does, so a screen reader
   * reads each row the keys move to; a submenu is labelled by, and
   * controlled from, its section's row.
   */
  import { onMount, tick } from "svelte";
  import { rowLabels, stepRow, typeAhead, type AppMenuItem, type AppMenuSection } from "./appMenu";

  interface Props {
    sections: AppMenuSection[];
    /** The open section when opened from the keyboard (Alt, F10, Enter). */
    openSection: number | null;
    /** Opened from the keyboard: the first row starts active. */
    keyboard: boolean;
    onPick: (item: AppMenuItem) => void;
    /** Closed without a pick; `refocus` when a key closed it. */
    onClose: (refocus: boolean) => void;
  }

  let { sections, openSection, keyboard, onPick, onClose }: Props = $props();

  let rootEl = $state<HTMLElement | null>(null);
  let subEl = $state<HTMLElement | null>(null);
  /** The highlighted top-level row (a section). */
  let top = $state(0);
  /** The open submenu's section, or null. */
  let sub = $state<number | null>(null);
  /** The highlighted row in the open submenu; -1 for none. */
  let row = $state(-1);
  /** Where the submenu hangs: beside its section's row. */
  let subTop = $state(0);
  let subLeft = $state(0);
  /** Keyboard focus is in the submenu (else in the top level). */
  let inSub = $state(false);
  /** The keyboard has moved in the section list: its row shows marked. */
  let keyed = $state(false);

  const sectionId = (i: number) => `app-menu-section-${i}`;
  const rowId = (i: number) => `app-menu-row-${i}`;
  const topMarked = $derived(keyed || sub !== null);

  // Seeded once per mount; later changes are the user's. From the keyboard
  // (Alt, F10) the section list takes the keys with its first row marked, as
  // a menu bar's first menu is: a letter, an arrow or Enter goes on from there.
  onMount(() => {
    top = openSection ?? 0;
    keyed = keyboard;
    rootEl?.focus();
  });

  // A resize or window blur invalidates the anchor — close, as the context
  // menu does. A press outside both panels (and the mark, which toggles)
  // closes and leaves focus to the press. Escape leaves a submenu first, then
  // the menu, and never reaches the surface behind (capture, as `dismiss`).
  $effect(() => {
    const close = () => onClose(false);
    const onDown = (e: PointerEvent) => {
      if (e.target instanceof Element && e.target.closest(".app-menu, .title-menu-btn") !== null) return;
      onClose(false);
    };
    const onEscape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      if (sub !== null && inSub) closeSub();
      else onClose(true);
    };
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    window.addEventListener("pointerdown", onDown, true);
    window.addEventListener("keydown", onEscape, true);
    return () => {
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
      window.removeEventListener("pointerdown", onDown, true);
      window.removeEventListener("keydown", onEscape, true);
    };
  });

  async function openSub(index: number, focus: boolean): Promise<void> {
    sub = index;
    row = focus ? stepRow(sections[index].entries, -1, 1) : -1;
    inSub = focus;
    await tick();
    const anchor = rootEl?.querySelector<HTMLElement>(`[data-section="${index}"]`);
    const panel = subEl;
    if (anchor == null || panel == null) return;
    const a = anchor.getBoundingClientRect();
    const p = panel.getBoundingClientRect();
    // Beside the row, its first item level with it (the surface's 4px pad),
    // flipped left or lifted when it would leave the window.
    subLeft = a.right + 2 + p.width > window.innerWidth - 4 ? Math.max(4, a.left - p.width - 2) : a.right + 2;
    subTop = Math.max(4, Math.min(a.top - 5, window.innerHeight - p.height - 4));
    if (focus) panel.focus();
  }

  function closeSub(): void {
    sub = null;
    row = -1;
    inSub = false;
    rootEl?.focus();
  }

  function pick(entry: AppMenuItem): void {
    if (!entry.enabled) return;
    onPick(entry);
  }

  function onTopKey(e: KeyboardEvent): void {
    const n = sections.length;
    // Opened by a click: the first arrow marks the first (or last) row.
    const fresh = !keyed && sub === null;
    keyed = true;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const down = e.key === "ArrowDown";
      top = fresh ? (down ? 0 : n - 1) : (top + (down ? 1 : -1) + n) % n;
      if (sub !== null) void openSub(top, false);
    } else if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      top = e.key === "Home" ? 0 : n - 1;
    } else if (e.key === "ArrowRight" || e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      void openSub(top, true);
    } else if (e.key === "Tab") {
      e.preventDefault();
      onClose(true);
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const at = typeAhead(
        sections.map((s) => s.label),
        top,
        e.key,
      );
      if (at >= 0) {
        e.preventDefault();
        top = at;
        void openSub(at, true);
      }
    }
    // Escape: the dismiss action.
  }

  function onSubKey(e: KeyboardEvent): void {
    if (sub === null) return;
    const entries = sections[sub].entries;
    e.stopPropagation();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      row = stepRow(entries, row, e.key === "ArrowDown" ? 1 : -1);
    } else if (e.key === "Home") {
      e.preventDefault();
      row = stepRow(entries, -1, 1);
    } else if (e.key === "End") {
      e.preventDefault();
      row = stepRow(entries, -1, -1);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      closeSub();
    } else if (e.key === "ArrowRight") {
      // A menu bar's habit: on to the next menu.
      e.preventDefault();
      top = (sub + 1) % sections.length;
      void openSub(top, true);
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      const entry = entries[row];
      if (entry !== undefined && entry !== "separator") pick(entry);
    } else if (e.key === "Tab") {
      e.preventDefault();
      onClose(true);
    } else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
      const at = typeAhead(rowLabels(entries), row, e.key);
      if (at >= 0) {
        e.preventDefault();
        row = at;
      }
    }
  }
</script>

<div
  class="app-menu overlay-surface"
  role="menu"
  aria-label="App menu"
  aria-orientation="vertical"
  aria-activedescendant={topMarked ? sectionId(top) : undefined}
  tabindex="-1"
  bind:this={rootEl}
  onkeydown={onTopKey}
  oncontextmenu={(e) => e.preventDefault()}
>
  {#each sections as section, i (section.label)}
    <button
      class="overlay-row app-menu-row"
      class:active={i === top && topMarked && (!inSub || sub === i)}
      class:open={sub === i}
      role="menuitem"
      aria-haspopup="menu"
      aria-expanded={sub === i}
      aria-controls={sub === i ? "app-submenu" : undefined}
      id={sectionId(i)}
      tabindex="-1"
      data-section={i}
      onpointerenter={() => {
        top = i;
        void openSub(i, false);
      }}
      onclick={() => void openSub(i, true)}
    >
      <span class="label">{section.label}</span>
      <svg class="more" viewBox="0 0 16 16" width="10" height="10" aria-hidden="true">
        <path d="M6 4l4 4-4 4" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
    </button>
  {/each}
</div>

{#if sub !== null}
  {@const entries = sections[sub].entries}
  <div
    class="app-menu app-submenu overlay-surface"
    id="app-submenu"
    role="menu"
    aria-labelledby={sectionId(sub)}
    aria-activedescendant={row >= 0 ? rowId(row) : undefined}
    tabindex="-1"
    bind:this={subEl}
    style:left={`${subLeft}px`}
    style:top={`${subTop}px`}
    onkeydown={onSubKey}
    oncontextmenu={(e) => e.preventDefault()}
  >
    {#each entries as entry, i (i)}
      {#if entry === "separator"}
        <div class="app-menu-sep" role="separator"></div>
      {:else}
        <button
          class="overlay-row app-menu-row"
          class:active={i === row}
          role="menuitem"
          id={rowId(i)}
          tabindex="-1"
          disabled={!entry.enabled}
          title={entry.enabled ? undefined : entry.hint}
          onpointerenter={() => {
            if (entry.enabled) {
              row = i;
              inSub = true;
            }
          }}
          onclick={() => pick(entry)}
        >
          <span class="label">{entry.label}</span>
          {#if entry.shortcut !== ""}<kbd class="shortcut">{entry.shortcut}</kbd>{/if}
        </button>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .app-menu {
    position: fixed;
    /* Above the title bar's own layer (window buttons). */
    z-index: 1002;
    top: 36px;
    left: 4px;
    min-width: 172px;
    outline: none;
    max-height: calc(100vh - 8px);
    overflow-y: auto;
    scrollbar-width: thin;
  }

  .app-submenu {
    min-width: 236px;
  }

  .app-menu-row {
    display: flex;
    align-items: center;
    gap: 24px;
    white-space: nowrap;
  }

  .label {
    flex: 1;
    min-width: 0;
  }

  .shortcut {
    font: inherit;
    font-size: var(--text-xs);
    color: var(--muted);
    background: none;
    border: 0;
    padding: 0;
  }

  .more {
    color: var(--muted);
  }

  /* The roving active row: keyboard and hover share one highlight, as in
     the context menu; an open section stays marked while its submenu has
     the keyboard. */
  .app-menu-row.active,
  .app-menu-row.open {
    background: var(--row-hover);
  }

  .app-menu-row:disabled {
    opacity: 0.45;
    cursor: default;
  }

  .app-menu-row:disabled:hover {
    background: none;
  }

  .app-menu-sep {
    height: 1px;
    margin: 4px 6px;
    background: var(--edge);
  }
</style>
