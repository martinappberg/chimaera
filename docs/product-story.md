# The Chimaera product story

Public-messaging decisions and the evidence behind them, as of the 2026-12-10
refresh. This is an editorial guide for anyone writing the README, the website or
a release note; the [feature catalog](features/README.md) owns behavior. The
2026-11-29 and 2026-10-01 versions of this page are in git history.

## Agreed direction

The maintainer decided on 2026-12-10 that the public face has one job: make it
plain why Chimaera is the app a person opens every day for a project. Visitors to
the November page saw good file views and did not understand why they should use
the app.

The headline is **“The agentic workspace for your whole project.”** One sentence
under it carries the whole pitch, with five linked words:

> Run your agents with full project context, point at exactly what to change,
> extend it for your field, and work anywhere.

Each word is one thing the product does, and each gets one section of the page:

- **Run.** The person's own agents, side by side in one project, on the accounts
  they already have. They can message each other.
- **Context.** Every chat starts in the project folder with its files and notes.
  The workspace keeps what each session did, so the project is explained once.
- **Point.** What an agent makes opens as the real file beside the chat, and a
  selection in it becomes the subject of the next message.
- **Extend.** An extension adds a view for the person and tools for the agents on
  the same files.
- **Anywhere.** The workspace runs on the person's computer, an SSH server, or
  inside a Slurm job, and a notebook or app running there opens as a pane.

**The frame stays workspace-first**, and the word is now “agentic workspace”. The
maintainer's own summary is that one app stands in for a notes app, a documents
app, the agents' own desktop apps, an editor with extensions and a terminal
multiplexer. The page says this in categories (“One app in place of five”), and
names no other product.

**The audience is anyone with a project**, not only people who write code. The
maintainer rejected “for code” (“it is for projects more”) and “for documents”
(“vague”). Research, data and document work remains where the examples come
from, because that is where the capabilities nobody else offers are.

### What changed since November, and why

The November page was written for research, data and document work and led with
what opens beside the chat. The survey behind it still stands (below). What
failed was clarity: the page showed views and did not say what a person does
with the app or why. The December page follows a familiar product-page pattern:
one sentence with a few highlighted words, then one section per word, each with
a short claim and a picture of it happening.

## Voice: a workbench, not an AI scientist

Chimaera does no science and sells no agent. It is a tool, in the sense that an
editor or a lab bench is a tool: the person does the work, with the agents they
already use.

- Never describe Chimaera as doing research, making discoveries, speeding up
  science, or acting as a scientist, co-scientist, analyst or assistant. No
  “AI for science”, “AI for biology”, “autonomous” or “end to end”.
- Describe the audience by its work (“a talk”, “a manuscript”, “an analysis”),
  not by a label (“for scientists”, “for researchers”). The words research, data
  and documents are fine as descriptions of work.
- Show work, not file types. An example is a piece of agent work with a person
  steering it: an agent runs an analysis in a cluster job and the figure opens
  beside the chat; the person points at a panel; a second agent turns the result
  into slides and checks them. Verbs carry the examples (run, build, check,
  point, compile), and the outputs appear as what that work produced.
- Keep the homepage general. Draw the work from more than one field. One
  field-specific example (a genome view) appears once, as proof that any field
  can have its own view.
- Extension names (PowerPoint, LaTeX, Typst, GenomeSpy, Manimble, Mycelium,
  Chromium) do not appear in headlines or lead paragraphs. Say what the person
  sees: slides, a paper, genome tracks. Names belong in the extension list, the
  README, the docs, and in short clips made for a specific audience.
- Short, concrete sentences. No em or en dashes. No slogans, no superlatives, no
  “first” or “only”, no comparisons with named products.
- State what works. The page is not a list of caveats, and it is not a roadmap.
- Say what the product does, never what it is not. No “this, not that” framing.
- Sell only what is worth selling. A plain fact every tool shares (the person can
  check what an agent made; the app has notes and documents) is not a selling
  point. Say what the person can do because the agents share the project.
- Labels and examples on the homepage stay general. A label names a kind of work
  anyone has (a terminal, a figure, notes), not a task from one field.
- Show, with few words. One short claim per section and a picture of it.

## What leads, what supports, what stays off the page

**Leads** (nobody else offers these; see the survey):

1. **Slide decks as real PowerPoint files.** A deck opens in the workspace and
   plays its builds, transitions and Morph. The person edits it in place or opens
   the same file in PowerPoint. The agent sees every slide it writes, as pictures.
2. **A view made for your field.** An extension can give a specialist file its own
   view and give the agent tools for the same file. The example is a genome view.
3. **A workspace inside a cluster job.** The whole workspace runs on the compute
   node of a Slurm job the person starts from the app.

**Supports** (real, and worth showing, but others have versions of them): papers
compiled beside their source; tables, spreadsheets and notebooks; pointing at a
passage, cell, region or shape; five agent runtimes under the person's own
accounts; SSH hosts; agents that message each other; switching a conversation
between chat and the agent's own terminal interface.

**Off the story:** the dashboard and the Mastermind. Do not feature or mention
them on the homepage or in the README's story text. The docs page keeps a usage
section for the dashboard; the Mastermind, off by default since 2026-11-30, is on
no public page. The agent browser gets one line in the README and nothing on the
homepage, because agents driving a browser is common.

## Fact sheet

Every claim here was checked against the feature catalog on main on 2026-11-29,
and the features shipped since were added on 2026-12-10.
Write from this list and the linked pages, not from older public copy.

**Agents** ([agents](features/agents.md), [chat](features/chat-mode.md),
[communication](features/agent-communication.md))

- Runs the person's own Claude Code, Codex, Antigravity, Grok Build and Cursor CLI,
  with the accounts, skills and connections on the workspace host. Chimaera
  provides no model and resells nothing. Sign-in and install are offered in the app.
- All five have structured chat. Claude Code, Codex and Antigravity (when its chat
  runs the CLI's own `agy acp`) can switch one conversation between chat and their
  real terminal interface. Every chat agent
  has a Full access mode that runs without approval prompts.
- A thread is a conversation started under an agent for a side task. It nests
  under its parent, can open with the parent's context, and can send its answer
  back up.
- Agents in a workspace can see and message each other. A message can reference
  another agent.
- Chat shows the agent's plan, its loops and goals where the agent has them, and
  context and plan usage where the provider reports it.

**Files and views** ([files and previews](features/files-and-previews.md))

- Opens Markdown (with live editing, linked notes, callouts, math and diagrams),
  PDF, Word, PowerPoint, spreadsheets, CSV and TSV, Parquet, Jupyter notebooks,
  images, video, audio, HTML reports, code in common and research formats, and
  diagram boards.
- Text and Markdown are edited in place.
- Pointing: a code or text selection, a PDF passage or a box on a PDF page, a
  region of an image, table cells or rows, a notebook cell, a moment or range in
  video or audio, a slide, a shape or area on a slide. Each goes to the agent as a
  reference chip in the message.
- An agent's answer can show a file, an HTML page or a slide in place in the chat.

**PowerPoint** (viewer and editing are built in; authoring help is the extension)

- A `.pptx` opens as slides. A show steps through builds click by click, and plays
  entrance, exit and emphasis effects, slide transitions and Morph as motion.
  There is a presenter view, a show window, and a read-only animation timeline.
- Behind an Edit switch: move, resize and retype shapes, reorder slides, delete
  shapes. Edits change only what was touched in the file.
- One button opens the same deck in Microsoft PowerPoint, including a deck on a
  remote host. A change made there is never overwritten silently: when both
  sides changed, the viewer asks which to keep.
- With the PowerPoint extension, an agent sees its slides as pictures (including
  each build), reads every shape and its animation, is told what changed in the
  file since it last looked, runs a deck check, and builds on curated themes or
  the person's own template.

**Extensions** ([extensions](features/plugins.md), [web views](features/web-views.md))

- An extension is a WebAssembly component that runs in a sandbox, is installed
  per host and switched on per workspace, and states what it can do. It can add
  a view for the person and tools for the agents, for the same files.
- First-party, each installed on a click: Writing (LaTeX, Typst: PDF beside the
  source, errors marked in the source, a compile tool for agents, the compiler
  installed for you), Presentations (PowerPoint; Manimble decks as slides beside
  their code), Biology (genome views of BAM, VCF, BigWig, BigBed, GFF3 and FASTA
  files; the agent reads file headers, checks a view, and knows where the person
  is looking; a locus written in chat opens the view there), Knowledge (project
  memory agents record as they work, browsable in the workspace), Agent tools (a
  headless browser for hosts that have none).
- Anyone can write one; the [authoring guide](agent-guides/plugins.md) is written
  for people and for agents.
- The Extensions view also lists the agents' own plugins, skills and connections.

**Where it runs** ([remote](features/remote-connect.md), [clusters](features/compute.md),
[browser panes](features/browser-pane.md), [environment](features/environment.md))

- Local folders on macOS, Linux and Windows (beta, through WSL2).
- A remote host through the person's existing SSH configuration. Chimaera
  installs its server there with no root access and no containers, and opens the
  workspace through a tunnel. Files, agents and tools run on that host.
- On a Slurm cluster, nothing of Chimaera's stays running on the login node. The
  person starts a job from the app and opens workspaces on its compute node,
  several per job.
- A web app running on the host or on the compute node (Jupyter, marimo,
  Streamlit) opens as a pane, with no port forwarding to set up.
- Startup commands per host, workspace or launch (`module load`, `conda activate`)
  run before each shell or agent.
- Closing a window or losing the connection leaves the work running while its host
  and server stay up. A job's work is bounded by its allocation.

**Also true** ([terminals](features/terminals.md), [git](features/git.md),
[session history](features/session-history.md), [timeline](features/timeline-and-knowledge.md))

- Terminals that persist and reconnect. An agent can be given a specific terminal,
  with its commands visible to the person.
- Git status, diffs, history and worktrees, and a chat started on its own branch
  and worktree. There is no commit or push interface.
- A record of each agent session and what it changed, with or without Git, and a
  Timeline of activity in the workspace.
- Agents can see and drive web pages to check their own work.
- System notifications, with Chimaera's own sounds, when an agent finishes, waits
  on the person, stops on an error or a limit, or sends a message
  ([notifications](features/notifications.md)).
- kai, a small workspace assistant that knows what is running, what is open and
  what is selected, and hands real work to an agent ([assistant](features/assistant.md)).
- Open source under AGPL-3.0. One Rust binary serves the same interface locally,
  remotely and in the native app.

**Do not claim:** that work survives the host sleeping or that every process
survives a restart; that billing matches any provider's terminal pricing; commit,
push or pull-request features; a mobile app; Gemini as a launchable agent; PBS or
LSF workspaces (they are detected, Slurm is what runs).

## Page structure

The homepage as built in the 2026-12-10 refresh, top to bottom. The README tells
the same story in scannable form and then covers everything in the fact sheet;
the docs page explains setup and use.

1. **Hero.** Left-aligned on the page edge: the headline as the large type, the
   five-word sentence under it at lead-paragraph size, then the download action
   in a row with one line of facts (free and open source, version, platform).
   Below them a scripted workspace plays one scene per highlighted word, and the
   word being shown is marked. Clicking a word jumps to its scene. The scenes: an
   agent runs a cluster job in a terminal; an agent says who is working on what
   and messages another agent; a boxed figure panel becomes a reference; a marked genome region
   becomes a reference; a notebook running in the job opens as a pane.
2. **One section per word**, all in one shape, with a short claim on the left and
   a picture on the right: run, context, point, extend, where it runs. Context
   shows four cards (session record, timeline, project memory, kai). Where it
   runs shows the three hosts.
3. **Extensions.** What an extension is, the first-party list by name, and
   building your own.
4. **One app in place of five.** Six cards that sum up what the one window takes
   over, each linking to its docs section.
5. **Download.**
6. **Questions.**

Decisions the maintainer made while it was built, so the next pass keeps them:

- The headline is “The agentic workspace for your whole project.” The sentence
  under it starts “Run your agents”, and “for your field” stays (“use case” and
  “task” were considered and dropped).
- The hero is left-aligned, with the headline larger than the sentence. A
  centered stack of headline, paragraph and button was rejected as generic.
- Every picture of the app on the homepage is drawn in the scripted workspace's
  style. Real captures were tried in the hero and in the sections and rejected
  as dense and messy.
- The hero demo has one scene per highlighted word and no more. The context scene
  shows agents knowing who is working on what and messaging each other; a notes
  file being read was rejected as something every tool does.
- The top bar has an outlined Download that appears once the hero's own button
  has scrolled away, and a GitHub button that shows the live star count. One
  solid download button is visible at a time, in a neutral colour.
- The page says “free and open source” next to the download.
- No small labels above headings, and no lines that explain the page itself.
  Every sentence states something the product does, with the real nouns.
- “Your agents”, never “several agents” or “every agent”.
- kai appears once, as a card in the context section.
- The extensions heading is the maintainer's: rich, agent-first extensions you
  can customize. The where-it-runs heading is also the maintainer's.
- The scripted workspace uses one fictional sample project, never anyone's real
  work.

The docs page describes the dashboard in a usage section; the dashboard appears
nowhere in the story text of the homepage or the README. The Mastermind was retired behind
a setting on 2026-11-30 (#447) and is not described on any public page.

Short clips for social posts are a separate piece of work once the PowerPoint
program has landed: one feature and one audience each (the cluster workspace, the
genome view, PowerPoint), where the specific names are an advantage.

## Competitive check, November 2026

Read from live product pages, docs and repositories on 2026-11-28 and 29 by a
research agent, and not re-verified by a person. Recheck before repeating any of
it. None of it is published: the public pages name no other product.

Offered by several projects, so stated generally it sets nobody apart: the
person's own agent CLIs and subscriptions across many vendors; parallel sessions
in Git worktrees with diff review; SSH hosts with a server installed for you;
agents that message or delegate across vendors; moving a conversation between a
chat view and the agent's terminal; read-only previews of PDF, Office files and
notebooks; pointing at a region of a preview; LaTeX source beside its PDF; an
embedded browser the agent can drive; sandboxed plugins that add panels; a mobile
companion.

Found nowhere else: a full workspace inside a scheduler job; PowerPoint decks
edited in place with builds and transitions playing, and an agent that sees them;
an extension that adds a field-specific view together with agent tools for the
same file; a multi-vendor workbench aimed at research, data and document work.
The products aimed at general knowledge work are each tied to one vendor's agent.

## Maintenance

Keep the headline and core story aligned across the README, homepage and usage
docs, and update the versioned social image when the headline changes. Tie every
claim to the catalog and the code. When a lead capability gains a rival, move it
to the supporting tier rather than defending it with qualifiers. Revisit the
direction with the maintainer when the product or the field changes substantially.
