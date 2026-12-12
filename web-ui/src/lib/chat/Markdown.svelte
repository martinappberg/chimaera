<script module lang="ts">
  import DOMPurify from "dompurify";
  import { marked } from "marked";
  import { chatMarkedExtensions } from "./markedExtensions";
  import { embedsAsSlide } from "./artifacts";
  import {
    HELD_REVEAL_MS,
    describeBlock,
    mayBeImageOpening,
    SLIDE_HOVER_BELOW_PX,
    slideSizes,
    type BlockView,
    type InlineView,
    type SlideSize,
  } from "./slideRuns";

  marked.use(...chatMarkedExtensions);

  // Agent markdown is untrusted model output rendered into the workbench DOM.
  // External links are a phishing / navigate-the-SPA-away vector, so force
  // every http(s) anchor to open in a new tab with no opener handle. Registered
  // once per module (the hook is global to DOMPurify); the per-call config
  // below forbids style tags so injected CSS can't restyle the whole workbench
  // (spoofing permission prompts, hiding controls).
  DOMPurify.addHook("afterSanitizeAttributes", (node) => {
    if (node instanceof Element && node.tagName === "A" && node.hasAttribute("href")) {
      if (/^https?:/i.test(node.getAttribute("href") ?? "")) {
        node.setAttribute("target", "_blank");
        node.setAttribute("rel", "noopener noreferrer");
      }
    }
    // The slide layout's classes are this component's to give (`md-slide-row`
    // and `md-slide-br` below, the sizes after render): one written into the
    // reply's own HTML would lay a paragraph out as slides, or hide its
    // pictures. A parent is sanitized before its children, so what the
    // image branch below adds to it is kept.
    if (deferLocalImages && node instanceof Element && node.classList.length > 0) {
      for (const c of [...node.classList]) if (c.startsWith("md-slide")) node.classList.remove(c);
    }
    // A LOCAL image in agent prose (`![](figs/plot.png)`) is an embed, not a
    // URL: left as a src the browser would fetch it against the app's own
    // origin (a broken image, a stray request). Its target moves to a data
    // attribute here, before the HTML can reach the DOM, and the component
    // swaps the inert <img> for an embed card (upgradeEmbeds). Scoped to this
    // component's sanitize calls: the hook is global to DOMPurify.
    if (deferLocalImages && node instanceof Element && node.tagName === "IMG") {
      const src = node.getAttribute("src") ?? "";
      if (src !== "" && !/^(https?:|data:|blob:)/i.test(src) && !src.startsWith("//")) {
        node.removeAttribute("src");
        node.removeAttribute("srcset");
        node.setAttribute("data-md-embed", src);
        if (embedsAsSlide(src)) {
          markSlideBreak(node);
          markSlideRow(node.parentElement);
        }
      }
    }
  });

  /** Most children looked at to call a paragraph a row of slides (a slide
   *  on a line of its own is three: the image, the break, the newline). */
  const SLIDE_ROW_MAX = 256;

  /** The node before `node`, past whitespace-only text. */
  function previousSolid(node: Node): Node | null {
    let n = node.previousSibling;
    while (n !== null && n.nodeType === Node.TEXT_NODE && (n.nodeValue ?? "").trim() === "") n = n.previousSibling;
    return n;
  }

  /**
   * Slides on consecutive lines sit side by side in any paragraph: the line
   * break between two of them is marked here and never drawn, so a strip
   * does not turn into a column when a sentence follows it. `img` is a
   * slide's image being sanitized; what stands before it already was.
   */
  function markSlideBreak(img: Element): void {
    const br = previousSolid(img);
    if (!(br instanceof Element) || br.tagName !== "BR") return;
    const before = previousSolid(br);
    if (!(before instanceof Element) || before.tagName !== "IMG") return;
    if (embedsAsSlide(before.getAttribute("data-md-embed") ?? "")) br.classList.add("md-slide-br");
  }

  /**
   * A paragraph that holds only a deck's slides (`![…](deck.pptx#slide=N)`,
   * one a line or several) is a row of tiles: marked here, in the sanitize
   * pass every render goes through, so the streamed text and the settled
   * text lay it out alike, and the rows of neighbouring paragraphs join
   * into one strip (the class makes the paragraph `display: contents`).
   * Only a class, on a paragraph that is all slide images (and, while it
   * streams, the opening of the next one); an agent that
   * forges the class gets the same harmless layout.
   */
  function markSlideRow(p: Element | null): void {
    if (p === null || p.tagName !== "P" || p.classList.contains("md-slide-row")) return;
    if (p.childNodes.length > SLIDE_ROW_MAX) return;
    for (const child of p.childNodes) {
      if (child.nodeType === Node.TEXT_NODE) {
        const text = (child.nodeValue ?? "").trim();
        // The next slide of a strip, still being written: the paragraph
        // stays a row while it streams in, so the tiles before it hold
        // their places.
        if (text !== "" && !(child === p.lastChild && mayBeImageOpening(text))) return;
        continue;
      }
      if (!(child instanceof Element)) return;
      if (child.tagName === "BR") continue;
      if (child.tagName !== "IMG") return;
      // A sibling not sanitized yet still carries its `src`.
      if (!embedsAsSlide(child.getAttribute("data-md-embed") ?? child.getAttribute("src") ?? "")) return;
    }
    p.classList.add("md-slide-row");
  }
  /** True only inside this component's own `DOMPurify.sanitize` calls. */
  let deferLocalImages = false;
</script>

<script lang="ts">
  import { copyText } from "../shared/clipboard";
  import { copyLabel, copyPayload, decorateCopyTargets } from "../shared/copyDecor";
  import {
    decorateRunTargets,
    fenceLanguage,
    isRunButton,
    runCommandKey,
    runPayload,
    type RunShell,
    type RunTarget,
  } from "./runCommand";
  import { markScrollRegions, watchWidth } from "../shared/scrollRegion";
  import { getSetting } from "../settings/store.svelte";
  import { advanceSegments, type SegmenterState } from "./streamSegments";
  import { RevealLedger } from "./revealLedger";
  import {
    codeSpanRefs,
    hrefRef,
    MISS_TTL_MS,
    menuPoint,
    openResolution,
    reopenResolution,
    type OpenPathFn,
    type PathResolver,
    type Resolution,
  } from "./paths";
  import { extractFileRefs, parseFileRef, revealOf, type FileRef, type FoundRef } from "../shared/fileRef";
  import { activateUrl, isWebUrl, OPEN_BESIDE, urlMenuEntries } from "../shared/urlOpen";
  import { canReferenceFile, REFERENCE_IN_CHAT, referenceHandledFile } from "../shared/fileHandle";
  import { contextMenu } from "../shared/contextMenu.svelte";
  import { safeDecodeUri } from "../previews/files";
  import { getContext, mount, unmount, untrack } from "svelte";
  import { isMissing, parseSizeHint, splitTarget } from "../shared/embed/embed";
  import { mountEmbed } from "../shared/embed/mount.svelte";
  import type { EmbedResolver } from "./embeds";
  import { chipLabels, embedsAsChip } from "./artifacts";
  import { refFragment, type HoverTargets } from "./hoverTargets";
  import { linkReferences, referenceMatcher, referenceSources, relinkNeeded, type RefMatcher } from "../shared/references";
  // Registers the agents' reference source (an `@agent:` id in prose reads
  // as that agent's tag) before any prose here is linked.
  import "./agentMentions";
  import ProseChip from "./ProseChip.svelte";
  import type { Reveal } from "../shared/reveal";
  import { openPath } from "../shared/openPath";
  import { isAbsolute } from "../shared/paths";

  interface Props {
    text: string;
    /** Live streaming block: reveal newly parsed words in fading batches
     *  instead of showing the whole (chunky) text at once. Settled blocks pass
     *  false and render statically. This is TURN state ("this row is the
     *  streaming tail"), deliberately independent of visibility. */
    streaming?: boolean;
    /** False while the owning tab/pane is hidden. A hidden live block FREEZES
     *  in place — no per-chunk work, no ticker, no canonical-parse swap (the
     *  hide-tax) — and resumes with its reveal cursor intact on show. */
    visible?: boolean;
    /** Open a VALIDATED path the prose references — files land in a viewer
     *  pane (at the referenced line), directories in the Finder. */
    onOpenPath?: OpenPathFn;
    /** The chat's path resolver (the daemon validates every candidate):
     *  only real files/dirs get the click affordance. */
    resolvePaths?: PathResolver;
    /** Fired after each streaming reveal batch — lets the host keep the
     *  transcript pinned to the bottom as words grow between wire chunks. */
    onReveal?: () => void;
    /** Resolves local images in the prose (`![](figs/plot.png)`) against
     *  the session's directories, so they render as embed cards. */
    embeds?: EmbedResolver;
    /** The chat's hover registry: resolved path links and document chips
     *  register the file they preview. */
    hoverTargets?: HoverTargets;
  }

  let {
    text,
    streaming = false,
    visible = true,
    onOpenPath,
    resolvePaths,
    onReveal,
    embeds,
    hoverTargets,
  }: Props = $props();

  /** A chat's "run this block in a terminal" (ChatView's context); absent
   *  everywhere else, so no other surface grows Run buttons. */
  const runCommand = getContext<RunTarget | undefined>(runCommandKey);

  /** Ids to chips (knowledge entries and any other reference source):
   *  only with a hover registry to hold them, on settled content. */
  const refMatcher = $derived(hoverTargets !== undefined ? referenceMatcher($referenceSources) : null);

  /** What the settled block was last linked with, and how many ids it left
   *  as text: a registry change re-links it only when that can add a chip
   *  (`relinkNeeded`). Every mounted message of every warm chat hears each
   *  change. */
  let linkedWith: { root: HTMLElement; matcher: RefMatcher; unresolved: number } | null = null;

  function linkRefs(root: HTMLElement): void {
    if (hoverTargets === undefined || refMatcher === null) return;
    const { unresolved } = linkReferences(root, refMatcher, hoverTargets.refs);
    if (root === el) linkedWith = { root, matcher: refMatcher, unresolved };
  }

  /** Slides of decks one message draws live (`![…](deck.pptx#slide=N)`).
   *  Each is a live rendering while it is near the viewport; a message that
   *  embeds more keeps a tile for every one and draws the first this many. */
  const SLIDES_DRAWN_MAX = 24;

  /** Embed slots this component built, each with the (hidden) placeholder
   *  it stands beside and its card. The placeholder belongs to the rendered
   *  HTML, so its leaving the DOM (a re-render, a rewritten stream, the
   *  settle swap) is what retires the slot: the card is destroyed and the
   *  slot removed — even when it sat outside the nodes `{@html}` tracks. */
  const mountedEmbeds = new Map<HTMLElement, { img: HTMLElement; card: { destroy(): void } | null }>();

  function sweepEmbeds(all = false): void {
    for (const [slot, { img, card }] of mountedEmbeds) {
      if (all || !img.isConnected || !slot.isConnected) {
        card?.destroy();
        slot.remove();
        // Detach the hidden <img> placeholder on unmount so Blink's
        // HTMLImageElement::ViewportChangeListener cannot retain the whole
        // detached ChatView subtree across open/close cycles.
        if (all) img.remove();
        mountedEmbeds.delete(slot);
      }
    }
    if (all && el !== null) {
      for (const img of el.querySelectorAll("img[data-md-embed]")) img.remove();
    }
  }

  /** Swap every inert local-image placeholder in `root` (the sanitizer's
   *  `data-md-embed` <img>) for an embed card — or, for a document, a chip
   *  (`embedsAsChip`) — in a slot this component builds. Runs on
   *  settled/closed content only — the per-chunk open tail keeps its
   *  placeholders, so a card never churns with the stream. */
  function upgradeEmbeds(root: HTMLElement): void {
    sweepEmbeds();
    // Slides this message already draws (a streamed reply upgrades one
    // closed segment at a time).
    let slides = 0;
    for (const slot of mountedEmbeds.keys()) if (slot.classList.contains("md-embed-slide")) slides += 1;
    const imgs = Array.from(root.querySelectorAll<HTMLImageElement>("img[data-md-embed]:not(.md-embed-src)"));
    if (imgs.length === 0) return;
    // Chips sharing a name show their folders (`a/README.md`, `b/README.md`).
    const chipPaths = imgs
      .map((img) => img.getAttribute("data-md-embed") ?? "")
      .filter(embedsAsChip)
      .map((t) => safeDecodeUri(splitTarget(t).path));
    const labels = chipLabels([...new Set(chipPaths)]);
    for (const img of imgs) {
      const target = img.getAttribute("data-md-embed") ?? "";
      const { alt, width } = parseSizeHint(img.getAttribute("alt") ?? "");
      const { path, fragment } = splitTarget(target);
      const shown = safeDecodeUri(path);
      const chip = embedsAsChip(target);
      const slide = !chip && embedsAsSlide(target);
      if (slide) slides += 1;
      const slot = document.createElement(chip ? "span" : "div");
      slot.className = chip ? "md-embed md-embed-chip" : slide ? "md-embed md-embed-slide" : "md-embed";
      // The placeholder stays (hidden) rather than being replaced: it may be
      // a top-level node of the settled `{@html}`, whose teardown walks the
      // nodes it inserted.
      img.before(slot);
      img.classList.add("md-embed-src");
      const resolver = embeds;
      if (resolver === undefined && !isAbsolute(shown)) {
        // Nowhere to resolve a relative path: say what was meant, quietly
        // (a line of text, not a tile).
        if (slide) slides -= 1;
        slot.className = "md-embed md-embed-text";
        slot.textContent = alt !== "" ? `${alt} (${shown})` : shown;
        mountedEmbeds.set(slot, { img, card: null });
        continue;
      }
      if (chip) {
        // Without the chat's opener, the workbench's (an embed card's default).
        const open: OpenPathFn = onOpenPath ?? openPath;
        const mounted = mount(ProseChip, {
          target: slot,
          props: {
            shown,
            label: labels.get(shown) ?? shown,
            fragment,
            alt,
            ...(resolver !== undefined ? { resolve: () => resolver.resolve(target) } : {}),
            onOpen: (p: string, reveal: Reveal | undefined, e: MouseEvent) =>
              open(p, "file", { split: e.metaKey || e.ctrlKey, ...(reveal !== undefined ? { reveal } : {}) }),
            ...(hoverTargets !== undefined ? { hoverTargets } : {}),
          },
        });
        mountedEmbeds.set(slot, { img, card: { destroy: () => void unmount(mounted) } });
        continue;
      }
      const card = mountEmbed(slot, {
        path: shown,
        fragment,
        alt,
        width,
        // Every slide keeps its tile; past the budget it is not drawn.
        ...(slide && slides > SLIDES_DRAWN_MAX ? { idle: true } : {}),
        ...(resolver !== undefined
          ? { info: resolver.peek(target), resolve: () => resolver.resolve(target), chat: resolver.chat }
          : {}),
        ...(onOpenPath !== undefined
          ? { onOpen: (p, kind, reveal) => onOpenPath(p, kind, reveal !== undefined ? { reveal } : {}) }
          : {}),
      });
      mountedEmbeds.set(slot, { img, card });
      // A strip's tile is a thumbnail: resting the pointer on it previews
      // the same slide larger (the chat's hover preview), as a chip's file
      // does. A slide drawn as large as the preview, or larger, gets none
      // (`below`: decided by the tile's width when the pointer rests).
      if (slide && hoverTargets !== undefined && resolver !== undefined) {
        const targets = hoverTargets;
        void resolver.resolve(target).then((r) => {
          if (r !== null && !isMissing(r) && r.kind === "file" && slot.isConnected) {
            targets.set(slot, { path: r.path, fragment, below: SLIDE_HOVER_BELOW_PX });
          }
        });
      }
    }
  }

  // --- how large a run of slides is drawn (slideRuns.ts) -----------------------
  // The sanitizer marks a paragraph of nothing but slides `md-slide-row`;
  // rows that follow one another are one run, sized as a whole: one slide
  // alone as a picture is, two as halves, three or more as the strip. The
  // size is a class on each row's paragraph (the CSS reads it for the
  // placeholder and the card alike), set here and nowhere else.

  /** Closed top-level slide rows at the end of a streaming reply: their run
   *  may still grow, so it is held at the strip's size until it ends. */
  let openRun: Element[] = [];

  const isSlideRow = (el: Element): boolean => el.tagName === "P" && el.classList.contains("md-slide-row");

  /** A block's direct content, as the sizing reads it. A mounted card's
   *  slot stands beside its (hidden) image and is not counted twice; a word
   *  the reveal has wrapped is still its text. */
  function blockView(el: Element): BlockView {
    const nodes: InlineView[] = [];
    for (const n of el.childNodes) {
      if (n.nodeType === Node.TEXT_NODE) nodes.push({ kind: "text", text: n.nodeValue ?? "" });
      else if (!(n instanceof Element)) continue;
      else if (n.tagName === "BR") nodes.push({ kind: "break" });
      else if (n.tagName === "IMG") {
        nodes.push({ kind: embedsAsSlide(n.getAttribute("data-md-embed") ?? "") ? "slide" : "other" });
      } else if (n.classList.contains("md-embed")) continue;
      else if (n.tagName === "SPAN" && n.classList.contains("rw")) nodes.push({ kind: "text", text: n.textContent ?? "" });
      else nodes.push({ kind: "other" });
    }
    return { row: isSlideRow(el), nodes };
  }

  /** The run now held (its first slide's block when that has closed, else
   *  its first slide's target: the tail's elements are new every chunk),
   *  when it was first seen held (`performance.now()`), and the timer that
   *  shows it small should the reply stall. */
  let heldKey: string | null = null;
  /** Counts the runs that have ended, so two runs that open with the same
   *  slide are still two. */
  let runSerial = 0;
  let heldSince = 0;
  let heldTimer: ReturnType<typeof setTimeout> | null = null;

  function clearHeld(): void {
    heldKey = null;
    if (heldTimer !== null) clearTimeout(heldTimer);
    heldTimer = null;
  }

  function sizeBlock(p: Element, size: SlideSize, unseen: boolean, last: boolean): void {
    p.classList.toggle("md-slides-lone", size === "lone");
    p.classList.toggle("md-slides-pair", size === "pair");
    // The row a pair ends in: its last slide gives up the gap after it, so
    // the two fill the row to its edge, as one slide alone does.
    p.classList.toggle("md-slides-end", size === "pair" && last);
    p.classList.toggle("md-slides-held", size === "held" && unseen);
  }

  /**
   * Size the blocks of one flow that hold slides. `open`: the flow is the
   * streaming reply's, its last block (`writing`) the one being written.
   * Returns the first held block, if a run is held.
   */
  function sizeFlow(blocks: Element[], open: boolean, writing: Element | null = null): Element | null {
    const sizes = slideSizes(
      blocks.map((b) => describeBlock(blockView(b), b === writing)),
      open,
    );
    const first = sizes.indexOf("held");
    const held = first < 0 ? null : blocks[first];
    // A held run's box is reserved but unseen for a moment: what follows
    // nearly always arrives within it, and the slide then appears at its
    // own size instead of small first. Each run has its own moment.
    let unseen = false;
    if (held !== null) {
      // By its first slide, not its element: the tail's are new every chunk,
      // and a run keeps its moment when its first row closes.
      const key = `${runSerial}:${held.querySelector("img[data-md-embed]")?.getAttribute("data-md-embed") ?? ""}`;
      if (key !== heldKey) {
        clearHeld();
        heldKey = key;
        heldSince = performance.now();
        // Should nothing more arrive, the held slides are shown small.
        heldTimer = setTimeout(() => {
          heldTimer = null;
          sizeTail();
        }, HELD_REVEAL_MS);
      }
      unseen = performance.now() - heldSince < HELD_REVEAL_MS;
    }
    for (const [i, size] of sizes.entries()) {
      if (size !== null) sizeBlock(blocks[i], size, unseen, i + 1 === sizes.length || sizes[i + 1] === null);
    }
    return held;
  }

  /** Every flow under `root` that holds slide rows, each complete: a
   *  settled reply, and the quotes and list items of a closed segment
   *  (`skip`: a flow sized by its own rule, the streaming top level). */
  function sizeComplete(root: HTMLElement, skip: Element | null = null): void {
    const flows = new Set<Element>();
    for (const p of root.querySelectorAll("p.md-slide-row")) {
      if (p.parentElement !== null && p.parentElement !== skip) flows.add(p.parentElement);
    }
    for (const flow of flows) sizeFlow([...flow.children], false);
  }

  /** A segment closed while streaming: its top-level rows join the run that
   *  may still grow; any other block ends that run, which takes its size. */
  function sizeClosedSegment(root: HTMLElement): void {
    for (const block of root.children) {
      if (isSlideRow(block)) openRun.push(block);
      else if (openRun.length > 0) {
        sizeFlow(openRun, false);
        openRun = [];
        runSerial += 1;
      }
    }
    sizeComplete(root, root);
  }

  /** After the open tail re-rendered: the run before it and the tail's
   *  blocks as one flow that is still being written. Only the tail and the
   *  rows whose run is open are looked at, never the whole reply. */
  function sizeTail(): void {
    if (tailEl === null) return;
    const tail = [...tailEl.children];
    const any = openRun.length > 0 || tail.some((b) => b.querySelector(":scope > img[data-md-embed]") !== null);
    if (!any || sizeFlow([...openRun, ...tail], true, tail[tail.length - 1] ?? null) === null) clearHeld();
  }

  /** What a stamped path affordance opens. Kept off the DOM: sanitized agent
   *  HTML can forge classes and data-* attributes, so a click honors only an
   *  element this component stamped (a forged one opens nothing). */
  const stamps = new WeakMap<Element, { ref: FileRef; res: Resolution }>();
  /** When a stamp pass last left a candidate unlinked (a miss): the pass
   *  that follows the miss TTL, or a turn end, asks again. */
  let missedAt: number | null = null;
  /** A turn ended while this block was hidden: re-stamp its misses on show. */
  let restampOnShow = false;

  // Copy-button chrome comes from the shared decorator (also used by the
  // markdown file preview): injected post-sanitize from literals only, never
  // from agent-derived strings; APPEND-only inside the host (see copyDecor.ts
  // for the {@html}-teardown constraint); for pre the CODE child is the
  // horizontal scroller so the host stays a non-scrolling anchor the button
  // can pin to. During streaming it runs per segment BEFORE that segment's
  // word wrap, so the reveal bookkeeping hides the button with its
  // still-unrevealed block.

  // Copied feedback: one button at a time; a streaming rebuild mid-feedback
  // simply drops the state with the old DOM (the next chunk replaces it).
  let copiedBtn: HTMLElement | null = null;
  let copiedTimer: ReturnType<typeof setTimeout> | null = null;

  function clearCopied() {
    if (copiedTimer !== null) {
      clearTimeout(copiedTimer);
      copiedTimer = null;
    }
    if (copiedBtn !== null && copiedBtn.isConnected) {
      copiedBtn.classList.remove("copied");
      copiedBtn.setAttribute("aria-label", copyLabel(copiedBtn.closest("pre, blockquote") ?? copiedBtn));
      copiedBtn.title = "copy";
    }
    copiedBtn = null;
  }

  function showCopied(btn: HTMLElement) {
    clearCopied();
    copiedBtn = btn;
    btn.classList.add("copied");
    btn.setAttribute("aria-label", "copied");
    btn.title = "copied";
    copiedTimer = setTimeout(() => {
      copiedTimer = null;
      clearCopied();
    }, 1400);
  }

  function markPath(node: Element, label: string, ref: FileRef, res: Resolution) {
    if (res.state === "miss") return;
    // A file previews on a rest (a directory, or a name with several
    // matches, has no one thing to show).
    if (res.state === "hit" && res.hit.kind === "file") {
      hoverTargets?.set(node, { path: res.hit.path, fragment: refFragment(ref, node.getAttribute("href")) });
    } else {
      hoverTargets?.delete(node);
    }
    node.classList.add("md-path");
    node.classList.toggle("md-ambiguous", res.state === "ambiguous");
    node.setAttribute("role", "button");
    // Generated prose/code spans are not naturally focusable. Anchors already
    // are, so only add a tab stop to the synthetic controls.
    if (node.tagName !== "A") node.setAttribute("tabindex", "0");
    const at = ref.line !== undefined ? ` at line ${ref.line}` : "";
    node.setAttribute(
      "title",
      res.state === "ambiguous"
        ? `${label} matches ${res.matches.length} files — choose one`
        : res.hit.kind === "dir"
          ? `browse ${label} in the finder`
          : `open ${label}${at} in a pane`,
    );
    stamps.set(node, { ref, res });
  }

  /** Undo `markPath`: the reference no longer resolves. */
  function unmarkPath(node: Element) {
    stamps.delete(node);
    hoverTargets?.delete(node);
    node.classList.remove("md-path", "md-ambiguous");
    node.removeAttribute("role");
    node.removeAttribute("title");
    if (node.tagName !== "A") node.removeAttribute("tabindex");
  }

  /** Wrap each found reference in a text node with its affordance. Right to
   *  left, so earlier offsets stay valid across splits. */
  function wrapRefs(node: Text, found: { f: FoundRef; res: Resolution }[]) {
    for (let i = found.length - 1; i >= 0; i--) {
      const { f, res } = found[i];
      const tail = node.splitText(f.start);
      tail.splitText(f.end - f.start);
      const span = document.createElement("span");
      markPath(span, tail.data, f.ref, res);
      tail.parentNode?.replaceChild(span, tail);
      span.appendChild(tail);
    }
  }

  function textNodes(root: Node, skip: string): Text[] {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: (n) =>
        n.parentElement?.closest(skip) == null ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT,
    });
    const nodes: Text[] = [];
    while (walker.nextNode()) nodes.push(walker.currentNode as Text);
    return nodes;
  }

  /** Stamp the click affordance onto inline code spans, local markdown
   *  links AND bare prose references that the daemon resolves. Unknown
   *  candidates batch to the resolver; when any comes back linkable this
   *  root re-stamps (at idle) from its cache. */
  function stampPaths(root: HTMLElement) {
    const resolver = resolvePaths;
    if (onOpenPath === undefined || resolver === undefined) return;
    const unknown = new Set<string>();
    let missed = false;
    const want = (ref: FileRef): Resolution | null => {
      const res = resolver.peek(ref.path);
      if (res === undefined) unknown.add(ref.path);
      else if (res.state === "miss") missed = true;
      else return res;
      return null;
    };
    const stampText = (node: Text) => {
      const found: { f: FoundRef; res: Resolution }[] = [];
      for (const f of extractFileRefs(node.data)) {
        const res = want(f.ref);
        if (res !== null) found.push({ f, res });
      }
      wrapRefs(node, found);
    };
    // Inline code: the whole span when it is a reference, else the
    // references inside it (`cat results/x.csv`).
    for (const code of root.querySelectorAll("code")) {
      if (code.closest("pre, a, .md-path, .md-embed") !== null || code.querySelector(".md-path") !== null) {
        continue;
      }
      const t = code.textContent ?? "";
      const { whole, parts } = codeSpanRefs(t);
      const wholeRes = whole !== null ? want(whole) : null;
      if (whole !== null && wholeRes !== null) {
        markPath(code, t.trim(), whole, wholeRes);
        continue;
      }
      if (parts.length > 0) for (const node of textNodes(code, ".md-path, .katex")) stampText(node);
    }
    // Markdown links to a LOCAL path ("[demo.csv](demo-assets/demo.csv)",
    // "[x](src/a.rs#L10)") — agents write these constantly. A schemeless
    // target that resolves opens in a pane instead of navigating the SPA;
    // one that doesn't is neutralized on click (below). A local `file:` URL
    // arrives here as its path (`fileUrls.ts`). DOMPurify drops an
    // href it cannot classify (`main.rs:12`), so a link left without one
    // offers its text instead.
    for (const a of root.querySelectorAll("a")) {
      if (a.classList.contains("md-path") || a.closest(".md-embed") !== null) continue;
      const href = a.getAttribute("href") ?? "";
      let ref: FileRef | null;
      if (href === "") {
        ref = parseFileRef(a.textContent ?? "", { delimited: true });
      } else {
        if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("#")) continue;
        a.classList.add("md-local");
        ref = hrefRef(href);
      }
      if (ref === null) continue;
      const res = want(ref);
      if (res !== null) markPath(a, ref.path, ref, res);
    }
    // Bare references in prose ("saved to results/plot.png:12"). Collected
    // first: wrapping mutates the walked tree.
    for (const node of textNodes(root, "pre, code, a, .md-path, .katex, .md-embed")) stampText(node);
    if (missed) missedAt = Date.now();
    if (unknown.size === 0) return;
    void resolver.resolve(unknown).then((linkable) => {
      if (!linkable) {
        missedAt = Date.now();
        return;
      }
      // Re-stamp at idle, and ONLY the root this sweep walked: a synchronous
      // whole-tree re-walk here re-created the O(message) per-chunk cost this
      // pipeline removed. If the stream settled while the batch was in
      // flight, that root is gone — the canonical parse replaced it — so the
      // settled root takes the re-stamp (the settle race).
      const target = root.isConnected ? root : !streaming ? el : null;
      if (target !== null) enqueueStamp(target);
    });
  }

  /** Synchronously mark schemeless (non-#) anchors `md-local` so the click
   *  handler swallows them from the FIRST paint of a streamed fragment: an
   *  unclassified relative href would fall through to real SPA navigation
   *  and blow away the workbench. Classification is a cheap class toggle;
   *  the expensive daemon VALIDATION (stampPaths) stays deferred to idle,
   *  which later upgrades these into openable path affordances. */
  function classifyLocalAnchors(root: HTMLElement): void {
    for (const a of root.querySelectorAll("a")) {
      const href = a.getAttribute("href") ?? "";
      if (href === "" || /^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith("#")) continue;
      a.classList.add("md-local");
    }
  }

  function onClick(e: MouseEvent) {
    const target = e.target as Element | null;
    // Copy affordance — delegated, so it survives the per-chunk subtree
    // rebuild. SECURITY: the payload is resolved from the live DOM at click
    // time (the sibling pre's innerText), never from an attribute. Sanitized
    // agent HTML may forge the classes (DOMPurify allows <button class=…>),
    // but a forged button can only ever copy its own visible code block —
    // which is the feature. innerText, not textContent: DOMPurify's default
    // allowlist keeps the `hidden` attribute (and class names like our own
    // .rw-hidden are forgeable), so textContent could smuggle invisible text
    // into the payload; innerText copies exactly what is rendered.
    // Run: only a button runCommand.ts made (agent HTML can forge the
    // class), with copy's live-DOM payload rule (runCommand.ts header).
    const runBtn = target?.closest?.("button.md-run");
    if (runBtn instanceof HTMLElement && runCommand !== undefined && isRunButton(runBtn)) {
      const command = runPayload(runBtn);
      const pre = runBtn.closest("pre");
      if (command.length > 0 && pre !== null) runCommand.run(command, fenceLanguage(pre));
      return;
    }
    const copyBtn = target?.closest?.("button.md-copy");
    if (copyBtn instanceof HTMLElement) {
      const code = copyPayload(copyBtn);
      if (code.length > 0) {
        void copyText(code).then((ok) => {
          if (ok && copyBtn.isConnected) showCopied(copyBtn);
        });
      }
      return;
    }
    // An id chip this component built (never one agent HTML forged: the
    // registry holds only elements linkReferences made).
    const chip = hoverTargets?.refs.chipAt(target);
    if (chip !== null && chip !== undefined) {
      e.preventDefault();
      chip.targets[0].open({ paneId: null, newSplit: e.metaKey || e.ctrlKey });
      return;
    }
    const node = target?.closest?.(".md-path");
    if (node !== null && node !== undefined && stamps.has(node)) {
      // An anchor would navigate the SPA away; a validated path opens a pane.
      if (node.tagName === "A") e.preventDefault();
      activatePath(node, e);
      return;
    }
    // A local-path anchor that never validated: still swallow the click so a
    // stale relative href can't replace the whole workbench with a 404 —
    // and ask again now (the file may exist since the last answer).
    const local = target?.closest?.("a.md-local");
    if (local !== null && local !== undefined) {
      e.preventDefault();
      retryLocal(local, e);
      return;
    }
    // A web link. The anchor carries target=_blank as a fallback, but in the
    // native app nothing receives a new-window request (the shell's navigation
    // guard admits only the daemon origin), so an untouched click went
    // nowhere. Route it: a live local app opens in a browser pane, anything
    // else in the user's real browser via the shell.
    const web = target?.closest?.("a[href]");
    const href = web?.getAttribute("href") ?? "";
    if (web !== null && web !== undefined && isWebUrl(href)) {
      e.preventDefault();
      activateUrl(href, e.metaKey || e.ctrlKey);
    }
  }

  /** A file link this message can open: a stamped path, or a local-path
   *  anchor that never validated (a click retries it). */
  function fileLinkAt(target: Element | null): { node: Element; stamped: boolean } | null {
    const node = target?.closest?.(".md-path");
    if (node !== null && node !== undefined && stamps.has(node)) return { node, stamped: true };
    const local = target?.closest?.("a.md-local");
    return local !== null && local !== undefined ? { node: local, stamped: false } : null;
  }

  function openFileLink(link: { node: Element; stamped: boolean }, e: MouseEvent, split: boolean) {
    if (link.stamped) activatePath(link.node, e, split);
    else retryLocal(link.node, e, split);
  }

  /** A middle click opens a link beside, like ⌘/Ctrl-click. */
  function onAuxClick(e: MouseEvent) {
    if (e.button !== 1) return;
    const target = e.target as Element | null;
    const link = fileLinkAt(target);
    if (link !== null) {
      e.preventDefault();
      openFileLink(link, e, true);
      return;
    }
    const web = target?.closest?.("a[href]");
    const href = web?.getAttribute("href") ?? "";
    if (web !== null && web !== undefined && isWebUrl(href)) {
      e.preventDefault();
      activateUrl(href, true);
    }
  }

  /** Right-click a rendered link: a file link opens here or beside; a web
   *  link offers Chimaera / Browser / Copy. */
  function onContextMenu(e: MouseEvent) {
    const target = e.target as Element | null;
    const link = fileLinkAt(target);
    if (link !== null) {
      // A link with one standing answer names a file: it can be referenced
      // in this chat's input as well as opened.
      const res = stamps.get(link.node)?.res;
      const file = res?.state === "hit" ? res.hit : null;
      contextMenu.openAt(e, [
        { label: "Open", onSelect: () => openFileLink(link, e, false) },
        { label: OPEN_BESIDE, onSelect: () => openFileLink(link, e, true) },
        ...(file !== null && canReferenceFile(link.node)
          ? ["separator" as const, { label: REFERENCE_IN_CHAT, onSelect: () => void referenceHandledFile(file, link.node) }]
          : []),
      ]);
      return;
    }
    const web = target?.closest?.("a[href]");
    const href = web?.getAttribute("href") ?? "";
    if (web === null || web === undefined || !isWebUrl(href)) return;
    contextMenu.openAt(e, urlMenuEntries(href));
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key !== "Enter" && e.key !== " ") return;
    const target = e.target as Element | null;
    const chip = hoverTargets?.refs.chipAt(target);
    if (chip !== null && chip !== undefined) {
      e.preventDefault();
      chip.targets[0].open({ paneId: null, newSplit: e.metaKey || e.ctrlKey });
      return;
    }
    const node = target?.closest?.(".md-path");
    if (node === null || node === undefined || !stamps.has(node)) return;
    e.preventDefault();
    activatePath(node, e);
  }

  /** Open what a stamped affordance names: a file at its line (Cmd/Ctrl:
   *  in a split), a directory in the Finder, an ambiguous name via a menu
   *  of its matches — as the daemon answers NOW (the stamp may predate a
   *  move or a delete). A reference that is gone loses its affordance. */
  function activatePath(node: Element, e: MouseEvent | KeyboardEvent, split = e.metaKey || e.ctrlKey) {
    const stamp = stamps.get(node);
    if (stamp === undefined || onOpenPath === undefined) return;
    const opts = {
      split,
      reveal: revealOf(stamp.ref),
      at: menuPoint(e, node),
      label: (p: string) => resolvePaths?.label(p) ?? p,
    };
    void reopenResolution(resolvePaths, stamp.ref.path, stamp.res, onOpenPath, opts).then((res) => {
      if (!node.isConnected || stamps.get(node) !== stamp) return;
      if (res.state === "miss") unmarkPath(node);
      else if (res !== stamp.res) markPath(node, node.textContent ?? stamp.ref.path, stamp.ref, res);
    });
  }

  /** A local link with no standing answer: resolve it now (a click always
   *  retries a miss) and open it if it resolves. */
  function retryLocal(a: Element, e: MouseEvent, split = e.metaKey || e.ctrlKey) {
    const ref = hrefRef(a.getAttribute("href") ?? "");
    const resolver = resolvePaths;
    const open = onOpenPath;
    if (ref === null || open === undefined || resolver === undefined) return;
    const opts = { split, reveal: revealOf(ref), at: menuPoint(e, a) };
    void resolver.resolveNow(ref.path).then((res) => {
      if (res === undefined || res.state === "miss") return;
      if (a.isConnected) markPath(a, ref.path, ref, res); // it links from now on
      openResolution(res, open, { ...opts, label: (p) => resolver.label(p) });
    });
  }

  /** Hovering a message whose misses have expired asks about them again. */
  function onPointerEnter() {
    if (missedAt === null || streaming || el === null) return;
    if (Date.now() - missedAt < MISS_TTL_MS) return;
    missedAt = null;
    enqueueStamp(el);
  }

  // Agent prose is untrusted model output rendered into the workbench DOM:
  // sanitize EVERYTHING marked emits, always — the full canonical parse AND
  // every per-segment streaming fragment go through here before touching the
  // DOM. The style tag is on DOMPurify's default allowlist, so forbid it
  // explicitly (and the style attribute) — otherwise injected CSS applies
  // document-wide.
  function sanitizeHtml(raw: string): string {
    deferLocalImages = true;
    try {
      return DOMPurify.sanitize(raw, { FORBID_TAGS: ["style"], FORBID_ATTR: ["style"] });
    } finally {
      deferLocalImages = false;
    }
  }

  function parseSanitized(source: string): string {
    return sanitizeHtml(marked.parse(source, { async: false, breaks: true }) as string);
  }

  /** Canonical full parse — the settled transcript's single source of truth.
   *  Lazily computed: the template reads it ONLY when not streaming, so a live
   *  block never pays a whole-message parse per chunk, and the moment the
   *  stream settles this one read IS the canonical re-parse that heals any
   *  segmentation artifact — the settled render is identical to a
   *  never-streamed render by construction. */
  const html = $derived(parseSanitized(text));

  let el = $state<HTMLElement | null>(null);
  /** The streaming container (Svelte-owned shell, imperatively-managed
   *  children) — present only while `streaming`. */
  let liveEl = $state<HTMLElement | null>(null);

  // --- incremental streaming render ------------------------------------------
  // Wire chunks arrive coalesced (2 KiB / 100 ms). Re-parsing + re-sanitizing
  // + re-wrapping the WHOLE accumulated message per chunk is O(n²) — a
  // multi-thousand-word reply burns tens of ms per chunk near its end. Instead
  // the source is segmented at SAFE top-level block boundaries
  // (streamSegments.ts — which also owns the security invariant: streaming
  // must never render MORE than the settled parse would): a closed segment
  // parses, sanitizes, decorates, and word-wraps exactly once and its DOM is
  // never touched again; only the trailing open segment re-renders per chunk,
  // so per-chunk work tracks the tail's size, not the message's. Word-reveal
  // spans exist only for words not yet revealed (revealed segments dissolve
  // their spans — see scheduleUnwrap), and path stamping defers to idle.
  // A HIDDEN live block freezes in place: no per-chunk work, no ticker, and
  // crucially no canonical-parse swap at hide time; it resumes with the
  // reveal cursor intact on show. When `streaming` flips false (the row
  // stops being the streaming tail — new block appended, or turn end) the
  // template swaps to the canonical `{@html html}` full parse: one
  // whole-message re-parse that also guarantees a span-free settled DOM
  // (word-per-span text copies with a hard newline at every visual wrap
  // point — the canonical swap is what keeps settled selection-copy clean).
  const REVEAL_TICK_MS = 75;
  /** Slightly past the 0.32s stream-fade, so dissolving a drained segment's
   *  spans never cuts a running fade short. */
  const UNWRAP_DELAY_MS = 400;
  const reducedMotion =
    typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches;

  let segState: SegmenterState | null = null;
  /** Wrapper of the open segment — always liveEl's last child. */
  let tailEl: HTMLElement | null = null;
  let lastTailSource: string | null = null;
  /** The reveal-cursor arithmetic (pure, tested in revealLedger.test.ts).
   *  The queues below mirror its counts entry-for-entry. */
  const ledger = new RevealLedger();
  /** Hidden word spans in CLOSED segments (document order), each with its
   *  segment root so a drained segment can dissolve its spans. */
  let prefixQueue: { span: HTMLElement; root: HTMLElement }[] = [];
  /** Hidden word spans in the open tail — rebuilt with it every chunk. */
  let tailQueue: HTMLElement[] = [];
  /** Remaining hidden spans per closed-segment root — the drain detector. */
  const hiddenPerRoot = new Map<HTMLElement, number>();
  /** Blocks whose chrome hides until their first word (the probe) reveals —
   *  a heading or list bullet must not flash its margins/marker above the
   *  reveal point. */
  let hiddenContainers: { el: HTMLElement; probe: HTMLElement }[] = [];
  let revealTimer: ReturnType<typeof setTimeout> | null = null;
  /** Closed-segment roots awaiting deferred (idle) path stamping. */
  let unstamped: HTMLElement[] = [];
  let cancelIdleStamp: (() => void) | null = null;
  /** Pending span-dissolve timers for drained segments (teardown-tracked). */
  const unwrapTimers = new Set<ReturnType<typeof setTimeout>>();

  function clearReveal() {
    if (revealTimer !== null) {
      clearTimeout(revealTimer);
      revealTimer = null;
    }
  }

  const wordFilter = {
    acceptNode: (n: Node) =>
      (n.textContent ?? "").trim().length > 0 && n.parentElement?.closest(".katex, .md-embed") == null
        ? NodeFilter.FILTER_ACCEPT
        : NodeFilter.FILTER_REJECT,
  };

  /** One walk collects the word-bearing text nodes AND the word count, so a
   *  fully-revealed closing segment never pays a second wrap pass. */
  function collectWordNodes(root: HTMLElement): { nodes: Text[]; count: number } {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, wordFilter);
    const nodes: Text[] = [];
    let count = 0;
    while (walker.nextNode()) {
      const node = walker.currentNode as Text;
      nodes.push(node);
      count += [...(node.textContent ?? "").matchAll(/\S+/g)].length;
    }
    return { nodes, count };
  }

  /** Wrap every whitespace-delimited run of the pre-collected nodes in a
   *  `.rw` span, in document order. Inline spans preserve flow and
   *  whitespace, so a wrapped word is visually inert until hidden. */
  function wrapFromNodes(nodes: Text[]): HTMLElement[] {
    const spans: HTMLElement[] = [];
    for (const node of nodes) {
      const matches = [...(node.textContent ?? "").matchAll(/\S+/g)];
      const local: HTMLElement[] = [];
      // Right-to-left so earlier match indices stay valid across splits.
      for (let i = matches.length - 1; i >= 0; i--) {
        const start = matches[i].index ?? 0;
        const tail = node.splitText(start);
        tail.splitText(matches[i][0].length);
        const span = document.createElement("span");
        span.className = "rw";
        tail.parentNode?.replaceChild(span, tail);
        span.appendChild(tail);
        local.push(span);
      }
      local.reverse();
      spans.push(...local);
    }
    return spans;
  }

  /** Dissolve a drained segment's reveal spans back into plain text nodes.
   *  Merely revealed spans are not enough: the copy/selection serializer
   *  emits a line break instead of the collapsed space wherever text wraps
   *  between inline elements, so word-per-span prose copies out with a hard
   *  newline at every visual wrap point — and closed-segment DOM now
   *  SURVIVES across chunks, making mid-stream selection meaningful.
   *  Children are preserved, not flattened — stampPaths may have nested a
   *  path affordance inside a word span. */
  function unwrapWords(root: HTMLElement) {
    for (const span of root.querySelectorAll("span.rw")) {
      const parent = span.parentNode;
      if (parent === null) continue;
      while (span.firstChild !== null) parent.insertBefore(span.firstChild, span);
      parent.removeChild(span);
    }
    root.normalize();
  }

  /** Dissolve after the last fade finishes, so the final batch's animation
   *  isn't cut short. The timer set is torn down with the stream. */
  function scheduleUnwrap(root: HTMLElement): void {
    const timer = setTimeout(() => {
      unwrapTimers.delete(timer);
      if (root.isConnected) unwrapWords(root);
    }, UNWRAP_DELAY_MS);
    unwrapTimers.add(timer);
  }

  function clearUnwrapTimers(): void {
    for (const timer of unwrapTimers) clearTimeout(timer);
    unwrapTimers.clear();
  }

  /** Hide `spans[shown..]` and every block whose FIRST word is past the
   *  reveal cursor (registering a probe so the ticker can unhide it). */
  function hideFrom(root: HTMLElement, spans: HTMLElement[], shown: number): void {
    for (let i = shown; i < spans.length; i++) spans[i].classList.add("rw-hidden");
    // Walk each word's ancestors up to (not including) root; the first word
    // to reach an ancestor stamps its index. Stop at an already-stamped
    // ancestor — its parents were stamped by whatever word reached it first.
    const firstOf = new Map<HTMLElement, number>();
    spans.forEach((span, i) => {
      let a: HTMLElement | null = span.parentElement;
      while (a !== null && a !== root && !firstOf.has(a)) {
        firstOf.set(a, i);
        a = a.parentElement;
      }
    });
    for (const [box, first] of firstOf) {
      if (first >= shown) {
        box.classList.add("rw-hidden");
        hiddenContainers.push({ el: box, probe: spans[first] });
      }
    }
  }

  /** Unhide containers whose probe word has revealed; drop dead entries. */
  function syncHiddenContainers(): void {
    if (hiddenContainers.length === 0) return;
    hiddenContainers = hiddenContainers.filter((h) => {
      if (!h.el.isConnected || !h.probe.isConnected) return false;
      if (h.probe.classList.contains("rw-hidden")) return true;
      h.el.classList.remove("rw-hidden");
      return false;
    });
  }

  function freshTail(): void {
    if (liveEl === null) return;
    tailEl = document.createElement("div");
    tailEl.className = "md-seg md-tail";
    liveEl.appendChild(tailEl);
    lastTailSource = null;
  }

  /** Drop every imperative node + reveal bookkeeping (prefix-cache
   *  invalidation: the text rewrote earlier content, so the cached DOM lies). */
  function clearLiveDom(): void {
    if (liveEl === null) return;
    liveEl.replaceChildren();
    sweepEmbeds();
    openRun = [];
    clearHeld();
    prefixQueue = [];
    tailQueue = [];
    ledger.reset();
    hiddenPerRoot.clear();
    hiddenContainers = [];
    unstamped = [];
    clearUnwrapTimers();
    freshTail();
  }

  /** Full teardown when the stream ends or the component unmounts. The DOM
   *  itself is Svelte's to remove (the `{#if streaming}` branch). */
  function resetStreamState(): void {
    clearReveal();
    clearUnwrapTimers();
    cancelIdleStamp?.();
    cancelIdleStamp = null;
    segState = null;
    tailEl = null;
    lastTailSource = null;
    openRun = [];
    clearHeld();
    prefixQueue = [];
    tailQueue = [];
    ledger.reset();
    hiddenPerRoot.clear();
    hiddenContainers = [];
    unstamped = [];
  }

  /** Parse + sanitize a streamed fragment into `target`, falling back to
   *  PLAIN TEXT on a parser throw — a segment must never be silently dropped
   *  (it would already be marked consumed), and textContent is inert, so the
   *  fallback cannot be more permissive than the settled render. */
  function renderFragment(target: HTMLElement, source: string): void {
    try {
      target.innerHTML = parseSanitized(source); // sanitized above
    } catch {
      target.textContent = source;
    }
  }

  /** A segment closed: parse + sanitize + decorate + wrap it ONCE, splice it
   *  in before the tail, and never touch its DOM again. */
  function appendClosedSegment(source: string): void {
    if (liveEl === null || tailEl === null) return;
    const root = document.createElement("div");
    root.className = "md-seg";
    renderFragment(root, source);
    decorateCopyTargets(root);
    classifyLocalAnchors(root);
    if (!reducedMotion) {
      // This segment was the HEAD of the previous open tail — carry the
      // reveal cursor over so already-shown words don't re-hide or re-fade.
      const { nodes, count } = collectWordNodes(root);
      const shown = ledger.closeSegment(count);
      if (shown < count) {
        const spans = wrapFromNodes(nodes);
        hideFrom(root, spans, shown);
        hiddenPerRoot.set(root, count - shown);
        for (let i = shown; i < spans.length; i++) prefixQueue.push({ span: spans[i], root });
      }
      // Fully revealed: no spans at all — born clean for selection-copy.
    }
    liveEl.insertBefore(root, tailEl);
    sizeClosedSegment(root);
    // After the word wrap (a card's own text must never become reveal
    // spans) and once attached (a card finds its scroller for lazy loads).
    upgradeEmbeds(root);
    unstamped.push(root);
  }

  /** Re-render ONLY the open segment — the per-chunk cost. */
  function renderTail(source: string): void {
    if (tailEl === null || source === lastTailSource) return;
    lastTailSource = source;
    if (source.trim().length === 0) {
      tailEl.replaceChildren();
    } else {
      renderFragment(tailEl, source);
    }
    decorateCopyTargets(tailEl);
    classifyLocalAnchors(tailEl);
    tailQueue = [];
    // The swap disconnected the old tail's tracked containers — drop them.
    hiddenContainers = hiddenContainers.filter((h) => h.el.isConnected);
    if (!reducedMotion) {
      const { nodes, count } = collectWordNodes(tailEl);
      const shown = ledger.rebuildTail(count);
      if (shown < count) {
        const spans = wrapFromNodes(nodes);
        hideFrom(tailEl, spans, shown);
        tailQueue = spans.slice(shown);
      }
    }
  }

  /** Queue a root for the deferred path sweep (idempotent per pending pass). */
  function enqueueStamp(root: HTMLElement): void {
    if (!unstamped.includes(root)) unstamped.push(root);
    scheduleIdleStamp();
  }

  /** Stamp path affordances on settled segments at IDLE — the TreeWalker +
   *  per-word regex sweep never runs on the per-chunk hot path. The open tail
   *  is stamped when its segment closes (or by the canonical settle pass).
   *  Note the setTimeout fallback: WKWebView (the native app) has no
   *  requestIdleCallback, so stamping there lands on a short fixed delay. */
  function scheduleIdleStamp(): void {
    if (cancelIdleStamp !== null || unstamped.length === 0) return;
    const run = () => {
      cancelIdleStamp = null;
      const batch = unstamped.splice(0);
      const attached = batch.filter((root) => root.isConnected);
      for (const root of attached) {
        stampPaths(root);
        linkRefs(root);
      }
      // After every stamp, so the batch's layout reads flush once.
      for (const root of attached) markTableRegions(root);
    };
    if (typeof requestIdleCallback === "function") {
      const id = requestIdleCallback(run, { timeout: 500 });
      cancelIdleStamp = () => cancelIdleCallback(id);
    } else {
      const id = setTimeout(run, 150);
      cancelIdleStamp = () => clearTimeout(id);
    }
  }

  function renderStream(t: string): void {
    if (liveEl === null) return;
    if (tailEl === null || tailEl.parentNode !== liveEl) {
      // (Re)entered live mode with a fresh Svelte-owned container.
      resetStreamState();
      freshTail();
    }
    const adv = advanceSegments(segState, t);
    if (!adv.extended && segState !== null) {
      // The text rewrote earlier content (a retraction/reroute): the cached
      // prefix is dead. `adv` already carries the fresh full split.
      clearLiveDom();
    }
    segState = adv.state;
    if (adv.newlyClosed.length > 0) {
      // The closes consumed the reveal cursor; the tail MUST re-render even
      // when its new source is string-equal to the old one (a duplicate
      // paragraph) — see the RevealLedger order contract.
      lastTailSource = null;
      for (const source of adv.newlyClosed) appendClosedSegment(source);
    }
    renderTail(adv.open);
    sizeTail();
    scheduleIdleStamp();
    if (!reducedMotion && ledger.pending > 0 && revealTimer === null) {
      revealTimer = setTimeout(step, REVEAL_TICK_MS);
    }
  }

  function step() {
    revealTimer = null;
    const { fromPrefix, fromTail } = ledger.take();
    if (fromPrefix + fromTail === 0) return; // caught up — the next chunk resumes us
    for (let k = 0; k < fromPrefix; k++) {
      const entry = prefixQueue.shift();
      if (entry === undefined) break;
      entry.span.classList.remove("rw-hidden");
      entry.span.classList.add("stream-fade");
      const left = (hiddenPerRoot.get(entry.root) ?? 1) - 1;
      if (left <= 0) {
        hiddenPerRoot.delete(entry.root);
        scheduleUnwrap(entry.root); // drained: dissolve spans post-fade
        markTableRegions(entry.root); // every word shown: measure at final width
      } else {
        hiddenPerRoot.set(entry.root, left);
      }
    }
    for (let k = 0; k < fromTail; k++) {
      const span = tailQueue.shift();
      if (span === undefined) break;
      span.classList.remove("rw-hidden");
      span.classList.add("stream-fade");
    }
    syncHiddenContainers();
    onReveal?.();
    if (ledger.pending > 0) revealTimer = setTimeout(step, REVEAL_TICK_MS);
  }

  // Streaming: drive the incremental pipeline off every coalesced chunk. Runs
  // post-DOM / pre-paint, so hiding the not-yet-revealed tail never flashes.
  // A HIDDEN live block does nothing at all — the segment DOM freezes in
  // place (queues, ledger, and segState intact) and the effect re-runs on
  // show, where renderStream catches up on the accumulated delta and the
  // ticker resumes from the preserved cursor.
  $effect(() => {
    const t = text; // dep: every coalesced chunk
    if (!streaming) return; // dep: live only
    if (!visible) {
      // dep: freeze — stop the ticker; keep every queue and the DOM.
      clearReveal();
      return;
    }
    if (liveEl === null) return; // dep: container mounted
    renderStream(t);
  });

  // Settled (and blocks that never streamed): the canonical parse landed in
  // the DOM via `{@html html}` — decorate it fully, once per content change.
  // A hidden parked block defers decoration (copy/run/path/table layout reads
  // and embed mounts) until it becomes visible again.
  let lastSettledHtml: string | null = null;
  let lastRunShell: RunShell | undefined;
  $effect(() => {
    if (streaming) {
      lastSettledHtml = null; // the next settle re-decorates the fresh subtree
      linkedWith = null;
      return;
    }
    if (!visible) return;
    resetStreamState();
    const current = html; // dep: the canonical parse (lazily computed here)
    // dep: the shell a Run types into (a terminal opened or ended since).
    const shell = runCommand?.shell();
    if (el === null) return;
    if (current === lastSettledHtml) {
      // Same content, another shell: only the Run buttons follow it.
      if (shell !== lastRunShell) {
        lastRunShell = shell;
        if (shell !== undefined) decorateRunTargets(el, shell);
      }
      return;
    }
    lastSettledHtml = current;
    lastRunShell = shell;
    decorateCopyTargets(el);
    // Settled only: a block still streaming may be half a command.
    if (shell !== undefined) decorateRunTargets(el, shell);
    stampPaths(el);
    linkRefs(el);
    markTableRegions(el);
    sizeComplete(el);
    upgradeEmbeds(el);
  });

  // A reference source arrived or changed (the workspace's knowledge loaded
  // after this message rendered): link what settled content now names —
  // only when the change can add a chip here (the settle above already
  // linked with this matcher on mount).
  $effect(() => {
    const m = refMatcher; // dep
    if (!visible || m === null || streaming || el === null) return;
    untrack(() => {
      const last = linkedWith;
      if (last !== null && last.root === el && !relinkNeeded(last.matcher, last.unresolved, m)) return;
      linkRefs(el as HTMLElement);
    });
  });

  // A turn ended (the resolver dropped its misses): a settled block that
  // left a reference unlinked asks again — now if shown, else on show.
  $effect(() => {
    const resolver = resolvePaths;
    if (resolver === undefined) return;
    return resolver.onExpire(() => {
      if (missedAt === null || streaming || el === null) return;
      missedAt = null;
      if (visible) enqueueStamp(el);
      else restampOnShow = true;
    });
  });
  $effect(() => {
    if (!visible || streaming || !restampOnShow || el === null) return;
    restampOnShow = false;
    enqueueStamp(el);
  });

  /** Keyboard reach for the transcript's horizontal scrollers
   *  (shared/scrollRegion.ts): a wide table's .md-table host becomes a
   *  focusable group, a wide fence's code box a plain tab stop, each only
   *  while it overflows. Marks land where the node is attached and at its
   *  final width — the idle stamp pass over closed segments, the moment a
   *  segment's reveal has shown its last word, and the settled render —
   *  never the per-chunk open tail (its scrollWidth read would force a
   *  layout per chunk). Overflow moves with the column's width (a pane
   *  resize) or a table's own (the chat font size), so a settled message
   *  that holds a scroller watches both; a hidden pane watches nothing and
   *  catches up when shown. */
  /** A fence's code box scrolls; a bare raw-HTML <pre> (no code child, no
   *  scroller of its own) scrolls itself — a <pre> that holds one never
   *  overflows, so listing both marks exactly the box that moves. */
  const CHAT_SCROLLERS = [
    [".md-table", { role: "group", label: "scrollable table" }],
    ["pre > code, pre", null],
  ] as const;
  function markTableRegions(root: ParentNode): void {
    markScrollRegions(root, CHAT_SCROLLERS);
  }
  $effect(() => {
    if (!visible || streaming) return;
    void html; // dep: a settled render may have changed the scroller set
    // A fence's content width follows the chat font with no element to
    // observe (its text is the content), so the font settings are deps too.
    void getSetting("chat.fontSize");
    void getSetting("appearance.interfaceFontSize");
    const root = el;
    if (root === null || root.querySelector(".md-table, pre") === null) return;
    const recheck = () => markTableRegions(root);
    recheck();
    const stops = [
      watchWidth(root, recheck),
      ...Array.from(root.querySelectorAll(".md-table > table"), (t) => watchWidth(t, recheck)),
    ];
    return () => stops.forEach((stop) => stop());
  });

  // Stop the ticker, the copied-feedback timer, unwrap timers, the held
  // slides' timer, and any pending idle stamp when the component unmounts (a keyed block can be
  // torn down mid-stream).
  $effect(() => () => {
    clearReveal();
    clearCopied();
    clearUnwrapTimers();
    clearHeld();
    cancelIdleStamp?.();
    sweepEmbeds(true);
  });
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="md"
  bind:this={el}
  onclick={onClick}
  onkeydown={onKeydown}
  oncontextmenu={onContextMenu}
  onauxclick={onAuxClick}
  onpointerenter={onPointerEnter}
>
  {#if streaming}
    <!-- Streaming: children are managed imperatively (renderStream) — closed
         segments append once, only the open tail rebuilds per chunk. Every
         fragment passes through DOMPurify before touching innerHTML. -->
    <div class="md-live" bind:this={liveEl}></div>
  {:else}
    <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized above -->
    {@html html}
  {/if}
</div>

<style>
  .md {
    line-height: var(--chat-line-height, 1.6);
    font-size: var(--text-md);
    word-break: break-word;
    /* Table spacing over the shared recipe (app.css "Markdown tables"): the
       transcript's tighter rhythm, and an absolute cell size — --text-sm
       keeps a legibility floor at the smallest pane font. */
    --md-table-margin: 0.9em;
    --md-table-font-size: var(--text-sm);
    --md-table-cell-padding: 0.42em 0.85em;
  }
  /* Streaming containers are layout-neutral: display:contents removes the
     live shell and each segment wrapper from the box tree, so block margins,
     margin collapsing, and every .md descendant rule behave exactly as in the
     settled (wrapper-free) canonical render. */
  .md-live,
  .md :global(.md-seg) {
    display: contents;
  }
  /* Streaming reveal: words are wrapped in .rw spans; the not-yet-revealed tail
     is display:none (occupies no space, exactly like the old text slice), and
     each freshly revealed batch fades in. */
  .md :global(.rw-hidden) {
    display: none;
  }
  .md :global(.stream-fade) {
    animation: stream-fade-in 0.32s ease-out both;
  }
  @keyframes stream-fade-in {
    from {
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .md :global(.stream-fade) {
      animation: none;
    }
  }
  /* Paragraphs breathe: three quarters of a line between them, so a reply
     reads as paragraphs rather than one block. Inside a list item the
     paragraph is the item's own text and keeps the list's tighter step. */
  .md :global(p) {
    margin: 0.75em 0;
  }
  .md :global(li > p) {
    margin: 0.3em 0;
  }
  /* 700 on the system face is poster weight at reading size; a lead-in label
     ("Why it fails:") should sit in the line, not on top of it. */
  .md :global(strong),
  .md :global(b) {
    font-weight: 600;
  }
  /* Equation typography (.katex) is global — app.css; MathML output has no
     .katex-display wrapper, display math is `<math display="block">`. */
  /* Heading ladder: the document view's (previews/MarkdownView), a step
     tighter for a transcript. A heading belongs to what follows it, so the
     space above is three times the space below; the hairline under the top
     two ranks is quiet document structure, not chrome. */
  .md :global(h1),
  .md :global(h2),
  .md :global(h3),
  .md :global(h4),
  .md :global(h5),
  .md :global(h6) {
    margin: 1.5em 0 0.5em;
    font-weight: 600;
    line-height: 1.3;
    letter-spacing: -0.011em;
  }
  .md :global(h1) {
    font-size: 1.45em;
  }
  .md :global(h2) {
    font-size: 1.25em;
  }
  .md :global(h3) {
    font-size: 1.1em;
  }
  .md :global(h4),
  .md :global(h5),
  .md :global(h6) {
    font-size: 1em;
  }
  .md :global(h1),
  .md :global(h2) {
    padding-bottom: 0.3em;
    border-bottom: 1px solid color-mix(in srgb, var(--edge) 80%, transparent);
  }
  /* A heading that follows a heading is its subtitle: no second gap. */
  .md :global(:is(h1, h2, h3, h4) + :is(h2, h3, h4, h5)) {
    margin-top: 0.7em;
  }
  .md :global(ul),
  .md :global(ol) {
    margin: 0.65em 0;
    padding-left: 1.5em;
  }
  .md :global(li) {
    margin: 0.3em 0;
    padding-left: 0.15em;
  }
  .md :global(li > :is(ul, ol)) {
    margin: 0.3em 0;
  }
  /* Markers carry the accent, quietened for a bullet and at text strength
     for a numbered step, where the number is content: the one place the
     house colour runs through an agent's prose. */
  .md :global(ul > li)::marker {
    color: color-mix(in srgb, var(--accent) 70%, var(--muted));
  }
  .md :global(ol > li)::marker {
    color: var(--accent-text);
    font-variant-numeric: tabular-nums;
    font-weight: 500;
  }
  .md :global(code) {
    font-family: var(--mono, monospace);
    font-size: 0.88em;
    background: color-mix(in srgb, var(--fg) 6.5%, transparent);
    border-radius: 5px;
    padding: 0.14em 0.38em;
  }
  .md :global(.md-path) {
    cursor: pointer;
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--fg) 35%, transparent);
    text-underline-offset: 2px;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .md :global(.md-path:hover) {
    color: var(--accent);
    text-decoration-color: var(--accent);
  }
  .md :global(code.md-path:hover) {
    background: color-mix(in srgb, var(--accent) 12%, transparent);
  }
  /* Several files answer to this name: the dashed underline says a click
     asks which. */
  .md :global(.md-path.md-ambiguous) {
    text-decoration-style: dashed;
  }
  .md :global(pre) {
    position: relative; /* the copy button's anchor */
    background: color-mix(in srgb, var(--fg) 4%, transparent);
    border: 1px solid color-mix(in srgb, var(--edge) 75%, transparent);
    border-radius: 10px;
    padding: 12px 14px;
    overflow-x: auto;
    margin: 0.9em 0;
    line-height: 1.55;
  }
  /* The CODE child is the horizontal scroller (not the pre), so the pinned
     copy button never rides away with scrolled content; a bare raw-HTML pre
     (no code child) still scrolls itself and only loses the pinning. */
  .md :global(pre code) {
    display: block;
    overflow-x: auto;
    background: none;
    padding: 0;
    font-size: var(--text-sm);
  }
  /* Fenced-block copy chrome: hover-reveal (the .rewind-btn language). The
     scrim keeps the icon legible over code beneath it — token-only, so both
     themes hold. */
  .md :global(.md-copy) {
    position: absolute;
    top: 7px;
    right: 7px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 4px;
    background: color-mix(in srgb, var(--term-bg) 82%, transparent);
    border: 1px solid var(--edge);
    border-radius: 5px;
    color: var(--muted);
    cursor: pointer;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }
  .md :global(.md-run) {
    position: absolute;
    top: 5px;
    right: 31px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 4px;
    background: color-mix(in srgb, var(--term-bg) 82%, transparent);
    border: 1px solid var(--edge);
    border-radius: 5px;
    color: var(--muted);
    cursor: pointer;
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease;
  }
  .md :global(pre:hover .md-run),
  .md :global(.md-run:focus-visible) {
    opacity: 1;
  }
  .md :global(.md-run:hover) {
    color: var(--accent);
  }
  .md :global(pre:hover .md-copy),
  .md :global(blockquote:hover > .md-copy),
  .md :global(.md-copy:focus-visible),
  .md :global(.md-copy.copied) {
    opacity: 1;
  }
  .md :global(.md-copy:hover),
  .md :global(.md-copy.copied) {
    color: var(--accent);
  }
  .md :global(.md-copy .ic-check),
  .md :global(.md-copy.copied .ic-copy) {
    display: none;
  }
  .md :global(.md-copy.copied .ic-check) {
    display: block;
  }
  /* Quoted material (agents echo source prose back for review): a rule in
     the margin and a quieter ink — prose-set and wrapped, deliberately
     unlike code chrome, with the same pinned copy affordance. No fill: the
     rule alone says "quoted", and the page stays one surface. */
  .md :global(blockquote) {
    position: relative; /* the copy button's anchor */
    margin: 0.9em 0;
    padding: 0.1em 2em 0.1em 1em;
    border-left: 3px solid color-mix(in srgb, var(--fg) 16%, transparent);
    color: color-mix(in srgb, var(--fg) 55%, var(--muted));
  }
  /* Trim the card's inner rhythm: first/last CONTENT blocks sit flush (the
     appended copy button is the structural last child, hence the `of` form). */
  .md :global(blockquote > :first-child) {
    margin-top: 0;
  }
  .md :global(blockquote > :nth-last-child(1 of :not(.md-copy))) {
    margin-bottom: 0;
  }
  .md :global(a) {
    color: var(--accent-text);
    text-decoration-line: underline;
    text-decoration-thickness: 1px;
    text-underline-offset: 3px;
    text-decoration-color: color-mix(in srgb, var(--accent-text) 38%, transparent);
    transition: text-decoration-color 0.12s ease;
  }
  .md :global(a:hover) {
    text-decoration-color: var(--accent-text);
  }
  /* Chat's one table delta over the shared recipe (app.css "Markdown
     tables"), which styles the .md-table host tables.ts emits and every
     cell — and resets the root's break-anywhere wrapping on hosted cells
     (why: there). Headers stay on one line so column names read as labels.
     An agent's literal <table> HTML has NO host (marked passes it through),
     so it keeps the root's squeeze-to-fit wrapping — never wider than the
     transcript. */
  .md :global(.md-table th) {
    white-space: nowrap;
  }
  .md :global(hr) {
    border: none;
    border-top: 1px solid var(--edge);
    margin: 1.4em 0;
  }
  /* Local images are embed cards (upgradeEmbeds). Until a streaming
     segment closes, its placeholder holds a quiet box of about a card's
     header height; once upgraded it is hidden beside its card. */
  .md :global(img[data-md-embed]) {
    display: block;
    width: min(100%, 420px);
    height: 64px;
    margin: 0.4em 0;
    border: 1px dashed color-mix(in srgb, var(--edge) 80%, transparent);
    border-radius: 8px;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  /* A document's placeholder is chip-sized: it becomes one (embedsAsChip),
     and the line should not jump when its segment closes. */
  .md
    :global(
      img[data-md-embed]:not(.md-embed-src):is(
          [data-md-embed$=".md" i],
          [data-md-embed*=".md#" i],
          [data-md-embed$=".markdown" i],
          [data-md-embed$=".docx" i],
          [data-md-embed$=".pptx" i]
        )
    ) {
    display: inline-block;
    width: 9em;
    height: 1.5em;
    margin: 0.15em 0.25em 0.15em 0;
    border-radius: 999px;
    vertical-align: middle;
  }
  /* A deck's slide (`deck.pptx#slide=N`) is a 16:9 slide with a caption
     line under it (`EmbedCard`'s `.slide` head, 26px), and its placeholder
     is that same box from the first streamed chunk. Its width is its
     run's (`slideRuns.ts`): here the strip's, a third of the reply's width
     (three clicks of a build sit side by side; the space a line leaves
     between tiles is allowed for), which is also what a slide inside a
     sentence gets and what a run is held at while it may still grow.
     Tiles share a line and wrap. */
  .md :global(.md-embed.md-embed-slide),
  .md :global(img[data-md-embed*=".pptx#" i][data-md-embed*="slide=" i]:not(.md-embed-src)) {
    display: inline-block;
    box-sizing: border-box;
    /* The placeholder and the card must be the same box to the pixel, so
       both size against the reply's own font (`inherit` here; the card sets
       its own inside): three 8px gaps, and three times the space a line or
       paragraph break leaves between tiles, which is the reply's font's
       (0.4em covers it at any chat font size). */
    font-size: inherit;
    width: clamp(180px, calc((100% - 24px - 1.2em) / 3), 320px);
    max-width: 100%;
    margin: 6px 8px 6px 0;
    vertical-align: top;
  }
  .md :global(img[data-md-embed*=".pptx#" i][data-md-embed*="slide=" i]:not(.md-embed-src)) {
    height: auto;
    aspect-ratio: 16 / 9;
    margin-bottom: 32px;
    border: none;
    border-radius: 8px;
    background: color-mix(in srgb, var(--fg) 5%, transparent);
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--edge) 80%, transparent);
    /* The caption is drawn under the slide once it is a card. */
    color: transparent;
    overflow: hidden;
  }
  /* One or two slides whose run may still grow (a reply streaming in): the
     box is reserved at the strip's size and not yet shown, so the slide is
     first seen at its own size (`slideRuns.ts`). */
  .md :global(p.md-slides-held > .md-embed.md-embed-slide),
  .md :global(p.md-slides-held > img[data-md-embed]:not(.md-embed-src)) {
    visibility: hidden;
  }
  /* Two slides share the row, half each: one 8px gap between them and
     the space a paragraph break may leave there (0.4em of the reply's
     font), the second giving up the gap after it so the pair reaches the
     row's edge as one slide alone does; never larger than half of what
     one alone may be. */
  .md :global(p.md-slides-pair > .md-embed.md-embed-slide),
  .md :global(p.md-slides-pair > img[data-md-embed]:not(.md-embed-src)) {
    width: min(calc((100% - 8px - 0.4em) / 2), 369px);
  }
  .md :global(p.md-slides-pair.md-slides-end > .md-embed.md-embed-slide:last-of-type),
  .md :global(p.md-slides-pair.md-slides-end > img[data-md-embed]:last-of-type:not(.md-embed-src)) {
    margin-right: 0;
  }
  /* One slide alone is presented as a picture is: the width an image embed
     of that shape takes (`ImageBody`: at most 420px tall, so 746.67px wide
     at 16:9, and never wider than the reply), on a line of its own, with a
     figure's spacing above and below. */
  .md :global(p.md-slides-lone > .md-embed.md-embed-slide),
  .md :global(p.md-slides-lone > img[data-md-embed]:not(.md-embed-src)) {
    display: block;
    width: min(100%, 746.67px);
    margin: 12px 0;
  }
  /* The card's caption line is part of its box, so the placeholder
     carries those 26px inside its own (padding under the 16:9 slide) and
     not as margin: a block's bottom margin collapses with the next block's
     top margin, and before a heading the two boxes would differ. */
  .md :global(p.md-slides-lone > img[data-md-embed]:not(.md-embed-src)) {
    box-sizing: content-box;
    padding-bottom: 26px;
    margin-bottom: 12px;
    border-radius: 10px;
    background-clip: content-box;
    box-shadow: none;
  }
  .md :global(p.md-slides-lone > .md-embed-slide .deck-body .frame) {
    border-radius: 10px;
  }
  /* The tile's slot carries the spacing; the card inside fills it. */
  .md :global(.md-embed-slide > .embed-card) {
    margin: 0;
  }
  /* A paragraph of nothing but slides (the sanitizer marks it) gives its
     tiles to the reply's own flow, so the slides of neighbouring paragraphs
     and of lines in one paragraph run on as one strip. */
  .md :global(p.md-slide-row) {
    display: contents;
  }
  .md :global(p.md-slide-row > br) {
    display: none;
  }
  /* Slides on consecutive lines sit side by side in any paragraph: the
     line break between two of them (marked by the sanitizer) is never
     drawn, so a strip does not turn into a column when a sentence
     follows it. */
  .md :global(br.md-slide-br) {
    display: none;
  }
  .md :global(img.md-embed-src) {
    display: none;
  }
  .md :global(.md-embed) {
    display: block;
    max-width: 100%;
  }
  /* A document the prose embeds is named inline on a chip; several in a
     row share the line. */
  .md :global(.md-embed.md-embed-chip) {
    display: inline-flex;
    vertical-align: baseline;
    margin: 0.15em 0.25em 0.15em 0;
  }
  .md :global(.md-embed-text) {
    color: var(--muted);
    font-size: var(--text-sm);
  }
</style>
