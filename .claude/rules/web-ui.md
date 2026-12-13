---
description: Hard constraints for the Svelte web UI — verify live (no browser/component tests), sanitize untrusted agent output, theme tokens, canonical agent vocabulary, runes discipline.
paths: ["web-ui/**"]
---

# Web-UI rules

Svelte 5 (runes). Build/check needs **Node 26** (`.nvmrc`; `nvm use`).
Depth: [chat/AGENTS.md](../../web-ui/src/lib/chat/AGENTS.md),
[dashboard/AGENTS.md](../../web-ui/src/lib/dashboard/AGENTS.md),
[settings/AGENTS.md](../../web-ui/src/lib/settings/AGENTS.md),
[knowledge/AGENTS.md](../../web-ui/src/lib/knowledge/AGENTS.md),
[plugins/AGENTS.md](../../web-ui/src/lib/plugins/AGENTS.md),
[net/AGENTS.md](../../web-ui/src/lib/net/AGENTS.md),
[layout/AGENTS.md](../../web-ui/src/lib/layout/AGENTS.md),
[previews/AGENTS.md](../../web-ui/src/lib/previews/AGENTS.md),
[terminal/AGENTS.md](../../web-ui/src/lib/terminal/AGENTS.md),
[browser/AGENTS.md](../../web-ui/src/lib/browser/AGENTS.md),
[workspace/AGENTS.md](../../web-ui/src/lib/workspace/AGENTS.md), and
[shared/AGENTS.md](../../web-ui/src/lib/shared/AGENTS.md).

`src/lib/` is grouped by concern, not flat: **`net/`** (api, ws-adjacent transport,
reconnect, native bridge, the `/ws/events` socket) · **`layout/`** (the split/pane/tab
tree + view-state) · **`previews/`** (the file-preview surfaces + their loaders) ·
**`terminal/`** (the PTY stack: xterm, pool, socket, links) · **`browser/`** (the
reverse-proxied web-app pane + its proxy client) · **`workspace/`** (workbench
domain surfaces + their stores: files tree, git, sessions, launcher, home) · **`shared/`**
(cross-cutting leaf primitives: icons + glyphs, keys/keybindings, reference/provenance, the
KaTeX math policy). The
`chat/`, `settings/`, and `dashboard/` subsystems keep their own folders (+ maps).
`App.svelte` stays at `src/`.

- **Component/UI behavior has no browser tests.** The chat store reducer has a
  targeted Vitest suite, and `svelte-check` covers types; a visible UI change is
  still only verified once you've driven it in the preview (see **verify-app** /
  **debug-live-app**). Don't claim a UI change works from unit/type checks alone.
- **The wire is pinned by daemon-written fixtures.** `net/fixtures/wire/*.json` is
  what the Rust tests serialize; `net/wireFixtures.test.ts` feeds every frame
  through the real decoders (`chat/chatWs.ts` + the reducer, `terminal/ws.ts`,
  `net/events.ts`, the `workspace/sessions.ts` row helpers), once as sent and once
  with an unknown field added. Keep decoders tolerant of additive fields; a type the
  reducer ignores on purpose is an explicit `case`, never the `default:` branch
  (`ChatStore.unhandledEventTypes`). Never edit a fixture by hand.
- **Agent output is untrusted.** Anything the model emits (prose, tool output, echoed
  file contents) is attacker-influenced. Render it through `chat/Markdown.svelte`'s
  sanitizer; never `{@html}` raw agent text; never build a live external link without
  `rel="noopener"`.
- **Canonical agent vocabulary is sacred.** Never relabel agent-native terms — `xhigh`
  stays `xhigh`. The TUI↔chat mapping mirrors what the agent actually calls things.
- **Never `window.confirm` / `alert` / `prompt`.** The native app's web view doesn't
  implement them — `confirm()` answers false without showing anything, so the action
  silently does nothing there while the browser works. Ask with
  `shared/ConfirmDialog.svelte` or inline; `shared/nativeDialogs.test.ts` fails on a
  new call.
- **Theme tokens, not hard-coded colors** (`--fg`, `--accent`, `--edge`, …) so the
  curated light + dark both hold. UI quality is an acceptance criterion.
- **Build on the shared UI contracts.** Before you add a control, dialog, loading
  state or background task, read
  [ui-contracts.md](../../docs/agent-guides/ui-contracts.md): the primitive and
  helper for each contract, and the reviewed a11y suppressions.
- **Runes discipline.** Mutate `$state` only in the owning store's methods; give every
  timer/listener an `$effect` teardown; an `$effect` that reads and writes the same
  `$state` loops.
- **Never lose a user action to a closed socket** — `socket.send` returns `false` when
  not OPEN; respect it. Reconnect replays the gap; don't invent a client-side queue.
- **Recurring work is gated on document visibility** (or an equivalent liveness
  signal): timers, polls, reconnect probes, and infinite "presence" animations must
  stop or slow while nobody can see them — a hidden window on battery costs
  ~nothing, and one turned into a background heater is exactly what the 2026-08
  perf audit kept finding. Copy the idioms instead of hand-rolling — and pick
  the right one for the layer: **components** gate `$effect` tickers on pane
  visibility && the `$pageVisible` store (`shared/visibility.ts` — the effect
  re-run is the catch-up); **store modules** own their own `visibilitychange`
  listener when the return needs an immediate refetch (`workspace/compute.ts`);
  polls ride the fast/slow tiers + catch-up loop in `net/poll.ts` (every poll
  fetch carries an abort timeout — a hung fetch stalls the chain); sockets ride
  the jittered, grace-then-floored backoff + damped recovery nudge in
  `net/reconnect.ts`; and infinite animations pause under the `html.app-hidden`
  root class, enumerated per component (see app.css). A deliberate exemption
  (e.g. a keep-alive that must outlive hiding) says so in a comment.
- **A view that throws fails alone.** Every pane surface renders inside a
  `<svelte:boundary>` (`layout/PaneViews.svelte`; the App-level attach sheet has
  its own): an uncaught render error — a duplicate `{#each}` key from data,
  say — otherwise escapes Svelte's update and freezes the whole window. Key
  lists by something unique you control; ids from a daemon, plugin or agent
  can repeat (`knowledge/AGENTS.md`).
- **Hide with opacity + inert, and never churn siblings on a hot path.** A
  keep-alive surface (pane layers, the rail splitter) hides with `opacity:0` +
  `inert` and keeps one element per item mounted. `visibility`,
  `pointer-events`, `user-select` — and `inert`'s own flag — inherit, so WebKit
  re-resolves the whole subtree on every toggle; a `z-index` on the shown item
  traps views' `position:fixed` overlays; inserting or removing a sibling ahead
  of large parked content re-resolves all of it (positional selectors). Move a
  `<style>` out of any element that gets re-parented (xterm plants one;
  `termPoolRuntime.hoistStyles`). Measured in `scripts/perf/tab-switch/`.
