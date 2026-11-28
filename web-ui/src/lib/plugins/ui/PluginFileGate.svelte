<script lang="ts">
  /**
   * Where a file meets the plugins active in its workspace
   * (docs/design/plugin-platform-plan.md §5): a file a plugin claims (`[[files]]`)
   * opens in that plugin's file view, with **Text** one click away; two
   * plugins claiming it offer the choice, remembered per workspace and file
   * kind. The bar above also carries the claiming plugins' status chips
   * (`slot = "status"`) and every matching file action (`[[actions]]`).
   * A file no active plugin claims but an installed one switched off here
   * would gets a one-click Turn on (Not now is remembered per workspace).
   * A plugin may also show a status above the file (`status/1`: a line, a
   * tone, up to three buttons; `FileStatusChip`), read for this file only
   * on open and on each frame naming it (`fileStatus.ts`).
   * A file action may open one of its plugin's file views on a file,
   * claimed or not (`fileViewRequest`): that view joins the switch for this
   * opening only, and is not remembered.
   * With none of that, the file shows exactly as it always did.
   */
  import type { Snippet } from "svelte";
  import { get } from "svelte/store";
  import { setWorkspacePluginOn, workspacePlugins } from "../store";
  import {
    actionsFor,
    claimsFor,
    declinedOffers,
    declineOffer,
    fileActionTarget,
    fileViewRequest,
    FILE_VIEW_REQUEST_MS,
    offersFor,
    openPluginView,
    openWith,
    postFileAction,
    rememberOpenWith,
    viewClaim,
    viewsIn,
    workspaceRelative,
  } from "../platform";
  import { FileStatusWatch, pressStatusAction, type FileStatus } from "../fileStatus";
  import { openPath, pathPaneFrom } from "../../shared/openPath";
  import { pageVisible } from "../../shared/visibility";
  import FileStatusChip from "./FileStatusChip.svelte";
  import PluginScreen from "./PluginScreen.svelte";

  interface Props {
    path: string;
    wsRoot: string | null;
    children: Snippet;
  }

  let { path, wsRoot, children }: Props = $props();

  const wsId = $derived($workspacePlugins?.workspace_id ?? null);
  const plugins = $derived($workspacePlugins?.plugins ?? []);
  const rel = $derived(workspaceRelative(wsRoot, path));
  const claims = $derived(rel !== null ? claimsFor(plugins, rel) : []);
  const actions = $derived(rel !== null ? actionsFor(plugins, rel) : []);
  let declined = $state<string[]>([]);
  $effect(() => {
    declined = wsId !== null ? declinedOffers(wsId) : [];
  });
  const offer = $derived(
    rel !== null && claims.length === 0
      ? (offersFor(plugins, rel).find((o) => !declined.includes(o.plugin.id)) ?? null)
      : null,
  );
  const chips = $derived(
    viewsIn(plugins, "status").filter((s) => claims.some((c) => c.plugin.id === s.plugin.id)),
  );

  /** Every active plugin's status above this file. Read again when the
   *  set of active plugins changes (one switched on publishes as it starts;
   *  one switched off took its statuses with it). */
  let statuses = $state<FileStatus[]>([]);
  const activeKey = $derived(
    plugins
      .filter((p) => p.active)
      .map((p) => p.id)
      .join("\u0000"),
  );
  let watch: FileStatusWatch | null = null;
  /** The file the shown statuses belong to (plain: no effect reads it
   *  reactively). Another file starts empty; a change of active plugins
   *  keeps what shows until the new read, so the line never blinks. */
  let statusFor = "";
  $effect(() => {
    const ws = wsId;
    const file = rel;
    void activeKey;
    const at = `${ws}\u0000${file}`;
    if (at !== statusFor) {
      statusFor = at;
      statuses = [];
    }
    if (ws === null || file === null) return;
    const w = new FileStatusWatch(ws, file, (s) => (statuses = s), { visible: get(pageVisible) });
    watch = w;
    return () => {
      w.destroy();
      if (watch === w) watch = null;
    };
  });
  $effect(() => {
    // Hidden, a frame only marks the status stale; it is read on return.
    watch?.setVisible($pageVisible);
  });
  /** Only a plugin the bar already shows for this file (a claim or an
   *  action): the host refuses a status above a file its plugin has no
   *  `[[actions]]` or `[[files]]` pattern for (`surfaces::status_key_allowed`),
   *  so a shown status never needs the bar the `{#if}` below would not
   *  draw, and never swaps the viewer for the gate's body. A status of a
   *  plugin this window does not count as active yet waits for its list. */
  const shownStatuses = $derived(
    statuses.flatMap((s) => {
      const p =
        claims.find((c) => c.plugin.id === s.plugin)?.plugin ?? actions.find((a) => a.plugin.id === s.plugin)?.plugin;
      return p === undefined ? [] : [{ status: s, name: p.name }];
    }),
  );

  /** A file view a file action asked for on this file (see the header),
   *  shown while `showAsked` (until another choice is picked). */
  let asked = $state<{ path: string; plugin: string; view: string } | null>(null);
  let showAsked = $state(false);
  /** The path `asked` belongs to (plain: no effect reads it reactively). */
  let askedFor = "";
  $effect(() => {
    const req = $fileViewRequest;
    if (req === null || req.path !== path) return;
    // One gate takes it (a second pane on the file, or a later reopen, must
    // not), and a stale one is dropped.
    fileViewRequest.set(null);
    if (Date.now() - req.at > FILE_VIEW_REQUEST_MS) return;
    asked = { path, plugin: req.plugin, view: req.view };
    askedFor = path;
    showAsked = true;
  });
  // Another file in this gate starts without the asked-for view.
  $effect(() => {
    if (path === askedFor) return;
    askedFor = path;
    asked = null;
    showAsked = false;
  });
  const askedClaim = $derived(asked !== null && asked.path === path ? viewClaim(plugins, asked.plugin, asked.view) : null);
  /** The switch's choices: the claimants, and the asked-for view if it is not one. */
  const askedExtra = $derived(
    askedClaim !== null && !claims.some((c) => c.plugin.id === askedClaim.plugin.id && c.view.id === askedClaim.view.id)
      ? askedClaim
      : null,
  );

  /** A plugin id, `"text"`, or null (the first claimant). */
  let picked = $state<string | null>(null);
  $effect(() => {
    const first = claims[0];
    picked = wsId !== null && first !== undefined ? openWith(wsId, first.kind.label) : null;
  });
  const claim = $derived(
    showAsked && askedClaim !== null
      ? askedClaim
      : picked === "text"
        ? null
        : (claims.find((c) => c.plugin.id === picked) ?? claims[0] ?? null),
  );

  function pick(choice: string): void {
    showAsked = false;
    picked = choice;
    const first = claims[0];
    if (wsId !== null && first !== undefined) {
      rememberOpenWith(wsId, first.kind.label, choice === first.plugin.id ? null : choice);
    }
  }

  let gateEl = $state<HTMLElement | null>(null);
  let running = $state<string | null>(null);
  let message = $state<{ text: string; bad: boolean } | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(timer));

  let turning = $state(false);

  async function turnOn(pid: string): Promise<void> {
    if (turning) return;
    turning = true;
    try {
      await setWorkspacePluginOn(pid, true);
    } catch (e) {
      message = { text: e instanceof Error ? e.message : String(e), bad: true };
    } finally {
      turning = false;
    }
  }

  function notNow(pid: string): void {
    if (wsId === null) return;
    declineOffer(wsId, pid);
    declined = [...declined, pid];
  }

  /** A file-level button of `pid` (a file action, a status button): one
   *  at a time per bar; its answer's message in the bar, its `open` taken. */
  async function run(
    pid: string,
    key: string,
    call: (ws: string, file: string) => Promise<{ message: string | null; open: { view: string; file: string | null } | null }>,
  ): Promise<void> {
    if (wsId === null || rel === null || running !== null) return;
    running = key;
    try {
      const answer = await call(wsId, rel);
      if (answer.message !== null) message = { text: answer.message, bad: false };
      const target = answer.open === null ? null : fileActionTarget(plugins, pid, answer.open, rel);
      if (target?.kind === "tab") openPluginView(pid, target.view);
      else if (target?.kind === "file" && wsRoot !== null) {
        const file = `${wsRoot.replace(/\/+$/, "")}/${target.file}`;
        fileViewRequest.set({ path: file, plugin: pid, view: target.view, at: Date.now() });
        if (file !== path) openPath(file, "file", { fromPane: pathPaneFrom(gateEl ?? null) });
      }
    } catch (e) {
      message = { text: e instanceof Error ? e.message : String(e), bad: true };
    } finally {
      running = null;
      clearTimeout(timer);
      timer = setTimeout(() => (message = null), 6000);
    }
  }

  function runAction(pid: string, action: string): Promise<void> {
    return run(pid, `${pid}/${action}`, (ws, file) => postFileAction(ws, pid, action, file));
  }

  async function runStatus(pid: string, action: string): Promise<void> {
    await run(pid, `status:${pid}/${action}`, (ws, file) => pressStatusAction(ws, pid, action, file));
    // A refused press (the button withdrawn) or a missed frame: read what
    // the plugin shows now.
    watch?.refresh();
  }
</script>

<!-- No status in this test: `shownStatuses` is a subset of the claims and
     actions (see there), so a file with a status always draws the bar. -->
{#if wsId === null || rel === null || (claims.length === 0 && askedClaim === null && actions.length === 0 && offer === null)}
  {@render children()}
{:else}
  <div class="gate" bind:this={gateEl}>
    <div class="bar">
      {#each chips as c (`${c.plugin.id}/${c.view.id}`)}
        <div class="chip" title={c.view.title}>
          <PluginScreen ws={wsId} {wsRoot} plugin={c.plugin.id} view={c.view.id} file={rel} compact />
        </div>
      {/each}
      {#each shownStatuses as s (s.status.plugin)}
        <FileStatusChip
          status={s.status}
          pluginName={s.name}
          disabled={running !== null}
          onPress={(id) => void runStatus(s.status.plugin, id)}
        />
      {/each}
      {#if offer !== null}
        <span class="offer">
          <strong>{offer.plugin.name}</strong> can open this file. It's off in this workspace.
        </span>
        <button class="opt small primary" disabled={turning} onclick={() => void turnOn(offer.plugin.id)}
          >{turning ? "Turning on…" : "Turn on"}</button
        >
        <button class="opt small quiet" disabled={turning} onclick={() => notNow(offer.plugin.id)}>Not now</button>
      {/if}
      {#if message !== null}
        <span class="message" class:bad={message.bad} role="status">{message.text}</span>
      {/if}
      <span class="spacer"></span>
      {#each actions as a (`${a.plugin.id}/${a.action.action}`)}
        <button
          class="opt small quiet"
          title="{a.action.label} ({a.plugin.name})"
          disabled={running !== null}
          onclick={() => void runAction(a.plugin.id, a.action.action)}>{a.action.label}</button
        >
      {/each}
      {#if claims.length > 0 || askedExtra !== null}
        <div class="switch" role="tablist" aria-label="open with">
          {#each claims as c (c.plugin.id)}
            <button
              class="seg"
              class:on={claim?.plugin.id === c.plugin.id && claim?.view.id === c.view.id}
              role="tab"
              aria-selected={claim?.plugin.id === c.plugin.id && claim?.view.id === c.view.id}
              title="Open with {c.plugin.name}"
              onclick={() => pick(c.plugin.id)}>{claims.length > 1 ? c.plugin.name : c.kind.label}</button
            >
          {/each}
          {#if askedExtra !== null}
            <button
              class="seg"
              class:on={claim === askedExtra}
              role="tab"
              aria-selected={claim === askedExtra}
              title="Open with {askedExtra.plugin.name}"
              onclick={() => (showAsked = true)}>{askedExtra.view.title}</button
            >
          {/if}
          <button class="seg" class:on={claim === null} role="tab" aria-selected={claim === null} onclick={() => pick("text")}
            >Text</button
          >
        </div>
      {/if}
    </div>
    <div class="body">
      {#if claim !== null}
        <div class="screen-scroll">
          {#key `${claim.plugin.id}/${claim.view.id}/${rel}`}
            <PluginScreen ws={wsId} {wsRoot} plugin={claim.plugin.id} view={claim.view.id} file={rel} fill />
          {/key}
        </div>
      {:else}
        {@render children()}
      {/if}
    </div>
  </div>
{/if}

<style>
  .gate {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .bar {
    flex: none;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border-bottom: 1px solid var(--edge);
    min-height: 30px;
  }
  .chip {
    display: inline-flex;
    align-items: center;
  }
  .spacer {
    flex: 1;
  }
  .message,
  .offer {
    font-size: var(--text-xs);
    color: var(--muted);
  }
  /* The bar's buttons sit at the switch's size. */
  .opt.small {
    font-size: var(--text-xs);
    padding: 2px 10px;
  }
  .offer strong {
    color: var(--fg);
    font-weight: 600;
  }
  .message.bad {
    color: var(--err);
  }
  .switch {
    display: inline-flex;
    border: 1px solid var(--edge);
    border-radius: 6px;
    overflow: hidden;
  }
  .seg {
    appearance: none;
    border: none;
    background: none;
    color: var(--muted);
    font: inherit;
    font-size: var(--text-xs);
    padding: 2px 10px;
    cursor: pointer;
  }
  .seg + .seg {
    border-left: 1px solid var(--edge);
  }
  .seg.on {
    background: var(--row-active);
    color: var(--fg);
  }
  .body {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .body > :global(*) {
    flex: 1;
    min-height: 0;
  }
  .screen-scroll {
    overflow: auto;
    background: var(--bg);
  }
</style>
