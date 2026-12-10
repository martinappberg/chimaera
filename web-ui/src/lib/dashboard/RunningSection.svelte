<script lang="ts">
  /**
   * Running: every live agent of the workspace (never the Mastermind),
   * whoever did something latest first — the ones working now, then the
   * rest by their newest turn (`byActivity`) — then running Slurm jobs and
   * one line for the terminals. One row each: the dot, the name, what it is
   * doing (the step in progress, waiting on you, a wake, a stall, an error)
   * and, when it keeps a task list, `done/total` with a chevron that
   * unfolds the list under the row in the Tasks card's marks (which rows
   * are unfolded lasts while the page is open). An idle chat is one quiet
   * line. Only idle agents fold, past ten rows (`foldRunning`), so nobody
   * with something to say is ever hidden. `dashboard.cardDensity:
   * "comfortable"` draws a card each instead. Absent when nothing runs.
   */
  import { fold } from "../chat/motion";
  import GoalGlyph from "../shared/GoalGlyph.svelte";
  import Chevron from "../shared/Chevron.svelte";
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import { liveClock } from "../shared/liveClock.svelte";
  import { pageVisible } from "../shared/visibility";
  import { goalStatusWord } from "../chat/ahead";
  import { computeStatus } from "../workspace/compute";
  import { gitStatus } from "../workspace/git";
  import { isUnread } from "../workspace/unread.svelte";
  import SameFileNotice from "../workspace/SameFileNotice.svelte";
  import { displayName, isBusy, scheduledWake, type Session } from "../workspace/sessions";
  import { timelineStore } from "../workspace/timeline.svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { getSetting } from "../settings/store.svelte";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import SectionLabel from "../shared/ui/SectionLabel.svelte";
  import StateDot from "./StateDot.svelte";
  import {
    ActivityClock,
    byActivity,
    cardFooter,
    cardSteps,
    foldLabel,
    foldRunning,
    type Phrase,
    jobTimeLeft,
    lastTimelineActivity,
    planLabel,
    planStepRows,
    runningAgents,
    runningJobs,
    runningPhrase,
    stepsBeyond,
    terminalsLine,
    useCards,
  } from "./running";

  interface Props {
    sessions: Map<string, Session>;
    names: Map<string, string>;
    wsId: string | null;
    /** This dashboard tab is showing (gates the "wakes in 4m" clock). */
    visible: boolean;
    onOpenSession: (id: string) => void;
  }

  let { sessions, names, wsId, visible, onOpenSession }: Props = $props();

  /** Starts and stops this page watched (a memo; see `ActivityClock`). */
  const activity = new ActivityClock();
  const timelineAt = $derived(lastTimelineActivity(timelineStore.entries));
  /** Bumped when a stop's working grace ends: the order reads the time
   *  once (untracked), so without it a row that stopped would keep its
   *  working place until something else changed. */
  let graceEnded = $state(0);
  const ordered = $derived.by(() => {
    void graceEnded;
    const live = runningAgents(sessions.values(), wsId);
    const now = Date.now();
    activity.observe(live, isBusy, now);
    return {
      at: now,
      list: byActivity(live, (s) => activity.working(s, isBusy, now), (id) => activity.seen(id), timelineAt),
    };
  });
  const agents = $derived(ordered.list);
  // One timer for the next grace to end, while the page is seen; returning
  // to it re-runs this, and a grace that ended meanwhile fires at once.
  $effect(() => {
    if (!visible || !$pageVisible) return;
    const end = activity.graceEndAfter(ordered.at);
    if (end === null) return;
    const timer = setTimeout(() => (graceEnded += 1), Math.max(0, end - Date.now()));
    return () => clearTimeout(timer);
  });
  const cards = $derived(useCards(getSetting("dashboard.cardDensity")));

  /** Rows unfolded to their task list, while the page is open. */
  const unfolded = new SvelteSet<string>();
  function toggleTasks(id: string): void {
    if (unfolded.has(id)) unfolded.delete(id);
    else unfolded.add(id);
  }
  const jobs = $derived($computeStatus !== null ? runningJobs($computeStatus.jobs) : []);
  const terminals = $derived(terminalsLine(sessions.values(), wsId));

  let expanded = $state(false);

  /** Ticks "wakes in 4m" while a card or row shows one (shared clock, gated). */
  const clock = liveClock(() => visible && agents.some((s) => scheduledWake(s) !== null));

  const nameOf = (s: Session): string => names.get(s.id) ?? displayName(s);

  /** Only idle agents fold: anyone with something to say always shows. */
  const hasPhrase = (s: Session): boolean => runningPhrase(s, clock.ms) !== null;
  const folded = $derived(foldRunning(agents, hasPhrase, false));
  const foldedIds = $derived(new Set(folded.shown.map((s) => s.id)));

  function goalTone(status: string): "active" | "idle" | "warn" {
    return status === "active" ? "active" : status === "paused" ? "idle" : "warn";
  }

  /** A control inside the card (the same-file notice) is its own door. */
  function onCardClick(e: MouseEvent, id: string): void {
    if (e.target instanceof Element && e.target.closest("button, a") !== null) return;
    onOpenSession(id);
  }

  function onCardKey(e: KeyboardEvent, id: string): void {
    if (e.target !== e.currentTarget) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onOpenSession(id);
    }
  }
</script>

{#snippet mark(kind: "done" | "current" | "todo", working = false)}
  <!-- The Tasks card's marks (chat/PlanCard): a neutral filled disc with the
       tick cut out, a part-drawn accent arc, a dashed ring. Still here. -->
  <svg class="mark {kind}" class:working viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
    {#if kind === "done"}
      <circle cx="8" cy="8" r="6.5" class="fill" />
      <path d="M5 8.3l2.1 2.1 4-4.4" class="tick" />
    {:else if kind === "current"}
      <circle cx="8" cy="8" r="5.75" class="track" />
      <path d="M8 2.25a5.75 5.75 0 0 1 5.75 5.75" class="arc" />
    {:else}
      <circle cx="8" cy="8" r="5.75" class="ring" />
    {/if}
  </svg>
{/snippet}

{#snippet inProgress()}
  <!-- The label's mark: the task list's step-in-hand ring, in the label's
       own muted tone (Open's diamond is its pair). -->
  <svg class="label-mark" viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
    <circle cx="8" cy="8" r="5.5" class="track" />
    <path d="M8 2.5a5.5 5.5 0 0 1 5.5 5.5" class="arc" />
  </svg>
{/snippet}

{#snippet said(p: Phrase)}
  {#if p.markdown}
    <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
    {@html inlineMarkdown(p.text)}
  {:else}
    {p.text}
  {/if}
{/snippet}

{#if agents.length > 0 || jobs.length > 0 || terminals !== null}
  <section class="running" aria-labelledby="dash-running">
    <SectionLabel id="dash-running" text="In progress" glyph={inProgress} />
    {#if cards}
      {#each agents as s (s.id)}
        {@const plan = planLabel(s.plan)}
        {@const steps = cardSteps(s, runningPhrase(s, clock.ms))}
        {@const footer = cardFooter(s, $gitStatus?.branch ?? null)}
        {@const goal = s.goal != null && s.goal.objective !== "" ? s.goal : null}
        {@const listed = steps.done > 0 || steps.current !== null || steps.next !== null || steps.more > 0}
        <!-- The card is the door; the same-file notice inside opens the other
             session (its own button). A chat with nothing more to say is one
             line, the height of a list row. -->
        <div
          class="card"
          class:single={goal === null && !listed && steps.aside === null && footer === null}
          role="button"
          tabindex="0"
          title="open {nameOf(s)}"
          onclick={(e) => onCardClick(e, s.id)}
          onkeydown={(e) => onCardKey(e, s.id)}
        >
          <div class="line head">
            <span class="slot"><StateDot session={s} /></span>
            <span class="name" class:unread={isUnread(s.id)}>{nameOf(s)}</span>
            {#if plan !== null}<span class="mono">{plan}</span>{/if}
          </div>
          {#if goal !== null}
            {@const word = goalStatusWord(goal.status)}
            <div class="line">
              <span class="slot"><GoalGlyph tone={goalTone(goal.status)} /></span>
              <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
              <span class="grow">{@html inlineMarkdown(goal.objective)}</span>
              {#if word !== null}<span class="mono" class:warn={goalTone(goal.status) === "warn"}>{word}</span>{/if}
            </div>
          {/if}
          {#if listed}
            <div class="steps">
              {#if steps.done > 0}
                <div class="step muted">
                  <span class="slot">{@render mark("done")}</span>
                  <span class="grow">{steps.done} done</span>
                </div>
              {/if}
              {#if steps.current !== null}
                <div class="step">
                  <span class="slot">{@render mark("current", s.agent_state === "running")}</span>
                  <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                  <span class="grow current">{@html inlineMarkdown(steps.current)}</span>
                  {#if steps.doing !== null}
                    <span class="doing {steps.doing.tone}">{@render said(steps.doing)}</span>
                  {/if}
                </div>
              {/if}
              {#if steps.next !== null}
                <div class="step muted">
                  <span class="slot">{@render mark("todo")}</span>
                  <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                  <span class="grow">{@html inlineMarkdown(steps.next)}</span>
                </div>
              {/if}
              {#if steps.more > 0}
                <div class="step muted">
                  <span class="slot"></span>
                  <span class="grow">{steps.more} more</span>
                </div>
              {/if}
            </div>
          {/if}
          {#if steps.aside !== null}
            <div class="line aside {steps.aside.tone}">
              <span class="slot"></span>
              <span class="grow">{@render said(steps.aside)}</span>
            </div>
          {/if}
          {#if footer !== null}
            <div class="foot">{footer}</div>
          {/if}
          <SameFileNotice sessionId={s.id} {visible} />
        </div>
      {/each}
    {/if}

    {#if (!cards && agents.length > 0) || jobs.length > 0}
      <ListBox>
        {#if !cards}
          {#snippet row(s: Session)}
            {@const plan = planLabel(s.plan)}
            {@const phrase = runningPhrase(s, clock.ms)}
            {@const open = plan !== null && unfolded.has(s.id)}
            <!-- Two doors on one line: the row opens the chat, the count
                 unfolds its task list. -->
            <div class="arow">
              <button class="amain" onclick={() => onOpenSession(s.id)} title="open {nameOf(s)}">
                <span class="lead"><StateDot session={s} /></span>
                <span class="rline">
                  <span class="rname" class:unread={isUnread(s.id)} class:quiet={phrase === null && !isUnread(s.id)}>{nameOf(s)}</span>
                  {#if phrase !== null}<span class="rphrase {phrase.tone}">{@render said(phrase)}</span>{/if}
                </span>
                {#if s.goal != null && s.goal.objective !== ""}
                  <span class="goalmark" title={s.goal.objective}><GoalGlyph tone={goalTone(s.goal.status)} size={12} /></span>
                {/if}
              </button>
              {#if plan !== null}
                <button
                  class="tasks"
                  aria-expanded={open}
                  aria-controls={open ? `dash-tasks-${s.id}` : undefined}
                  aria-label="{open ? 'fold' : 'show'} the task list of {nameOf(s)} ({plan} done)"
                  title={open ? "fold the task list" : "show the task list"}
                  onclick={() => toggleTasks(s.id)}
                >
                  <span>{plan}</span>
                  <Chevron {open} />
                </button>
              {/if}
            </div>
            {#if open}
              {@const list = planStepRows(s.plan)}
              {@const steps = cardSteps(s, phrase)}
              {@const working = s.agent_state === "running"}
              <!-- A list for assistive tech: each step says its status in
                   words (the marks are drawn, hidden from it). -->
              <div class="tasklist" id="dash-tasks-{s.id}" role="list" aria-label="task list of {nameOf(s)}" transition:fold>
                {#if list.length > 0}
                  {#each list as st, i (i)}
                    <div class="step" role="listitem" class:muted={st.status === "done"} class:current={st.status === "in_progress"}>
                      <span class="slot">{@render mark(st.status === "done" ? "done" : st.status === "in_progress" ? "current" : "todo", st.status === "in_progress" && working)}</span>
                      <span class="sr-only">{st.status === "done" ? "done" : st.status === "in_progress" ? "in progress" : "to do"}:</span>
                      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                      <span class="grow">{@html inlineMarkdown(st.text)}</span>
                      {#if st.status === "in_progress" && steps.doing !== null}
                        <span class="doing {steps.doing.tone}">{@render said(steps.doing)}</span>
                      {/if}
                    </div>
                  {/each}
                  {#if stepsBeyond(s.plan, list.length) > 0}
                    <div class="step muted" role="listitem">
                      <span class="slot"></span>
                      <span class="grow">{stepsBeyond(s.plan, list.length)} more</span>
                    </div>
                  {/if}
                {:else}
                  <!-- An older daemon sends the counts and two steps only. -->
                  {#if steps.done > 0}
                    <div class="step muted" role="listitem"><span class="slot">{@render mark("done")}</span><span class="grow">{steps.done} done</span></div>
                  {/if}
                  {#if steps.current !== null}
                    <div class="step current" role="listitem">
                      <span class="slot">{@render mark("current", working)}</span>
                      <span class="sr-only">in progress:</span>
                      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                      <span class="grow">{@html inlineMarkdown(steps.current)}</span>
                    </div>
                  {/if}
                  {#if steps.next !== null}
                    <div class="step" role="listitem">
                      <span class="slot">{@render mark("todo")}</span>
                      <span class="sr-only">to do:</span>
                      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                      <span class="grow">{@html inlineMarkdown(steps.next)}</span>
                    </div>
                  {/if}
                  {#if steps.more > 0}
                    <div class="step muted" role="listitem"><span class="slot"></span><span class="grow">{steps.more} more</span></div>
                  {/if}
                {/if}
              </div>
            {/if}
          {/snippet}
          <!-- In order, one wrapper per row: it folds in or out only when the
               row joins or leaves what is listed (the fold toggled, a row
               crossing the fold while folded); a row crossing while the list
               is open keeps its node, so it is never drawn twice. -->
          {#each agents as s (s.id)}
            {#if expanded || foldedIds.has(s.id)}
              <div class="row-wrap" transition:fold>{@render row(s)}</div>
            {/if}
          {/each}
          {#if folded.hidden > 0}
            <ListRow quiet onclick={() => (expanded = !expanded)}>
              {#snippet lead()}<Chevron open={expanded} />{/snippet}
              {expanded ? "Show fewer" : foldLabel(folded.hidden)}
            </ListRow>
          {/if}
        {/if}
        {#each jobs as j (`job:${j.id}`)}
          {@const left = jobTimeLeft(j.time_left)}
          <ListRow title="slurm job {j.id} on {j.nodes}">
            {#snippet lead()}<span class="jobdot" aria-hidden="true"></span>{/snippet}
            <span class="jobname">{j.name}</span>
            {#snippet tail()}{left !== "" ? `job · ${left}` : "job"}{/snippet}
          </ListRow>
        {/each}
      </ListBox>
    {/if}

    {#if terminals !== null}
      <p class="terms">{terminals}</p>
    {/if}
  </section>
{/if}

<style>
  .running {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  /* The label keeps the distance to its first card that Open's label has to
     its list (its own 7px), not that plus the cards' gap. */
  .running > :global(.sec) {
    margin-bottom: -8px;
  }
  .label-mark {
    flex: none;
  }
  .label-mark .track,
  .label-mark .arc {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.4;
  }
  .label-mark .track {
    opacity: 0.4;
  }
  .label-mark .arc {
    stroke-linecap: round;
  }

  /* The NoGoal sketch's agent card: a header line, then the goal, the mini
     task list and a mono footer, 9px apart. */
  .card {
    display: flex;
    flex-direction: column;
    gap: 9px;
    min-width: 0;
    padding: 11px 13px 12px;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: var(--overlay-bg);
    cursor: pointer;
    transition: border-color 0.12s ease;
  }
  /* Nothing to say beyond the name: one line, a list row's height (36px). */
  .card.single {
    padding-top: 7px;
    padding-bottom: 7px;
  }
  .card:hover {
    border-color: color-mix(in srgb, var(--fg) 22%, var(--edge));
  }
  .card:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .line,
  .step {
    display: flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .line.head {
    font-size: var(--text-md);
  }
  /* One 14px gutter for the dot, the goal mark and the step marks, so every
     line's text starts on the same edge. */
  .slot {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    color: var(--muted);
  }
  .steps {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .step {
    padding: 1px 0;
  }
  .muted,
  .aside {
    color: var(--muted);
  }
  .aside.warn,
  .doing.warn {
    color: var(--warn);
  }
  .aside.err,
  .doing.err {
    color: var(--err);
  }
  .current {
    font-weight: 500;
  }
  .doing {
    flex: 0 1 auto;
    max-width: 45%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .doing :global(code) {
    font-size: 1em;
  }
  .mark .fill {
    fill: color-mix(in srgb, var(--fg) 50%, var(--bg));
  }
  .mark .tick {
    fill: none;
    stroke: var(--overlay-bg);
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .mark .track,
  .mark .ring {
    fill: none;
    stroke-width: 1.4;
  }
  .mark .track {
    stroke: color-mix(in srgb, var(--muted) 45%, transparent);
  }
  /* As on the Tasks card: the arc takes the accent only while the turn
     runs; a chat between turns keeps a muted, part-drawn step. */
  .mark .arc {
    fill: none;
    stroke: var(--muted);
    stroke-width: 1.6;
    stroke-linecap: round;
  }
  .mark.working .arc {
    stroke: var(--accent);
  }
  .mark .ring {
    stroke: currentColor;
    stroke-dasharray: 2.5 2.1;
  }
  .foot {
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--name-font);
    font-weight: 600;
  }
  .name.unread {
    font-weight: 700;
  }
  .grow {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow :global(code) {
    font-family: var(--mono);
    font-size: 0.92em;
  }
  .mono {
    flex: none;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .mono.warn {
    color: var(--warn);
  }
  /* A row: the name, then what it is doing taking the rest of the width. */
  .rline {
    display: flex;
    align-items: baseline;
    gap: 10px;
    min-width: 0;
  }
  .rname {
    flex: 0 1 auto;
    max-width: 55%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--name-font);
    font-weight: 500;
  }
  .rname.unread {
    font-weight: 700;
  }
  .rphrase {
    flex: 1 1 0;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .rphrase.warn {
    color: var(--warn);
  }
  .rphrase.err {
    color: var(--err);
  }
  .rphrase :global(code) {
    font-family: var(--mono);
    font-size: 0.92em;
  }
  .goalmark {
    display: inline-flex;
    color: var(--muted);
  }
  .jobdot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }
  .jobname {
    font-family: var(--mono);
    font-size: var(--text-xs);
  }
  .terms {
    margin: 0;
    padding: 0 2px;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .row-wrap {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  /* A row and its unfolded task list keep the list's hairline between. */
  .row-wrap > :global(* + *) {
    border-top: 1px solid var(--edge);
  }

  /* An agent's line: the row (opens the chat) and, when it keeps a task
     list, the count that unfolds it — ListRow's geometry, two buttons. */
  .arow {
    display: flex;
    align-items: stretch;
    min-width: 0;
    min-height: 36px;
    transition: background-color 0.12s ease;
  }
  .arow:hover {
    background: var(--row-hover);
  }
  .amain {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0 11px;
    border: none;
    background: none;
    color: var(--fg);
    font: inherit;
    font-size: var(--text-sm);
    text-align: left;
    cursor: pointer;
  }
  .amain .rline {
    flex: 1;
  }
  .lead {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 14px;
    color: var(--muted);
  }
  .tasks {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: -6px;
    padding: 0 11px 0 6px;
    border: none;
    background: none;
    color: var(--muted);
    font-family: var(--mono);
    font-size: var(--text-xs);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    cursor: pointer;
  }
  .tasks:hover,
  .tasks[aria-expanded="true"] {
    color: var(--fg);
  }
  .amain:focus-visible,
  .tasks:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  /* Idle with nothing to say: the quiet line. */
  .rname.quiet {
    font-weight: 400;
    color: color-mix(in srgb, var(--fg) 80%, var(--muted));
  }
  /* The task list under its row, in the Tasks card's marks, its marks
     under the name, on a tinted ground (Open's unfolded chat). */
  .tasklist {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px 11px 8px 34px;
    background: color-mix(in srgb, var(--fg) 2%, var(--overlay-bg));
  }
  .tasklist .step {
    color: color-mix(in srgb, var(--fg) 80%, var(--muted));
  }
  .tasklist .step.muted {
    color: var(--muted);
  }
  .tasklist .step.current {
    color: var(--fg);
    font-weight: 500;
  }
  .tasklist .doing {
    font-weight: 400;
  }
</style>
