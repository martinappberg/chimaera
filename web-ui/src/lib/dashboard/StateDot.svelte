<script lang="ts">
  /**
   * A session's state dot in the rail's vocabulary (`dotState`): accent only
   * for an active turn, warn for needs-you, a hollow ring for finished,
   * muted for idle or unknown — never a made-up green. Drawn with the
   * shared `Dot`.
   */
  import Dot from "../shared/ui/Dot.svelte";
  import type { DotState } from "../shared/ui/tone";
  import { dotState, dotTitle, type Session } from "../workspace/sessions";

  interface Props {
    session: Session;
  }

  let { session }: Props = $props();

  const RAIL: Record<string, DotState> = {
    alive: "on",
    attn: "warn",
    err: "bad",
    rate: "rate",
    done: "off",
    starting: "off",
    idle: "idle",
  };
</script>

<Dot state={RAIL[dotState(session)] ?? "dim"} size={7} title={dotTitle(session)} />
