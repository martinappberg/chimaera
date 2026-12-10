<script lang="ts">
  /**
   * To do: the knowledge provider's open to-dos, read as written — only
   * while a provider is active here and has some. The label is the
   * provider's own word for to-dos and its source; the status is a badge
   * in the agent's words, toned only by the provider's status words. Three
   * rows, then "N more" opening Knowledge. Core names no plugin.
   */
  import Badge from "../shared/ui/Badge.svelte";
  import Chevron from "../shared/Chevron.svelte";
  import { inlineMarkdown } from "../shared/inlineMarkdown";
  import { focusKnowledgeEntry } from "../workspace/knowledge";
  import { knowledgeLookup } from "../knowledge/store";
  import { qualifiedId } from "../knowledge/entries";
  import { providerLabels } from "../knowledge/overview";
  import { knowledgePlugin, knowledgeProviderActive } from "../plugins/store";
  import ListBox from "./ListBox.svelte";
  import ListRow from "./ListRow.svelte";
  import SectionLabel from "../shared/ui/SectionLabel.svelte";
  import { todoRows, todoStatus, todoTone } from "./todo";

  interface Props {
    onOpenKnowledge: () => void;
  }

  let { onOpenKnowledge }: Props = $props();

  const lookup = $derived($knowledgeProviderActive ? $knowledgeLookup : null);
  const labels = $derived(lookup !== null ? providerLabels(lookup.k) : null);
  const todos = $derived(lookup !== null ? todoRows(lookup.idx) : { rows: [], total: 0 });
  const source = $derived(labels?.source || $knowledgePlugin?.name || "");
  const more = $derived(todos.total - todos.rows.length);

  function open(ekey: string): void {
    focusKnowledgeEntry(ekey);
    onOpenKnowledge();
  }
</script>

{#if lookup !== null && labels !== null && todos.rows.length > 0}
  <section class="todo" aria-labelledby="dash-todo">
    <SectionLabel
      id="dash-todo"
      text={labels.sections.todos ?? "To-dos"}
      sub={source !== "" ? `from ${source}` : null}
      link={{ text: "knowledge", title: "open Knowledge", onclick: onOpenKnowledge }}
    />
    <ListBox>
      {#each todos.rows as e (e.ekey)}
        {@const status = todoStatus(e)}
        {@const id = qualifiedId(lookup.idx, e)}
        <ListRow onclick={() => open(e.ekey)} title="open in Knowledge">
          <!-- eslint-disable-next-line svelte/no-at-html-tags -- sanitized in inlineMarkdown -->
          {@html inlineMarkdown(e.title)}
          {#snippet tail()}
            {#if status !== ""}<Badge text={status} tone={todoTone(labels, status)} />{/if}
            {#if id !== ""}<span>{id}</span>{/if}
          {/snippet}
        </ListRow>
      {/each}
      {#if more > 0}
        <ListRow quiet onclick={onOpenKnowledge} title="open Knowledge">
          {#snippet lead()}<Chevron />{/snippet}
          {more} more
        </ListRow>
      {/if}
    </ListBox>
  </section>
{/if}

<style>
  .todo {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
</style>
