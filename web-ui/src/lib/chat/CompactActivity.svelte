<script lang="ts">
  import { untrack } from "svelte";
  import { liveClock } from "../shared/liveClock.svelte";
  import { pageVisible } from "../shared/visibility";
  import { compactActivityTitle, type CompactStep } from "./activityFold";
  import ActivityRows from "./ActivityRows.svelte";
  import ActivitySummary from "./ActivitySummary.svelte";
  import type { EmbedResolver } from "./embeds";
  import type { HoverTargets } from "./hoverTargets";
  import Markdown from "./Markdown.svelte";
  import ModSite from "./ModSite.svelte";
  import type { ModsController } from "./mods.svelte";
  import { fold } from "./motion";
  import type { OpenPathFn, PathResolver } from "./paths";
  import type { ChatBlock, SubagentInfo } from "./store.svelte";
  import { subagentTitle } from "./subagentView";
  import ThoughtRow from "./ThoughtRow.svelte";
  import { thoughtHeading, thoughtLiveWhisper, thoughtTokenEstimate } from "./thoughtText";
  import ToolCallCard from "./ToolCallCard.svelte";
  import {
    activitySpanMs,
    isLive,
    spanLabel,
    toolChangeSize,
    toolRunHealth,
    type TimedSpan,
    type TurnTail,
  } from "./toolLabels";

  /**
   * Compact, structured activity disclosure — works identically across all
   * agent providers (Claude, Codex, Grok, Antigravity, Cursor).
   *
   * - Collapsed (live OR settled): ALWAYS one steady line — zero height jumps
   *   as steps accumulate or when prose settles the run. While live, the label
   *   names what the agent is doing right now across every provider (explicit
   *   `activityLine`, active tool's humanized `stepLabel`, structured thought
   *   heading, or `"Thinking"`), with quiet step progress and no duplicate
   *   ticking clock (the turn's status row owns the live elapsed). Once
   *   settled, it transitions in place to the concise summary + final duration.
   * - Expanded (1 click, eased with `fold`): flat chronological timeline of
   *   compact `ThoughtRow`s and direct `ToolCallCard`s. A lone thought opens
   *   straight to its sanitized Markdown in 1 click.
   */
  interface Props {
    steps: CompactStep[];
    /** The full tool blocks in this run (for ToolCallCard rendering). */
    toolBlocks: ReadonlyMap<string, Extract<ChatBlock, { kind: "tool" }>>;
    /** The turn's calls after this run, where a retry clears a failure. */
    tail?: TurnTail;
    /** True when this run is the active tail of a running turn. */
    live: boolean;
    /** The newest inline block uid in the store, so only the trailing thought
     *  shows as actively streaming. */
    lastInlineUid?: number;
    /** Explicit agent-provided activity phrase (e.g. Claude `task_summary`). */
    activityLine?: string | null;
    /** Active turn phase from the store (`thinking` / `tool` / `writing` / `waiting`),
     *  so silent reasoning between tool calls (e.g. Codex empty-summary reasoning)
     *  still reads as `"Thinking"`. */
    activityKind?: "thinking" | "writing" | "tool" | "waiting" | null;
    /** Optional phase detail (e.g. Claude `~1.4k tokens` while thinking). */
    activityDetail?: string | null;
    /** `"strict"` (Compact default): headings + token progress only, zero raw
     *  thought prose. `"summary"`: adds a paced 1-line live clause fallback. */
    whisperMode?: "strict" | "summary";
    /** False while a retained chat tab is hidden. */
    visible?: boolean;
    clockSkewMs?: number;
    sourceIndex: number;
    sourceEnd: number;
    sourceUid: number;
    onOpenPath?: OpenPathFn;
    resolvePaths?: PathResolver;
    embeds?: EmbedResolver;
    hoverTargets?: HoverTargets;
    onBackground?: (id: string) => void;
    onStopTask?: (id: string) => void;
    subagents?: ReadonlyMap<string, SubagentInfo>;
    modelName?: (id: string) => string;
    onOpenSubagent?: (agentId: string, title: string, newSplit: boolean) => void;
    mods?: ModsController;
  }

  let {
    steps,
    toolBlocks,
    tail,
    live,
    lastInlineUid,
    activityLine = null,
    activityKind = null,
    activityDetail = null,
    whisperMode = "strict",
    visible = true,
    clockSkewMs = 0,
    sourceIndex,
    sourceEnd,
    sourceUid,
    onOpenPath,
    resolvePaths,
    embeds,
    hoverTargets,
    onBackground,
    onStopTask,
    subagents,
    modelName,
    onOpenSubagent,
    mods,
  }: Props = $props();

  let open = $state(false);
  // If the reader opened a lone live thought directly, keep that thought
  // expanded when a tool call arrives and promotes the drawer to a timeline.
  let promotedThoughtUid = $state<number | null>(null);
  let wasLoneOpenUid: number | null = null;
  $effect(() => {
    if (isLoneThought && open && steps[0].kind === "thought") {
      wasLoneOpenUid = steps[0].uid;
    } else if (!isLoneThought && wasLoneOpenUid !== null) {
      if (open) promotedThoughtUid = wasLoneOpenUid;
      wasLoneOpenUid = null;
    } else if (!open) {
      wasLoneOpenUid = null;
    }
  });

  const tools = $derived(
    steps.flatMap((s) => {
      if (s.kind !== "tool") return [];
      const b = toolBlocks.get(s.tool.id);
      return b !== undefined ? [b] : [];
    }),
  );

  const isLoneThought = $derived(steps.length === 1 && steps[0].kind === "thought");
  const hasLiveTool = $derived(tools.some(isLive));
  const running = $derived(live || hasLiveTool);

  /** Actively streaming or silently thinking (no tool running). */
  const thinkingNow = $derived.by(() => {
    if (!live || hasLiveTool) return false;
    const last = steps[steps.length - 1];
    return (last?.kind === "thought" && last.uid === lastInlineUid) || activityKind === "thinking";
  });

  const title = $derived.by(() => {
    if (thinkingNow && !(activityLine !== null && activityLine.trim() !== "")) {
      // Keep the label steady on "Thinking" while the whisper slot right
      // beside it calmly reflects the current thought heading / sentence.
      return "Thinking";
    }
    return compactActivityTitle(steps, {
      live: running,
      activityLine: live ? activityLine : null,
      activityKind: live ? activityKind : null,
    });
  });

  /** Live 1-line whisper while thinking, paced at >= 1.8s between changes so
   *  the eye can read it without twitching. Suppressed when an explicit
   *  `activityLine` already names the current step. In `"strict"` (Compact)
   *  mode only explicit section headings (`**Heading**`) or token progress
   *  (`~250 tokens`, from wire `thinking_tokens` or live streamed thought
   *  length on ACP) appear. In `"summary"` mode a cleaned prose clause fills
   *  in when no heading exists. Vanishes the instant a tool starts or settles. */
  const rawWhisper = $derived.by((): string | null => {
    if (!thinkingNow || open) return null;
    if (activityLine !== null && activityLine.trim() !== "") return null;
    const last = steps[steps.length - 1];
    const hasLiveThought = last?.kind === "thought" && last.uid === lastInlineUid;
    if (hasLiveThought) {
      const textSignal =
        whisperMode === "summary"
          ? thoughtLiveWhisper(last.text)
          : thoughtHeading(last.text, true);
      if (textSignal !== null) return textSignal;
    }
    const detail = activityDetail?.trim();
    if (detail !== undefined && detail !== "") return detail;
    if (hasLiveThought) return thoughtTokenEstimate(last.text);
    return null;
  });

  const WHISPER_HOLD_MS = 1800;
  let shownWhisper = $state<string | null>(null);
  let currentWhisper: string | null = null;
  let whisperAt = 0;
  $effect(() => {
    if (!visible || !$pageVisible) return;
    const next = rawWhisper;
    if (next === null) {
      currentWhisper = null;
      shownWhisper = null;
      whisperAt = 0;
      return;
    }
    if (currentWhisper === null) {
      currentWhisper = next;
      shownWhisper = next;
      whisperAt = Date.now();
      return;
    }
    if (next === currentWhisper) return;
    const wait = WHISPER_HOLD_MS - (Date.now() - whisperAt);
    if (wait <= 0) {
      currentWhisper = next;
      shownWhisper = next;
      whisperAt = Date.now();
      return;
    }
    const timer = setTimeout(() => {
      currentWhisper = next;
      shownWhisper = next;
      whisperAt = Date.now();
    }, wait);
    return () => clearTimeout(timer);
  });

  /** Live subagent's own single-line progress summary (flattened & clipped,
   *  routed through `.whisper` so it truncates cleanly on narrow panes). */
  const liveSubagentWhisper = $derived.by((): string | null => {
    if (!running || thinkingNow || open) return null;
    for (let i = steps.length - 1; i >= 0; i--) {
      const s = steps[i];
      if (s.kind === "tool" && s.tool.tool === "agent" && isLive(s.tool)) {
        const raw = s.tool.content?.kind === "output" ? (s.tool.content.text ?? "") : "";
        const flat = raw.replace(/\s+/g, " ").trim();
        if (flat !== "") return flat.length > 64 ? `${flat.slice(0, 63)}…` : flat;
      }
    }
    return null;
  });

  /** Quiet step count once multiple steps have run in this activity span. */
  const meta = $derived(
    running && liveSubagentWhisper === null && steps.length > 1 ? `· ${steps.length} steps` : null,
  );

  const health = $derived(toolRunHealth(tools, tail));
  const change = $derived(toolChangeSize(tools));

  const timedSpans = $derived<TimedSpan[]>(
    steps.map((s) =>
      s.kind === "thought"
        ? { startedAtMs: s.startedAtMs, endedAtMs: s.endedAtMs, live: live && s.uid === lastInlineUid }
        : { startedAtMs: s.tool.startedAtMs, endedAtMs: s.tool.endedAtMs, live: isLive(s.tool) },
    ),
  );

  /** While the turn is actively running at the live tail (`live`), the bottom
   *  status row already displays the one calm turn clock — avoid showing a
   *  second ticking timer right above it. Once settled (or for an earlier
   *  settled run whose cross-turn background tool still runs), show this run's
   *  own duration. */
  const showCrossTurnElapsed = $derived(!live && hasLiveTool);
  const clock = liveClock(() => showCrossTurnElapsed && visible);
  const nowMs = $derived(
    (showCrossTurnElapsed ? (visible ? clock.ms : untrack(() => clock.ms)) : 0) - clockSkewMs,
  );
  const elapsed = $derived(
    live ? null : spanLabel(activitySpanMs(timedSpans, nowMs, showCrossTurnElapsed)),
  );

  const tooltip = $derived.by(() => {
    if (isLoneThought) return open ? "hide reasoning" : "show the agent's reasoning";
    return open
      ? "hide activity timeline"
      : `show ${steps.length} step${steps.length === 1 ? "" : "s"}`;
  });

  function openSubagentOf(tool: Extract<ChatBlock, { kind: "tool" }>) {
    const agentId = tool.tool === "agent" ? subagents?.get(tool.id)?.agentId : null;
    if (agentId == null || onOpenSubagent === undefined) return undefined;
    return (newSplit: boolean) => onOpenSubagent?.(agentId, subagentTitle(tool.title), newSplit);
  }
</script>

<div
  class="compact-activity activity"
  class:live={running}
  class:open
  data-block-index={sourceIndex}
  data-block-end={sourceEnd}
  data-block-uid={sourceUid}
>
  <ActivitySummary
    label={title}
    {open}
    {tooltip}
    {running}
    health={health === "failed" ? "failed" : !running ? health : null}
    whisper={thinkingNow ? shownWhisper : liveSubagentWhisper}
    pulse={thinkingNow}
    {meta}
    {change}
    {elapsed}
    {visible}
    onToggle={() => (open = !open)}
  />

  {#if open}
    <div class="drawer" transition:fold>
      {#if isLoneThought && steps[0].kind === "thought"}
        {@const thought = steps[0]}
        <div class="lone-thought-body">
          <Markdown
            text={thought.text}
            streaming={live && thought.uid === lastInlineUid}
            {visible}
            {onOpenPath}
            {resolvePaths}
            {embeds}
            {hoverTargets}
          />
        </div>
      {:else}
        <ActivityRows>
          {#each steps as step (step.uid)}
            {#if step.kind === "thought"}
              <ThoughtRow
                compact
                initialOpen={step.uid === promotedThoughtUid}
                text={step.text}
                live={live && step.uid === lastInlineUid}
                startedAtMs={step.startedAtMs}
                endedAtMs={step.endedAtMs}
                {clockSkewMs}
                {visible}
                {onOpenPath}
                {resolvePaths}
                {embeds}
                {hoverTargets}
              />
            {:else}
              {@const tool = toolBlocks.get(step.tool.id)}
              {#if tool !== undefined}
                {#snippet coreTool()}
                  <ToolCallCard
                    block={tool}
                    {visible}
                    {onOpenPath}
                    {resolvePaths}
                    onBackground={onBackground !== undefined ? () => onBackground?.(tool.id) : undefined}
                    onStop={onStopTask !== undefined ? () => onStopTask?.(tool.id) : undefined}
                    subagent={tool.tool === "agent" ? subagents?.get(tool.id) : undefined}
                    {modelName}
                    onOpenSubagent={openSubagentOf(tool)}
                  />
                {/snippet}
                {#if mods && tool.nativeName && tool.nativeInput !== undefined}
                  <ModSite
                    {mods}
                    component="ToolUse"
                    instanceId={tool.id}
                    active={visible && $pageVisible}
                    props={{
                      tool_use_id: tool.id,
                      tool: tool.nativeName,
                      input: tool.nativeInput,
                      isRunning: isLive(tool),
                      isErrored: tool.status === "failed",
                      isInterrupted: false,
                      ...(tool.nativeOutput !== undefined ? { output: tool.nativeOutput } : {}),
                    }}
                  >
                    {#snippet children(_draw)}{@render coreTool()}{/snippet}
                  </ModSite>
                {:else}
                  {@render coreTool()}
                {/if}
              {/if}
            {/if}
          {/each}
        </ActivityRows>
      {/if}
    </div>
  {/if}
</div>

<style>
  .compact-activity {
    margin: 1px 0;
  }
  .drawer {
    overflow: hidden;
  }
  .lone-thought-body {
    color: var(--muted);
    font-size: var(--text-sm);
    line-height: 1.55;
    border-left: 2px solid color-mix(in srgb, var(--edge) 70%, transparent);
    padding: 2px 0 2px 12px;
    margin: 2px 0 8px 2px;
  }
  .lone-thought-body :global(.md) {
    font-size: inherit;
    line-height: inherit;
  }
  .lone-thought-body :global(.md > :first-child) {
    margin-top: 0;
  }
  .lone-thought-body :global(.md > :last-child) {
    margin-bottom: 0;
  }
</style>

