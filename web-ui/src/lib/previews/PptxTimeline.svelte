<!--
  The timeline rail: what PowerPoint's Animation Pane would list for the
  slide on the stage, read-only (a deck's timeline is edited in PowerPoint;
  nothing here writes `p:timing`). The slide's transition on top, then what
  runs before the first click and each click with its effects, how each
  starts and how long it lasts, then the sequences a click on a shape starts.

  A row points at its target while the pointer or the keys are on it
  (`onpoint`: the view outlines it on the stage) and, clicked, shows the
  slide after that row's click (`onpick`; a jump, so nothing plays). The
  click on the stage is marked and kept in view as the dots or the keys
  step. In edit mode the stage shows the slide as drawn, so a row selects
  its shape instead (`onselect`) and the rows of the selected shape are lit.

  Keys: one Tab stop among the rows; ↑ ↓ Home End move along them, Enter
  or Space acts, Escape goes back to the slide as drawn. The rows are
  computed here, so only while the rail is open, `TIMELINE_CAPS.rows` at a
  time; every deck string in them is text.
-->
<script lang="ts">
  import type { SlideTimeline, Target } from "./pptxTiming";
  import { rowWords, seconds, TIMELINE_CAPS, timelineModel, transitionWords, type RailShape, type TimelineGroup, type TimelineRow } from "./pptxTimelineRows";

  interface Props {
    /** The slide's timeline; null while it can't be read. */
    timeline: SlideTimeline | null;
    /** The slide's shapes by id, for names (`shapeIndex`). */
    shapes: ReadonlyMap<string, RailShape>;
    /** The build on the stage; null: the slide as drawn. */
    at: number | null;
    /** Edit mode: a row selects its shape. */
    editing: boolean;
    /** The shape selected in edit mode. */
    selected: string | null;
    slideNo: number;
    /** Under the stage rather than beside it (a narrow pane). */
    stacked?: boolean;
    /** Show the slide after click `k` (0: before the first). */
    onpick: (k: number) => void;
    /** Back to the slide as drawn. */
    onclear: () => void;
    /** Select top-level shape `id` (edit mode). */
    onselect: (id: string) => void;
    /** Outline this target on the stage; null: nothing. */
    onpoint: (target: Target | null) => void;
  }

  let { timeline, shapes, at, editing, selected, slideNo, stacked = false, onpick, onclear, onselect, onpoint }: Props = $props();

  const START = "start";
  /** How many rows are listed: more on request, never more than the slide has. */
  let listed = $state<number>(TIMELINE_CAPS.rows);
  const model = $derived(timeline === null ? null : timelineModel(timeline, shapes, listed));
  /** Nothing to list but, perhaps, a transition. */
  const bare = $derived(model !== null && model.clicks === 0 && (model.groups[0]?.rows.length ?? 0) === 0 && model.interactive.length === 0);

  /** A sequence a shape's click starts is outside the click order: its rows
   *  act only where a row selects (edit mode). */
  const acts = (g: TimelineGroup): boolean => g.click !== null || editing;
  /** The slide before its first click has a row of its own when nothing
   *  runs there (a state to go to; in edit mode there is none to go to). */
  const startRow = $derived(model !== null && model.clicks > 0 && !editing && (model.groups[0]?.rows.length ?? 0) === 0);

  const all = $derived(model === null ? [] : [...model.groups, ...model.interactive.flatMap((q) => q.groups)]);
  const rowsById = $derived(new Map(all.flatMap((g) => g.rows.map((r) => [r.id, r] as const))));
  /** Some row starts late: the delay gets a column of its own. */
  const delays = $derived(all.some((g) => g.rows.some((r) => r.delay === null || r.delay > 0)));
  /** The rows that are buttons, in order: where focus can be. */
  const stops = $derived.by(() => {
    const ids: string[] = [];
    for (const g of all) {
      if (g.click === 0 && g.rows.length === 0) {
        if (startRow) ids.push(START);
      } else if (acts(g)) for (const r of g.rows) ids.push(r.id);
    }
    return ids;
  });

  /** The row Tab lands on: the one the keys left on this slide, else the
   *  click on the stage, else the first; always a row that takes focus. */
  let lastFocus = $state<string | null>(null);
  const tabStop = $derived.by(() => {
    const m = model;
    if (m === null) return null;
    if (lastFocus !== null && stops.includes(lastFocus)) return lastFocus;
    const cur = at === null ? undefined : m.groups.find((g) => g.click === at);
    const head = cur === undefined ? null : (cur.rows[0]?.id ?? (cur.click === 0 && startRow ? START : null));
    return head ?? stops[0] ?? null;
  });

  // --- pointing ----------------------------------------------------------------------

  let hovered = $state.raw<Target | null>(null);
  let focused = $state.raw<Target | null>(null);
  $effect(() => onpoint(hovered ?? focused));
  $effect(() => () => onpoint(null));
  // Another slide's rows: nothing of the last one is pointed at, kept in
  // focus (row ids are places in a slide's list, the same on every slide)
  // or listed past the first rows.
  $effect(() => {
    void timeline;
    hovered = null;
    focused = null;
    lastFocus = null;
    listed = TIMELINE_CAPS.rows;
  });

  const aim = (r: TimelineRow): Target | null => (r.top === null ? null : r.target);

  /** Focus is moving by this rail's own keys (set around the `focus()`). */
  let byKeys = false;

  function onfocusin(e: FocusEvent): void {
    const el = e.target instanceof HTMLElement ? e.target.closest<HTMLElement>("[data-row]") : null;
    const id = el?.dataset.row ?? null;
    if (id === null) return;
    lastFocus = id;
    // Only the keys point: a pressed row would otherwise stay outlined
    // after the pointer has gone. Tab arrives `:focus-visible`; an arrow's
    // move is known here, whatever the engine makes of a scripted focus.
    const row = rowsById.get(id);
    focused = row !== undefined && (byKeys || el?.matches(":focus-visible") === true) ? aim(row) : null;
  }

  function act(r: TimelineRow, g: TimelineGroup): void {
    if (editing) {
      if (r.top !== null) onselect(r.top);
    } else if (g.click !== null) onpick(g.click);
  }

  // --- keys --------------------------------------------------------------------------

  let scroller = $state<HTMLDivElement | null>(null);

  function onkey(e: KeyboardEvent): void {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    if (e.key === "Escape") {
      if (editing || at === null) return;
      e.preventDefault();
      e.stopPropagation();
      onclear();
      return;
    }
    const rows = Array.from(scroller?.querySelectorAll<HTMLElement>("button.row") ?? []);
    const i = rows.indexOf(document.activeElement as HTMLElement);
    let to: number;
    if (e.key === "ArrowDown") to = Math.min(rows.length - 1, i + 1);
    else if (e.key === "ArrowUp") to = Math.max(0, i - 1);
    else if (e.key === "Home") to = 0;
    else if (e.key === "End") to = rows.length - 1;
    else return;
    if (i < 0) return;
    e.preventDefault();
    e.stopPropagation();
    byKeys = true;
    try {
      rows[to]?.focus();
    } finally {
      byKeys = false;
    }
  }

  // The click on the stage stays in view as the dots or the keys step; only
  // the rail's own list scrolls, never the pane around it.
  $effect(() => {
    const k = at;
    const sc = scroller;
    void model;
    if (sc === null || k === null) return;
    const el = sc.querySelector<HTMLElement>(`[data-click="${k}"]`);
    if (el === null) return;
    const top = el.offsetTop;
    const bottom = top + el.offsetHeight;
    if (top < sc.scrollTop) sc.scrollTop = top;
    else if (bottom > sc.scrollTop + sc.clientHeight) sc.scrollTop = Math.min(top, bottom - sc.clientHeight);
  });
</script>

{#snippet kindGlyph(kind: TimelineRow["kind"])}
  <svg class="kind" viewBox="0 0 16 16" width="13" height="13" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
    {#if kind === "in"}
      <path d="M2.5 8h7M7 5.2 9.8 8 7 10.8M13 3.5v9" />
    {:else if kind === "out"}
      <path d="M3 3.5v9M6.2 8h7M10.7 5.2 13.5 8l-2.8 2.8" />
    {:else if kind === "emphasis"}
      <path d="M8 2.6 9.5 6.5l3.9 1.5-3.9 1.5L8 13.4 6.5 9.5 2.6 8l3.9-1.5z" />
    {:else if kind === "path"}
      <path d="M2.6 12.4C5 4.4 8.4 13 11.6 5.8" /><circle cx="12.3" cy="4.6" r="1.3" fill="currentColor" stroke="none" />
    {:else}
      <path d="M8 3.6 12.4 8 8 12.4 3.6 8z" />
    {/if}
  </svg>
{/snippet}

{#snippet rowBody(r: TimelineRow, g: TimelineGroup, n: number)}
  <span class="gutter" aria-hidden="true">
    {#if n === 0 && g.click !== null}
      {#if g.click === 0}<span class="bar"></span>{:else}<span class="no">{g.click}</span>{/if}
    {:else if r.trigger === "after"}
      <svg class="after" viewBox="0 0 16 16" width="11" height="11" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.4" /><path d="M8 5v3.2l2 1.2" /></svg>
    {/if}
  </span>
  {@render kindGlyph(r.kind)}
  <span class="effect">{r.effect}</span>
  {#if r.side !== ""}<span class="side">{r.side}</span>{/if}
  <!-- The name gives way first: the paragraph and its words tell one row
       of a text box from the next. -->
  {#if r.name !== ""}<span class="name" class:short={r.name.length <= 6} class:gone={r.top === null}>{r.name}</span>{/if}
  {#if r.part !== ""}<span class="part" class:para={r.target?.para != null}>{r.part}</span>{/if}
  {#if r.text !== ""}<span class="said">{r.text}</span>{/if}
  <span class="tail" aria-hidden="true">
    {#if r.note !== null}<span class="approx">≈</span>{/if}
    {#if delays}
      <span class="delay">{#if r.delay === null}@{seconds(r.start)}{:else if r.delay > 0}+{seconds(r.delay)}{/if}</span>
    {/if}
    <span class="dur" class:forever={r.dur === null}>{#if r.dur === null}∞{:else if r.dur > 0}{seconds(r.dur)}{/if}</span>
  </span>
{/snippet}

{#snippet row(r: TimelineRow, g: TimelineGroup, n: number)}
  {#if acts(g)}
    <button
      class="row"
      class:sel={editing && r.top !== null && r.top === selected}
      data-row={r.id}
      tabindex={tabStop === r.id ? 0 : -1}
      title={rowWords(r, g.click)}
      aria-label={rowWords(r, null)}
      aria-current={!editing && n === 0 && g.click !== null && g.click === at ? "step" : undefined}
      aria-pressed={editing ? r.top !== null && r.top === selected : undefined}
      onclick={() => act(r, g)}
      onpointerenter={() => (hovered = aim(r))}
      onpointerleave={() => (hovered = null)}>{@render rowBody(r, g, n)}</button
    >
  {:else}
    <div class="row still" title={rowWords(r, null)} role="listitem" onpointerenter={() => (hovered = aim(r))} onpointerleave={() => (hovered = null)}>
      {@render rowBody(r, g, n)}
    </div>
  {/if}
{/snippet}

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="timeline" class:stacked aria-label="animation on slide {slideNo}" onkeydown={onkey} {onfocusin} onfocusout={() => (focused = null)}>
  {#if model !== null}
    {#if model.transition !== null}
      {@const tr = model.transition}
      <div class="transition" role="note" title={transitionWords(tr)} aria-label="transition: {transitionWords(tr)}">
        <span class="gutter" aria-hidden="true">
          {#if tr.morph}
            <svg viewBox="0 0 18 16" width="15" height="13" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"><rect x="1.5" y="4.5" width="7" height="7" rx="0.8" fill="currentColor" stroke="none" /><circle cx="13" cy="8" r="3.6" /></svg>
          {:else}
            <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"><rect x="2.5" y="2.5" width="8" height="8" rx="1.2" /><path d="M13.5 6v6.3a1.2 1.2 0 0 1-1.2 1.2H6" stroke-linecap="round" /></svg>
          {/if}
        </span>
        <span class="t-name" aria-hidden="true">{tr.name === "none" ? "" : tr.name}</span>
        <span class="tail" aria-hidden="true">
          {#if tr.note !== null}<span class="approx">≈</span>{/if}
          {#if !tr.advanceOnClick}
            <!-- A click doesn't move the show on. -->
            <svg class="t-glyph" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" stroke-linecap="round"><path d="M4.2 2.6v9.2l2.5-2.2 1.7 3.8 1.7-.8-1.7-3.7h3.3z" /><path d="M2.5 13.5 13.5 2.5" /></svg>
          {/if}
          {#if tr.advanceAfter !== null}
            <!-- The show moves on by itself after this long. -->
            <span class="t-auto"
              ><svg class="t-glyph" viewBox="0 0 16 16" width="11" height="11" fill="currentColor" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round" stroke-linecap="round"><path d="M4 4 9.5 8 4 12z" /><path d="M12.2 4v8" fill="none" /></svg
              >{seconds(tr.advanceAfter)}</span
            >
          {/if}
          {#if tr.name !== "none" && tr.dur > 0}<span class="dur">{seconds(tr.dur)}</span>{/if}
        </span>
      </div>
    {/if}
    <div class="scroll" bind:this={scroller}>
      {#if model.approximate !== null}
        <p class="quiet">this slide's animation couldn't be read ({model.approximate}): it shows as a plain slide</p>
      {:else if bare}
        <!-- A slide with only a transition has said all it has above. -->
        {#if model.transition === null}<p class="quiet">no animation on this slide</p>{/if}
      {:else}
        {#each model.groups as g (g.click)}
          {#if g.rows.length > 0 || (g.click === 0 && startRow)}
            <div
              class="click"
              class:on={!editing && at !== null && g.click !== null && g.click <= at}
              class:at={!editing && g.click === at}
              data-click={g.click}
              role="group"
              aria-label={g.click === 0 ? "before the first click" : `click ${g.click} of ${model.clicks}`}
            >
              {#if g.rows.length === 0}
                <button
                  class="row start"
                  data-row={START}
                  tabindex={tabStop === START ? 0 : -1}
                  title="before the first click"
                  aria-label="before the first click"
                  aria-current={at === 0 ? "step" : undefined}
                  onclick={() => onpick(0)}
                >
                  <span class="gutter" aria-hidden="true"><span class="bar"></span></span>
                  <span class="start-words" aria-hidden="true">start</span>
                </button>
              {:else}
                {#each g.rows as r, n (r.id)}{@render row(r, g, n)}{/each}
              {/if}
            </div>
          {/if}
        {/each}
        {#each model.interactive as q, s (s)}
          <div class="trigger" role="group" aria-label="on a click of {q.trigger === '' ? 'a shape' : q.trigger}">
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div class="trigger-head" onpointerenter={() => (hovered = q.top === null ? null : q.target)} onpointerleave={() => (hovered = null)}>
              <span class="gutter" aria-hidden="true">
                <svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round"><path d="M4.2 2.6v9.2l2.5-2.2 1.7 3.8 1.7-.8-1.7-3.7h3.3z" /></svg>
              </span>
              <span class="trigger-words">on a click of <span class="trigger-name">{q.trigger === "" ? "a shape" : q.trigger}</span></span>
            </div>
            {#each q.groups as g, k (k)}
              <div class="trigger-rows" role={editing ? undefined : "list"}>
                {#each g.rows as r (r.id)}{@render row(r, g, -1)}{/each}
              </div>
            {/each}
          </div>
        {/each}
        {#if model.more > 0}
          <!-- A slide can hold 2,000 effects: listed a few hundred at a time. -->
          <button class="more" onclick={() => (listed += TIMELINE_CAPS.rows)} title="list {Math.min(model.more, TIMELINE_CAPS.rows)} more">
            {model.more} more {model.more === 1 ? "effect" : "effects"}
          </button>
        {/if}
      {/if}
    </div>
  {/if}
</aside>

<style>
  .timeline {
    /* The gutter (a click's number, how a row starts), then where an
       effect's name begins. */
    --gutter: 34px;
    --lead: calc(var(--gutter) + 19px);
    flex: none;
    display: flex;
    flex-direction: column;
    width: clamp(240px, 31%, 330px);
    min-height: 0;
    border-left: 1px solid var(--edge);
    background: var(--term-bg);
    color: var(--fg);
    font-size: var(--text-sm);
  }

  /* A narrow pane: the rail goes under the stage, as wide as the pane. */
  .timeline.stacked {
    width: auto;
    max-height: 42%;
    border-left: 0;
    border-top: 1px solid var(--edge);
  }

  .scroll {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-width: thin;
    padding: 2px 0 6px;
  }

  .gutter {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--gutter);
    color: var(--muted);
  }

  /* The slide's transition: one quiet line above the clicks. */
  .transition {
    flex: none;
    display: flex;
    align-items: center;
    height: 26px;
    padding-right: 10px;
    border-bottom: 1px solid var(--edge);
    color: var(--muted);
    white-space: nowrap;
  }

  .t-name {
    flex: 0 1 auto;
    min-width: 0;
    margin-left: 19px;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .t-auto {
    display: inline-flex;
    align-items: center;
    gap: 3px;
  }

  .t-glyph {
    flex: none;
  }

  /* One click: its rows, a hairline apart from the next. */
  .click {
    position: relative;
    padding: 1px 0;
  }

  .click + .click {
    border-top: 1px solid color-mix(in srgb, var(--edge) 55%, transparent);
  }

  /* The click on the stage: an accent edge and a tint behind its rows. */
  .click.at {
    background: color-mix(in srgb, var(--accent) 11%, transparent);
  }

  .click.at::before {
    content: "";
    position: absolute;
    left: 0;
    top: 0;
    bottom: 0;
    width: 2px;
    background: var(--accent);
  }

  .row {
    appearance: none;
    display: flex;
    align-items: center;
    width: 100%;
    height: 24px;
    padding: 0 10px 0 0;
    border: 0;
    border-radius: 0;
    overflow: hidden;
    background: none;
    font: inherit;
    color: inherit;
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
  }

  .row.still {
    cursor: default;
  }

  .row.start {
    height: 22px;
  }

  button.row:hover,
  .row.still:hover {
    background: var(--row-hover);
  }

  /* The selected shape's rows (edit mode): the accent, without the edge
     that marks the click on the stage. */
  .row.sel,
  button.row.sel:hover {
    background: color-mix(in srgb, var(--accent) 15%, transparent);
  }

  .row:focus-visible,
  .more:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }

  /* A click's number, as the dots show it: lit once passed, filled where
     the stage stands. */
  .no {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 16px;
    height: 16px;
    padding: 0 3px;
    box-sizing: border-box;
    border-radius: 8px;
    background: color-mix(in srgb, var(--fg) 8%, transparent);
    color: var(--muted);
    font-family: var(--mono);
    font-size: 10px;
    line-height: 1;
    font-variant-numeric: tabular-nums;
  }

  .click.on .no {
    background: color-mix(in srgb, var(--accent) 16%, transparent);
    color: var(--accent-text);
  }

  .click.at .no {
    background: var(--accent);
    color: var(--bg);
  }

  /* Before the first click: the dots' start mark. */
  .bar {
    width: 2px;
    height: 10px;
    border-radius: 1px;
    background: color-mix(in srgb, var(--fg) 30%, transparent);
  }

  .click.on .bar {
    background: var(--accent);
  }

  .kind {
    flex: none;
    margin-right: 6px;
    color: color-mix(in srgb, var(--fg) 62%, transparent);
  }

  .effect {
    flex: none;
  }

  /* Each part of a row gives way in turn when the rail is narrow: the
     shape's name, then the paragraph's words, the side last. The shrink
     factors are orders of magnitude apart so that the next part loses
     nothing (not a hundredth of a pixel, which would already put an
     ellipsis on it) until the one before it is at its least. */
  .side,
  .name,
  .said {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--muted);
  }

  .side {
    flex: 0 0.000001 auto;
    margin-left: 0.35em;
  }

  .name {
    flex: 0 1000000 auto;
    min-width: 5ch;
    margin-left: 0.6em;
  }

  /* A name of a few letters has nothing to give. */
  .name.short {
    flex-shrink: 0;
    min-width: 0;
  }

  /* A shape that isn't on the slide. */
  .name.gone {
    font-family: var(--mono);
    font-size: var(--text-xs);
    opacity: 0.75;
  }

  .part {
    flex: none;
    margin-left: 0.4em;
    color: var(--muted);
  }

  .part.para {
    font-family: var(--mono);
    font-size: var(--text-xs);
  }

  .said {
    flex: 0 1 auto;
    margin-left: 0.5em;
    opacity: 0.7;
  }

  /* The right-hand columns: what plays other than PowerPoint would, a
     late start, the length. */
  .tail {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    padding-left: 8px;
    font-family: var(--mono);
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    color: var(--muted);
  }

  .delay {
    min-width: 6ch;
    text-align: right;
    opacity: 0.7;
  }

  .dur {
    min-width: 5ch;
    text-align: right;
  }

  /* Until the slide ends: the sign at the digits' height. */
  .dur.forever {
    font-family: var(--ui-font);
    font-size: 1.25em;
    line-height: 0.8;
  }

  /* Plays other than PowerPoint would (the row's tooltip says how). */
  .approx {
    color: color-mix(in srgb, var(--warn) 72%, var(--fg));
    font-family: var(--ui-font);
    font-weight: 600;
    line-height: 1;
  }

  .start-words,
  .quiet {
    color: var(--muted);
    font-size: var(--text-xs);
  }

  .start-words {
    margin-left: 19px;
  }

  .quiet {
    margin: 0;
    padding: 8px 12px 8px var(--lead);
    line-height: 1.45;
  }

  /* The rest of a long slide, on request. */
  .more {
    appearance: none;
    display: block;
    width: 100%;
    height: 26px;
    padding: 0 12px 0 var(--lead);
    border: 0;
    border-top: 1px solid color-mix(in srgb, var(--edge) 55%, transparent);
    background: none;
    font: inherit;
    font-size: var(--text-xs);
    color: var(--muted);
    text-align: left;
    cursor: pointer;
  }

  .more:hover {
    background: var(--row-hover);
    color: var(--fg);
  }

  /* What a click on a shape starts: apart from the click order. */
  .trigger {
    margin-top: 6px;
    padding-top: 4px;
    border-top: 1px solid var(--edge);
  }

  .trigger-head {
    display: flex;
    align-items: center;
    height: 24px;
    padding-right: 10px;
    color: var(--muted);
    font-size: var(--text-xs);
  }

  .trigger-words {
    min-width: 0;
    margin-left: 19px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .trigger-name {
    color: var(--fg);
  }
</style>
