<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import { agentCatalog } from "../workspace/launcher";
  import { needsSignIn } from "../workspace/agentSignIn";
  import { acquireChat, releaseChat } from "./chatPool";
  import { chatSendBlocked } from "./sendBlocked";
  import { returnFocus } from "../shared/returnFocus";
  import { followToBottom, insertIntoComposer } from "./composerBus";
  import ComposerMentions from "./ComposerMentions.svelte";
  import type { OpenItem } from "./openItems";
  import { adoptTags, openItemTag, tagLines } from "./replyTags";
  import { uploadChips } from "./uploadChips";
  import { draftTags, expandUploadMentions, type UploadTokens } from "./uploadTokens";

  /**
   * A reply to a chat from outside it (the dashboard's Open rows): a small
   * draft that starts with the given items' tags, one per line, painted and
   * sent like the composer's own (`replyTags.ts`), so the chat receives
   * exactly what its composer would have sent.
   *
   * Enter sends one message over the chat's pooled socket, the composer's
   * own path (`send`: read at the agent's next step while it works, else
   * the next turn); Shift+Enter is a new line; Escape closes it and keeps
   * nothing. A send that cannot go out keeps the draft and says so, here
   * and in the chat. "continue in the chat" moves the draft, tags whole,
   * into the chat's composer and asks the host to open the chat.
   *
   * Holds the chat's pool entry while mounted (one acquire, one release).
   */
  interface Props {
    sessionId: string;
    sessionName: string;
    /** Tags to start with, one line each. An item added while the box is
     *  open gets its tag on a new line; what was typed stays. */
    items: OpenItem[];
    onClose: () => void;
    /** The host opens the chat. */
    onContinue: () => void;
    /** The chat's agent (`Session.agent_kind`), for the sign-in check the
     *  composer makes; without it that one check is skipped. */
    agentKind?: string | null;
    /** The chat itself is gone (its session was removed): the box lets go of
     *  it, says so, and keeps the words to copy until the user closes it. */
    closed?: boolean;
  }
  let { sessionId, sessionName, items, onClose, onContinue, agentKind = null, closed = false }: Props = $props();

  // One chat per box: the host mounts a box per reply (keyed by chat).
  const id = untrack(() => sessionId);
  const chat = acquireChat(id);
  // One release for the one acquire: at once when the chat is gone, else
  // when the box goes.
  let held = true;
  function letGo(): void {
    if (!held) return;
    held = false;
    releaseChat(id);
  }
  onDestroy(letGo);
  /** One-way: once the chat is gone the box has let go of it, so a row that
   *  comes back (a roster blip) must not make it sendable again without
   *  the chat it released. */
  let gone = $state(false);
  $effect(() => {
    if (!closed) return;
    untrack(() => {
      gone = true;
      letGo();
    });
  });

  const tokens: UploadTokens = new Map();
  const startTags = untrack(() => items.map(openItemTag));
  let draft = $state(tagLines(adoptTags(startTags, tokens)));
  /** Items the box has given a tag, by id: one the user deleted by hand
   *  is not put back. */
  const tagged = new Set(untrack(() => items.map((i) => i.id)));

  // An item added while open: its tag on a new line at the end, the caret
  // and the words where they were.
  $effect(() => {
    const fresh = items.filter((i) => !tagged.has(i.id));
    if (fresh.length === 0) return;
    untrack(() => {
      for (const i of fresh) tagged.add(i.id);
      const tags = fresh.map(openItemTag);
      const field = el;
      const at = field !== null ? [field.selectionStart, field.selectionEnd, field.selectionDirection] as const : null;
      const body = draft.replace(/[ \t]+$/, "");
      const joined = body === "" ? "" : body.endsWith("\n") ? body : `${body}\n`;
      draft = joined + tagLines(adoptTags(tags, tokens));
      if (field !== null && at !== null) {
        void tick().then(() => field.setSelectionRange(at[0], at[1], at[2] ?? undefined));
      }
    });
  });
  let el = $state<HTMLTextAreaElement | null>(null);
  let notSent = $state<string | null>(null);

  /** The composer's own rule (`sendBlocked.ts`): never send into a driver
   *  that cannot read it. */
  const catalogAgent = $derived(agentKind === null ? null : ($agentCatalog.find((a) => a.id === agentKind) ?? null));
  const ended = $derived(gone || chatSendBlocked(chat.store, { signInNeeded: needsSignIn(catalogAgent) }));
  const canSend = $derived(!ended && draft.trim() !== "");

  // Opened by the user's own click: the caret after the first tag.
  $effect(() => {
    const field = el;
    if (field === null) return;
    untrack(() => {
      const firstLine = draft.indexOf("\n");
      const at = firstLine >= 0 ? firstLine : draft.length;
      field.focus({ preventScroll: true });
      field.setSelectionRange(at, at);
    });
  });

  // The field grows with its lines, up to a short paragraph.
  $effect(() => {
    void draft;
    const field = el;
    if (field === null) return;
    field.style.height = "auto";
    field.style.height = `${Math.min(field.scrollHeight, 168)}px`;
  });

  function send(): void {
    if (!canSend) return;
    const text = expandUploadMentions(draft, tokens).trim();
    if (text === "") return;
    if (!chat.socket.send({ type: "send", blocks: [{ type: "text", text }] })) {
      chat.store.notice("not connected — not sent, try again", "error");
      notSent = "Not sent — the chat is reconnecting. Your reply is kept.";
      return;
    }
    followToBottom(id);
    draft = "";
    onClose();
  }

  function continueInChat(): void {
    const text = expandUploadMentions(draft, tokens, true);
    if (text.trim() !== "") {
      insertIntoComposer(id, text, "line", undefined, undefined, { tags: draftTags(draft, tokens), caret: "end" });
    }
    draft = "";
    onContinue();
  }

  function onKey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === "Enter" && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      send();
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      draft = "";
      onClose();
    }
  }
</script>

<!-- Focus goes back to what opened the box (a row's Reply) when it closes
     with focus inside it. -->
<div class="reply-box" role="dialog" aria-label="Reply to {sessionName}" use:returnFocus>
  <div class="head">
    <span class="dot" class:ended aria-hidden="true"></span>
    <span class="to">Reply to <span class="name">{sessionName}</span></span>
  </div>
  <div class="field">
    <ComposerMentions text={draft} {tokens} field={el} />
    <textarea
      bind:this={el}
      bind:value={draft}
      rows="2"
      aria-label="Reply to {sessionName}"
      placeholder="Reply"
      readonly={gone}
      {@attach uploadChips(tokens, () => {}, (text) => text)}
      oninput={() => (notSent = null)}
      onkeydown={onKey}
    ></textarea>
  </div>
  {#if gone}
    <div class="gone" role="status">This chat was closed. Your words stay here to copy until you close this.</div>
  {:else if notSent !== null}
    <div class="not-sent" role="status">{notSent}</div>
  {/if}
  <div class="foot">
    {#if gone}
      <button type="button" class="continue" onclick={() => onClose()}>close</button>
    {:else}
      <button type="button" class="continue" onclick={continueInChat}>continue in the chat</button>
    {/if}
    <button
      type="button"
      class="send"
      aria-label="send reply"
      title={ended ? "This chat can't take a message now: continue in the chat" : "send (Enter)"}
      disabled={!canSend}
      onmousedown={(e) => e.preventDefault()}
      onclick={send}
    >
      <svg viewBox="0 0 16 16" width="13" height="13" aria-hidden="true"
        ><path d="M8 12.5v-9M4.5 7 8 3.5 11.5 7" /></svg
      >
    </button>
  </div>
</div>

<style>
  /* The overlay surface (the chat's selection reply box is its twin): the
     composer's radius, the overlay's tint and shadow. */
  .reply-box {
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--edge);
    border-radius: var(--composer-radius, 12px);
    background: var(--overlay-bg);
    box-shadow: var(--overlay-shadow);
    font-size: var(--text-md);
  }
  .reply-box:focus-within {
    border-color: var(--focus-edge, var(--edge));
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    color: var(--muted);
    font-size: var(--text-sm);
  }
  .dot {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--accent);
  }
  .dot.ended {
    background: var(--muted);
  }
  .to {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    font-family: var(--name-font, inherit);
  }
  /* The pills paint under the field (ComposerMentions' mirror); the field
     is transparent over them, in one stacking context. */
  .field {
    position: relative;
    isolation: isolate;
    /* Room for a pill's sideways tint at the line's start; the text stays
       on the header's edge. */
    margin: 0 -4px;
  }
  textarea {
    position: relative;
    display: block;
    box-sizing: border-box;
    width: 100%;
    min-height: 2lh;
    margin: 0;
    padding: 0 4px;
    border: 0;
    outline: none;
    resize: none;
    overflow-y: auto;
    background: transparent;
    color: var(--fg);
    font: inherit;
    line-height: 1.55;
  }
  textarea::placeholder {
    color: var(--muted);
  }
  .gone {
    color: var(--muted);
    font-size: var(--text-xs);
  }
  .not-sent {
    color: var(--err);
    font-size: var(--text-xs);
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .continue {
    margin-right: auto;
    padding: 2px 0;
    border: 0;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    text-decoration: underline dotted;
    text-decoration-color: color-mix(in srgb, var(--muted) 70%, transparent);
    text-underline-offset: 3px;
    cursor: pointer;
  }
  .continue:hover {
    color: var(--fg);
    text-decoration-style: solid;
  }
  .continue:focus-visible,
  .send:focus-visible {
    outline: 2px solid var(--focus-ring);
    outline-offset: 2px;
    border-radius: 4px;
  }
  /* The composer's send: the accent as a tint (there is no on-accent ink
     token), round as the sketch has it. */
  .send {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 28px;
    height: 28px;
    box-sizing: border-box;
    padding: 0;
    border: 1px solid color-mix(in srgb, var(--accent) 55%, var(--edge));
    border-radius: 50%;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    color: var(--accent);
    cursor: pointer;
    transition:
      color 0.12s ease,
      background-color 0.12s ease,
      border-color 0.12s ease;
  }
  .send:focus-visible {
    border-radius: 50%;
  }
  .send:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    border-color: var(--accent);
  }
  .send:disabled {
    background: none;
    border-color: color-mix(in srgb, var(--edge) 70%, transparent);
    color: var(--muted);
    opacity: 0.55;
    cursor: default;
  }
  .send path {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  @media (prefers-reduced-motion: reduce) {
    .send {
      transition: none;
    }
  }
</style>
