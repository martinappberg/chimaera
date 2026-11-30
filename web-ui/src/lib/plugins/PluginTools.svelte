<script lang="ts">
  /**
   * An installed plugin's Tools section (docs/design/plugin-platform-plan.md §8):
   * each side program it can download, with what is on this host (version,
   * size) and the one action that fits — Install, Update (the plugin now
   * names a newer version), Remove. The daemon downloads from the declared
   * address, checks the sha256, unpacks and runs the setup steps; this only
   * asks and shows the answer. A tool with no build for this computer says
   * so instead of offering Install.
   *
   * A data tool (API 0.6) is a set of packs the plugin only reads: each pack
   * is its own row with its own Install / Update / Remove, grouped under the
   * tool's name when there is more than one. A pack is for every computer,
   * so it never says "No build". Rows are keyed by tool and pack.
   *
   * `compact` (the card's setup panel): only the program tools this host
   * can download or has, one 30 px row each — a tick when installed, the
   * name, its state or progress, Install — and no Remove. `onTools` hears
   * every read, so the panel's step ticks off as the install lands.
   */
  import { onDestroy } from "svelte";
  import {
    fetchTools,
    groupTools,
    installTitle,
    installTool,
    progressWords,
    removeTool,
    sizeWords,
    toolKey,
    type ToolState,
  } from "./platform";

  interface Props {
    plugin: string;
    name: string;
    /** Held, faulted or switched off everywhere: Install waits for it. */
    canInstall: boolean;
    /** The setup panel's one-line rows (program tools only). */
    compact?: boolean;
    /** Every read of the tools route, for whoever counts them. */
    onTools?: (tools: ToolState[]) => void;
  }

  let { plugin, name, canInstall, compact = false, onTools }: Props = $props();

  let tools = $state<ToolState[] | null>(null);
  let error = $state<string | null>(null);
  let working = $state<{ key: string; what: "install" | "remove" } | null>(null);
  let rowError = $state<{ key: string; text: string } | null>(null);
  const groups = $derived(tools === null ? [] : groupTools(tools));
  /** The compact list: program tools this host can download, or has. */
  const programs = $derived(
    (tools ?? []).filter((t) => t.kind === "programs" && (t.download !== null || t.installed !== null)),
  );

  async function load(): Promise<void> {
    try {
      tools = await fetchTools(plugin);
      error = null;
      onTools?.(tools);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  $effect(() => {
    void plugin;
    void load();
  });

  // While one installs, its progress is read every second — while anyone
  // can see it (a hidden page skips the tick; the next visible one catches
  // up, and the install's own answer reloads the row at the end).
  let poll: ReturnType<typeof setInterval> | null = null;
  onDestroy(() => {
    if (poll !== null) clearInterval(poll);
  });

  async function run(t: ToolState, what: "install" | "remove"): Promise<void> {
    const key = toolKey(t);
    working = { key, what };
    rowError = null;
    if (what === "install") {
      poll = setInterval(() => {
        if (document.visibilityState === "visible") void load();
      }, 1000);
    }
    try {
      if (what === "install") await installTool(plugin, t.tool, t.pack);
      else await removeTool(plugin, t.tool, t.pack);
    } catch (e) {
      rowError = { key, text: e instanceof Error ? e.message : String(e) };
    } finally {
      if (poll !== null) clearInterval(poll);
      poll = null;
      working = null;
      await load();
    }
  }

  function stateWords(t: ToolState): string {
    if (t.installed === null) return "Not installed";
    const size = t.installed.bytes > 0 ? ` · ${sizeWords(t.installed.bytes)}` : "";
    return `${t.installed.version} installed${size}`;
  }

  /** What Install / Update would fetch: "152 MB from github.com", led by
   *  the newer version when one is installed. A pack whose installed copy
   *  has the same version but other bytes reads as "An update". */
  function availableWords(t: ToolState): string {
    if (t.download === null) return "";
    const from = t.download.size !== null ? `${sizeWords(t.download.size)} from ${t.download.host}` : `from ${t.download.host}`;
    if (t.installed === null) return from;
    const lead = t.installed.version === t.version ? "An update is available" : `${t.version} is available`;
    return `${lead} · ${from}`;
  }

  /** A pack alone in its tool says which set it belongs to. */
  function rowTitle(t: ToolState, grouped: boolean): string {
    if (t.kind !== "data" || grouped || t.toolName === t.name) return t.name;
    return `${t.toolName}: ${t.name}`;
  }
</script>

{#if error !== null}
  <p class="err">{error}</p>
{:else if compact}
  {#each programs as t (toolKey(t))}
    {@const key = toolKey(t)}
    {@const busy = working?.key === key || t.installing}
    {@const done = t.installed !== null}
    <div class="crow">
      <span class="tick" class:done aria-hidden="true">{#if done}<svg viewBox="0 0 16 16" width="10" height="10"
            ><path d="M3.5 8.5l3 3 6-6.5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" /></svg
          >{/if}</span>
      <span class="ctitle">{t.name}</span>
      <span class="cstate"
        >{#if t.installing}{progressWords(t.progress).text}{:else if rowError?.key === key}<span class="err">{rowError.text}</span
          >{:else if done}{t.installed?.version} installed{:else if t.download?.size != null}{sizeWords(t.download.size)}{/if}</span
      >
      {#if !done}
        <button
          class="opt small"
          disabled={busy || !canInstall}
          title={canInstall ? installTitle(t, name) : `${name} has to be able to run here first`}
          onclick={() => void run(t, "install")}>{busy ? "Installing…" : "Install"}</button
        >
      {/if}
    </div>
  {/each}
{:else if tools !== null && tools.length > 0}
  <div class="tools" aria-label="{name}'s tools">
    {#each groups as g (g.key)}
      {#if g.title !== null}
        <div class="group" role="group" aria-label={g.title}>
          <span class="group-title">{g.title}</span>
          {#each g.rows as t (toolKey(t))}{@render row(t, true)}{/each}
        </div>
      {:else}
        {#each g.rows as t (toolKey(t))}{@render row(t, false)}{/each}
      {/if}
    {/each}
  </div>
{/if}

{#snippet row(t: ToolState, grouped: boolean)}
  {@const key = toolKey(t)}
  {@const busy = working?.key === key || t.installing}
  {@const offer = t.download !== null && (t.installed === null || !t.current)}
  <div class="tool">
    <div class="text">
      <span class="title">{rowTitle(t, grouped)}</span>
      <span class="state">{stateWords(t)}</span>
      {#if t.kind === "programs" && t.download === null && t.installed === null}
        <span class="state">No build for this computer</span>
      {:else if offer}
        <span class="state">{availableWords(t)}</span>
      {/if}
      {#if t.installing}
        {@const p = progressWords(t.progress)}
        <span class="state">{p.text}</span>
        <span class="bar" class:indeterminate={p.fraction === null}
          ><span style:width={p.fraction === null ? undefined : `${Math.round(p.fraction * 100)}%`}></span></span
        >
      {/if}
      {#if rowError?.key === key}<span class="err">{rowError.text}</span>{/if}
    </div>
    <div class="actions">
      {#if offer}
        <button
          class="opt small"
          class:primary={t.installed === null}
          disabled={busy || !canInstall}
          title={canInstall ? installTitle(t, name) : `${name} has to be able to run here first`}
          onclick={() => void run(t, "install")}
        >
          {#if busy && working?.what !== "remove" && t.progress?.stage !== "removing"}
            {t.installed === null ? "Installing…" : "Updating…"}
          {:else}
            {t.installed === null ? "Install" : "Update"}
          {/if}
        </button>
      {/if}
      {#if t.installed !== null}
        <button
          class="opt small quiet"
          disabled={busy}
          title={t.kind === "data"
            ? `Removes ${t.name} from ${name}'s own folder`
            : `Removes every version of ${t.name} that ${name} downloaded`}
          onclick={() => void run(t, "remove")}
        >
          {working?.key === key && working.what === "remove" ? "Removing…" : "Remove"}
        </button>
      {/if}
    </div>
  </div>
{/snippet}

<style>
  .tools {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .group-title {
    font-size: var(--text-xs);
    font-weight: 600;
    color: var(--muted);
  }
  .tool {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 10px;
    border: 1px solid var(--edge);
    border-radius: 8px;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
    /* A long pack or host name wraps instead of pushing the buttons off a
       narrow card. */
    overflow-wrap: anywhere;
  }
  .title {
    font-size: var(--text-sm);
    font-weight: 600;
  }
  .state {
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .actions {
    flex: none;
    display: flex;
    gap: 6px;
  }
  .bar {
    display: block;
    height: 3px;
    margin-top: 3px;
    border-radius: 2px;
    background: color-mix(in srgb, var(--accent) 15%, transparent);
    overflow: hidden;
    max-width: 260px;
  }
  .bar > span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.4s ease;
  }
  .bar.indeterminate > span {
    width: 30%;
    animation: tool-slide 1.4s ease-in-out infinite;
  }
  @keyframes tool-slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .bar.indeterminate > span {
      animation: none;
    }
  }
  /* The setup panel's rows: one line, one height, whatever they hold. */
  .crow {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 30px;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .tick {
    flex: none;
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 1px solid var(--edge);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .tick.done {
    border-color: transparent;
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    color: var(--accent-text);
  }
  .ctitle {
    flex: none;
  }
  .cstate {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--text-xs);
    color: var(--muted);
  }
  .crow .opt {
    flex: none;
  }
  .err {
    color: var(--err);
    font-size: var(--text-xs);
    margin: 0;
  }
</style>
