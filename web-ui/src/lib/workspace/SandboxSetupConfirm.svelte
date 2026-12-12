<script lang="ts">
  /**
   * Asks before running an agent's own sandbox setup (Codex's, today), and
   * starts it. Says what the agent will change on this machine and that
   * Windows asks for administrator permission, because the setup creates
   * accounts and firewall rules machine-wide. Settings → Agents and a Codex
   * chat's notice both open it; the setup runs in the daemon, so closing
   * this never stops it.
   */
  import ConfirmDialog from "../shared/ConfirmDialog.svelte";
  import { startSandboxSetup, type AgentSandbox } from "./agentSandbox";

  interface Props {
    row: AgentSandbox;
    /** The agent's product name, from the catalog. */
    name: string;
    onClose(): void;
  }

  let { row, name, onClose }: Props = $props();

  let error = $state<string | null>(null);
  let starting = $state(false);

  // Codex's administrator setup, as Codex's own log records it (PROTOCOL.md
  // Pass 82). Only Codex has a setup the app runs.
  const detail = $derived(
    row.id === "codex"
      ? [
          "Creates two local Windows accounts, CodexSandboxOffline and CodexSandboxOnline, that commands run as.",
          "Adds firewall rules that keep the offline account off the network.",
          "Lets those accounts read your user folder, and write only to the workspace a command runs in.",
          "",
          "Codex keeps its choice in ~/.codex/config.toml ([windows] sandbox = \"elevated\"), so codex in a terminal uses it too.",
          "To remove it later: codex sandbox uninstall, as administrator.",
        ].join("\n")
      : null,
  );

  async function confirm(): Promise<void> {
    if (starting) return;
    starting = true;
    error = null;
    try {
      await startSandboxSetup(row.id);
      onClose();
    } catch (e) {
      error = e instanceof Error ? e.message : "Couldn't start the setup";
    } finally {
      starting = false;
    }
  }
</script>

<ConfirmDialog
  title={`Set up ${name}'s sandbox`}
  body={row.setup?.admin
    ? `${name} runs its own setup. Windows will ask for administrator permission on this computer; the setup waits until it's answered.`
    : `${name} runs its own setup.`}
  {detail}
  confirmLabel={starting ? "Starting…" : "Set up"}
  {error}
  enterConfirms
  onConfirm={() => void confirm()}
  onCancel={onClose}
/>
