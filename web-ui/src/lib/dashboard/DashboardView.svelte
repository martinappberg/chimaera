<script lang="ts">
  /**
   * The workspace dashboard (docs/design/dashboard-redesign-plan.md): one
   * page gathered from what the workspace already records — Open, Running,
   * To do, Recent, Outputs — each section absent when it has nothing, so
   * nothing here can drift from the surface it came from. It routes into
   * live sessions, files and the Timeline/Knowledge views, and never starts
   * work: the only turns it causes are the user's own Allow/Deny/Wake.
   *
   * Renders from the /ws/events roster and the client stores; the one
   * thing it holds is a BOUNDED set of warm chat stores for the sessions
   * blocked on a permission (answered in place). The Mastermind (retired,
   * `mastermind.enabled`) lives in the window's own panel; the roster never
   * lists it.
   */
  import { onMount, untrack } from "svelte";
  import BrandMark from "../shared/BrandMark.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import { setMastermindPanelOpen } from "./mastermindPanelState.svelte";
  import OpenSection from "./OpenSection.svelte";
  import RunningSection from "./RunningSection.svelte";
  import TodoSection from "./TodoSection.svelte";
  import RecentSection from "./RecentSection.svelte";
  import OutputsSection from "./OutputsSection.svelte";
  import PluginPanels from "./PluginPanels.svelte";
  import { acquireChat, releaseChat } from "../chat/chatPool";
  import type { ChatStore } from "../chat/store.svelte";
  import type { ChatTransport } from "../chat/chatPool";
  import { gitStatus } from "../workspace/git";
  import { computeStatus, formatSlurmDuration, parseSlurmTimeLeft } from "../workspace/compute";
  import { keyHint } from "../shared/keybindings";
  import { pageVisible } from "../shared/visibility";
  import { relativeAge } from "../workspace/launcher";
  import { agentKind, needsAttention, type Session, isMastermind } from "../workspace/sessions";
  import type { LayoutCtrl } from "../layout/dnd";
  import type { DashCtx } from "./dash";
  import { getSetting } from "../settings/store.svelte";
  import { lastSeen, markSeen, timelineStore, type SeenMark } from "../workspace/timeline.svelte";

  interface Props {
    dash: DashCtx;
    sessions: Map<string, Session>;
    names: Map<string, string>;
    wsId: string | null;
    wsRoot: string | null;
    paneId: string;
    ctrl: LayoutCtrl;
    /** False while this retained dashboard tab is behind another pane tab. */
    visible?: boolean;
  }

  let { dash, sessions, names, wsId, wsRoot, paneId, ctrl, visible = true }: Props = $props();

  // --- the roster --------------------------------------------------------------

  // The Mastermind never joins the roster it observes — the same filter
  // App's wsSessions applies for the rail.
  const wsSessions = $derived(
    [...sessions.values()].filter((s) => s.workspace_id === wsId && !isMastermind(s)),
  );
  const agents = $derived(wsSessions.filter((s) => s.kind === "agent"));

  /** Live asks, blocking rows of Open; stable order (created). */
  const lane = $derived(
    agents.filter((s) => s.alive && needsAttention(s)).toSorted((a, b) => a.created_at - b.created_at),
  );
  /** A wake card's vendor marks come from the roster (null = not known). */
  const agentOf = (sid: string): string | null => {
    const s = sessions.get(sid);
    return s !== undefined && s.kind === "agent" ? agentKind(s) : null;
  };

  const nothingRunning = $derived(wsSessions.length === 0);

  // --- the Mastermind (retired unless switched on) --------------------------------
  //
  // A bound Mastermind counts as "something running" only while it is
  // enabled: then the page shows (with one honest line) instead of the
  // blank state.
  const mastermindOn = $derived(getSetting("mastermind.enabled") === true);
  const blank = $derived(nothingRunning && !(mastermindOn && dash.mastermind !== null));

  // --- bounded warm chat stores (inline permission answering) -----------------
  //
  // Only the Open section's blocking chats are acquired: their permission
  // cards answer over the live socket. The pool refcounts holds (LRU never
  // evicts a held entry), so the cap bounds how many sockets the dashboard
  // adds, not correctness; a lane past the cap still renders from wire state.
  const RICH_LANE_MAX = 8;
  const richIds = $derived.by(() => {
    const out: string[] = [];
    for (const s of lane) {
      if (out.length >= RICH_LANE_MAX) break;
      if (s.ui === "chat") out.push(s.id);
    }
    return out;
  });

  let rich = $state(new Map<string, { store: ChatStore; socket: ChatTransport }>());
  $effect(() => {
    const want = richIds;
    untrack(() => {
      let changed = false;
      const next = new Map(rich);
      for (const id of want) {
        if (!next.has(id)) {
          next.set(id, acquireChat(id));
          changed = true;
        }
      }
      for (const id of [...next.keys()]) {
        if (!want.includes(id)) {
          next.delete(id);
          releaseChat(id);
          changed = true;
        }
      }
      if (changed) rich = next;
    });
  });
  onMount(() => () => {
    for (const id of rich.keys()) releaseChat(id);
  });

  function decide(
    sessionId: string,
    requestId: string,
    optionId: string,
    destination?: string,
    feedback?: string,
  ): void {
    const entry = rich.get(sessionId);
    if (entry === undefined) return;
    const sent = entry.socket.send({
      type: "permission",
      request_id: requestId,
      option_id: optionId,
      ...(destination !== undefined ? { destination } : {}),
      ...(feedback !== undefined ? { feedback } : {}),
    });
    // Never lose a decision to a closed socket: the card stays answerable.
    if (!sent) entry.store.notice("not connected — decision not sent, try again", "error");
  }

  // --- the compute chip -----------------------------------------------------------
  //
  // A scheduler is workspace context: one chip in the header, absent when
  // no scheduler exists.

  /** Local countdown baseline — ticks at 1 Hz ONLY inside an allocation
   *  (time_left moves per 60s fetch; the chip ticks against the snapshot's
   *  client receipt time) and only while this pane is shown AND the
   *  document is visible (the compound gate — catch-up on return). */
  let computeNow = $state(Date.now());
  $effect(() => {
    const snap = $computeStatus;
    if (snap === null || snap.self === null || !visible || !$pageVisible) return;
    computeNow = Date.now();
    const timer = setInterval(() => (computeNow = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  /** The chip's text + tooltip; null = no scheduler (nothing renders). */
  const computeChip = $derived.by(() => {
    const snap = $computeStatus;
    if (snap === null || (snap.scheduler !== "slurm" && snap.self === null)) return null;
    if (snap.self !== null) {
      const title = `slurm job ${snap.self.job_id} on ${snap.self.node} — expires at walltime`;
      const baseline = parseSlurmTimeLeft(snap.self.time_left);
      if (baseline === null) {
        // Slurm's non-durations: a dash for the transitional placeholders,
        // the raw vocabulary otherwise (UNLIMITED is never relabeled).
        const raw =
          snap.self.time_left === "INVALID" || snap.self.time_left === "NOT_SET"
            ? "—"
            : snap.self.time_left;
        return { text: `slurm · ${raw}`, title };
      }
      const remaining = Math.max(0, baseline - Math.floor((computeNow - snap.received_at_ms) / 1000));
      return {
        text: remaining === 0 ? "slurm · expiring…" : `slurm · ${formatSlurmDuration(remaining)} left`,
        title,
      };
    }
    const running = snap.jobs.filter((j) => j.state === "RUNNING").length;
    const pending = snap.jobs.filter((j) => j.state === "PENDING").length;
    return { text: `slurm · ${running} running · ${pending} pending`, title: "your slurm queue" };
  });

  // --- the viewer's last look -----------------------------------------------------
  //
  // Per viewer, like unread: the baseline is the seq this browser had
  // looked up to when the dashboard was LAST shown, captured once each time
  // it becomes visible (pane tab + document), and held while it stays
  // visible so the "new" dots don't vanish under the reader. While visible
  // and focused the stored mark tracks the head, so the next return marks
  // only newer rows. A stored seq above the daemon's head resets.

  let windowFocused = $state(typeof document === "undefined" || document.hasFocus());
  $effect(() => {
    const on = () => (windowFocused = document.hasFocus());
    window.addEventListener("focus", on);
    window.addEventListener("blur", on);
    return () => {
      window.removeEventListener("focus", on);
      window.removeEventListener("blur", on);
    };
  });

  let baseline = $state<SeenMark | null>(null);
  /** The workspace the current baseline was captured for (null = none yet). */
  let baselineFor: string | null = null;
  $effect(() => {
    const shown = visible && $pageVisible;
    const ws = wsId;
    const head = timelineStore.head;
    const settled = timelineStore.available !== null;
    const reading = shown && windowFocused;
    if (!shown || ws === null) {
      baselineFor = null;
      return;
    }
    if (!settled) return;
    untrack(() => {
      if (baselineFor !== ws) {
        baseline = lastSeen(ws, head) ?? { seq: 0, ts: 0 };
        baselineFor = ws;
      }
      if (reading && head > 0) markSeen(ws, head);
    });
  });

  /** Minute clock for the ages — ticks only while someone can see it. */
  let now = $state(Date.now());
  $effect(() => {
    if (!visible || !$pageVisible) return;
    now = Date.now();
    const t = setInterval(() => (now = Date.now()), 60_000);
    return () => clearInterval(t);
  });

  const dirtyCount = $derived($gitStatus?.entries.length ?? 0);

  function openFile(abs: string): void {
    ctrl.openFileFrom(paneId, abs, false);
  }
</script>

<div class="dashboard">
  {#if !dash.ready}
    <div class="skeleton"><span>connecting…</span></div>
  {:else if blank}
    <!-- Nothing running: no dashboard chrome, just the ways to start. -->
    <div class="blank">
      <BrandMark size={26} draw title="chimaera" />
      <h2>{dash.wsName}</h2>
      <p>Nothing running here yet.</p>
      <div class="blank-actions">
        <button class="cta" onclick={dash.onNewAgent}>+ new agent</button>
        <button class="cta quiet" onclick={dash.onNewTerminal}>+ terminal</button>
        {#if mastermindOn}
          <button
            class="cta quiet"
            title="one agent that watches the whole workspace and delegates work"
            onclick={() => setMastermindPanelOpen(true)}>+ mastermind</button
          >
        {/if}
      </div>
      {#if dash.recents.length > 0}
        <div class="blank-recents">
          <div class="sec-title">pick up where you left off</div>
          {#each dash.recents.slice(0, 5) as r, i (`${i}:${r.resume ?? `${r.kind}:${r.title}`}`)}
            <button class="rrow" onclick={() => dash.onOpenRecent(r)}>
              <SessionGlyph kind="agent" agentKind={r.kind} size={11} />
              <span class="rtitle">{r.title}</span>
              <span class="rage">{relativeAge(r.lastActive)}</span>
            </button>
          {/each}
        </div>
      {/if}
      <p class="hint"><kbd>{keyHint("quickOpen")}</kbd> to open a file</p>
    </div>
  {:else}
    <div class="inner">
      <!-- The header: name · the branch chip (ahead/behind + uncommitted,
           opening source control) · the compute chip. -->
      <header class="strip">
        <span class="wsname">{dash.wsName}</span>
        {#if $gitStatus !== null}
          <button
            class="branch"
            title="{$gitStatus.branch ?? 'detached'} · {dirtyCount === 0
              ? 'clean'
              : `${dirtyCount} uncommitted change${dirtyCount === 1 ? '' : 's'}`} — open source control"
            onclick={dash.onOpenGit}
          >
            {$gitStatus.branch ?? ($gitStatus.detached ? "detached" : "—")}
            {#if $gitStatus.ahead > 0}<span class="gnum">↑{$gitStatus.ahead}</span>{/if}
            {#if $gitStatus.behind > 0}<span class="gnum">↓{$gitStatus.behind}</span>{/if}
            {#if dirtyCount > 0}<span class="gnum dirty" aria-label="{dirtyCount} uncommitted changes">●{dirtyCount}</span>{/if}
          </button>
        {/if}
        {#if computeChip !== null}
          <span class="compute" title={computeChip.title}>{computeChip.text}</span>
        {/if}
      </header>

      {#if nothingRunning}
        <!-- Only a Mastermind is here (enabled and bound): say so, keep the
             ways to start. -->
        <div class="noworkers">
          <p>No workers running yet.</p>
          <div class="blank-actions">
            <button class="cta" onclick={dash.onNewAgent}>+ new agent</button>
            <button class="cta quiet" onclick={dash.onNewTerminal}>+ terminal</button>
          </div>
        </div>
      {/if}

      <div class="cols">
        <div class="left">
          <OpenSection
            {dash}
            {sessions}
            {names}
            {wsId}
            {lane}
            storeOf={(id) => rich.get(id)?.store ?? null}
            {decide}
            {agentOf}
          />
          <RunningSection {sessions} {names} {wsId} {visible} onOpenSession={dash.onOpenSession} />
          <TodoSection onOpenKnowledge={dash.onOpenKnowledge} />
          <RecentSection
            {sessions}
            {names}
            {baseline}
            {now}
            onOpenSession={dash.onOpenSession}
            onOpenTimeline={dash.onOpenTimeline}
          />
        </div>
        <OutputsSection {wsId} {wsRoot} {names} {baseline} {now} onOpenFile={openFile} />
      </div>

      <!-- Active plugins' panels (`slot = "panel"`), after core's own. -->
      <PluginPanels {wsId} {wsRoot} />
    </div>
  {/if}
</div>

<style>
  .dashboard {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    background: var(--bg);
    container-type: inline-size;
  }

  .skeleton {
    display: flex;
    align-items: center;
    justify-content: center;
    height: 100%;
    color: var(--muted);
    font-size: var(--text-sm);
  }

  /* --- blank state ----------------------------------------------------------- */
  .blank {
    min-height: 100%;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 12px;
    padding: 32px 24px;
    color: var(--muted);
  }
  .blank h2 {
    margin: 0;
    font-size: var(--text-lg);
    font-weight: 600;
    color: var(--fg);
    letter-spacing: 0.01em;
  }
  .blank p {
    margin: 0;
    font-size: var(--text-md);
  }
  .blank-actions {
    display: flex;
    gap: 8px;
    margin-top: 4px;
  }
  .cta {
    appearance: none;
    border: 1px solid var(--edge);
    background: var(--overlay-bg);
    color: var(--fg);
    font: inherit;
    font-size: var(--text-md);
    padding: 6px 14px;
    border-radius: 6px;
    cursor: pointer;
    transition: border-color 0.12s ease;
  }
  .cta:hover {
    border-color: var(--accent);
  }
  .cta.quiet {
    color: var(--muted);
  }
  .cta.quiet:hover {
    color: var(--fg);
  }
  .blank-recents {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-top: 14px;
    min-width: min(340px, 90%);
  }
  .sec-title {
    font-size: var(--text-xs);
    color: var(--muted);
    letter-spacing: 0.04em;
    text-transform: lowercase;
    padding: 4px 2px 2px;
  }
  .hint {
    margin-top: 10px;
    font-size: var(--text-sm);
    opacity: 0.8;
  }
  kbd {
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    border: 1px solid var(--edge);
    border-radius: 3px;
    padding: 0 3px;
  }
  .rrow {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 3px 6px;
    border: none;
    background: none;
    font: inherit;
    color: var(--fg);
    text-align: left;
    border-radius: 5px;
    cursor: pointer;
  }
  .rrow:hover {
    background: var(--row-hover);
  }
  .rtitle {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-sm);
  }
  .rage {
    flex: none;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    opacity: 0.8;
  }

  /* --- the page ---------------------------------------------------------------- */
  .inner {
    max-width: 1120px;
    margin: 0 auto;
    padding: 22px 28px 32px;
    display: flex;
    flex-direction: column;
    gap: 22px;
    min-width: 0;
  }
  @container (max-width: 520px) {
    .inner {
      padding: 18px 16px 24px;
    }
  }

  .strip {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
    flex-wrap: wrap;
  }
  .wsname {
    font-size: var(--text-lg);
    font-weight: 600;
  }
  /* The branch chip is git's whole presence here. */
  .branch {
    appearance: none;
    background: none;
    cursor: pointer;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--git-modified);
    border: 1px solid color-mix(in srgb, var(--git-modified) 35%, transparent);
    border-radius: 999px;
    padding: 1px 8px;
    max-width: 260px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    display: inline-flex;
    align-items: baseline;
    gap: 6px;
    transition: border-color 0.12s ease;
  }
  .branch:hover {
    border-color: var(--git-modified);
  }
  .gnum {
    color: var(--muted);
  }
  .gnum.dirty {
    font-size: 10px;
  }
  .compute {
    margin-left: auto;
    flex: none;
    font-family: var(--mono);
    font-size: var(--text-xs);
    color: var(--muted);
    border: 1px solid color-mix(in srgb, var(--accent) 30%, var(--edge));
    border-radius: 999px;
    padding: 1px 8px;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }

  .noworkers {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    padding: 16px 16px 18px;
    border: 1px dashed var(--edge);
    border-radius: 8px;
    color: var(--muted);
    font-size: var(--text-md);
  }
  .noworkers p {
    margin: 0;
  }

  /* One column in narrow panes: Open, Running, To do, Recent, Outputs. */
  .cols {
    display: flex;
    flex-direction: column;
    gap: 26px;
    min-width: 0;
  }
  .left {
    display: flex;
    flex-direction: column;
    gap: 26px;
    min-width: 0;
  }
  .left:empty {
    display: none;
  }
  /* Wide: the lists on the left, Outputs filling the right. Without
     Outputs the lists keep a readable measure instead of a 520px strip. */
  @container (min-width: 900px) {
    .cols {
      flex-direction: row;
      align-items: flex-start;
      gap: 28px;
    }
    .left {
      flex: 1 1 460px;
      max-width: 520px;
    }
    .cols:not(:has(> :global(.outputs))) > .left {
      max-width: 720px;
    }
    .cols > :global(.outputs) {
      flex: 999 1 420px;
    }
  }
</style>
