# Linked terminals (the "leash") & the MCP server

A user-granted edge that lets an **agent** session reach specific **terminal** sessions. The
agent reaches exactly those terminals — no more — through the daemon's own built-in MCP server
(`list_terminals` / `run_in_terminal` / `read_terminal`). This is Chimaera's bridge between a
coding agent and the long-lived shells a user actually works in (modules loaded, a conda env, an
ssh session to a cluster).

**Where it lives (shared):** UI `web-ui/src/lib/workspace/agentLinks.ts` + the `LinkCtrl` and
leash-drawing in `web-ui/src/App.svelte`; the drag band that arms a link is in
`web-ui/src/lib/layout/dnd.ts` (see [workbench.md](workbench.md)). Daemon:
`crates/chimaera-server/src/{links.rs,mcp.rs}`. Wire: `GET/PUT /api/v1/links`,
`DELETE /api/v1/links/{terminal_id}`, `POST /api/v1/mcp/{id}?key=`.

## Granting the leash

- **What & when.** Give an agent access to one or more terminals so it can run commands in your
  already-set-up shell instead of a fresh, unconfigured one.
- **How it's used.** Three ways, all user-initiated: drag a terminal's tab (or the pane-bar link
  icon) onto an agent pane/tab/rail-row; use the pane-bar "Link to agent…" menu; or type
  `@term:NAME` in a chat composer (which auto-links on send). Typing `@term` opens the picker;
  there is no permanent terminal launcher in the composer. Search by name, session ID, or directory, with current activity and
  whether sending will link here or move access from another agent. A drag onto an agent pane also reveals
  the terminal beside it; mentioning alone does not rearrange the layout.
- **Seeing the links.** An agent shows what it holds as pills in its own hue: a dot for what the
  terminal is doing (at the prompt, running a command, the agent's command queued or running,
  exited), its name, and on hover or keyboard focus a × that ends the link; a click opens the
  terminal. A chat draws them in its header, ahead of the usage meter
  ([chat-mode.md](chat-mode.md#header-controls)); an agent shown as a terminal has no second bar,
  so its pane's tab bar draws them, and a linked terminal's tab bar shows the way back to its
  agent. The × lies over the name's tail, so it costs no width and moves nothing when it appears.
- **Precise references.** Picker and drag references carry `@term:SESSION_ID`, so duplicate shell
  names and later renames cannot change the selected target. Drafts show readable, atomic chips
  (`@term:“<label>”`, in curly quotes: a straight-quoted one was rewritten by macOS smart quotes
  as soon as text was typed after it, and the chip collapsed to the substituted quote; a system
  substitution inside any chip is now undone, `uploadTokens.ts::settleEdit`; a name typed by
  hand, `@term:zsh`, is never taken for a chip, so it reaches the daemon's own by-name lookup);
  send, copy, and saved drafts retain the ID. A drop that links also re-tiles the window (the
  terminal is revealed beside the chat), which remounts the composer: the reference is saved at
  the insert so the new composer has it, and the keys go back to the agent. Sent messages show terminal-icon chips that open
  the live terminal. A manually typed name remains supported and must be unique; an unavailable
  or ambiguous reference stays inert rather than opening a guessed terminal.
- **Where it lives.** `agentLinks.ts` (`listLinks`/`putLink`/`deleteLink`, `termReference`,
  `agentHue`), `linkChips.ts` (`sessionLinkChips`: one session's pills) and `LinkChips.svelte`
  (drawn by `layout/Pane.svelte` in a chat's header and by `layout/PaneTabs.svelte` for a terminal
  view), `App.svelte` (`LinkCtrl`, `doLink`), chat `terminalMentions.ts`
  (identity, labels and short forms), `Composer.svelte` (picker/access controls), and
  `UserText.svelte` (sent-reference chips). Server `links.rs` (`put_link`/`delete_link`/
  `terminals_of`). Routes `GET/PUT /api/v1/links`, `DELETE /api/v1/links/{terminal_id}`.
- **Key behaviors.** **One agent per terminal** (the map is keyed by terminal id) — re-linking
  *moves* the leash (PUT overwrites). An agent may hold many. Unlink is idempotent and optimistic
  (drops locally, re-lists on failure). Each agent gets a **deterministic accent hue** (a curated
  5-hue palette clear of the semantic colors) painted on its chips, its linked-pane borders, and
  its exec pulses. Reference resolution prefers the leash: a selection from a *linked* terminal
  lands on its bound agent before any focused/MRU/newest agent. Live links are held in memory and
  included in the session ledger. Boot restoration reinstates an edge only when both
  endpoints are present in the restored PTY roster; a dead endpoint drops its link. The
  current boot check does not include structured-chat agents, so their links must be granted
  again after a daemon restart (`ledger::consume_boot`).

## The MCP server

- **What & when.** How a linked agent actually reaches its terminals: the daemon exposes a built-in
  MCP server per agent session. Every agent on it gets the three terminal tools below; the same
  server also carries agent communication, the Mastermind tier and workbench-plugin tools (see
  "Beyond the leash").
- **How it's used.** Wired into claude via the generated `--mcp-config`, and into codex via
  `-c mcp_servers.chimaera.*` overrides (key in the env, never argv — every codex chat; a codex
  TUI while agent communication is on or a workbench plugin with tools is active in its
  workspace). ACP chats receive the same server through their session MCP configuration.
  **Settings → Agents → Chimaera MCP tools** controls this connection per provider and host.
  **Off** skips Chimaera’s tools and their generated permission rules for new and resumed chats
  and for the Claude and Codex terminals that use this connection. The provider’s normal
  MCP configuration still applies. Claude Code’s **Automatic** setting also skips the
  connection when the daemon finds the system `managed-mcp.json`.
  During daemon restore, a bound Claude or Codex Mastermind whose launch settings exclude
  these tools stays parked and keeps its workspace binding.
  The endpoint is `POST /api/v1/mcp/{agent_id}?key={secret}` (JSON-RPC over MCP streamable-HTTP, stateless). Tools:
  `list_terminals` (the agent's granted terminals, each with its phase, the program in front — its shell, such as powershell or cmd on Windows, or ssh — and its current folder), `run_in_terminal` (type a command, await the
  outcome — the same [exec engine](terminals.md#the-exec-engine-and-command-journal)), `read_terminal`
  (the command journal). The same server also carries `notify` (every MCP-equipped session; native Claude/Codex pre-allow it) — see
  [notifications.md](notifications.md) — and `open_browser` (show the user a web app in a browser pane beside the
  session; one-way, pre-allowed like `notify`) — see [browser-pane.md](browser-pane.md#agent-opened-panes-open_browser) — and
  the agent browser's `browser_*` tools (see and drive a page of the agent's own, or a browser pane the user shares by the same
  chain link) — see [agent-browser.md](agent-browser.md).
  Claude chats and legacy standalone `agy-acp-server` chats are also offered `update_plan`, the plan card's source there (`agy acp` 1.5.16+, Codex, Grok and Cursor keep their own built-in plan tools — `update_steps`, `update_plan`, `update_todos` — and terminals get none) — see [chat-mode.md](chat-mode.md). Every chat is offered `open_items` while `agents.openItems.enabled` is on (terminals get none) — see [chat-mode.md](chat-mode.md#open-items) — and `suggest_thread` while `agents.threads.enabled` is on — see [chat-mode.md](chat-mode.md#threads-in-the-chat). Every session is offered `highlight_result`, which may put one result at the head of the dashboard's Outputs — see [dashboard.md](dashboard.md#outputs). `mcp::ALWAYS_ALLOWED_TOOLS` pre-allows `notify`, `highlight_result`, `document_guide`, `check_document`, `open_browser`, `update_plan`, `open_items`, `suggest_thread`, and the agent browser's read tools plus `browser_navigate`, `browser_show` and `browser_close` for native Claude/Codex sessions and ACP adapters (including `agy acp`'s `call_mcp_tool` wrapper). Every tool that only reads (`list_terminals`, `read_terminal`, the document tools, the workspace and agent readers, the agent browser's read tools) carries the MCP annotation `readOnlyHint` (`mcp::READ_ONLY_TOOLS`), so Claude Code retries one whose connection dropped mid-call and lets plan mode call it; `run_in_terminal` carries none, so a dropped call is never typed twice, and `read_messages` says it is not idempotent (it settles what it shows).
- **Where it lives.** `mcp.rs` (`mcp`, `tool_defs`, `list_terminals`/`run_in_terminal`/`read_terminal`,
  `autolink_mentions`, `resolve_terminal`). The same server gives every session the document
  tools `document_guide` and `check_document`; see
  [agents.md](agents.md#documents-the-portable-dialect-check_document-and-the-issues-chip).
- **Key behaviors.** `/mcp/{id}` is **not** behind the bearer layer — it's authorized by the random
  per-session `key` in the URL, or as an `Authorization: Bearer` header for codex (whose argv is
  world-readable on shared hosts) — the agent's MCP client can't know the daemon token — re-checked
  against the `AgentRecord`. The links are the agent's **whole access scope** — it can't reach a
  terminal it wasn't granted. A `@term:NAME` mention resolves across *every* non-agent session (the
  point is granting a not-yet-linked terminal); the mention arriving through the `UserPromptSubmit`
  hook (TUI) or the protocol input (chat) **is** the consent. MCP is stateless streamable-HTTP
  (plain JSON, no SSE). Dead-session edges are pruned at read time so the `/ws/events` snapshot dedup
  doesn't flap. Chimaera's own `initialize` text carries the rules an agent needs before it picks
  a tool (Claude Code loads a tool's description only once the agent chose it): what
  `@term:NAME` means, that work needing a linked shell's environment (modules, envs, a cluster
  over ssh) runs there rather than in the agent's own shell, and that the agent cannot link a
  terminal itself (it asks the user). A drag-link sends the agent no note; that sentence and
  `list_terminals` are how it finds out. How to use the shell (read it first, one command at a
  time, long jobs through the shell's own facilities) is in `run_in_terminal`'s description.
- **Beyond the leash.** `tools/list` and the call gate are computed per call. While **agent
  communication** is on (default), every agent also gets `workspace_agents` / `read_agent` /
  `message_agent` / `read_messages` and a paragraph naming its session
  ([agent-communication.md](agent-communication.md)). The workspace **Mastermind** additionally
  gets its tier — reads `workspace_status` / `read_timeline` / `list_changed_files`, acts
  `spawn_agent` / `spawn_terminal` / `interrupt_agent`, and its `message_agent` carries direction
  ([dashboard.md](dashboard.md#the-mastermind-panel)) — by who it is, not by a grant, and only
  while `mastermind.enabled` and agent communication are on. While [kai](assistant.md#talk-to-kai)
  is open in the active window, typed and spoken questions can use `workspace_status`
  to request the selection and, with `include_view`, a still of the focused preview. **Workbench plugins** add tools only where they're active — `knowledge_search` /
  `knowledge_get` (mycelium) — each with an instruction paragraph at `initialize`
  ([plugins.md](plugins.md#workbench-plugins)). A plugin-free worker's view (tools,
  instructions, generated settings, codex argv), with agent communication on and off, is pinned
  byte-for-byte by `crates/chimaera-server/src/tests/agent_view.rs`.

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### The leash — why it exists
_Captured 2026-07-09 (from the maintainer). This is the catalog's first worked intent entry —
also used to pressure-test the questionnaire in the [capture-feature-intent](../../.claude/skills/capture-feature-intent/SKILL.md) skill._

- **Problem it solves.** Give an agent reach into the shell *you're actually working in*, instead
  of a fresh one it spawns cold. Concretely: you've set up particular conda environments; you're
  mid-task in a live shell and want the agent to read and act from exactly where you are; you've
  `ssh`'d somewhere you can't (or won't) expose to the agent directly and want it to work through
  that session. The leash is how the agent borrows your already-set-up context.
- **How settled it is (intended vs provisional).** Provisional — *"it's just a link."* The **why**
  above is the stable part. The current mechanics — one agent per terminal, links held **in memory
  only** and dropped with the session/daemon, the `@term:` mention as the consent, the accent-hue
  coloring — are how it works **for now**, not a promise. Treat them as the current implementation,
  not a contract.
- **The security shape (deliberate, from the design).** docs/design/README.md's decision log frames a few
  stances as intentional: **the user grants links, agents cannot self-link**; a linked agent's tools
  see **exactly** its links and nothing else; approvals stay Claude Code's own. Per the maintainer's
  "additions to the core can improve — don't be too strict" rule these are *deliberate today, not
  immutable*, but the grant-by-user-only / linked-only-scope shape is the part to be most careful
  about rather than casually widening.
- **Deliberately open / where it may go.** Nothing else here is fixed. A direction the maintainer
  named: starting agents *and* terminals with **linked environments / configs** from the outset — the
  leash growing from an ad-hoc grant into a way to launch paired agent+terminal contexts. *"We'll
  see."*
- **Do not change:** nothing is off-limits — this is explicitly an area open to change. A future
  agent should preserve the **purpose** (an agent operating through the user's own live shell
  context) but is free to rework the grant model, the in-memory persistence, or the scope if there's
  a good reason. Don't treat the current mechanics as invariants.
