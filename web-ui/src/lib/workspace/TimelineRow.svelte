<script lang="ts">
  /**
   * One Timeline row — the ONE anatomy the dashboard's "Since you left" and
   * the Timeline view share (design §4/§9): a kind glyph, the session name
   * in muted mono, the user's own prompt as the headline, time/duration on
   * the right; a second line with the agent's first real sentence ("→ …");
   * an evidence line (files · tools, what got recorded). Ids and metadata
   * step back into mono; colour never travels without a word.
   *
   * Everything the row shows is agent- or file-influenced text: one-liners
   * go through inlineMarkdown (escape-then-format, safe by construction),
   * never raw.
   */
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import type { Session } from "./sessions";
  import type { TimelineEntry } from "./timeline.svelte";
  import {
    commandHead,
    commandLabel,
    deliveryLabel,
    formatClock,
    formatDuration,
    groupDurationMs,
    groupEvidence,
    jobFailed,
    messageRecipient,
    type TimelineGroup,
  } from "./timelineModel";
  import { unreadFor } from "./comms.svelte";
  import { relPath } from "../dashboard/dash";
  import { resolveReference } from "../shared/references";
  import { knowledgeLookup } from "../knowledge/store";
  import { providerLabels, statusWord, toneOf } from "../knowledge/overview";
  import { isAbsolute, joinPath } from "../shared/paths";

  interface Props {
    group: TimelineGroup;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    wsRoot: string | null;
    /** Open/focus a live session (rail-click semantics); rows whose session
     *  is gone render the name without a door. */
    onOpenSession: (id: string) => void;
    /** Open a file the episode touched (workspace-relative on the wire). */
    onOpenFile: (absPath: string) => void;
    /** Knowledge rows link into the Knowledge view. */
    onOpenKnowledge?: () => void;
    /** A message still in its recipient's inbox: hand the inbox over as a
     *  real message (the user's click starts that turn). */
    onDeliver?: (entry: TimelineEntry) => void;
    /** The row's own delivery state text (the caller owns the request). */
    deliverState?: string | null;
  }

  /** A status's tone in the provider's own words (its status words carry
   *  one); core names and rates none, so an unknown word stays neutral. */
  function statusTone(to: string | undefined): string {
    const l = $knowledgeLookup;
    if (l === null || to === undefined) return "neutral";
    const w = statusWord(providerLabels(l.k), to);
    return w !== null ? toneOf(w.tone) : "neutral";
  }

  /** Open a knowledge id (a finding a turn recorded) through the
   *  references registry — its entry in Knowledge, beside this view; the
   *  Knowledge overview when nothing resolves it. `key` picks the entry an
   *  id names when several do. */
  function openRef(id: string, key?: string): void {
    const found = resolveReference(id);
    const t = (key !== undefined ? found.find((x) => x.key.endsWith(`:${key}`)) : undefined) ?? found[0];
    if (t !== undefined) t.open({ paneId: null, newSplit: false });
    else onOpenKnowledge?.();
  }

  let {
    group,
    sessions,
    names,
    wsRoot,
    onOpenSession,
    onOpenFile,
    onOpenKnowledge,
    onDeliver,
    deliverState = null,
  }: Props = $props();

  const first = $derived(group.first);
  const last = $derived(group.last);
  const sid = $derived(first.sid ?? null);
  const live = $derived(sid !== null && sessions.has(sid));
  const name = $derived(
    sid !== null ? (names.get(sid) ?? sessions.get(sid)?.name ?? first.name ?? sid) : (first.name ?? ""),
  );
  const evidence = $derived(groupEvidence(group));
  const durationMs = $derived(groupDurationMs(group));

  /** Absolute path for a workspace-relative evidence path. */
  function abs(p: string): string {
    return isAbsolute(p) || wsRoot === null ? p : joinPath(wsRoot, p);
  }
  function base(p: string): string {
    const i = p.lastIndexOf("/");
    return i >= 0 ? p.slice(i + 1) : p;
  }

  /** The glyph column: shape + tone, always paired with a word in the line. */
  const glyph = $derived.by((): { mark: string; tone: "accent" | "err" | "muted" | "warn"; title: string } => {
    switch (first.kind) {
      case "episode": {
        const end = last.end ?? "unknown";
        if (end === "errored") return { mark: "✕", tone: "err", title: "the turn errored" };
        if (end === "finished") return { mark: "●", tone: "accent", title: "finished" };
        if (end === "interrupted") return { mark: "○", tone: "muted", title: "interrupted" };
        if (end === "exited") return { mark: "○", tone: "muted", title: "the session exited" };
        return { mark: "○", tone: "muted", title: "outcome unknown" };
      }
      case "command":
        return first.command?.exit !== undefined && first.command.exit !== 0
          ? { mark: "✕", tone: "err", title: `exit ${first.command.exit}` }
          : { mark: "✓", tone: "accent", title: "finished" };
      case "job":
        return jobFailed(first.job?.state)
          ? { mark: "✕", tone: "err", title: first.job?.state ?? "failed" }
          : first.job?.state === "COMPLETED"
            ? { mark: "✓", tone: "accent", title: "COMPLETED" }
            : { mark: "○", tone: "muted", title: first.job?.state ?? "ended" };
      case "knowledge": {
        // The provider's own tone for the word; core rates none.
        const to = first.knowledge?.to;
        const tone = statusTone(to);
        const title = to ?? "recorded";
        return tone === "bad"
          ? { mark: "◇", tone: "err", title }
          : tone === "good" || tone === "accent"
            ? { mark: "◆", tone: "accent", title }
            : { mark: "◆", tone: "muted", title };
      }
      case "session":
        return { mark: "✕", tone: "err", title: "the session ended unexpectedly" };
      case "note":
        return first.note?.mastermind === true
          ? { mark: "✉", tone: "accent", title: "a message from the Mastermind" }
          : { mark: "✉", tone: "muted", title: "a message" };
      case "highlight":
        return { mark: "★", tone: "accent", title: "put on the dashboard" };
      default:
        return { mark: "·", tone: "muted", title: first.kind };
    }
  });

  /** Right column: episodes carry duration · clock; the rest a clock. */
  const when = $derived.by(() => {
    const clock = formatClock(group.ts);
    if (first.kind === "episode" && durationMs >= 5_000) return `${formatDuration(durationMs)} · ${clock}`;
    return clock;
  });

  /** Where a message is addressed: a session's name, the Mastermind, or
   *  everyone. */
  const noteTo = $derived(
    first.note !== undefined
      ? messageRecipient(first.note, (id) => names.get(id) ?? sessions.get(id)?.name)
      : "everyone",
  );
  /** A message its recipient may not have read yet — it wasn't carried
   *  into a turn and the recipient still has mail waiting — so the user can
   *  hand it over. The Mastermind's inbox is handed over in its panel;
   *  a broadcast has no single recipient. */
  const deliverable = $derived.by(() => {
    const n = first.note;
    if (n === undefined || onDeliver === undefined) return false;
    if (n.to === undefined || n.to === "everyone" || n.to === "mastermind") return false;
    if (n.delivery === "next_step" || n.delivery === "now" || n.delivery === "woke") return false;
    return unreadFor(n.to) > 0;
  });

  const jobVerb = $derived.by(() => {
    const j = first.job;
    if (j === undefined) return "";
    const el = j.elapsed !== undefined && j.elapsed !== "" ? ` in ${j.elapsed}` : "";
    if (j.state === "COMPLETED") return `completed${el}`;
    if (jobFailed(j.state)) return `${j.state.toLowerCase().replace(/_/g, " ")}${el.replace(" in ", " after ")}`;
    return `ended${el}`;
  });

  const tierTitle = $derived(
    first.tier === "hooks" ? "seen through Claude Code hooks — coarse but honest" : null,
  );
</script>

<div class="trow" class:bad={group.bad}>
  <span class="glyph {glyph.tone}" title={glyph.title} aria-hidden="true">{glyph.mark}</span>

  <div class="head">
    {#if first.kind === "episode"}
      {#if live && sid !== null}
        <button class="name link" onclick={() => onOpenSession(sid)} title="open the session">{name}</button>
      {:else}
        <span class="name">{name}</span>
      {/if}
      {#if first.title}
        <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
        <span class="title">“{@html inlineMarkdown(first.title)}”</span>
      {:else}
        <span class="title quiet">was active</span>
      {/if}
      {#if group.followUps > 0}
        <span class="follow" title="{group.followUps + 1} turns within ten minutes, folded into one row">
          +{group.followUps} follow-up{group.followUps === 1 ? "" : "s"}
        </span>
      {/if}
    {:else if first.kind === "command"}
      <!-- The terminal's name leads unless it IS the program ("snakemake
           snakemake …" reads as a stutter); the command text is the identity. -->
      {#if name !== "" && name !== commandHead(first.command?.text ?? "")}
        {#if live && sid !== null}
          <button class="name link" onclick={() => onOpenSession(sid)} title="open the terminal">{name}</button>
        {:else}
          <span class="name">{name}</span>
        {/if}
      {/if}
      <span class="cmd" title={first.command?.text}>{commandLabel(first.command?.text ?? "")}</span>
      <span class="title">
        {#if first.command?.exit !== undefined && first.command.exit !== 0}
          failed after {formatDuration(first.command.ms)}
        {:else}
          ran {formatDuration(first.command?.ms ?? 0)}
        {/if}
      </span>
    {:else if first.kind === "job"}
      <span class="name">job {first.job?.id}</span>
      <span class="title"><span class="mono">{first.job?.name}</span> {jobVerb}</span>
    {:else if first.kind === "knowledge"}
      {@const k = first.knowledge}
      {@const tone = statusTone(k?.to)}
      <button
        class="name link"
        class:err={tone === "bad"}
        class:good={tone === "good"}
        onclick={() => (k !== undefined ? openRef(k.id, k.key) : onOpenKnowledge?.())}
        title="open in Knowledge">{k?.id}</button
      >
      <span class="title">
        {#if k?.change === "new"}recorded{:else}is now {k?.to}{/if}
        <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
        — {@html inlineMarkdown(k?.claim ?? "")}
      </span>
    {:else if first.kind === "session"}
      <span class="name">{name}</span>
      <span class="title">{first.end === "errored" ? "crashed" : "exited unexpectedly"}</span>
      {#if first.result}
        <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
        <span class="title quiet">— {@html inlineMarkdown(first.result)}</span>
      {/if}
    {:else if first.kind === "note"}
      {@const n = first.note}
      <span class="name">{n?.from_name ?? name}</span>
      {#if n?.mastermind === true}
        <span class="mm" title="direction from the workspace Mastermind">Mastermind</span>
      {/if}
      <span class="to">→ {noteTo}</span>
      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
      <span class="title">{@html inlineMarkdown(n?.text ?? "")}</span>
    {:else if first.kind === "highlight" && first.highlight}
      {@const h = first.highlight}
      <span class="name">{name}</span>
      <span class="title">highlighted</span>
      <button class="file" title={relPath(wsRoot, abs(h.path))} onclick={() => onOpenFile(abs(h.path))}>{base(h.path)}</button>
      {#if h.caption}
        <!-- Plain text: the caption is the agent's. -->
        <span class="title quiet">— {h.caption}</span>
      {/if}
    {:else}
      <span class="name">{name}</span>
      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
      <span class="title">{@html inlineMarkdown(first.title ?? first.kind)}</span>
    {/if}
  </div>

  <span class="when">{when}</span>

  {#if first.kind === "episode"}
    {#if last.result}
      <span></span>
      <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
      <div class="result">→ {@html inlineMarkdown(last.result)}</div>
      <span></span>
    {/if}
    {#if evidence.filesN > 0 || evidence.tools > 0 || evidence.recorded !== null || first.via === "mastermind" || tierTitle !== null}
      <span></span>
      <div class="evidence">
        {#if evidence.files.length > 0}
          <span class="files">
            {#each evidence.files.slice(0, 3) as f (f)}
              <button class="file" title={relPath(wsRoot, abs(f))} onclick={() => onOpenFile(abs(f))}>{base(f)}</button>
            {/each}
            {#if evidence.filesN > 3}
              <span class="more" title={evidence.files.join("\n")}>+{evidence.filesN - 3} more</span>
            {/if}
          </span>
        {:else if evidence.filesN > 0}
          <span>{evidence.filesN} file{evidence.filesN === 1 ? "" : "s"}</span>
        {/if}
        {#if evidence.tools > 0}
          <span>{evidence.tools} tool{evidence.tools === 1 ? "" : "s"}</span>
        {/if}
        {#if evidence.turns > 1}
          <span>{evidence.turns} turns</span>
        {/if}
        {#if evidence.recorded !== null}
          {@const r = evidence.recorded}
          <span class="pill">
            <button class="pill-open" onclick={onOpenKnowledge} title="open in Knowledge">recorded</button>
            {#each r.findings as fid, i (i)}
              {#if i > 0}<span class="mono">·</span>{/if}
              <button class="mono pill-id" onclick={() => openRef(fid)} title="open {fid} in Knowledge">{fid}</button>
            {/each}
            {#if r.learnings > 0}· {r.learnings} learning{r.learnings === 1 ? "" : "s"}{/if}
            {#if r.decisions > 0}· {r.decisions} decision{r.decisions === 1 ? "" : "s"}{/if}
          </span>
        {/if}
        {#if first.via === "mastermind"}
          <span class="via" title="this prompt was relayed by the workspace Mastermind">via Mastermind</span>
        {/if}
        {#if tierTitle !== null}
          <!-- Fidelity is worn as a quiet mark + tooltip, never as words. -->
          <span class="tier" title={tierTitle} aria-label={tierTitle}>◌</span>
        {/if}
      </div>
      <span></span>
    {/if}
  {:else if first.kind === "command" && first.command}
    {@const c = first.command}
    <span></span>
    <div class="result quiet">
      {#if c.exit !== undefined}exit {c.exit}{/if}
      {#if c.source === "agent"}<span class="dot-sep">·</span> run by an agent{/if}
      {#if live && sid !== null}
        <span class="dot-sep">·</span>
        <button class="inline-link" onclick={() => onOpenSession(sid)}>open terminal</button>
      {/if}
    </div>
    <span></span>
  {:else if first.kind === "knowledge" && first.knowledge}
    {@const k = first.knowledge}
    {#if k.from || name !== ""}
      <span></span>
      <div class="result quiet">
        {#if k.from}was {k.from}{/if}
        {#if name !== ""}{#if k.from}<span class="dot-sep">·</span>{/if}recorded by <span class="mono">{name}</span>{/if}
      </div>
      <span></span>
    {/if}
  {:else if first.kind === "note" && first.note}
    <!-- The message's id (what "re #N" points at), what it answers, how it
         arrived, and — while it waits in a session's inbox — the hand-over. -->
    {@const n = first.note}
    {@const chip = deliveryLabel(n)}
    <span></span>
    <div class="result quiet msgmeta">
      <span class="mono" title="the message's id — replies name it">#{first.seq}</span>
      {#if n.reply_to !== undefined}
        <span class="dot-sep">·</span><span>re #{n.reply_to}</span>
      {/if}
      {#if n.expect_reply === true}
        <span class="dot-sep">·</span><span>asks for a reply</span>
      {/if}
      {#if chip !== null}
        <span class="dchip {n.delivery ?? (n.woke === true ? 'woke' : '')}">{chip}</span>
      {/if}
      {#if deliverState !== null}
        <span class="dot-sep">·</span><span>{deliverState}</span>
      {:else if deliverable && onDeliver !== undefined}
        <span class="dot-sep">·</span>
        <button
          class="inline-link"
          onclick={() => onDeliver(first)}
          title="send {noteTo} this message now as a real one — your click starts that turn"
          >deliver to {noteTo}</button
        >
      {/if}
    </div>
    <span></span>
  {/if}
</div>

<style>
  .trow {
    display: grid;
    grid-template-columns: 22px minmax(0, 1fr) auto;
    column-gap: 10px;
    row-gap: 3px;
    padding: 10px 0;
    border-top: 1px solid var(--edge);
    align-items: start;
    min-width: 0;
  }
  .glyph {
    justify-self: center;
    margin-top: 2px;
    font-size: var(--text-xs);
    line-height: 1.3;
    font-weight: 700;
  }
  .glyph.accent {
    color: var(--accent);
  }
  .glyph.err {
    color: var(--err);
  }
  .glyph.warn {
    color: var(--warn);
  }
  .glyph.muted {
    color: var(--muted);
  }

  .head {
    min-width: 0;
    font-size: var(--text-md);
    line-height: 1.4;
    display: inline;
  }
  .name {
    font-family: var(--name-font);
    font-weight: 500;
    font-size: var(--text-sm);
    color: var(--muted);
    margin-right: 8px;
  }
  button.name {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    cursor: pointer;
    font: inherit;
    font-family: var(--name-font);
    font-weight: 500;
    font-size: var(--text-sm);
    color: var(--muted);
  }
  button.name:hover {
    color: var(--fg);
    text-decoration: underline;
  }
  button.name.err {
    color: var(--err);
  }
  button.name.good {
    color: var(--accent);
  }
  .title {
    overflow-wrap: anywhere;
  }
  .title.quiet {
    color: var(--muted);
  }
  .title :global(code) {
    font-family: var(--mono);
    font-size: 0.92em;
  }
  .cmd,
  .mono {
    font-family: var(--mono);
    font-size: var(--text-sm);
  }
  .cmd {
    margin-right: 6px;
  }
  .to {
    color: var(--muted);
    margin-right: 6px;
  }
  .follow {
    margin-left: 8px;
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
  }

  .when {
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    white-space: nowrap;
    padding-top: 2px;
    font-variant-numeric: tabular-nums;
  }

  .result {
    font-size: var(--text-sm);
    color: var(--muted);
    line-height: 1.45;
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .result :global(code) {
    font-family: var(--mono);
    font-size: 0.92em;
  }
  .dot-sep {
    margin: 0 4px;
  }
  .inline-link {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    color: var(--accent);
    cursor: pointer;
  }
  .inline-link:hover {
    text-decoration: underline;
  }

  .evidence {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 10px;
    font-size: var(--text-xs);
    color: var(--muted);
    padding-top: 2px;
    min-width: 0;
  }
  .files {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .file {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    cursor: pointer;
  }
  .file:hover {
    color: var(--fg);
    text-decoration: underline;
  }
  .more {
    opacity: 0.8;
  }
  .pill {
    appearance: none;
    border: none;
    font: inherit;
    font-size: var(--text-xs);
    cursor: pointer;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent);
    padding: 1px 8px;
    border-radius: 999px;
    white-space: nowrap;
  }
  .pill {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    cursor: default;
  }
  .pill-open,
  .pill-id {
    appearance: none;
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    color: inherit;
    cursor: pointer;
  }
  .pill-open:hover,
  .pill-id:hover {
    text-decoration: underline;
  }
  .pill .mono {
    font-size: var(--text-xs);
  }
  /* A message from the Mastermind: the same row, its name tagged. */
  .mm {
    font-size: var(--text-xs);
    color: var(--accent);
    border: 1px solid color-mix(in srgb, var(--accent) 40%, var(--edge));
    border-radius: 999px;
    padding: 0 6px;
    margin-right: 6px;
    white-space: nowrap;
  }
  .msgmeta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    column-gap: 0;
    row-gap: 2px;
  }
  .msgmeta .dot-sep {
    margin: 0 5px;
  }
  /* How it arrived: a quiet word, toned only where it matters — a wake
     billed a turn, an ask is waiting on you. */
  .dchip {
    margin-left: 8px;
    font-size: var(--text-xs);
    line-height: 1.5;
    color: var(--muted);
    background: color-mix(in srgb, var(--fg) 6%, transparent);
    border-radius: 999px;
    padding: 0 7px;
    white-space: nowrap;
  }
  .dchip.woke {
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 11%, transparent);
  }
  .dchip.asked {
    color: var(--warn);
    background: color-mix(in srgb, var(--warn) 12%, transparent);
  }
  .via {
    font-size: var(--text-xs);
    color: var(--muted);
    border: 1px solid var(--edge);
    border-radius: 999px;
    padding: 0 7px;
    white-space: nowrap;
  }
  .tier {
    color: var(--muted);
    opacity: 0.8;
    cursor: help;
  }
</style>
