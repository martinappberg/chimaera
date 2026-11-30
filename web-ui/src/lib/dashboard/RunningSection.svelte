<script lang="ts">
  /**
   * Running: every live agent of the workspace in the order they started
   * (never the Mastermind), then running Slurm jobs and one line for the
   * terminals. Three agents or fewer get a card each (name and task
   * progress; the goal when the chat has one; a third line only when it
   * says something — the step in progress, waiting on you, a wake, a stall,
   * an error); more get one row each carrying that same phrase. Stable
   * creation order, never re-ranked; only idle agents fold, past ten rows
   * (`foldRunning`), so nobody with something to say is ever hidden.
   * `dashboard.cardDensity` can pin either. No label: the section reads as
   * itself. Absent when nothing runs.
   */
  import GoalGlyph from "../shared/GoalGlyph.svelte";
  import Chevron from "../shared/Chevron.svelte";
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import { liveClock } from "../shared/liveClock.svelte";
  import { goalStatusWord } from "../chat/ahead";
  import { computeStatus } from "../workspace/compute";
  import { isUnread } from "../workspace/unread.svelte";
  import SameFileNotice from "../workspace/SameFileNotice.svelte";
  import { displayName, scheduledWake, type Session } from "../workspace/sessions";
  import { getSetting } from "../settings/store.svelte";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import StateDot from "./StateDot.svelte";
  import { foldLabel, foldRunning, type Phrase, jobTimeLeft, planLabel, runningAgents, runningJobs, runningPhrase, terminalsLine, useCards } from "./running";

  interface Props {
    sessions: Map<string, Session>;
    names: Map<string, string>;
    wsId: string | null;
    /** This dashboard tab is showing (gates the "wakes in 4m" clock). */
    visible: boolean;
    onOpenSession: (id: string) => void;
  }

  let { sessions, names, wsId, visible, onOpenSession }: Props = $props();

  const agents = $derived(runningAgents(sessions.values(), wsId));
  const cards = $derived(useCards(agents.length, getSetting("dashboard.cardDensity")));
  const jobs = $derived($computeStatus !== null ? runningJobs($computeStatus.jobs) : []);
  const terminals = $derived(terminalsLine(sessions.values(), wsId));

  let expanded = $state(false);

  /** Ticks "wakes in 4m" while a card or row shows one (shared clock, gated). */
  const clock = liveClock(() => visible && agents.some((s) => scheduledWake(s) !== null));

  const nameOf = (s: Session): string => names.get(s.id) ?? displayName(s);

  /** Only idle agents fold: anyone with something to say always shows. */
  const hasPhrase = (s: Session): boolean => runningPhrase(s, clock.ms) !== null;
  const folded = $derived(foldRunning(agents, hasPhrase, false));
  const rows = $derived(expanded ? agents : folded.shown);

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

{#snippet said(p: Phrase)}
  {#if p.markdown}
    <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
    {@html inlineMarkdown(p.text)}
  {:else}
    {p.text}
  {/if}
{/snippet}

{#if agents.length > 0 || jobs.length > 0 || terminals !== null}
  <section class="running" aria-label="Running">
    {#if cards}
      {#each agents as s (s.id)}
        {@const plan = planLabel(s.plan)}
        {@const phrase = runningPhrase(s, clock.ms)}
        <!-- The card is the door; the same-file notice inside opens the other
             session (its own button). -->
        <div
          class="card"
          role="button"
          tabindex="0"
          title="open {nameOf(s)}"
          onclick={(e) => onCardClick(e, s.id)}
          onkeydown={(e) => onCardKey(e, s.id)}
        >
          <div class="line head">
            <StateDot session={s} />
            <span class="name" class:unread={isUnread(s.id)}>{nameOf(s)}</span>
            {#if plan !== null}<span class="mono">{plan}</span>{/if}
          </div>
          {#if s.goal != null && s.goal.objective !== ""}
            {@const word = goalStatusWord(s.goal.status)}
            <div class="line goal">
              <span class="glyph"><GoalGlyph tone={goalTone(s.goal.status)} /></span>
              <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
              <span class="grow">{@html inlineMarkdown(s.goal.objective)}</span>
              {#if word !== null}<span class="mono" class:warn={goalTone(s.goal.status) === "warn"}>{word}</span>{/if}
            </div>
          {/if}
          {#if phrase !== null}
            <div class="line now {phrase.tone}">
              <span class="grow">{@render said(phrase)}</span>
            </div>
          {/if}
          <SameFileNotice sessionId={s.id} {visible} />
        </div>
      {/each}
    {/if}

    {#if (!cards && agents.length > 0) || jobs.length > 0}
      <ListBox>
        {#if !cards}
          {#each rows as s (s.id)}
            {@const plan = planLabel(s.plan)}
            {@const phrase = runningPhrase(s, clock.ms)}
            <ListRow onclick={() => onOpenSession(s.id)} title="open {nameOf(s)}">
              {#snippet lead()}<StateDot session={s} />{/snippet}
              <span class="rline">
                <span class="rname" class:unread={isUnread(s.id)}>{nameOf(s)}</span>
                {#if phrase !== null}<span class="rphrase {phrase.tone}">{@render said(phrase)}</span>{/if}
              </span>
              {#snippet tail()}
                {#if s.goal != null && s.goal.objective !== ""}
                  <span class="goalmark" title={s.goal.objective}><GoalGlyph tone={goalTone(s.goal.status)} size={12} /></span>
                {/if}
                {#if plan !== null}<span>{plan}</span>{/if}
              {/snippet}
            </ListRow>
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

  .card {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
    padding: 9px 12px 10px;
    border: 1px solid var(--edge);
    border-radius: 8px;
    background: var(--overlay-bg);
    cursor: pointer;
    transition: border-color 0.12s ease;
  }
  .card:hover {
    border-color: color-mix(in srgb, var(--accent) 40%, var(--edge));
  }
  .card:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 9px;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .line.head {
    font-size: var(--text-md);
  }
  .line.now {
    color: var(--muted);
  }
  .line.now.warn {
    color: var(--warn);
  }
  .line.now.err {
    color: var(--err);
  }
  /* The first line's dot and the lines below line up on one gutter. */
  .line.head :global(.dot) {
    margin: 0 3px;
  }
  .line.now {
    padding-left: 22px;
  }
  .glyph {
    flex: none;
    display: inline-flex;
    width: 13px;
    color: var(--muted);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--name-font);
    font-weight: 500;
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
</style>
