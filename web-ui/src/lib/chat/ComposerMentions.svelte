<script lang="ts">
  /**
   * The composer's `@` mentions as quiet pills, drawn UNDER the textarea: a
   * mirror of the draft laid out exactly like the field (its own padding,
   * font and wrapping, copied from the textarea's computed style), with
   * transparent text and a tinted background on each mention. The textarea
   * still owns every glyph, the caret, selection, IME and undo — this layer
   * only paints and never changes what is sent.
   *
   * A dropped file's short form (`uploadTokens.ts`) also answers a hover:
   * its name whole and the path the send will put back, in a small tip
   * above the pill — the long location on demand, never in the sentence.
   */
  import TerminalIcon from "../shared/TerminalIcon.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { mentionableAgents } from "./agentMentions";
  import FileIcon from "../shared/FileIcon.svelte";
  import { extractFileRefs, quotedMentionBody } from "../shared/fileRef";
  import { mayHoldTokens, tokenSpans, type UploadTokens } from "./uploadTokens";
  import { replyTagKind, type ReplyTagKind } from "./replyTags";

  interface Props {
    text: string;
    /** Short form → whole mention; read when `text` changes (the composer
     *  records a short form before it writes one into the draft). */
    tokens: UploadTokens;
    field: HTMLTextAreaElement | null;
    /** A completion popover owns the space above the field: no tip. */
    quiet?: boolean;
  }

  let { text, tokens, field, quiet = false }: Props = $props();

  /** Past this the draft is a paste (a log, a table), not a message with
   *  mentions: no pills, and no per-keystroke scan of it. */
  const MAX_SCANNED = 8000;

  interface Run {
    text: string;
    /** For a mention: the whole mention an upload's short form stands for,
     *  or "" for any other mention. Null for plain text. */
    upload: string | null;
    /** A reply tag's kind (`replyTags.ts`): its own pill. */
    tag?: ReplyTagKind;
  }

  /** The draft cut at its mentions; empty when it has none, so a draft
   *  without pills costs no second layout of its text. */
  const runs = $derived.by((): Run[] => {
    const out: Run[] = [];
    let last = 0;
    if (text.length > MAX_SCANNED || !mayHoldTokens(text)) return out;
    // Dropped files' short forms by the composer's own rule (one may sit
    // against a word), then the typed mentions around them.
    const uploads = tokenSpans(text, tokens);
    const typed = extractFileRefs(text)
      .filter((f) => text.startsWith("@", f.start))
      .filter((f) => !uploads.some((u) => u.start < f.end && f.start < u.end))
      .map((f) => ({ start: f.start, end: f.end, upload: "" }));
    const marks: { start: number; end: number; upload: string; tag?: ReplyTagKind }[] = [
      ...uploads.map((u) => ({
        start: u.start,
        end: u.end,
        upload: tokens.get(u.token) ?? "",
        tag: replyTagKind(u.token) ?? undefined,
      })),
      ...typed,
    ];
    marks.sort((a, b) => a.start - b.start);
    for (const mark of marks) {
      if (mark.start > last) out.push({ text: text.slice(last, mark.start), upload: null });
      // An open item's tag needs no tip: it shows what it answers.
      const upload = mark.tag === "open" ? "" : mark.upload;
      out.push({ text: text.slice(mark.start, mark.end), upload, tag: mark.tag });
      last = mark.end;
    }
    if (out.length === 0) return out;
    // A trailing space gives a final newline its own line, as the textarea
    // shows it.
    out.push({ text: `${text.slice(last)} `, upload: null });
    return out;
  });

  let mirror = $state<HTMLElement | null>(null);

  let lastClientWidth = -1;
  let lastOffsetWidth = -1;

  /** The textarea's box and type, copied so both lay the text out alike;
   *  its scrollbar (when one takes room) widens the mirror's end padding. */
  function copyLayout(t: HTMLTextAreaElement, m: HTMLElement): void {
    const cs = getComputedStyle(t);
    // Only what differs is written: the mirror is a positioned layer, and in
    // WebKit a style change on one re-walks the page's compositing layers.
    const set = (p: (typeof COPIED)[number] | "paddingRight", value: string) => {
      if (m.style[p] !== value) m.style[p] = value;
    };
    for (const p of COPIED) set(p, cs[p]);
    const borders = parseFloat(cs.borderLeftWidth) + parseFloat(cs.borderRightWidth);
    const cw = t.clientWidth;
    const ow = t.offsetWidth;
    lastClientWidth = cw;
    lastOffsetWidth = ow;
    const scrollbar = Math.max(0, ow - cw - borders);
    set("paddingRight", `${parseFloat(cs.paddingRight) + scrollbar}px`);
  }
  const COPIED = [
    "fontFamily",
    "fontSize",
    "fontWeight",
    "fontStyle",
    "letterSpacing",
    "wordSpacing",
    "lineHeight",
    "tabSize",
    "textIndent",
    "paddingTop",
    "paddingBottom",
    "paddingLeft",
    "borderTopWidth",
    "borderRightWidth",
    "borderBottomWidth",
    "borderLeftWidth",
  ] as const;

  $effect(() => {
    const t = field;
    const m = mirror;
    if (t === null || m === null) return;
    copyLayout(t, m);
    const observer = new ResizeObserver(() => copyLayout(t, m));
    observer.observe(t);
    const follow = () => (m.scrollTop = t.scrollTop);
    t.addEventListener("scroll", follow, { passive: true });
    return () => {
      observer.disconnect();
      t.removeEventListener("scroll", follow);
    };
  });

  // Re-align scroll when runs change (e.g. a paste scrolls the field before
  // its scroll event lands), and only pay getComputedStyle when the field's
  // inner/outer width actually changed (a scrollbar appeared or disappeared);
  // ResizeObserver handles box resizes.
  $effect(() => {
    if (runs.length === 0 || field === null || mirror === null) return;
    if (field.clientWidth !== lastClientWidth || field.offsetWidth !== lastOffsetWidth) {
      copyLayout(field, mirror);
    }
    if (mirror.scrollTop !== field.scrollTop) mirror.scrollTop = field.scrollTop;
  });

  interface Hover {
    index: number;
    name: string;
    path: string;
    /** Anchored under the pill's left edge, or — for a pill in the field's
     *  right half — its right edge, so the tip never runs off the pane. */
    side: "left" | "right";
    /** A quote tag's whole passage, shown as prose instead of a path. */
    quote: string | null;
    x: number;
    bottom: number;
  }
  let hovered = $state<Hover | null>(null);

  /** The glyph of the agent an `agent:<id>` tip names. */
  function agentKindOf(path: string): string | null {
    return $mentionableAgents.find((a) => a.id === path.slice("agent:".length))?.agentKind ?? null;
  }

  /** The whole mention's path, without its `@` and quotes. */
  function pathOf(mention: string): string {
    return quotedMentionBody(mention) ?? mention.slice(1);
  }

  // Hover is read off the textarea (the mirror takes no pointer events):
  // which upload pill, if any, holds the pointer.
  $effect(() => {
    const t = field;
    const m = mirror;
    if (t === null || m === null) return;
    const move = (e: PointerEvent) => {
      if (tokens.size === 0) {
        if (hovered !== null) hovered = null;
        return;
      }
      const row = m.parentElement?.getBoundingClientRect();
      if (row === undefined) return;
      for (const mark of m.querySelectorAll<HTMLElement>("mark[data-upload]")) {
        for (const r of mark.getClientRects()) {
          if (e.clientX < r.left - 2 || e.clientX > r.right + 2 || e.clientY < r.top || e.clientY > r.bottom) {
            continue;
          }
          const index = Number(mark.dataset.index);
          if (hovered?.index === index) return;
          const run = runs[index];
          if (run?.upload == null || run.upload === "") return;
          const right = r.left - row.left > row.width / 2;
          hovered = {
            index,
            quote: run.tag === "quote" ? run.upload.replace(/^> ?/gm, "") : null,
            name: pathOf(run.text).replace(/^(?:term|agent):/, "").replace(/^["\u201c](.*)["\u201d]$/, "$1"),
            path: pathOf(run.upload),
            side: right ? "right" : "left",
            x: right ? Math.max(0, row.right - r.right) : Math.max(0, r.left - row.left),
            bottom: row.bottom - r.top + 6,
          };
          return;
        }
      }
      if (hovered !== null) hovered = null;
    };
    const leave = () => (hovered = null);
    t.addEventListener("pointermove", move);
    t.addEventListener("pointerleave", leave);
    t.addEventListener("scroll", leave, { passive: true });
    return () => {
      t.removeEventListener("pointermove", move);
      t.removeEventListener("pointerleave", leave);
      t.removeEventListener("scroll", leave);
    };
  });

  // A tip for a pill that is gone (the draft changed under it) goes too.
  $effect(() => {
    void runs;
    hovered = null;
  });
</script>

<!-- Whitespace-tight: the mirror is pre-wrap, so template whitespace would
     become layout the textarea doesn't have. -->
<!-- prettier-ignore -->
<div class="mirror" aria-hidden="true" bind:this={mirror}
  >{#each runs as run, i (i)}{#if run.upload === null}{run.text}{:else}<mark
        class:upload={run.upload !== ""}
        class:tag-open={run.tag === "open"}
        class:tag-quote={run.tag === "quote"}
        data-upload={run.upload !== "" ? "" : undefined}
        data-index={i}>{run.text}</mark>{/if}{/each}</div>
{#if hovered !== null && !quiet}
  {#key hovered.index}
    <div
      class="tip"
      class:quote={hovered.quote !== null}
      aria-hidden="true"
      style:left={hovered.side === "left" ? `${hovered.x}px` : undefined}
      style:right={hovered.side === "right" ? `${hovered.x}px` : undefined}
      style:bottom="{hovered.bottom}px"
    >
      {#if hovered.quote !== null}
      <span class="tip-quote">{hovered.quote}</span>
      {:else}
      <span class="tip-name">{#if hovered.path.startsWith("term:")}<TerminalIcon size={12} />{:else if hovered.path.startsWith("agent:")}<SessionGlyph kind="agent" agentKind={agentKindOf(hovered.path)} size={12} />{:else}<FileIcon path={hovered.name} size={12} />{/if}{hovered.name}</span>
      <span class="tip-path">{hovered.path}</span>
      {/if}
    </div>
  {/key}
{/if}

<style>
  /* Geometry and type come from the textarea (copyLayout); what stays here
     is what must match regardless: the box, the wrapping, no ink. */
  .mirror {
    position: absolute;
    inset: 0;
    z-index: -1;
    box-sizing: border-box;
    border-style: solid;
    border-color: transparent;
    overflow: hidden;
    white-space: pre-wrap;
    overflow-wrap: break-word;
    word-break: normal;
    color: transparent;
    pointer-events: none;
    user-select: none;
  }
  /* The bubble's mention pill (UserText), in the draft: a tint that grows
     past the glyphs by a hair without moving a single one. */
  mark {
    color: transparent;
    background: color-mix(in srgb, var(--accent) 13%, transparent);
    border-radius: 4px;
    box-shadow: 0 0 0 1.5px color-mix(in srgb, var(--accent) 13%, transparent);
    box-decoration-break: clone;
    -webkit-box-decoration-break: clone;
  }
  /* A reply tag (`replyTags.ts`): a pill wide enough to read as one, its
     ink the field's own (the textarea draws it). An open item in the
     accent tint, a quoted passage neutral. The extra room is shadow, so no
     glyph moves. */
  mark.tag-open,
  mark.tag-quote {
    border-radius: 5px;
    --tag-tint: color-mix(in srgb, var(--accent) 15%, transparent);
    background: var(--tag-tint);
    /* Sideways only: lines of tags keep their gap, as the sketch has it.
       The two shadows meet only under the pill itself, never doubling. */
    /* More room before than after: the space after a tag stays visible,
       so words typed there never read as glued to it. */
    box-shadow:
      -4px 0 0 0 var(--tag-tint),
      1px 0 0 0 var(--tag-tint);
  }
  mark.tag-quote {
    --tag-tint: color-mix(in srgb, var(--fg) 8%, transparent);
  }
  .tip-quote {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 8;
    line-clamp: 8;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  /* Inverted ink reads as chrome in both themes; it waits a beat so a
     pointer passing over the text shows nothing. */
  .tip {
    position: absolute;
    z-index: 3;
    display: flex;
    flex-direction: column;
    gap: 2px;
    width: max-content;
    max-width: min(420px, calc(100% - 8px));
    padding: 5px 9px;
    border-radius: 7px;
    background: var(--fg);
    color: var(--bg);
    font-size: var(--text-xs);
    line-height: 1.35;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.18);
    pointer-events: none;
    animation: tip-in 0.12s ease 0.3s both;
  }
  .tip-name {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .tip-path {
    font-family: var(--mono, monospace);
    font-size: 11px;
    opacity: 0.7;
    overflow-wrap: anywhere;
  }
  @keyframes tip-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .tip {
      animation-duration: 0s;
    }
  }
</style>
