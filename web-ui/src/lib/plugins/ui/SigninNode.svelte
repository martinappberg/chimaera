<script lang="ts">
  /**
   * The `signin` node: a plugin job's program asking the user (a password,
   * a second-factor code, a host key), drawn where the plugin placed it and
   * only while that job has a question. The answer goes from the field to
   * the daemon's question route and on to the program (never on a frame or
   * into a log); the field is cleared as it is sent. The plugin chose that
   * program's options, so the heading always names the program and says
   * the plugin runs it: the plugin's `label` adds to it, never replaces it.
   * Wire and fetchers: `signin.ts`; daemon side: `plugins/asks.rs`.
   */
  import { onDestroy, onMount, tick } from "svelte";
  import { onPlatformFrame } from "../platform";
  import { secretAutocomplete } from "../../shared/codeField";
  import { useScreen, str } from "./screen";
  import {
    answerJobQuestion,
    fetchJobQuestion,
    parseJobQuestion,
    signinHeading,
    type JobAnswer,
    type JobQuestion,
  } from "./signin";

  interface Props {
    node: { type: string; [prop: string]: unknown };
  }

  let { node }: Props = $props();
  const screen = useScreen();

  const job = $derived(str(node.job));
  let question = $state<JobQuestion | null>(null);
  let secret = $state("");
  let sending = $state(false);
  let error = $state<string | null>(null);
  let box = $state<HTMLElement | null>(null);
  let field = $state<HTMLInputElement | null>(null);
  let first = $state<HTMLButtonElement | null>(null);

  // The question as the daemon has it now: on open, and when the node is
  // drawn for another job.
  $effect(() => {
    const id = job;
    if (id === "") return;
    fetchJobQuestion(screen.ws, screen.plugin, id).then(
      (q) => {
        if (id === job) show(q);
      },
      () => {},
    );
  });

  let stop: (() => void) | null = null;
  onMount(() => {
    stop = onPlatformFrame((f) => {
      if (f.type === "job" && f.plugin === screen.plugin && f.workspace === screen.ws && f.id === job) {
        show(parseJobQuestion(f.question));
      }
    });
  });
  onDestroy(() => {
    stop?.();
    secret = "";
  });

  /** A new question replaces the last: its field starts empty. Focus moves
   *  to it only from inside this screen, or from nowhere: a question never
   *  takes the keyboard from a terminal or an editor elsewhere. */
  function show(q: JobQuestion | null): void {
    const fresh = q !== null && q.id !== question?.id;
    question = q;
    if (q === null || fresh) {
      secret = "";
      error = null;
      sending = false;
    }
    if (!fresh) return;
    void tick().then(() => {
      const active = document.activeElement;
      const screenEl = box?.closest(".screen") ?? null;
      const free = active === null || active === document.body || (screenEl !== null && screenEl.contains(active));
      if (free) (field ?? first)?.focus();
    });
  }

  async function send(answer: JobAnswer): Promise<void> {
    const q = question;
    if (q === null || sending) return;
    sending = true;
    error = null;
    try {
      await answerJobQuestion(screen.ws, screen.plugin, job, q.id, answer);
      secret = "";
      // The job frame clears it; until then it stays, held still.
    } catch (e) {
      sending = false;
      error = e instanceof Error ? e.message : String(e);
      // A question that went away (answered in another window, the job
      // ended) is gone here too.
      void fetchJobQuestion(screen.ws, screen.plugin, job).then((now) => show(now), () => {});
    }
  }

  const title = $derived(question === null ? "" : signinHeading(question));
  const label = $derived(typeof node.label === "string" ? node.label.trim().slice(0, 200) : "");
</script>

{#if question !== null}
  <section class="signin" bind:this={box} aria-label={title}>
    <div class="head">
      <svg class="lock" viewBox="0 0 24 24" width="15" height="15" aria-hidden="true">
        <rect x="5" y="10.5" width="14" height="10" rx="2" />
        <path d="M8 10.5V7.5a4 4 0 0 1 8 0v3" />
      </svg>
      <span class="title">{title}</span>
      {#if label !== ""}<span class="label">{label}</span>{/if}
    </div>
    <p class="text">{question.text}</p>
    {#if question.kind === "secret"}
      <form
        class="answer"
        onsubmit={(e) => {
          e.preventDefault();
          void send({ answer: secret });
        }}
      >
        <input
          bind:this={field}
          bind:value={secret}
          type="password"
          autocomplete={secretAutocomplete(question.text)}
          autocapitalize="off"
          spellcheck="false"
          aria-label={question.text}
          disabled={sending}
        />
        <button class="opt primary small" type="submit" disabled={sending}>Submit</button>
        <button class="opt small" type="button" disabled={sending} onclick={() => void send({ cancel: true })}>Cancel</button>
      </form>
    {:else if question.kind === "confirm"}
      <div class="answer">
        <button bind:this={first} class="opt primary small" disabled={sending} onclick={() => void send({ yes: true })}>Yes</button>
        <button class="opt small" disabled={sending} onclick={() => void send({ yes: false })}>No</button>
      </div>
    {:else}
      <div class="answer">
        <button bind:this={first} class="opt small" disabled={sending} onclick={() => void send({ yes: true })}>OK</button>
      </div>
    {/if}
    {#if error !== null}<p class="error" role="alert">{error}</p>{/if}
  </section>
{/if}

<style>
  .signin {
    display: flex;
    flex-direction: column;
    gap: 8px;
    border: 1px solid color-mix(in srgb, var(--accent) 40%, var(--edge));
    border-radius: 8px;
    padding: 10px 12px;
    background: color-mix(in srgb, var(--accent) 5%, var(--bg));
    font-size: var(--text-sm);
    max-width: 560px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--fg);
  }
  .lock {
    flex: none;
    fill: none;
    stroke: var(--accent);
    stroke-width: 1.8;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .title {
    font-weight: 600;
  }
  .label {
    color: var(--muted);
    overflow-wrap: anywhere;
  }
  .text {
    margin: 0;
    color: var(--fg);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    line-height: 1.45;
    max-height: 14em;
    overflow: auto;
  }
  .answer {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .answer input {
    flex: 1 1 200px;
    min-width: 0;
    max-width: 320px;
    font: inherit;
    font-size: var(--text-sm);
    color: var(--fg);
    background: var(--bg);
    border: 1px solid var(--edge);
    border-radius: 6px;
    padding: 4px 8px;
  }
  .answer input:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 1px;
  }
  .error {
    margin: 0;
    color: var(--err);
    font-size: var(--text-xs);
  }
</style>
