<script lang="ts">
  /**
   * One card for any embedded file — in a document, in agent prose, in a
   * hover preview (compact). A thin header (file icon, name, the
   * piece shown, open in a pane, download on a remote host) over the file's
   * own compact viewer: an image (a `#xywh=` region cropped), a PDF page, a
   * code excerpt with line numbers, a table slice, a sandboxed HTML report,
   * a player, a notebook cell, a Marp slide, a PowerPoint slide (at the
   * click a reference names), a markdown excerpt — or a plain file card for
   * everything else.
   *
   * Nothing loads until the card nears its scroller's viewport. Its box is
   * reserved from the start (image dimensions come with the resolve answer),
   * so nothing jumps as bytes arrive. While on screen the card watches its
   * file (the daemon's bounded disk monitor): an overwrite re-resolves it
   * (once a burst of writes settles), and the new version's `/raw` ticket is a new URL, so the fresh bytes
   * show; an unchanged file keeps its URL and the browser's cached copy.
   * Missing files and failed loads say so in place — never a blank box.
   */
  import FileIcon from "../FileIcon.svelte";
  import FolderIcon from "../FolderIcon.svelte";
  import { formatMtime, fsDownload, humanSize, tableHeaderRow } from "../../previews/files";
  import { basename } from "../paths";
  import { isRemoteHost } from "../../net/api";
  import { fileHandle } from "../fileHandle";
  import { openPath } from "../openPath";
  import { isAbsolute } from "../paths";
  import type { Reveal } from "../reveal";
  import { lastDiskChange, releaseDiskFile, retainDiskFile } from "../../workspace/diskWatch";
  import {
    embedKind,
    isMissing,
    peekFile,
    rawUrl,
    resolveFile,
    type TargetInfo,
    type TargetResult,
  } from "./embed";
  import { deckLabel, fragmentLabel, fragmentReveal, parseEmbedFragment } from "./fragment";
  import type { DeckPlace } from "./deckSlide";
  import DeckBody from "./DeckBody.svelte";
  import ImageBody from "./ImageBody.svelte";
  import PdfBody from "./PdfBody.svelte";
  import CodeBody from "./CodeBody.svelte";
  import TableBody from "./TableBody.svelte";
  import HtmlBody from "./HtmlBody.svelte";
  import MediaBody from "./MediaBody.svelte";
  import NotebookBody from "./NotebookBody.svelte";
  import MarkdownBody from "./MarkdownBody.svelte";

  interface Props {
    /** The file: its absolute path once resolved; before that (or when it
     *  is missing) the target as written, which the header shows. */
    path: string;
    /** The resolve answer (`resolveTargets`), when the host already has it. */
    info?: TargetResult | null;
    /** The piece to show (`page=3`, `L10-L30`, …), without the `#`. */
    fragment?: string | null;
    /** Caption / alt text. */
    alt?: string;
    /** The author's width hint in px (`![x|400](…)`). */
    width?: number | null;
    /** A glance (the hover preview): a fixed, shorter body. */
    compact?: boolean;
    /** The host supplies its own filename/actions (Finder's preview column). */
    chrome?: boolean;
    /** Past the host's budget of live drawings: a deck's slide keeps its
     *  box and opens its deck, but is not read or drawn. */
    idle?: boolean;
    /** How to resolve when no `info` came with the card (chat prose embeds
     *  resolve against the session's directories). Default: `path` as an
     *  absolute path. Null answer = unknown (the daemon did not answer). */
    resolve?: () => Promise<TargetResult | null>;
    /** Open in a pane. Default: the workbench opener (`openPath`). */
    onOpen?: (path: string, kind: "file" | "dir", reveal?: Reveal) => void;
    /** The chat whose answer shows the card: an HTML page in it may send
     *  to that chat (`shared/pageMessage.ts`). */
    chat?: string | null;
    /** With `compact`: a thumbnail — an HTML page drawn as a scaled picture
     *  of the whole page (`HtmlBody`), a PDF's page as wide as the box,
     *  top-aligned (`PdfBody`). Opt-in; off by default. */
    thumbnail?: boolean;
  }

  let {
    path,
    info = null,
    fragment = null,
    alt = "",
    width = null,
    compact = false,
    chrome = true,
    idle = false,
    resolve,
    onOpen,
    chat = null,
    thumbnail = false,
  }: Props = $props();

  /** A fresher answer than `info` (a self-resolve, or a refresh after the
   *  file changed on disk). Cleared when the host hands a new `info`. */
  let fetched = $state<TargetResult | null>(null);
  let failed = $state<string | null>(null);
  let resolving = false;
  $effect(() => {
    void info;
    fetched = null;
    failed = null;
  });
  /** A card that resolves its own absolute path takes a recent answer at
   *  mount, so a remount reserves its final box before the first paint. */
  const recentInfo = $derived(
    info === null && resolve === undefined && isAbsolute(path) ? peekFile(path) : null,
  );
  const current = $derived<TargetResult | null>(fetched ?? info ?? recentInfo);
  const hit = $derived<TargetInfo | null>(current !== null && !isMissing(current) ? current : null);
  const kind = $derived(hit !== null ? embedKind(hit) : null);
  const name = $derived(basename(hit?.path ?? path) || path);
  /** The piece to show, read as links and references read it (`cell=`
   *  depends on the file's extension). */
  const frag = $derived(parseEmbedFragment(fragment, hit?.path ?? path));
  /** Where a deck's named slide stands, once its body has read the deck. */
  let place = $state<DeckPlace | null>(null);
  $effect(() => {
    void hit?.version;
    void fragment;
    place = null;
  });
  const label = $derived(
    kind === "pptx" ? deckLabel(frag, place) : fragmentLabel(frag, tableHeaderRow(hit?.path ?? path)),
  );
  /** A deck's slide in prose is a figure: the slide, and under it the
   *  author's caption (the file's name when there is none). Known from the
   *  name alone, so the tile has its final box before the file resolves,
   *  while it is missing, and when it can't be reached. */
  const figure = $derived(
    !compact && chrome && embedKind({ path: hit?.path ?? path, kind: hit?.kind ?? "file" }) === "pptx",
  );
  /** A slide's figure names itself by the author's caption, in the prose's
   *  own voice; the file's name is in its tooltip. */
  const captioned = $derived(figure && alt !== "");
  /** `![…](page.html#inline)`: a page that is part of the answer (a quiz, an
   *  interactive plot), not a file to open — drawn in the prose at its own
   *  height, without the file's header, box or caption; an open button on
   *  hover. Without `#inline` an HTML page is a file card (a report). */
  const inline = $derived(kind === "html" && frag.anchor === "inline" && !compact && chrome);

  let card = $state<HTMLElement | null>(null);
  /** Near the scroller's viewport: load (one-way — a loaded body stays). */
  let near = $state(false);
  /** Actually on screen: watch the file for changes. */
  let onScreen = $state(false);

  /** The nearest scrolling ancestor — the observers' root, so the preload
   *  margin extends past the scroller's edge rather than the window's. */
  function scrollParent(el: HTMLElement): Element | null {
    for (let p = el.parentElement; p !== null; p = p.parentElement) {
      const oy = getComputedStyle(p).overflowY;
      if (oy === "auto" || oy === "scroll") return p;
    }
    return null;
  }

  $effect(() => {
    const el = card;
    if (el === null) return;
    if (typeof IntersectionObserver === "undefined") {
      near = true;
      onScreen = true;
      return;
    }
    const root = scrollParent(el);
    const nearing = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          near = true;
          nearing.disconnect();
        }
      },
      { root, rootMargin: "480px 0px" },
    );
    const seeing = new IntersectionObserver((entries) => {
      const last = entries[entries.length - 1];
      if (last !== undefined) onScreen = last.isIntersecting;
    }, { root });
    nearing.observe(el);
    seeing.observe(el);
    return () => {
      nearing.disconnect();
      seeing.disconnect();
    };
  });

  function defaultResolve(): Promise<TargetResult | null> {
    return isAbsolute(path) ? resolveFile(path) : Promise.resolve(null);
  }

  async function load(): Promise<void> {
    if (resolving) return;
    resolving = true;
    failed = null;
    try {
      const r = await (resolve ?? defaultResolve)();
      if (r === null) failed = "couldn't reach the daemon";
      else fetched = r;
    } catch (e) {
      failed = e instanceof Error ? e.message : "couldn't resolve this file";
    } finally {
      resolving = false;
    }
  }

  // Resolve once near, when the host did not already.
  $effect(() => {
    if (!near || current !== null || failed !== null) return;
    void load();
  });

  // A recent answer only reserved the box: the file may have been
  // rewritten since (an agent re-plotting under the same name), and the
  // disk watch reports changes from mount on. Ask once more when near.
  let revalidated = false;
  $effect(() => {
    if (!near || revalidated || fetched !== null || info !== null || recentInfo === null) return;
    revalidated = true;
    void resolveFile(path, { fresh: true }).then((r) => {
      if (r !== null && fetched === null) fetched = r;
    });
  });

  /** A missing file may be written after the prose that embeds it (an
   *  agent announces the plot, then saves it): look again whenever the card
   *  comes back on screen, at most every few seconds. */
  const canRecheck = $derived(resolve !== undefined || isAbsolute(path));
  let checkedAt = 0;
  $effect(() => {
    if (!onScreen || current === null || !isMissing(current) || !canRecheck) return;
    if (Date.now() - checkedAt < 8000) return;
    checkedAt = Date.now();
    void load();
  });

  // While on screen, watch the file: an overwrite re-resolves it (a new
  // version is a new ticket, so the body reloads fresh bytes); a delete
  // turns the card into its missing state. Registered only while visible —
  // the daemon's watch list is small (64 paths) and shared with open panes.
  /** A primitive, so a refresh to a new version (same path) keeps the
   *  registration instead of dropping and re-adding it. */
  const watchedPath = $derived(hit?.path ?? null);
  /** Quiet time before a changed file is resolved again: an agent rewriting
   *  a file several times in a row (a deck through the PowerPoint plugin, a
   *  plot re-saved) gives one new version, so one fresh read of the body
   *  (a whole deck re-parsed), not one per write. */
  const CHANGE_SETTLE_MS = 600;
  /** A file rewritten without pause still refreshes this often. */
  const CHANGE_SETTLE_MAX_MS = 3000;
  $effect(() => {
    const target = watchedPath;
    if (!onScreen || target === null) return;
    retainDiskFile(target);
    let first = true;
    let seen = 0;
    let settle: ReturnType<typeof setTimeout> | null = null;
    let since = 0;
    const refresh = (): void => {
      settle = null;
      void resolveFile(target, { fresh: true }).then((r) => {
        if (r !== null && hit?.path === target) fetched = r;
      });
    };
    const stop = lastDiskChange.subscribe((change) => {
      if (first) {
        first = false;
        seen = change?.seq ?? 0;
        return;
      }
      if (change === null || change.seq === seen) return;
      seen = change.seq;
      if (change.removed.includes(target)) {
        if (settle !== null) clearTimeout(settle);
        settle = null;
        fetched = { missing: true };
      } else if (change.files.includes(target)) {
        const now = Date.now();
        if (settle === null) since = now;
        else clearTimeout(settle);
        settle = setTimeout(refresh, Math.max(0, Math.min(CHANGE_SETTLE_MS, since + CHANGE_SETTLE_MAX_MS - now)));
      }
    });
    return () => {
      stop();
      releaseDiskFile(target);
      // Scrolled away mid-settle: the change is not lost (the watch starts
      // over on the next reveal and would not see it again).
      if (settle !== null) {
        clearTimeout(settle);
        refresh();
      }
    };
  });

  const reveal = $derived(fragmentReveal(frag));
  const remote = isRemoteHost();

  function open(): void {
    const p = hit?.path;
    if (p === undefined || hit === null) return;
    if (onOpen !== undefined) onOpen(p, hit.kind, reveal);
    else openPath(p, hit.kind, reveal !== undefined ? { reveal } : {});
  }

  /** The card's name and a picture or page body are handles on the file:
   *  dragged onto an agent's input (or from the right-click menu) it is
   *  referenced there. Text bodies stay selectable, so they are not. */
  const grip = fileHandle(() => (hit !== null ? { path: hit.path, kind: hit.kind } : null));

  function download(): void {
    if (hit !== null) void fsDownload(hit.path);
  }

  const url = $derived(hit !== null ? rawUrl(hit) : null);
  const facts = $derived.by(() => {
    if (hit === null) return "";
    const bits: string[] = [];
    if (hit.kind === "file") bits.push(humanSize(hit.size));
    if (hit.mtime_ms !== null) bits.push(`modified ${formatMtime(hit.mtime_ms / 1000)}`);
    return bits.join(" · ");
  });
</script>

<div
  class="embed-card"
  class:compact
  class:bare={!chrome}
  class:fit={kind === "image" && !compact}
  class:slide={figure}
  class:missing={current !== null && isMissing(current)}
  class:inline
  bind:this={card}
  data-embed-kind={kind ?? "pending"}
>
  {#if chrome && !inline}
  <div class="head">
    <button class="name" title={hit !== null ? `${captioned ? `${alt} — ` : ""}open ${hit.path} in a pane` : path} disabled={hit === null} onclick={open} {@attach grip}>
      {#if kind === "dir"}
        <FolderIcon size={13} />
      {:else if !captioned}
        <FileIcon path={hit?.path ?? path} size={13} />
      {/if}
      <span class="label" class:said={captioned}>{captioned ? alt : name}</span>
    </button>
    {#if label !== ""}<span class="frag" title={fragment ?? ""}>{label}</span>{/if}
    <span class="spacer"></span>
    {#if hit !== null}
      {#if remote && hit.kind === "file"}
        <button class="act" title="download to this computer" aria-label="download {name}" onclick={download}>
          <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"
            ><path d="M8 2.5v8M4.5 7.5 8 11l3.5-3.5M3 13.5h10" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" /></svg
          >
        </button>
      {/if}
      <button class="act" title="open in a pane" aria-label="open {name} in a pane" onclick={open}>
        <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"
          ><path d="M9.5 2.5h4v4M13.5 2.5 8 8M6.5 3.5h-3v9h9v-3" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" /></svg
        >
      </button>
    {/if}
  </div>
  {/if}

  {#if figure && hit === null}
    <DeckBody
      {path}
      version=""
      size={null}
      at={{}}
      name={alt !== "" ? alt : name}
      compact={false}
      active={false}
      hold={current !== null
        ? { text: `Not found: ${path}`, action: canRecheck ? "check again" : "" }
        : failed !== null
          ? { text: failed, action: "try again" }
          : { text: "", action: "" }}
      onOpen={() => {
        checkedAt = Date.now();
        void load();
      }}
    />
  {:else if current === null}
    <div class="state" class:tile={compact}>
      {#if failed !== null}
        <span>{failed}</span>
        <button class="retry" onclick={() => void load()}>try again</button>
      {:else}
        <span class="quiet">{near ? "loading…" : ""}</span>
      {/if}
    </div>
  {:else if hit === null}
    <div class="state gone" class:tile={compact}>
      <span>Not found: <code>{path}</code></span>
      <span class="quiet">nothing at this path — it may not have been written yet, or it moved</span>
      {#if canRecheck}
        <button class="retry" onclick={() => { checkedAt = Date.now(); void load(); }}>check again</button>
      {/if}
    </div>
  {:else if kind === "image"}
    <ImageBody
      {url}
      natural={hit.width !== undefined && hit.height !== undefined ? { w: hit.width, h: hit.height } : null}
      region={frag.at?.region}
      alt={alt || name}
      hint={width}
      {compact}
      active={near}
      onOpen={open}
      {grip}
    />
  {:else if kind === "pdf"}
    <PdfBody {url} page={frag.at?.page ?? 1} region={frag.at?.region} {compact} thumbnail={thumbnail && compact} active={near} onOpen={open} {grip} />
  {:else if kind === "code"}
    <CodeBody path={hit.path} version={hit.version} lines={frag.lines} {compact} active={near} />
  {:else if kind === "table" || kind === "xlsx"}
    <TableBody path={hit.path} version={hit.version} {kind} {frag} {compact} active={near} />
  {:else if kind === "html"}
    <HtmlBody
      {url}
      title={alt !== "" ? alt : name}
      {compact}
      {inline}
      active={near}
      visible={onScreen}
      {chat}
      thumbnail={thumbnail && compact}
      writtenAtMs={hit?.mtime_ms ?? null}
      onOpen={open}
    />
  {:else if kind === "video" || kind === "audio"}
    <MediaBody {url} {kind} time={frag.at?.time} {compact} active={near} onDownload={remote ? download : undefined} />
  {:else if kind === "notebook"}
    <NotebookBody path={hit.path} version={hit.version} cell={frag.at?.cell} {compact} active={near} />
  {:else if kind === "markdown"}
    <MarkdownBody
      path={hit.path}
      version={hit.version}
      anchor={frag.anchor}
      slide={frag.at?.slide}
      {compact}
      active={near}
      onOpen={open}
    />
  {:else if kind === "pptx"}
    <DeckBody
      path={hit.path}
      version={hit.version}
      size={hit.size}
      at={frag.at ?? {}}
      name={alt !== "" ? alt : name}
      where={label}
      tabStop={!chrome}
      {compact}
      active={near}
      {idle}
      onOpen={open}
      onPlace={(p) => (place = p)}
      {grip}
    />
  {:else}
    <div class="state file" class:tile={compact}>
      {#if kind === "dir"}
        <FolderIcon size={28} />
      {:else}
        <FileIcon path={hit.path} size={28} />
      {/if}
      <span class="facts">{facts}</span>
      {#if !chrome && kind === "file"}<span class="quiet">No inline preview for this file type.</span>{/if}
    </div>
  {/if}
  {#if alt !== "" && kind !== null && kind !== "image" && !figure && !compact && !inline}
    <div class="caption">{alt}</div>
  {/if}
</div>

<style>
  /* Part of the answer: no box, no header, no caption — the page draws in
     the prose on the app's background, at its own height. */
  .embed-card.inline {
    border-color: transparent;
    border-radius: 0;
    background: transparent;
    box-shadow: none;
    /* The open button sits under the page, in this kept space. */
    overflow: visible;
    margin-bottom: 1.7em;
  }
  .embed-card {
    display: flex;
    flex-direction: column;
    min-width: 0;
    max-width: 100%;
    margin: 0.9em 0;
    border: 1px solid color-mix(in srgb, var(--edge) 75%, transparent);
    border-radius: 10px;
    background: color-mix(in srgb, var(--fg) 2%, var(--bg));
    overflow: hidden;
    /* Agent prose around the card must not restyle it. */
    font-size: var(--text-sm);
    line-height: 1.45;
    color: var(--fg);
    text-align: left;
    white-space: normal;
  }
  .embed-card.compact {
    margin: 0;
    height: 100%;
  }
  /* A picture is a figure, not a card: it hugs the picture, draws no box of
     its own, and names the file in a caption under it. */
  .embed-card.fit {
    width: fit-content;
    min-width: min(240px, 100%);
    border: none;
    border-radius: 0;
    background: none;
    overflow: visible;
  }
  .embed-card.fit > .head {
    order: 1;
    min-height: 24px;
    padding: 3px 0 0;
    border-bottom: none;
  }
  .embed-card.fit > .head .name {
    padding-left: 2px;
  }
  .embed-card.fit > :global(.image-body) {
    padding: 0;
    background: none;
  }
  .embed-card.fit:not(.bare) > :global(.image-body .frame) {
    border-radius: 10px;
    box-shadow: 0 0 0 1px color-mix(in srgb, var(--edge) 80%, transparent);
  }
  .embed-card.fit.missing {
    border: 1px dashed color-mix(in srgb, var(--edge) 75%, transparent);
    border-radius: 10px;
  }
  .embed-card.fit.missing > .head {
    order: 0;
    padding: 0 4px 0 6px;
  }
  /* A deck's slide is a figure too, of a fixed shape: as wide as its slot
     (a tile in a row of slides), the caption under the slide. */
  .embed-card.slide {
    width: 100%;
    border: none;
    border-radius: 0;
    background: none;
    overflow: visible;
  }
  .embed-card.slide.missing {
    border: none;
  }
  .embed-card.slide > .head {
    order: 1;
    /* A fixed height, with the placeholder's (Markdown.svelte): the tile is
       the same size before and after it becomes a card. */
    height: 26px;
    min-height: 0;
    padding: 2px 0 0;
    border-bottom: none;
  }
  .embed-card.slide > .head .name {
    padding-left: 2px;
  }
  /* A tile is narrow: which slide and click it shows is never cut short;
     the caption gives way, and takes the room the header's actions would
     (the slide itself opens the deck; its menu has the rest). */
  .embed-card.slide > .head .frag {
    max-width: none;
  }
  .embed-card.slide > .head .act,
  .embed-card.slide > .head .spacer {
    display: none;
  }
  .embed-card.slide > :global(.deck-body) {
    padding: 0;
    background: none;
  }
  .embed-card.slide > :global(.deck-body .frame) {
    margin: 0;
    border-radius: 8px;
  }
  /* A caption is the author's words, not a file name. */
  .label.said {
    font-family: var(--ui-font);
  }
  .embed-card.missing {
    border-style: dashed;
    background: transparent;
  }
  .embed-card.bare {
    width: 100%;
    min-width: 0;
    margin: 0;
    border: none;
    border-radius: 0;
    background: transparent;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 28px;
    padding: 0 4px 0 6px;
    border-bottom: 1px solid color-mix(in srgb, var(--edge) 45%, transparent);
  }
  .missing .head {
    border-bottom-style: dashed;
  }
  .name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 3px 4px;
    border: none;
    border-radius: 4px;
    background: none;
    /* The name is there when you look for it: the muted voice at rest (no
       fainter: it must hold the theme's contrast floor), in ink once the
       pointer or the keyboard is on the card. */
    color: var(--muted);
    font: inherit;
    font-family: var(--file-font, var(--mono, monospace));
    font-size: var(--text-xs);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .name > :global(svg) {
    flex: none;
    opacity: 0.75;
    transition: opacity 0.12s ease;
  }
  .embed-card:hover .name:not(:disabled),
  .embed-card:focus-within .name:not(:disabled) {
    color: var(--fg);
  }
  .embed-card:hover .name > :global(svg),
  .embed-card:focus-within .name > :global(svg) {
    opacity: 1;
  }
  /* Out-specifies the card-hover ink above: on the name itself, the link
     colour. */
  .embed-card .name:hover:not(:disabled) {
    color: var(--accent);
    background: color-mix(in srgb, var(--fg) 5%, transparent);
  }
  .name:disabled {
    cursor: default;
    color: var(--muted);
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .frag {
    flex: none;
    max-width: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 1px 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--accent) 10%, transparent);
    color: color-mix(in srgb, var(--accent) 80%, var(--fg));
    font-size: var(--text-xs);
  }
  .spacer {
    flex: 1;
  }
  .act {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 22px;
    border: none;
    border-radius: 4px;
    background: none;
    color: var(--muted);
    cursor: pointer;
    /* Actions keep their place and show with the pointer or the keyboard,
       so nothing moves when they appear. */
    opacity: 0;
    transition:
      opacity 0.12s ease,
      color 0.12s ease,
      background-color 0.12s ease;
  }
  .embed-card:hover .act,
  .embed-card:focus-within .act,
  .embed-card.compact .act {
    opacity: 1;
  }
  @media (hover: none) {
    .act {
      opacity: 1;
    }
  }
  .act:hover {
    color: var(--accent);
    background: color-mix(in srgb, var(--fg) 6%, transparent);
  }
  .state {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    justify-content: center;
    gap: 4px;
    min-height: 64px;
    padding: 10px 12px;
    color: var(--fg);
  }
  .state.tile {
    flex: 1;
    min-height: 120px;
  }
  .state.gone {
    color: var(--muted);
  }
  .state.gone code {
    font-family: var(--mono, monospace);
    font-size: 0.95em;
    color: var(--fg);
  }
  .state.file {
    flex-direction: row;
    align-items: center;
    justify-content: flex-start;
    gap: 10px;
    min-height: 56px;
    color: var(--muted);
  }
  .state.file.tile {
    flex-direction: column;
    justify-content: center;
    align-items: center;
  }
  .facts {
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .quiet {
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .retry {
    padding: 2px 8px;
    border: 1px solid var(--edge);
    border-radius: 4px;
    background: none;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
  }
  .retry:hover {
    color: var(--accent);
    border-color: var(--accent);
  }
  .caption {
    padding: 4px 10px 6px;
    border-top: 1px solid color-mix(in srgb, var(--edge) 45%, transparent);
    color: var(--muted);
    font-size: var(--text-xs);
  }
</style>
