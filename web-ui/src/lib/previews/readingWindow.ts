import { readingPlace } from "./readingPlace";

/**
 * Large reading documents retain their nodes in memory, but only blocks near
 * the viewport stay in the live DOM. Inherited pane flags otherwise restyle
 * hundreds of thousands of inline nodes on every tab switch in WebKit.
 * Exact, same-tag placeholders preserve block geometry and scroll position.
 * Only noninteractive prose paragraphs are windowed: keyboard targets,
 * lists/tables, and asynchronous image/math content stay connected.
 *
 * Two hosts: the `readingWindow` action over the daemon-rendered fallback
 * (`{@html}`), and the client renderer, which drives `createReadingWindow`
 * itself — every windowed node must be back in place (`restore`) before it
 * reconciles the article, and `schedule` re-windows once it has.
 */
export interface ReadingWindow {
  /** Put every windowed block back and stop windowing until `schedule`. */
  restore(): void;
  /** Re-measure and window the article on the next frame. */
  schedule(): void;
  destroy(): void;
}

export function createReadingWindow(root: HTMLElement): ReadingWindow {
  interface Block {
    node: HTMLElement;
    placeholder: HTMLElement;
    shown: boolean;
  }
  const scroll = root.closest<HTMLElement>(".md-scroll");
  const layer = root.closest<HTMLElement>(".layer");
  let blocks: Block[] = [];
  let targets = new WeakMap<Element, Block>();
  let frame = 0;
  let width = 0;
  let place: ReturnType<typeof readingPlace> = null;
  let settle = 0;
  let measuredWidth = 0;
  let pendingReflow = false;
  let selecting = false;
  let finding = false;
  let printing = false;

  function show(block: Block): void {
    if (block.shown || !root.contains(block.placeholder)) return;
    observer.unobserve(block.placeholder);
    block.placeholder.replaceWith(block.node);
    block.shown = true;
    observer.observe(block.node);
  }

  const observer = new IntersectionObserver((entries) => {
    if (selecting || finding || printing) return;
    const hide: Array<{ block: Block; height: number }> = [];
    // Read all departing geometry before changing any nodes.
    for (const entry of entries) {
      const block = targets.get(entry.target);
      if (!block || entry.target !== (block.shown ? block.node : block.placeholder)) continue;
      if (!entry.isIntersecting && block.shown) {
        if (block.node.contains(document.activeElement)) continue;
        hide.push({ block, height: entry.boundingClientRect.height });
      }
    }
    for (const { block, height } of hide) {
      block.placeholder.style.height = `${height}px`;
      observer.unobserve(block.node);
      block.node.replaceWith(block.placeholder);
      block.shown = false;
      observer.observe(block.placeholder);
    }
    for (const entry of entries) {
      const block = targets.get(entry.target);
      if (block && entry.isIntersecting) show(block);
    }
  }, { root: scroll, rootMargin: "1000px 0px" });

  function restoreAll(): void {
    for (const block of blocks) show(block);
  }

  function restore(): void {
    window.clearTimeout(settle);
    measuredWidth = 0;
    cancelAnimationFrame(frame);
    frame = 0;
    observer.disconnect();
    restoreAll();
    observer.disconnect(); // showing re-observes
    blocks = [];
    targets = new WeakMap();
  }

  function schedule(): void {
    restore();
    frame = requestAnimationFrame(() => {
      frame = 0;
      // Small documents need no window. An individual giant paragraph stays
      // readable as ordinary HTML: window boundaries are complete blocks.
      if ((root.textContent?.length ?? 0) < 100_000) return;
      measuredWidth = root.clientWidth;
      if (!measuredWidth) return;
      for (const node of Array.from(root.children)) {
        if (!(node instanceof HTMLElement)) continue;
        // Keep offscreen links and fence copy/scroll controls in the native
        // tab order. Their focus must be able to scroll them into view.
        if (node.tagName !== "P" || node.matches("[tabindex], [contenteditable]") ||
            node.querySelector("a, button, input, select, textarea, [tabindex], [contenteditable], img, [data-math-style]")) continue;
        // Svelte's raw-HTML effect owns its first/last nodes as removal
        // boundaries. Keep both attached so a refresh can replace the range.
        if (node === root.firstChild || node === root.lastChild) continue;
        const placeholder = node.cloneNode(false) as HTMLElement;
        placeholder.removeAttribute("id");
        placeholder.setAttribute("aria-hidden", "true");
        placeholder.inert = true;
        placeholder.style.boxSizing = "border-box";
        placeholder.style.minHeight = "0";
        placeholder.style.overflow = "hidden";
        const block = { node, placeholder, shown: true };
        blocks.push(block);
        targets.set(node, block);
        targets.set(placeholder, block);
        observer.observe(node);
      }
    });
  }

  // Selecting needs the complete text. Pane-scoped Find requests it through
  // onFindVisibility; another pane's search must not materialize this one.
  function onKey(event: KeyboardEvent): void {
    if (layer?.inert || scroll?.classList.contains("hidden")) return;
    if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "a") return;
    if (!(event.target instanceof Node) || !scroll?.contains(event.target)) return;
    selecting = true;
    restoreAll();
  }
  function onSelection(): void {
    const selection = document.getSelection();
    const next = !layer?.inert && selection !== null && !selection.isCollapsed &&
      ((selection.anchorNode !== null && root.contains(selection.anchorNode)) ||
       (selection.focusNode !== null && root.contains(selection.focusNode)) || selection.containsNode(root, true));
    if (next === selecting) return;
    selecting = next;
    if (next) restoreAll();
    else schedule();
  }
  function resume(): void {
    if (!selecting) {
      observer.disconnect();
      for (const block of blocks) observer.observe(block.shown ? block.node : block.placeholder);
    }
  }
  // A split or side panel changes line wrapping without changing
  // scrollTop. Remember the first visible block in the last settled layout.
  function remember(): void {
    if (!scroll || layer?.inert || !width || root.clientWidth !== width) return;
    place = scroll.scrollTop <= 0 ? null : readingPlace(
      root.children.length,
      (i) => root.children[i].getBoundingClientRect(),
      scroll.getBoundingClientRect().top,
    );
  }
  function hold(): void {
    if (!scroll || !place) return;
    const box = root.children[place.index]?.getBoundingClientRect();
    if (!box?.height) return;
    const shift = box.top - scroll.getBoundingClientRect().top - place.offsetAt(box.height);
    if (Math.abs(shift) >= 1) scroll.scrollTop += shift;
  }

  // Restoring every paragraph on each divider frame would defeat the
  // window. Keep the visible paragraphs anchored during the drag and
  // measure off-screen paragraphs once, after the width settles.
  function reflow(): void {
    window.clearTimeout(settle);
    pendingReflow = layer?.inert === true;
    if (pendingReflow) return;
    hold();
    if (!blocks.length || width === measuredWidth) return;
    settle = window.setTimeout(() => {
      if (layer?.inert || !root.clientWidth) return;
      schedule();
      hold();
    }, 140);
  }

  scroll?.addEventListener("scroll", remember, { passive: true });
  const activation = new MutationObserver(() => {
    if (layer?.inert) {
      finding = false;
      selecting = false;
      resume();
    } else if (pendingReflow || (blocks.length && width !== measuredWidth)) {
      reflow();
    }
  });
  if (layer) activation.observe(layer, { attributes: true, attributeFilter: ["inert"] });
  const resize = new ResizeObserver(() => {
    const next = root.clientWidth;
    if (next === width) return;
    const initial = !width;
    width = next;
    // Reading/source mode hides the scroller with display:none.
    if (!width) return;
    if (initial) {
      remember();
      if (!frame && !blocks.length) schedule();
    }
    reflow();
  });
  resize.observe(root);
  function beforePrint(): void {
    printing = true;
    restoreAll();
  }
  function onFindVisibility(event: Event): void {
    const next = (event as CustomEvent<boolean>).detail;
    // A "closed" while already closed must not re-window: schedule() puts
    // every block back first, and the next frame then lays out the whole
    // document again (measured at ~450 ms for 108k inline elements).
    if (next === finding) return;
    finding = next;
    if (finding) restoreAll();
    else schedule();
  }
  function afterPrint(): void {
    printing = false;
    schedule();
  }
  window.addEventListener("beforeprint", beforePrint);
  scroll?.addEventListener("chimaera-find-visibility", onFindVisibility);
  window.addEventListener("afterprint", afterPrint);
  document.addEventListener("keydown", onKey, true);
  document.addEventListener("selectionchange", onSelection);
  schedule();
  return {
    restore,
    schedule,
    destroy() {
      cancelAnimationFrame(frame);
      window.clearTimeout(settle);
      scroll?.removeEventListener("scroll", remember);
      resize.disconnect();
      activation.disconnect();
      observer.disconnect();
      window.removeEventListener("beforeprint", beforePrint);
      scroll?.removeEventListener("chimaera-find-visibility", onFindVisibility);
      window.removeEventListener("afterprint", afterPrint);
      document.removeEventListener("keydown", onKey, true);
      document.removeEventListener("selectionchange", onSelection);
    },
  };
}

/** The action form, for the `{@html}` fallback: any parameter change (a new
 *  render, a text-size step) re-windows. */
export function readingWindow(root: HTMLElement, _metrics?: unknown) {
  const win = createReadingWindow(root);
  return { update: win.schedule, destroy: win.destroy };
}
