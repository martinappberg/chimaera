<script lang="ts">
  /**
   * Recent: the newest four Timeline groups, one line each — a red dot for
   * bad news (the Timeline model's own `bad`), else the settled done mark
   * the chat's task list uses; the headline; a short age; an accent dot on
   * the rows newer than this viewer's last look. A row opens its live
   * session, else the Timeline. Absent without a Timeline route or rows.
   */
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import { knowledgeBadStatus } from "../knowledge/store";
  import { timelineStore, type SeenMark } from "../workspace/timeline.svelte";
  import type { Session } from "../workspace/sessions";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import SectionLabel from "./SectionLabel.svelte";
  import { groupHeadline, recentGroups, shortAge } from "./recent";

  interface Props {
    sessions: Map<string, Session>;
    names: Map<string, string>;
    /** The viewer's last look (null = not captured yet: nothing marked). */
    baseline: SeenMark | null;
    /** Wall clock, ticked by the page while it is visible. */
    now: number;
    onOpenSession: (id: string) => void;
    onOpenTimeline: () => void;
  }

  let { sessions, names, baseline, now, onOpenSession, onOpenTimeline }: Props = $props();

  const groups = $derived(timelineStore.available === false ? [] : recentGroups(timelineStore.entries, $knowledgeBadStatus));
  const nameOf = (sid: string): string | undefined => names.get(sid) ?? sessions.get(sid)?.name;

  function open(sid: string | undefined): void {
    const s = sid !== undefined ? sessions.get(sid) : undefined;
    if (s !== undefined && s.alive) onOpenSession(s.id);
    else onOpenTimeline();
  }
</script>

{#if groups.length > 0}
  <section class="recent" aria-labelledby="dash-recent">
    <SectionLabel id="dash-recent" text="Recent" link={{ text: "timeline", title: "open the Timeline", onclick: onOpenTimeline }} />
    <ListBox>
      {#each groups as g (g.key)}
        {@const fresh = baseline !== null && g.seq > baseline.seq}
        <ListRow onclick={() => open(g.first.sid)}>
          {#snippet lead()}
            {#if g.bad}
              <span class="bad" title="something went wrong"></span>
            {:else}
              <svg class="done" viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
                <circle cx="8" cy="8" r="6.5" class="fill" />
                <path d="M5 8.3l2.1 2.1 4-4.4" class="tick" />
              </svg>
            {/if}
          {/snippet}
          <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
          {@html inlineMarkdown(groupHeadline(g, nameOf))}
          {#snippet tail()}
            <span>{shortAge(g.ts, now)}</span>
            <span class="new" class:on={fresh} title={fresh ? "new since you last looked" : undefined}></span>
          {/snippet}
        </ListRow>
      {/each}
    </ListBox>
  </section>
{/if}

<style>
  .recent {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .bad {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--err);
  }
  /* The task list's settled mark (chat/PlanCard): a neutral filled disc,
     the tick cut out. */
  .done .fill {
    fill: color-mix(in srgb, var(--fg) 50%, var(--bg));
  }
  .done .tick {
    fill: none;
    stroke: var(--overlay-bg);
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  /* The "new" mark keeps its slot either way, so rows never shift. */
  .new {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: transparent;
  }
  .new.on {
    background: var(--accent);
  }
</style>
