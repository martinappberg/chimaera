# The dashboard, rebuilt on what already exists

> **Dated design record (2026-11-29).** Decisions from the maintainer's design
> session that day, and the contract the build lanes worked from. Use
> [the workspace dashboard](../features/dashboard.md) for current behavior.
> It supersedes the surface described in
> [agent-dashboard-plan.md](agent-dashboard-plan.md) and §3 of
> [timeline-knowledge-plugins-plan.md](timeline-knowledge-plugins-plan.md); the
> Mastermind's daemon side described there is kept, switched off by default.

## Why

The dashboard owned nothing. Each of its sections was a shorter copy of another
surface: Now repeated the rail, Since you left repeated the Timeline, Where
things stand repeated Knowledge. The maintainer, 2026-11-29: "one doesn't
really work with stuff like that anymore", and "I am certain nobody uses" the
Mastermind.

The rebuilt page still owns almost nothing, on purpose. It gathers what the
workspace already records, so nothing on it can drift from the surface it came
from. One thing is new: agents can leave **open items**.

## Decisions (maintainer, 2026-11-29)

1. **Five sections, each absent when empty**, in this order: Open, Running,
   To do, Recent, Outputs. No placeholders, no prompts to set anything up.
2. **No project goal.** A goal belongs to the chat doing the work (Claude's
   `/goal`, a Codex goal). Several goals are several cards. "Nothing should be
   contingent on that"; a project without a goal still has a full dashboard.
3. **No project task list in core.** Running work is each chat's own task list.
   A project-wide list is the knowledge plugin's to-dos, read as written, shown
   only while a knowledge plugin is on.
4. **Open items are notes, not questions.** One agent tool. An open item waits
   on the user and carries the agent's recommendation; answering is a reply in
   the chat. No settle buttons: "this is not a control board", "we don't want
   too many moving parts". The list ends with its chat. Permissions and direct
   questions keep today's cards and behavior.
5. **An open item must explain itself.** What depends on the choice, what the
   agent is going with and why, and what the alternative would mean. The tool
   refuses an item without them. ("They explain that poorly, the why and the
   how.")
6. **Every open item is traceable.** From the row you can open the chat at the
   message where the item was first raised, and at its latest version when it
   changed.
7. **Outputs show what agents chose to show.** The grid shows the files an
   agent embedded in an answer, and one result an agent may highlight
   (`highlight_result`) leads it. A file a turn merely wrote or edited is not
   a tile. Old ones rotate off. The user can keep or remove a tile. The
   dashboard resolves each path when it draws, so nothing stored can go
   stale. *Revised 2026-11-30.* The first build tiled every file a turn
   wrote, and a chat that edited the project's docs filled the grid with
   them. The maintainer: "Dashboard files was supposed to be a suggestion to
   put something interesting, like an interesting result for the project or
   something?? not all"; agents "should also be allowed to like highlight
   something big that is cool maybe? as a suggestion. Like we don't want to
   steer too much and like force outputs … like a dashboard needs to be
   something you want to see." So the highlight tool is permission in its own
   description only, never an instruction.
8. **What changed since the last look** is a dot on the thing that changed and
   the Recent list. There is no separate section for it.
9. **The dashboard shows work and never starts it.** Suggested tasks and
   nested session chats are a separate, later feature.
10. **The Mastermind is retired, not deleted.** Its entry points are hidden and
    its daemon tier is off unless `mastermind.enabled` is set. The code, routes
    and wire fields stay: it is the planned entry point for consolidating many
    projects in the Pro workflow and a phone app.
11. **Opt-out, not ask-and-allow.** `agents.openItems.enabled` (default on)
    removes the tool.
12. **Open items show at the end of the agent's answer.** That is where agents
    put them anyway, "so we don't interfere with how normal agent interactions
    work too much". The pinned card stays so that an earlier item is not
    forgotten while one of them is being discussed.
13. **A recommendation is not a decision, and nothing pushes agents to
    settle.** An open item says "Recommended". Items leave the list the way
    tasks leave a task list: the agent sends the list without one once it is
    answered (in the user's own words, however they put it) or no longer
    applies, for instance after a new direction. Such an item simply
    disappears; the answer that raised it stays in the transcript as the
    trace. Only a choice the agent says it made itself (`state: "decided"`,
    never asked for) is shown, once, as a quiet "went with" line. "I don't
    want to steer the agent into settling things that are open … just so
    that things are working like normal chat transcripts work today."
14. **Open is one line per chat on the dashboard.** A chat's items unfold in
    place. With twelve items across five chats the section is five lines.
15. **Replies are editable tags.** Reply and Reply to all put one tag per item
    into the composer, each followed by the user's own words; selecting text in
    an answer offers the same as a quote tag. The tags are ordinary text in the
    draft, drawn as pills, as mentions are.
16. **One output can lead.** A picture an agent embedded in its answer may take
    a larger tile. Nobody has to choose it.
17. **The chat's own type, no small boxes.** Open items read like the answer:
    the same size, colour and line height as the agent's prose, one
    paragraph per question. The unfolded Open card grows with its items
    instead of scrolling inside a small box (Martin: the small scrollable
    card "is the bad one").
18. **The recommendation is clear but quiet; options are a free list;
    nothing is forced.** A choice need not be binary: an item may name up to five
    other options, each with a short note. At the end of the answer the
    recommendation is an ordinary sentence led by a small "Recommended" tag
    (the reply tag's look), the pick in bold with its reason; a first build
    gave it an accent rule and a label column, which "kinda sticks out"
    (Martin: "We want it to at least look and feel like the rest of the
    transcript"); the card and dashboard keep it short with a
    "more" link to where the agent laid it out. Only the question and the
    pick are required: "let's not force it … It could also just mention it
    shorter." Replies stay free text. (A Codex test chat first listed its
    choices as a table in its reply and called the tool only when asked:
    the instruction sentence was where Codex does not read, and now opens
    the instructions with the plan paragraph.)

Model for all of it: the chat's task list (`update_plan`), which works because
the agent restates the whole list as part of its work and it dies with the chat.

## The page

Wide windows: a left column (460 to 520 px) with Open, Running, To do and
Recent, and Outputs as a grid on the right. Narrow panes: one column in that
order. The header keeps the workspace name, the branch chip and the compute
chip.

| Section | Rows | Source |
|---|---|---|
| Open | Permissions and questions (answered in place, as before), wake requests, agents' open items, the knowledge plugin's asks | roster, chat pool, comms store, Knowledge |
| Running | Each live agent, whoever worked latest first: name, the step in progress, task progress that unfolds to the task list; Slurm jobs; a one-line terminal count | roster (`plan` with its `steps`, `goal`), Timeline, compute store |
| To do | The knowledge provider's open to-dos, status words as written | Knowledge |
| Recent | The newest Timeline groups, one line each, a dot on the unseen ones | Timeline store |
| Outputs | The files agents showed in their answers, led by a highlighted one | Timeline (`evidence.shown`, `highlight` entries) |

Limits that keep it from swamping: Open shows every blocking row, then one
line per chat with open items (its first question and a count), which unfolds
in place. Running shows one row per agent (`dashboard.cardDensity:
"comfortable"` draws cards instead), ten rows then "N more". To do shows
three then a link. Recent shows four. Outputs shows nine. A fold never hides
a single row; only idle agents fold. A first build folded at six rows and hid
the one agent that was working, so a row now carries the step in progress
and the fold moved to ten.

*Revised 2026-11-30.* Running first kept the order the agents started in, and
showed cards for up to three. The maintainer: "one probably wants to be able
to expand the todo in progress of current chats, and just have 'idle' ones
that you can expand. So it sorts after whoever did something latest". Now the
agents working lead, then the rest by their newest turn; a row's `done/total`
is a button that unfolds its task list under it (kept while the page is
open), and an idle chat is one quiet line.

A row is one line, hover or not. An open item expands in place to its
explanation, a reply field and the links into the chat. Reply to all opens a
small reply box on the dashboard with a tag per item; it sends to that chat or
continues in it.

## Open items

### The tool

`open_items` in the Chimaera MCP, every chat session, pre-allowed like
`update_plan`. Terminal sessions are refused (no transcript). The call carries
the whole list; `[]` clears it.

```json
{"items": [{
  "id": "batch-correction",
  "question": "Which batch correction?",
  "why": "Batches 1 and 2 still separate by donor, so clusters would follow donors.",
  "pick": "Harmony",
  "because": "It keeps the rare populations apart and runs on CPU in minutes.",
  "options": [
    {"name": "scVI", "note": "Mixes better, but needs a GPU job of about two hours."},
    {"name": "ComBat", "note": "Fast, but flattens real differences between conditions."},
    "Leave uncorrected"
  ]
}]}
```

- At most 5 items. Only `id` (up to 40 characters), `question` (120) and
  `pick` (80) are required. `why` and `because` (240 each) and `options` (at
  most 5, each a bare name or `{name, note?}`: name 80, note 160, never the
  pick and never repeated) are added only when they help; a simple choice is
  the question and the pick.
- `id` is the agent's own stable name for the item. The same `id` in the next
  call is the same item.
- The daemon stamps `raised_ms` when an `id` first appears and `updated_ms`
  when its text changes. A call that changes nothing journals nothing.
- `pick` is a recommendation. An `id` the next call leaves out closes: the
  item was answered or no longer applies. The tool says so and nothing more;
  it never tells an agent to decide on the user's behalf. An item an agent
  sends with the optional `"state": "decided"` is a choice it says it made
  itself: recorded once and not kept in the list.

### The wire

- Chat journal event, daemon-authored through `annotate`:
  `{"type":"open_items","items":[{id, question, pick, why?, because?, options?, raised_ms, updated_ms}]}`
  (`options`: `[{name, note?}]`; absent fields are left off the wire).
  The event also carries `closed` when the call closed anything:
  `[{id, question, pick, because?, options?, decided, raised_ms}]`.
  `decided` is true when the agent said what it went with and false when it
  only left the item out, in which case `pick` is the last recommendation and
  the UI does not present it as the outcome.
- Roster: a chat row gains `open_items` (the same objects; `null` when empty)
  and `plan` (`{done, total, current?, next?, steps?}`, `steps` the first 16
  `{text, status}`; `null` without a plan). Both fold from
  journal events into `ChatInfo`, are seeded again when a chat resumes (a
  daemon restart, a relaunch), and clear when the chat exits. A fork and a
  fresh conversation start with neither.
- Timeline: an episode's `evidence` gains `outputs`, at most 12 paths
  (below), workspace-relative under the workspace root and absolute outside
  it, as `files` already is, and `shown`, `[{path, caption?}]`: the outputs
  the turn embedded in its answer, with the caption it gave.
- Timeline: a `highlight` entry (2026-11-30), `highlight: {path, caption}`
  and the caption as its `title`, written by `highlight_result`.

All of these are additive. The wire fixtures change in the same PR.

### In the chat

- A pinned **Open** card above the composer, built like the Tasks card. One
  line per item in the chat's body type: the question and the pick led by a
  small "Recommended" tag. It joins the folded work strip as its own kind. Unfolded, it
  grows with its items (at most about half the chat pane, then the card
  scrolls as a whole); a click opens one item's reasons as a paragraph, with
  quiet "Reply · asked at …" links. A first build unfolded into a small box
  that scrolled inside itself, in smaller text, with a chevron per row.
- When a turn ends, the answer closes with a **Left open for you** block in
  the answer's own type: one paragraph per item the turn raised or changed
  (the question in bold, the "Recommended" tag and the pick, why, and what the alternative
  means, then a quiet Reply), the label noting "N more from earlier" when
  others are still open. An item the agent says it decided gets one muted
  "went with" line with a tick; an item that was answered or no longer
  applies gets nothing. A first build drew a quiet line at the moment of the
  tool call instead; that put the items above the answer they belong to. The
  tool call itself draws no row.
- **Reply** and **Reply to all** put a tag per item into the composer. A sent
  reply keeps the tag as a pill in the user's bubble; the agent receives the
  quoted question and its recommendation. Selecting text in an answer shows
  only a small comment icon at the end of the selection; a click opens the
  reply box there, so nothing covers the text uninvited. The links scroll the transcript to
  the block that lists the item; when it has been trimmed from a very long
  chat, the link says so.

## Outputs

An episode records the files its turn produced that a person looks at or opens:
figures, HTML reports, PDFs, tables, notebooks, documents. It takes them from
the turn's edit tools and from paths the turn's commands and prose mention,
kept only when the file exists and was modified inside the turn (the rule the
chat's "Written this turn" block already uses). A file counts when its real
path is under the workspace root or under the folder the chat works in (a
worktree may sit outside the root), and never when it is in a hidden folder,
`node_modules` or a folder machinery keeps its own copies in. The grid lists
the newest distinct paths. The grid tiles only the ones the turn's answer
embedded (`shown`), plus what the user kept (2026-11-30, above). Keep and
remove are per browser profile, like the last-look mark; a removed file
returns when a later turn shows it again.

One tile leads, four times the size: the newest result an agent highlighted
(`highlight_result`: a viewable file under the workspace or the chat's
folder, outside hidden folders, with a one-line caption; a handful an hour
per chat), whatever its kind; else the newest picture an agent embedded in
its answer (its caption becomes the tile's title); else the picture the user
kept most recently. Without one every tile is the same size.

## The Mastermind

`mastermind.enabled` (daemon scope, default off). Off means: no panel, corner
icon, shortcut or Quick Open entry; no Mastermind tier in the MCP; workers are
not offered a Mastermind to message; a bound Mastermind is never woken, is not
restarted with the daemon, and is stopped if it was running when the setting
went off (a hidden session could otherwise keep running billed turns).
Bindings, routes, wire fields and the session filters are untouched, so
turning it on brings it back. The dashboard's own "Ask the Mastermind" pill is
gone either way; while the setting is on, the ways in are the corner icon, the
shortcut, Quick Open and the blank state's spawner.

## Not built here

- Starting work from the dashboard (suggested tasks, nested session chats).
- A project-level list or headline in core.
- Open items for terminal (TUI) sessions.
