<script lang="ts">
  /**
   * A running background install's quiet **Stop** (`agentInstall.ts`):
   * offered once the daemon's job is known (a daemon without jobs never
   * names one, so nothing is offered), it cancels that job only. Placed
   * beside the row's busy button where adding it moves nothing under the
   * pointer; `reserve` keeps its room in a row that flows left to right,
   * so the row never rewraps when it appears.
   */
  import { stopAgentInstall, stoppingInstalls, type AgentInstallState } from "./agentInstall";

  let { st, reserve = false }: { st: AgentInstallState; reserve?: boolean } = $props();

  const job = $derived(st.state === "busy" ? st.job : null);
  const stopping = $derived(job !== null && $stoppingInstalls.has(job.id));
</script>

{#if job !== null}
  <button
    type="button"
    class="opt-link quiet stop"
    disabled={stopping}
    aria-label="Stop this {job.agent} install"
    title="Stop it: what the agent already changed may stay"
    onclick={() => void stopAgentInstall(st)}>Stop</button
  >
{:else if reserve}
  <span class="opt-link stop placeholder" aria-hidden="true">Stop</span>
{/if}

<style>
  .stop {
    flex: none;
    line-height: 1.2;
  }
  .placeholder {
    visibility: hidden;
  }
</style>
