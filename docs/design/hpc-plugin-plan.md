# HPC plugin — the compute a workspace can use, and what agents know about it

> **Proposal, nothing built.** Written 2026-12-08 from a design conversation
> with the maintainer; revision 2 the same day, after he described the shape
> he had in mind (§2). Section 10 lists the decisions, section 11 what has
> not been checked. For what ships today see
> [compute](../features/compute.md) and
> [remote connections](../features/remote-connect.md); for the cluster model
> see [cluster workspaces](hpc-portal-plan.md).

## 1. Why

The work stays in one workspace, but the compute it can use is in several
places: a cluster with the big CPU partitions, another with free GPUs, a lab
server. Agents can use them from their own terminals, and each new chat
starts knowing nothing about any of it: which hosts this project uses, which
account to charge, what the rules are there, where the data lives, how to
copy it across. The user explains it again, or the agent finds out by
failing.

The user has the mirror problem: no one place that says what is connected
right now and what is running where.

## 2. The idea

The maintainer's description, 2026-12-08: from within a workspace you may
keep several remotes and clusters; "this information is shared so they know
what is open and what it is, what different accounts, compute, rules, what
data lives where and what you can use, how you would copy over (just so the
agents know this, they should still use their own terminal, this is only for
context)", and "a clear view of what is connected right now". It is an
extension, "not in the product that everyone uses".

So the plugin is three things, all per workspace:

1. **A list of remotes** this workspace works with, and whether each is
   connected right now.
2. **A profile for each remote**: what it is, and how this user and this
   project use it. Agents read it and add to it.
3. **Slurm jobs** on each remote that has Slurm: what is running, what
   finished, what it used.

He was explicit about the point: it is so agents know what **compute** they
can use elsewhere, "NOT that you could inspect data from other hosts". The
project and its files stay where they are.

It gives agents knowledge and gives the user a view. It does not act for
them: agents submit, copy and cancel with their own commands in their own
terminals.

## 3. Principles

The rules in [cluster workspaces §2](hpc-portal-plan.md#2-principles-review-criteria-for-every-change-here)
hold here: nothing of ours keeps running on a login node, nothing
site-specific, probe and say "not supported here", at least 60 s between
scheduler checks, plain words. Added:

1. **Context, not control.** No tool here submits, copies or cancels for an
   agent. The plugin tells agents what is true; they act with the remote's
   own commands.
2. **Nothing to fill in.** A profile starts filled from what can be read,
   and agents keep it as they learn. The user can read and edit all of it.
3. **The user decides what a workspace reaches.** A remote is in the list
   because the user put it there, and the view always shows what is
   connected.
4. **Connections are held only from the user's own machine** (§6).
5. **Invisible unless installed.** Nothing in the core product changes for
   people without the plugin.

## 4. What the user sees

One view in the workspace, **HPC**.

**Remotes** — one row each: its name, what it is (`Slurm cluster`,
`server`), `connected` or `not connected`, and one line of what is there
(`3 jobs running · 1 waiting`). **Add a remote…** picks from the hosts the
app already knows; nothing is typed.

A row opens to two parts.

**Profile** — a short page in three headings, each a few lines:

| Heading | Examples |
|---|---|
| Compute | partitions and their limits, GPUs, the accounts you can charge, what you usually ask for |
| Rules | the cluster's own rules for agents, and yours |
| Getting work there | where to put inputs and results on that remote (scratch, and when it is purged), and how to copy to and from it |

Each line shows where it came from (`from the cluster`, `from your job
history`, `you`, `learned 3 Dec`) and can be edited or removed.

**Slurm jobs** (Slurm remotes only) — the view sketched in conversation:

- *Running and waiting*: name, Slurm id, one status line in the cluster
  page's words (`Running on node-12 · 2 h 10 min left`, `Waiting for a node ·
  Slurm estimates 2:20 pm`), **Log** and **Cancel**. An array job is one row
  with counts.
- *Finished*: how it ended in plain words, how long it ran, and what it used
  against what it asked for (`used 6 of 64 GB · 2 of 16 CPUs`).
- Jobs whose working folder belongs to this project come first; the user's
  other jobs on that remote follow as one quiet count that opens to a list.

No notifications (§10). **Cancel** is the user's button; agents use
`scancel` themselves.

## 5. What agents get

**A short paragraph at the start of each chat**: the remotes this workspace
works with, which are connected, and one line on each. The full profile is
one tool call away, so the paragraph stays small.

**Three tools**, all reading or note-taking:

| Tool | What it does |
|---|---|
| `remotes` | the list, connection state, and each remote's profile |
| `remote_jobs` | a Slurm remote's jobs from the shared 60 s answer, saying how old it is; one job in full, with what it used |
| `remote_note` | adds one dated line to a profile heading |

The paragraph tells agents three things: use your own terminal for
everything you do on a remote; ask `remote_jobs` instead of looping on
`squeue`; and when you learn something about a remote that the next chat
would need (a refused partition, a job that ran out of memory, where a
dataset turned out to live), write it down with `remote_note`.

## 6. Connections

The app already keeps one signed-in ssh connection per host, and every
Chimaera command to that host rides it, so the user signs in once. The
plugin shows that state; it does not open connections of its own.

- **In a workspace on the user's own machine,** a remote is `connected`
  while the app holds its connection. The plugin's own reads (the queue, the
  facts that seed a profile) ride it, at the 60 s floor, as short commands
  that exit. They never prompt and never open a fresh sign-in: with no
  connection the row says `not connected` and shows what it last knew.
- **In a workspace inside a cluster job,** the plugin reads that cluster's
  scheduler directly, as today's daemon does. Other remotes in the list are
  context only: their profiles are there, nothing is held open from the
  cluster to them. A connection kept alive from one cluster to another is
  the unattended access clusters prohibit.
- **Agents' own ssh.** Whether an agent's `ssh <remote>` in its terminal
  rides the app's signed-in connection is a real decision, not a detail
  (§10): it saves a sign-in prompt every time, and it means adding a remote
  to a workspace hands that workspace's agents a signed-in door to it.

## 7. Profiles

- **Seeded, never an empty form.** On a Slurm remote, Compute fills from one
  read of what the cluster reports (partitions, limits, GPUs, accounts) and
  one read of the user's job history in accounting: the partitions they use,
  the time and memory they usually ask for, what those jobs actually used.
  Rules fills from the cluster's published rules for agents where the user
  has pointed at one. Getting work there starts empty and fills from what
  the user says in chat and what agents find.
- **Agents keep it.** One dated line per lesson, capped per heading; the
  oldest learned lines drop first, the user's own lines never drop. The user
  can switch agent writing off.
- **Rules outrank notes.** The agent text says so.
- **Two layers.** What is true of the remote (Compute, Rules) is the same in
  every workspace that uses it; what is true of this project there
  (Getting work there) is the workspace's own. Stage 1 keeps both per workspace;
  sharing the first layer across workspaces is stage 3.

## 8. How it is built

A first-party, privileged workbench plugin in its own repository, curated in
`plugins/plugins.lock`.

| Piece | Where | Note |
|---|---|---|
| The HPC view, the three tools, the chat paragraph | the plugin | a `ui/1` view; instructions and a session-start line |
| Profiles | the plugin's output folder, one small file per remote | readable text; outside the repository, so nothing lands in the project's git |
| The queue answer, kept 60 s; finished jobs' final records | the plugin's state | asked only while the view shows or a tool is called |
| Scheduler reads inside a cluster job | plugin programs `squeue`, `sacct`, `scancel` | short commands on the workspace's own compute node |
| Reads on another remote from the user's machine | plugin program `ssh`, riding the app's connection | **needs a host change**: today a plugin cannot see the app's hosts or use its connection |

**Host additions**, kept as small as they can be:

1. The list of hosts the app knows, and whether each is connected, readable
   by the plugin.
2. A way for the plugin's `ssh` reads to use the app's connection to a host
   in the workspace's list, and to fail without prompting when there is
   none.
3. Stage 3 only: a place for a plugin to keep something across workspaces.

Limits of the interface that shape this: a plugin's program runs at most
600 s and one at a time (fine for these reads, and one more reason the
plugin copies nothing itself); its file reads stop at the workspace folder,
so **Log** opens a file inside the workspace and shows a path otherwise.

## 9. Stages

1. **Remotes and profiles.** The view's list, the profile pages, the chat
   paragraph, `remotes` and `remote_note`. Inside a cluster job this needs
   no host change (it describes the cluster it is on, and the user adds
   others as context). On the user's own machine it needs host additions 1
   and 2 for connection state and seeding.
2. **Slurm jobs.** The jobs part of the view and `remote_jobs`.
3. **Shared across workspaces.** The remote-level layer of a profile shared
   between workspaces on the same machine. The later Pro feature, agents
   talking between workspaces, would read the same thing; it is not designed
   here.

## 10. Decisions

The maintainer's, 2026-12-08:

- **It is an extension**, per workspace, not part of the core product.
- **Context only.** Agents use their own terminals; the plugin gives them
  knowledge, not actions.
- **No notifications** for these jobs: agents submit many, and a notice for
  each would be noise.
- **Not knowing which chat started a job is fine.** Nothing is built to find
  out; jobs are matched to the project by working folder only.
- **Both the notes and the jobs view are wanted.**
- **It is about compute, not data.** No inspecting files on other hosts.
- **Agents talking across workspaces comes later**, separately.

Proposed, not yet confirmed by him:

- The view is called **HPC**; its jobs part **Slurm jobs**.
- Profiles are per workspace first, shared across workspaces later (§7).
- No held connection from inside a cluster job to another remote (§6).

Open:

- **Do agents' own `ssh` commands ride the app's signed-in connection?**
  (§6.) Convenient, and a real grant of access. If yes, it wants a visible
  switch per remote and per workspace.

## 11. To check

- How the app's connection can be offered to a plugin's `ssh` read without
  ever causing a new sign-in, including after sleep and on a host whose
  login nodes rotate.
- How far back `sacct` reaches for seeding, and what Compute says where
  accounting is off.
- Which field gives a job's output file, for running and finished jobs,
  across the Slurm versions in use.
- Array jobs and job steps in the queue format: one row per array without
  asking the scheduler again.
- That a compute node can run `squeue`, `sacct` and `scancel`.

## 12. What this is not

- **Not a remote controller.** It steers nothing and holds nothing open on
  anyone's behalf beyond the connections the app already keeps.
- **Not a second way to start Chimaera jobs.** Those stay on the cluster
  page.
- **Not a window onto other hosts' files.** Nothing here browses, previews
  or reads data on another remote.
- **Not sync.** Nothing copies or watches files.
- **Not a scheduler abstraction.** Slurm only, with its calls in one module
  so another scheduler could follow.
- **Not monitoring.** No charts, node views or fair-share explorer.
