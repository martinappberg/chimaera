<script lang="ts">
  import Chevron from "../shared/Chevron.svelte";
  import SessionGlyph from "../shared/SessionGlyph.svelte";
  import Switch from "../shared/Switch.svelte";
  import { contextMenu, type ContextMenuEntry } from "../shared/contextMenu.svelte";
  import { agentCatalog, listAgents } from "../workspace/launcher";
  import { carryThreadModel, threadAgents, threadModelLabel, type ThreadChoice } from "./threadOptions";

  /**
   * The options a new thread starts with, as labelled rows (label left,
   * value and a chevron right): where it goes (a suggestion card only: a
   * thread under this chat or a session of its own), Agent, Model, Worktree,
   * Context (the "New thread" card only). One component for an
   * agent's suggestion card (its Options popover) and the composer's "New
   * thread" popover, so the two never drift. Agent and Model open the shared
   * menu with the current pick checked; Worktree is a switch (off: the
   * thread works in this conversation's folder).
   */
  interface Props {
    choice: ThreadChoice;
    /** This chat's own agent: what "Same as this chat" means. */
    chatAgent: string;
    onChange: (next: ThreadChoice) => void;
  }
  let { choice, chatAgent, onChange }: Props = $props();

  void listAgents().catch(() => {});
  const agents = $derived(threadAgents($agentCatalog));
  const current = $derived(agents.find((a) => a.id === choice.agent));
  const agentLabel = $derived(current?.name ?? choice.agent);
  const modelLabel = $derived(threadModelLabel(choice.model, current, chatAgent));

  function below(e: MouseEvent): { x: number; y: number } {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    return { x: r.right, y: r.bottom + 4 };
  }

  function openAgents(e: MouseEvent): void {
    const at = below(e);
    const list = agents.length > 0 ? agents : [{ id: choice.agent, name: agentLabel, models: [] }];
    contextMenu.openAtPoint(
      at.x,
      at.y,
      list.map((a) => ({
        label: a.name,
        checked: a.id === choice.agent,
        onSelect: () => {
          if (a.id === choice.agent) return;
          onChange({ ...choice, agent: a.id, model: carryThreadModel(choice.model, a) });
        },
      })),
      { alignRight: true },
    );
  }

  function openPlace(e: MouseEvent): void {
    const at = below(e);
    contextMenu.openAtPoint(
      at.x,
      at.y,
      [
        { label: "Thread", detail: "under this conversation", checked: choice.own !== true, onSelect: () => onChange({ ...choice, own: false }) },
        { label: "Session", detail: "on its own, beside it", checked: choice.own === true, onSelect: () => onChange({ ...choice, own: true }) },
      ],
      { alignRight: true },
    );
  }

  function openModels(e: MouseEvent): void {
    const at = below(e);
    const none = threadModelLabel(null, current, chatAgent);
    const entries: ContextMenuEntry[] = [
      { label: none, checked: choice.model === null, onSelect: () => onChange({ ...choice, model: null }) },
    ];
    const models = current?.models ?? [];
    if (models.length > 0) entries.push("separator");
    for (const m of models) {
      entries.push({ label: m.label, checked: m.id === choice.model, onSelect: () => onChange({ ...choice, model: m.id }) });
    }
    contextMenu.openAtPoint(at.x, at.y, entries, { alignRight: true });
  }
</script>

<div class="thread-options">
  {#if choice.own !== undefined}
    <div class="row">
      <span class="label">Start as</span>
      <button
        type="button"
        class="value"
        aria-haspopup="menu"
        aria-label="Start as: {choice.own ? 'Session' : 'Thread'}"
        onclick={openPlace}
      >
        <span class="text">{choice.own ? "Session" : "Thread"}</span>
        <Chevron open size={9} />
      </button>
    </div>
  {/if}
  <div class="row">
    <span class="label">Agent</span>
    <button type="button" class="value" aria-haspopup="menu" aria-label="Agent: {agentLabel}" onclick={openAgents}>
      <SessionGlyph kind="agent" agentKind={choice.agent} size={13} />
      <span class="text">{agentLabel}</span>
      <Chevron open size={9} />
    </button>
  </div>
  <div class="row">
    <span class="label">Model</span>
    <button type="button" class="value" aria-haspopup="menu" aria-label="Model: {modelLabel}" onclick={openModels}>
      <span class="text">{modelLabel}</span>
      <Chevron open size={9} />
    </button>
  </div>
  <div class="row">
    <span
      class="label"
      title={choice.own === true ? "Off: it works in the workspace folder" : "Off: the thread works in this conversation's folder"}
      >Worktree</span
    >
    <span class="switch">
      <Switch
        on={choice.worktree}
        label="Give it a worktree of its own"
        onToggle={(on) => onChange({ ...choice, worktree: on })}
      />
    </span>
  </div>
  {#if choice.context !== undefined && choice.own !== true}
    <div class="row">
      <span class="label" title="On: the thread starts with where this conversation stands. Off: it starts clean"
        >Context</span
      >
      <span class="switch">
        <Switch
          on={choice.context}
          label="Start with where this conversation stands"
          onToggle={(on) => onChange({ ...choice, context: on })}
        />
      </span>
    </div>
  {/if}
</div>

<style>
  .thread-options {
    display: flex;
    flex-direction: column;
    min-width: 0;
    font-size: var(--text-sm);
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 30px;
    padding: 0 2px 0 4px;
  }
  .row + .row {
    border-top: 1px solid color-mix(in srgb, var(--edge) 60%, transparent);
  }
  .label {
    flex: none;
    color: var(--muted);
  }
  .value {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    max-width: 70%;
    padding: 3px 6px;
    border: none;
    border-radius: 5px;
    background: none;
    color: var(--fg);
    font: inherit;
    cursor: pointer;
    transition: background-color 0.12s ease;
  }
  .value:hover {
    background: var(--row-hover);
  }
  .value:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 0;
  }
  .text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .switch {
    display: inline-flex;
    padding-right: 4px;
  }
</style>
