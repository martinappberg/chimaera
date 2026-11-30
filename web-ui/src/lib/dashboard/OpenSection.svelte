<script lang="ts">
  /**
   * Open: what is waiting on the user, in one list. Blocking rows first —
   * the attention lane (a chat's real PermissionCard answered in place over
   * the pooled socket; questions keep their door into the chat), then wake
   * requests and the answers the daemon refused. Then the agents' open
   * items (notes, never blocking: each says what the agent went with and
   * why), then the knowledge plugin's asks. Every blocking row shows; the
   * rest fold after four, "N more" expanding in place. Absent when empty.
   */
  import type { ChatStore } from "../chat/store.svelte";
  import OpenItemRow, { openRowGroup } from "../chat/OpenItemRow.svelte";
  import OpenGlyph from "../chat/OpenGlyph.svelte";
  import { requestChatReveal } from "../chat/chatReveal";
  import { insertIntoComposer } from "../chat/composerBus";
  import { composeChatQuote } from "../shared/reference";
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import Chevron from "../shared/Chevron.svelte";
  import { commsStore } from "../workspace/comms.svelte";
  import { focusKnowledgeEntry } from "../workspace/knowledge";
  import type { Session } from "../workspace/sessions";
  import { knowledgeLookup } from "../knowledge/store";
  import { qualifiedId } from "../knowledge/entries";
  import { waitingOnYou } from "../knowledge/overview";
  import { knowledgeProviderActive } from "../plugins/store";
  import AttentionCard from "./AttentionCard.svelte";
  import WakeRequestCard from "./WakeRequestCard.svelte";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import SectionLabel from "./SectionLabel.svelte";
  import { foldCount, openNotes } from "./open";
  import type { DashCtx } from "./dash";

  interface Props {
    dash: DashCtx;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    wsId: string | null;
    /** Live agents that need the user (`needsAttention`), ranked. */
    lane: Session[];
    /** The warm chat store for a lane session, when the pool holds one. */
    storeOf: (id: string) => ChatStore | null;
    decide: (sessionId: string, requestId: string, optionId: string, destination?: string, feedback?: string) => void;
    agentOf: (sid: string) => string | null;
  }

  let { dash, sessions, names, wsId, lane, storeOf, decide, agentOf }: Props = $props();

  // One open item expanded at a time across the list.
  openRowGroup();

  const wakeRequests = $derived(commsStore.wsId === wsId ? commsStore.wakeRequests : []);
  const wakeFailures = $derived(commsStore.wsId === wsId ? commsStore.wakeFailures : []);
  const notes = $derived(openNotes(sessions.values(), wsId, names));

  const lookup = $derived($knowledgeProviderActive ? $knowledgeLookup : null);
  const asks = $derived(lookup !== null ? waitingOnYou(lookup.k, lookup.idx, 50).items : []);

  type Rest =
    | { kind: "note"; key: string; note: (typeof notes)[number] }
    | { kind: "ask"; key: string; ask: (typeof asks)[number] };
  const rest = $derived<Rest[]>([
    ...notes.map((n) => ({ kind: "note" as const, key: `note:${n.key}`, note: n })),
    ...asks.map((a, i) => ({ kind: "ask" as const, key: `ask:${i}`, ask: a })),
  ]);

  const blocking = $derived(lane.length + wakeRequests.length + wakeFailures.length);
  const total = $derived(blocking + rest.length);

  let expanded = $state(false);
  const shown = $derived(rest.slice(0, foldCount(rest.length, expanded)));
  const hidden = $derived(rest.length - shown.length);

  function jump(sessionId: string, itemId: string, which: "first" | "latest"): void {
    requestChatReveal(sessionId, { openItem: itemId, which });
    dash.onOpenSession(sessionId);
  }

  function reply(sessionId: string, question: string): void {
    const quote = composeChatQuote(question);
    if (quote !== "") insertIntoComposer(sessionId, quote, "block");
    dash.onOpenSession(sessionId);
  }

  function openAsk(a: (typeof asks)[number]): void {
    if (a.entry !== null) focusKnowledgeEntry(a.entry.ekey);
    dash.onOpenKnowledge();
  }
</script>

{#snippet diamond()}<OpenGlyph />{/snippet}

{#if total > 0}
  <section class="open" aria-labelledby="dash-open">
    <SectionLabel id="dash-open" text="Open" sub={String(total)} glyph={diamond} />
    <ListBox>
      {#each lane as s (s.id)}
        <AttentionCard
          flat
          session={s}
          name={names.get(s.id) ?? s.name}
          store={storeOf(s.id)}
          onOpen={() => dash.onOpenSession(s.id)}
          onDecide={s.ui === "chat"
            ? (requestId, optionId, destination, feedback) => decide(s.id, requestId, optionId, destination, feedback)
            : undefined}
        />
      {/each}
      {#each wakeRequests as r (`wake:${r.id}`)}
        <WakeRequestCard flat request={r} {names} {agentOf} onOpenSession={dash.onOpenSession} />
      {/each}
      {#each wakeFailures as f (`failed:${f.request.id}`)}
        <WakeRequestCard flat request={f.request} failure={f.message} {names} {agentOf} onOpenSession={dash.onOpenSession} />
      {/each}
      {#each shown as r (r.key)}
        {#if r.kind === "note"}
          {@const n = r.note}
          <OpenItemRow
            item={n.item}
            groupKey={`${n.sessionId}:${n.item.id}`}
            sourceLabel={n.source}
            onReply={() => reply(n.sessionId, n.item.question)}
            onJump={(which) => jump(n.sessionId, n.item.id, which)}
          />
        {:else}
          {@const a = r.ask}
          <ListRow onclick={() => openAsk(a)} title="open in Knowledge">
            {#snippet lead()}{@render diamond()}{/snippet}
            <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
            {@html inlineMarkdown(a.text)}
            {#snippet tail()}{a.entry !== null && lookup !== null ? qualifiedId(lookup.idx, a.entry) || a.sourceLabel : a.sourceLabel}{/snippet}
          </ListRow>
        {/if}
      {/each}
      {#if hidden > 0 || (expanded && rest.length > foldCount(rest.length, false))}
        <ListRow quiet onclick={() => (expanded = !expanded)}>
          {#snippet lead()}<Chevron open={expanded} />{/snippet}
          {expanded ? "Show fewer" : `${hidden} more`}
        </ListRow>
      {/if}
    </ListBox>
  </section>
{/if}

<style>
  .open {
    display: flex;
    flex-direction: column;
    min-width: 0;
    /* Every collapsed row of the list is one height with its glyph and text
       on one gutter: the asks and the fold row (ListRow) take
       chat/OpenItemRow's horizontal geometry (8px in, a 12px mark, an 8px
       gap), and the items take this row height. The blocking cards keep
       their own height (an answerable card) on the same gutter (`flat`). */
    --dash-row-height: 34px;
    --dash-row-quiet-height: 34px;
    --dash-row-pad: 8px;
    --dash-row-gap: 8px;
    --dash-row-lead: 12px;
    --open-row-height: 34px;
  }
</style>
