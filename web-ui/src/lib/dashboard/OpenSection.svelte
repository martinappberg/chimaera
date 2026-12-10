<script lang="ts">
  import { untrack } from "svelte";
  /**
   * Open: what is waiting on the user, in one list. Blocking rows first,
   * one each — the attention lane (a chat's real PermissionCard answered in
   * place over the pooled socket; questions keep their door into the chat),
   * then wake requests and the answers the daemon refused. Then ONE line per
   * chat with open items (newest activity first: the chat's name, its first
   * question, the count), unfolding in place to its items on a tinted
   * ground, and one line for the knowledge plugin's asks. More than six
   * groups fold behind "N more". Reply (an item's, or a group's Reply to
   * all) opens the chat's reply box right under that chat's group — one box
   * on the page. Unfolded groups are remembered for the page's life only.
   * Absent when empty.
   */
  import { SvelteSet } from "svelte/reactivity";
  import type { ChatStore } from "../chat/store.svelte";
  import OpenItemRow, { openRowGroup } from "../chat/OpenItemRow.svelte";
  import { fold } from "../chat/motion";
  import OpenGlyph from "../chat/OpenGlyph.svelte";
  import type ReplyBox from "../chat/ReplyBox.svelte";
  import { requestChatReveal } from "../chat/chatReveal";
  import type { OpenItem } from "../chat/openItems";
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import Chevron from "../shared/Chevron.svelte";
  import { commsStore, isReport } from "../workspace/comms.svelte";
  import { focusKnowledgeEntry } from "../workspace/knowledge";
  import type { Session } from "../workspace/sessions";
  import { knowledgeLookup } from "../knowledge/store";
  import { qualifiedId } from "../knowledge/entries";
  import { providerLabels, waitingOnYou } from "../knowledge/overview";
  import { knowledgePlugin, knowledgeProviderActive } from "../plugins/store";
  import AttentionCard from "./AttentionCard.svelte";
  import WakeRequestCard from "./WakeRequestCard.svelte";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import SectionLabel from "../shared/ui/SectionLabel.svelte";
  import { addReplyTag, foldCount, openChats, type OpenChat } from "./open";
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

  // A thread's waiting report asks nothing of the user: not a Needs-you card.
  const wakeRequests = $derived(commsStore.wsId === wsId ? commsStore.wakeRequests.filter((r) => !isReport(r)) : []);
  const wakeFailures = $derived(commsStore.wsId === wsId ? commsStore.wakeFailures : []);
  const chats = $derived(openChats(sessions.values(), wsId, names));

  const lookup = $derived($knowledgeProviderActive ? $knowledgeLookup : null);
  const asks = $derived(lookup !== null ? waitingOnYou(lookup.k, lookup.idx, 50).items : []);
  /** The asks' group is named by the provider's own source word. */
  const asksName = $derived(
    (lookup !== null ? providerLabels(lookup.k).source : "") || $knowledgePlugin?.name || "Knowledge",
  );

  type Group = { kind: "chat"; key: string; chat: OpenChat } | { kind: "asks"; key: string };
  const groups = $derived<Group[]>([
    ...chats.map((c) => ({ kind: "chat" as const, key: c.key, chat: c })),
    ...(asks.length > 0 ? [{ kind: "asks" as const, key: "asks" }] : []),
  ]);

  const blocking = $derived(lane.length + wakeRequests.length + wakeFailures.length);
  const items = $derived(chats.reduce((n, c) => n + c.notes.length, 0) + asks.length);
  const total = $derived(blocking + items);

  let expanded = $state(false);
  const folded = $derived(groups.slice(0, foldCount(groups.length, expanded)));
  /** The chat a reply is being written to stays listed while the box is
   *  open — past the fold, or with no items left (settled while typing, the
   *  session gone) — under the same key, so the box and its words stay
   *  mounted. */
  const replyGroup = $derived.by((): Group | null => {
    if (reply === null) return null;
    const key = `chat:${reply.sessionId}`;
    const listed = groups.find((g) => g.key === key);
    if (listed !== undefined) return listed;
    return {
      kind: "chat",
      key,
      chat: { key, sessionId: reply.sessionId, name: reply.name, notes: [], latestMs: 0 },
    };
  });
  const live = $derived(
    replyGroup !== null && !folded.some((g) => g.key === replyGroup.key) ? [...folded, replyGroup] : folded,
  );
  /** While a reply is open the groups keep the order they had when it
   *  opened (new ones after them): a keyed list that re-sorted (another
   *  chat raising an item) would move the box's node and blur it. */
  let frozenOrder = $state<string[] | null>(null);
  $effect(() => {
    const open = reply !== null;
    untrack(() => {
      if (!open) frozenOrder = null;
      else if (frozenOrder === null) frozenOrder = live.map((g) => g.key);
    });
  });
  const shown = $derived.by(() => {
    const order = frozenOrder;
    if (order === null) return live;
    const at = (g: Group) => {
      const i = order.indexOf(g.key);
      return i < 0 ? order.length : i;
    };
    return [...live].sort((a, b) => at(a) - at(b));
  });
  /** Groups behind the fold, not counting the reply's group drawn after
   *  them. */
  const hidden = $derived(
    Math.max(
      0,
      groups.length - folded.length - (replyGroup !== null && groups.includes(replyGroup) && !folded.includes(replyGroup) ? 1 : 0),
    ),
  );

  /** Unfolded groups, by key: this page's life only. */
  const unfolded = new SvelteSet<string>();
  function toggle(key: string): void {
    if (unfolded.has(key)) unfolded.delete(key);
    else unfolded.add(key);
  }

  /** The one reply box on the page: its chat and the items it is about. */
  let reply = $state<{ sessionId: string; name: string; items: OpenItem[] } | null>(null);
  /** The box loads on the first Reply: it brings the composer's tag and
   *  upload machinery, which the always-loaded page must not carry (the
   *  entry bundle's budget). A failed load leaves the item's links into the
   *  chat, where the same reply can be written. */
  let ReplyBoxView = $state<typeof ReplyBox | null>(null);
  function startReply(sessionId: string, picked: readonly OpenItem[]): void {
    const next = addReplyTag(reply, sessionId, picked);
    const name = names.get(sessionId) ?? sessions.get(sessionId)?.name ?? (reply?.sessionId === sessionId ? reply.name : "chat");
    reply = { ...next, name };
    if (ReplyBoxView !== null) return;
    import("../chat/ReplyBox.svelte").then(
      (m) => {
        ReplyBoxView = m.default;
      },
      () => {
        reply = null;
        dash.onOpenSession(sessionId);
      },
    );
  }

  function jump(sessionId: string, itemId: string, which: "first" | "latest"): void {
    requestChatReveal(sessionId, { openItem: itemId, which });
    dash.onOpenSession(sessionId);
  }

  /** An ask as one line: a handoff's list marker ("- ") is not its text. */
  function plainLine(text: string): string {
    return text.replace(/^\s*(?:[-*+•]|\d+[.)])\s+/, "").replace(/\s+/g, " ").trim();
  }

  function openAsk(a: (typeof asks)[number]): void {
    if (a.entry !== null) focusKnowledgeEntry(a.entry.ekey);
    dash.onOpenKnowledge();
  }
</script>

{#snippet diamond()}<OpenGlyph />{/snippet}

{#snippet groupRow(key: string, name: string, first: string, count: number, replyAll: (() => void) | null)}
  {@const open = unfolded.has(key)}
  <div class="group" class:unfolded={open}>
    <button class="toggle" aria-expanded={open} onclick={() => toggle(key)} title={open ? "fold" : "show the open items"}>
      <span class="chev"><Chevron {open} /></span>
      <span class="gname">{name}</span>
      {#if !open}<span class="first">{first}</span>{/if}
    </button>
    {#if open && replyAll !== null}
      <button class="quiet" onclick={replyAll}>Reply to all</button>
    {/if}
    {#if count > 0}<span class="count">{count}</span>{/if}
  </div>
{/snippet}

<!-- Kept while a reply is open, so settling the replied-to chat's last
     item never unmounts the box with the words in it. -->
{#if total > 0 || reply !== null}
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
      {#each shown as g (g.key)}
        <!-- One child of the list per group (its hairline), folding in and
             out as "N more" opens or a chat joins; keyed, so a reply box in
             it is never remounted. -->
        <div class="group-fold" transition:fold>
        {#if g.kind === "chat"}
          {@const c = g.chat}
          <!-- A chat kept only for its open reply (its items settled while
               typing) shows just its name and the box. -->
          {@render groupRow(c.key, c.name, c.notes[0]?.item.question ?? "", c.notes.length, c.notes.length > 0 ? () =>
            startReply(c.sessionId, c.notes.map((n) => n.item)) : null,
          )}
          {#if unfolded.has(c.key) && c.notes.length > 0}
            <div class="sub" transition:fold>
              {#each c.notes as n (n.key)}
                <OpenItemRow
                  item={n.item}
                  groupKey={n.key}
                  onReply={() => startReply(c.sessionId, [n.item])}
                  onJump={(which) => jump(c.sessionId, n.item.id, which)}
                />
              {/each}
            </div>
          {/if}
          {#if reply !== null && reply.sessionId === c.sessionId && ReplyBoxView !== null}
            <div class="reply" transition:fold>
              <!-- One box per chat: Reply on another item of this chat adds
                   its tag to the open box (ReplyBox keeps what was typed). -->
              {#key c.sessionId}
              <ReplyBoxView
                sessionId={c.sessionId}
                sessionName={c.name}
                agentKind={sessions.get(c.sessionId)?.agent_kind ?? null}
                closed={!sessions.has(c.sessionId)}
                items={reply.items}
                onClose={() => (reply = null)}
                onContinue={() => {
                  reply = null;
                  dash.onOpenSession(c.sessionId);
                }}
              />
              {/key}
            </div>
          {/if}
        {:else}
          {@render groupRow(g.key, asksName, plainLine(asks[0]?.text ?? ""), asks.length, null)}
          {#if unfolded.has(g.key)}
            <div class="sub asks" transition:fold>
              {#each asks as a, i (`ask:${i}`)}
                <ListRow onclick={() => openAsk(a)} title="open in Knowledge">
                  {#snippet lead()}{@render diamond()}{/snippet}
                  <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
                  {@html inlineMarkdown(plainLine(a.text))}
                  {#snippet tail()}{a.entry !== null && lookup !== null ? qualifiedId(lookup.idx, a.entry) || a.sourceLabel : a.sourceLabel}{/snippet}
                </ListRow>
              {/each}
            </div>
          {/if}
        {/if}
        </div>
      {/each}
      {#if hidden > 0 || (expanded && groups.length > foldCount(groups.length, false))}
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
    --dash-row-height: 36px;
    --dash-row-quiet-height: 36px;
    --dash-row-pad: 8px;
    --dash-row-gap: 8px;
    --dash-row-lead: 12px;
    --open-row-height: 36px;
  }

  /* A chat's line: chevron, name, its first question, the count. The fold
     toggle is the line; Reply to all sits beside it, never inside it. */
  .group {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    height: 36px;
    padding: 0 11px 0 0;
    font-size: var(--text-sm);
  }
  .group:hover {
    background: var(--row-hover);
  }
  .toggle {
    flex: 1;
    min-width: 0;
    align-self: stretch;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 0 0 8px;
    border: none;
    background: none;
    color: var(--fg);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .toggle:focus-visible,
  .quiet:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: -2px;
  }
  .chev {
    flex: none;
    display: inline-flex;
    justify-content: center;
    width: 12px;
    color: var(--muted);
  }
  .gname {
    flex: none;
    max-width: 50%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-family: var(--name-font);
    font-weight: 500;
  }
  .first {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }
  .quiet {
    flex: none;
    height: 24px;
    padding: 0 8px;
    border: none;
    border-radius: 6px;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-sm);
    cursor: pointer;
    white-space: nowrap;
  }
  .quiet:hover {
    color: var(--fg);
    background: color-mix(in srgb, var(--fg) 6%, transparent);
  }
  .count {
    flex: none;
    min-width: 1ch;
    text-align: right;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
  }

  /* A chat unfolded: its items indented under the name on a tinted ground. */
  /* A group is one child of the list; its row, items and reply box keep
     the list's hairline between them. */
  .group-fold {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .group-fold > :global(* + *) {
    border-top: 1px solid var(--edge);
  }
  .sub {
    display: flex;
    flex-direction: column;
    padding: 2px 0 4px 20px;
    background: color-mix(in srgb, var(--fg) 2%, var(--overlay-bg));
  }
  .sub.asks {
    padding: 0 0 0 20px;
  }
  .reply {
    padding: 10px 11px 12px;
    background: color-mix(in srgb, var(--fg) 2%, var(--overlay-bg));
  }
</style>
