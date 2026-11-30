<script lang="ts">
  /**
   * A session's state dot in the rail's vocabulary (`dotState`): accent only
   * for an active turn, warn for needs-you, a hollow ring for finished,
   * muted for idle or unknown — never a made-up green.
   */
  import { dotState, dotTitle, type Session } from "../workspace/sessions";

  interface Props {
    session: Session;
  }

  let { session }: Props = $props();
</script>

<span class="dot {dotState(session)}" title={dotTitle(session)}></span>

<style>
  .dot {
    flex: none;
    display: inline-block;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--muted);
    opacity: 0.4;
  }
  .dot.alive {
    background: var(--accent);
    opacity: 1;
  }
  .dot.attn {
    background: var(--warn);
    opacity: 1;
  }
  .dot.err {
    background: var(--err);
    opacity: 1;
  }
  .dot.rate {
    background: var(--rate);
    opacity: 1;
  }
  .dot.done,
  .dot.starting {
    background: transparent;
    border: 1.5px solid var(--muted);
    opacity: 0.9;
  }
  .dot.idle {
    opacity: 0.55;
  }
</style>
