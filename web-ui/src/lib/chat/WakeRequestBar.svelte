<script lang="ts">
  /**
   * Another agent's message waiting for the user's OK to wake this idle
   * agent (agent communication's wake request), pinned above the composer
   * of the agent it would wake — where the user is looking — as well as in
   * the dashboard's Needs you. **Wake** delivers every waiting message as
   * one turn, billed to the user; **Leave** keeps them in the inbox (the
   * agent reads them when it next works, or with the user's next prompt).
   * The chevron beside Wake offers the same wake "from now on": Always
   * (`WAKE_ALWAYS`), which also lets other waiting agents go.
   * A refused answer stays as the bar with the daemon's words until
   * dismissed. The message is an agent's words: plain text, one line.
   *
   * A thread's report waiting for this agent (`isReport`) is the same bar
   * without the attention tint: nothing is asked, it stays in the agent's
   * inbox (a Claude chat reads it with the next prompt), and Wake reads
   * everything waiting now.
   */
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import WakeSplitButton from "../workspace/WakeSplitButton.svelte";
  import { dismissWakeFailure, isReport, wake, wakeFromNowOn, type WakeRequest } from "../workspace/comms.svelte";

  interface Props {
    request: WakeRequest | null;
    /** A refused answer for this agent (the request itself is gone). */
    failure: { request: WakeRequest; message: string } | null;
    /** False while the retained owner is hidden (no entrance motion). */
    visible?: boolean;
  }

  let { request, failure, visible = true }: Props = $props();

  let busy = $state<"wake" | "leave" | null>(null);

  const oneLine = $derived((request?.text ?? "").replace(/\s+/g, " ").trim());
  const report = $derived(request !== null && isReport(request));

  async function answer(yes: boolean, always = false, wid = request?.id): Promise<void> {
    if (wid === undefined || busy !== null) return;
    busy = yes ? "wake" : "leave";
    try {
      if (always) await wakeFromNowOn(wid);
      else await wake(wid, yes);
    } catch {
      // The store keeps the refusal; `failure` shows it.
    } finally {
      busy = null;
    }
  }
</script>

{#if failure !== null && request === null}
  <div class="pinned-card wake-card" class:visible role="alert">
    <span class="text err">couldn't wake — {failure.message}</span>
    <span class="actions">
      <button class="opt quiet" onclick={() => dismissWakeFailure(failure.request.id)}>Dismiss</button>
    </span>
  </div>
{:else if request !== null}
  <div
    class="pinned-card wake-card"
    class:report
    class:visible
    role="group"
    aria-label="{report ? 'report' : 'message'} from {request.from_name} waiting"
  >
    <span class="from">
      {#if request.from_agent !== null}<SessionGlyph kind="agent" agentKind={request.from_agent} size={11} />{/if}
      <span class="name">{request.from_name}</span>
    </span>
    {#if report}<span class="lead">finished</span>{/if}
    <span class="text" title={request.text}>{oneLine}</span>
    <span class="actions">
      <button
        class="opt quiet"
        disabled={busy !== null}
        title={report ? "hide this — the report stays in its inbox" : "keep it in the inbox — it reads it when it next works"}
        onclick={() => void answer(false)}>{busy === "leave" ? "Leaving…" : "Leave"}</button
      >
      <WakeSplitButton
        {request}
        label={busy === "wake" ? "Waking…" : "Wake"}
        title={report ? "read it now — a turn billed to your account" : "deliver it now — a turn billed to your account"}
        disabled={busy !== null}
        alignRight
        onWake={() => void answer(true)}
        onPick={(wid) => void answer(true, true, wid)}
      />
    </span>
  </div>
{/if}

<style>
  /* Chrome (edge, radius, tint, entrance) is the shared .pinned-card recipe
     in app.css, tinted toward attention: something waits on the user. */
  .wake-card {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 6px 8px 6px 12px;
    font-size: var(--text-sm);
  }
  /* A waiting report asks nothing: it keeps the plain pinned card. */
  .wake-card:not(.report) {
    --pinned-card-bg: color-mix(in srgb, var(--warn) 5%, var(--bg));
    border-color: color-mix(in srgb, var(--warn) 28%, var(--edge));
  }
  .lead {
    flex: none;
    color: var(--muted);
  }
  .from {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 40%;
    min-width: 0;
    color: var(--fg);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .text {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--muted);
  }
  .text.err {
    color: var(--err);
  }
  .actions {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
</style>
