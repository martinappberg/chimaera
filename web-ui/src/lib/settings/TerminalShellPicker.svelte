<script lang="ts">
  /**
   * Settings → Terminal → Shell (`terminal.shell`): Automatic, the shells the
   * daemon found on its host, or a custom path. The list comes from the
   * daemon serving this window (`terminalShells.ts`), so a remote workspace
   * offers its host's shells. A choice applies to terminals opened from now
   * on; a saved path the host no longer has falls back to Automatic, which
   * the hint says.
   */
  import { CUSTOM, getTerminalShells, selectedEntry, type ShellsReport } from "./terminalShells";
  import { isWindowsHost } from "../shared/paths";

  interface Props {
    value: string;
    title: string;
    onChange: (value: string) => void;
  }

  let { value, title, onChange }: Props = $props();

  let report = $state<ShellsReport | null>(null);
  let failed = $state(false);
  /** The custom entry was picked and no path saved yet. */
  let customOpen = $state(false);

  // Read again after each save: whether the saved path resolves is the
  // daemon's answer, not something the window can tell.
  $effect(() => {
    void value;
    let live = true;
    getTerminalShells().then(
      (r) => {
        if (!live) return;
        report = r;
        failed = false;
      },
      () => {
        if (live) failed = true;
      },
    );
    return () => {
      live = false;
    };
  });

  const shells = $derived(report?.shells ?? []);
  const entry = $derived(customOpen ? CUSTOM : selectedEntry(value, shells));
  const chosen = $derived(entry === "" ? report?.automatic : shells.find((s) => s.path === entry));
  const missing = $derived(
    value.trim() !== "" && report?.configured?.value === value && report.configured.shell === null,
  );

  function pick(next: string): void {
    if (next === CUSTOM) {
      customOpen = true;
      return;
    }
    customOpen = false;
    onChange(next);
  }

  function commitCustom(raw: string): void {
    const v = raw.trim();
    if (v === "") return;
    customOpen = false;
    onChange(v);
  }
</script>

<div class="picker">
  <select
    class="select"
    value={entry}
    aria-label={title}
    disabled={report === null && !failed}
    onchange={(e) => pick(e.currentTarget.value)}
  >
    <option value="">
      {report ? `Automatic (${report.automatic.name})` : "Automatic"}
    </option>
    {#each shells as shell (shell.path)}
      <option value={shell.path}>{shell.name}{shell.integrated ? "" : " (no integration)"}</option>
    {/each}
    <option value={CUSTOM}>Custom path…</option>
  </select>
  {#if entry === CUSTOM}
    <input
      class="textbox"
      type="text"
      placeholder={isWindowsHost((report?.automatic.path ?? "").replace(/\\/g, "/")) ? "C:/path/to/shell.exe" : "/path/to/shell"}
      value={customOpen ? "" : value}
      aria-label="{title} path"
      onchange={(e) => commitCustom(e.currentTarget.value)}
    />
  {/if}
  {#if failed}
    <p class="hint warn">Couldn't list this host's shells.</p>
  {:else if missing && report}
    <p class="hint warn">Not found on this host; terminals start {report.automatic.name}.</p>
  {:else if chosen}
    <p class="hint" title={chosen.path}>
      {chosen.path}{chosen.integrated ? "" : " · no command marks"}
    </p>
  {/if}
</div>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 6px;
    max-width: 280px;
  }

  .select {
    font: inherit;
    font-size: var(--text-sm);
    color: var(--fg);
    background: var(--term-bg);
    border: 1px solid var(--edge);
    border-radius: 6px;
    height: 26px;
    box-sizing: border-box;
    padding: 0 6px;
    max-width: 100%;
  }

  .textbox {
    width: 240px;
    max-width: 100%;
    font: inherit;
    font-family: var(--mono);
    font-size: var(--text-sm);
    color: var(--fg);
    background: var(--term-bg);
    border: 1px solid var(--edge);
    border-radius: 6px;
    height: 26px;
    box-sizing: border-box;
    padding: 0 8px;
  }

  .hint {
    margin: 0;
    max-width: 100%;
    font-size: var(--text-xs);
    color: var(--muted);
    text-align: right;
    overflow-wrap: anywhere;
  }

  .hint.warn {
    color: var(--warn);
  }
</style>
