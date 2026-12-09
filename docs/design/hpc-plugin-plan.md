# HPC plugin — the compute a workspace can use, and what agents know about it

> **Proposal, nothing built.** Written 2026-12-08 from a design conversation
> with the maintainer; revision 2 the same day, after he described the shape
> he had in mind (§2), revisions 3 and 4 after his limits on it (§6, §7). Section 10 lists the decisions, section 11 what has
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

1. **Which of the user's remotes this project may use,** and whether each
   is connected right now.
2. **Notes for each remote**: one page shared by every project that uses it,
   one for this project. Agents read them and add to them.
3. **Slurm jobs** on the cluster the workspace is on: what is running, what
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
2. **Never automatic.** Chimaera reaches no other host on its own (§6).
3. **The user decides what a project may use,** by adding a remote to it.
4. **Loose, not a form.** Notes are free text the user and agents write.
5. **Invisible unless installed.** Nothing in the core product changes for
   people without the plugin.

## 4. What the user sees

The model is two sentences: **your remotes are yours, with one page of notes
each; a project lists the ones it uses.**

One view in the workspace, **HPC**. It lists only the remotes added to this
project, so hosts the user works on for other things never appear here. It
starts empty, with one line and **Add a remote…**, which picks from the
hosts the app already knows (nothing is typed). One row each:

- its name and what it is (`Slurm cluster`, `server`);
- `connected` while the app holds a signed-in connection to it;
- **Remove from this project** in its menu.

Adding a remote to a project means two things, said once in the picker
(`Agents in this project may use this remote, through your connection when
it is open.`):

- agents in this project are told it exists and get its notes (§5);
- while it is connected, an agent's own `ssh` to it uses that signed-in
  connection, so nobody is asked to sign in again (§6).

Remotes that are not in the list are never mentioned to the project's
agents.

A row opens to two text boxes, both free text:

| Box | Is | Seen by |
|---|---|---|
| **About this remote** | what compute is there, accounts, the rules, how to copy to and from it | every project that uses the remote |
| **In this project** | which account this work charges, where its inputs and results go | this project only |

No fixed form in either. The user edits them like any text; agents add
dated lines at the end.

**Slurm jobs** — for the cluster this workspace is on (§6):

- *Running and waiting*: name, Slurm id, one status line in the cluster
  page's words (`Running on node-12 · 2 h 10 min left`, `Waiting for a node ·
  Slurm estimates 2:20 pm`), **Log** and **Cancel**. An array job is one row
  with counts.
- *Finished*: how it ended in plain words, how long it ran, and what it used
  against what it asked for (`used 6 of 64 GB · 2 of 16 CPUs`).
- Jobs whose working folder belongs to this project come first; the user's
  other jobs follow as one quiet count that opens to a list.

No notifications (§10). **Cancel** is the user's button; agents use
`scancel` themselves.

## 5. What agents get

**A short paragraph at the start of each chat**, so a newly started agent
knows at once: the remotes this project may use, one line on each, whether
each is connected, and that the notes are one tool call away. Remotes not in the
project's list are not mentioned.

**Three tools**, all reading or note-taking:

| Tool | What it does |
|---|---|
| `remotes` | the project's remotes, with both notes for each |
| `remote_note` | adds one dated line: about the remote in general, or about this project's use of it |
| `slurm_jobs` | this cluster's jobs from the shared 60 s answer, saying how old it is; one job in full, with what it used |

The paragraph tells agents: use your own terminal for everything you do on a
remote; follow the rules in its notes; and when you learn something the next
chat would need, write it down — a refused partition or a memory limit under
the remote, an account or a results folder under the project.

**Filling the notes is an agent's job, when asked.** The user says "look at
what this cluster offers and write it down", in any chat. The agent works
from its own terminal, where the user sees every command, and records what
it finds with `remote_note`. Nothing fills in by itself.

## 6. Connections

The maintainer's rule, 2026-12-08: using a connection "should never be
automatic from chimaera".

- **The plugin itself contacts nothing.** It shows whether the app is
  connected; it runs no command on another host and opens no connection.
- **Adding is the permission.** With a remote in the project's list and
  connected, an agent's `ssh <remote>` from this project rides the
  user's signed-in connection. Not in the list, or not connected, it is an
  ordinary sign-in like any terminal's. The user opened the connection and
  the user added the remote to the project; nothing else grants it.
- **Only from the user's own machine.** The app's connections live there. In
  a workspace inside a cluster job, a listed remote gives agents its
  notes and nothing more: no connection is held from one cluster to another.
- **The one thing the plugin reads** is the scheduler of the cluster the
  workspace itself runs on, with short local commands at the 60 s floor,
  only while the view shows or an agent asks, as today's daemon does for the
  rail chip. A workspace on the user's own machine has no local scheduler,
  so it has no jobs part.

## 7. Where things are kept

- **Remotes and "About this remote"** belong to the user, kept by the app
  beside its list of hosts. One copy, whichever project edits it.
- **The project's list and "In this project"** belong to the workspace.
- A workspace can live on another host than the app (inside a cluster job),
  so the app hands that workspace the notes of its listed remotes while
  a window is open on it, and collects the lines agents added there. Lines
  are dated and only ever appended by agents, so two projects adding to the
  same remote never conflict.

This is the only layering: one shared page, one project page. There is no
inheritance and nothing to configure.

## 8. How it is built

A first-party workbench plugin in its own repository, curated in
`plugins/plugins.lock`, plus three small host additions it cannot do
without.

| Piece | Where |
|---|---|
| The HPC view, the three tools, the chat paragraph | the plugin |
| The project's list and "In this project" | the plugin's output folder for the workspace |
| The queue answer, kept 60 s; finished jobs' final records | the plugin's state |
| Scheduler reads | plugin programs `squeue`, `sacct`, `scancel`, on the workspace's own compute node |

Host additions:

1. **The app's hosts and their connected state**, readable by the plugin.
2. **"About this remote" kept by the app** and passed to and from a
   workspace's plugin (§7).
3. **Agents' `ssh` riding the app's connection** for a remote in the project's list,
   in a workspace on the user's machine (§6).

The jobs part makes the plugin privileged (it runs programs). A plugin's
file reads stop at the workspace folder, so **Log** opens a file inside the
workspace and shows a path otherwise.

## 9. Stages

1. **The project's remotes and both notes.** The list, the chat paragraph,
   `remotes` and `remote_note`. Host additions 1 and 2.
2. **Sharing the connection.** Host addition 3. Separate because it is the
   one step that grants access, and deserves its own review.
3. **Slurm jobs.** The jobs part of the view and `slurm_jobs`, in a
   workspace on a cluster. No host change. Verified live on a real cluster.

Stages 1 and 3 do not depend on each other and can ship in either order.

## 10. Decisions

The maintainer's, 2026-12-08:

- **It is an extension**, not part of the core product.
- **Context first.** What matters most is that agents started in a project
  know which remotes they may use.
- **Agents use their own terminals;** the plugin gives them knowledge, not
  actions.
- **It is about compute, not data.** No inspecting files on other hosts.
- **Never automatic.** Chimaera does not use a connection on its own.
- **A connection can be allowed for a specific project,** and one remote can
  be used by several projects.
- **A project shows only its own remotes.** No list of every host with
  switches: remotes used for other work would clutter it.
- **Notes are loose.** No strict form; this varies widely between users.
- **Not too much abstraction.**
- **No notifications** for these jobs.
- **Not knowing which chat started a job is fine.**
- **Both the notes and the jobs view are wanted.**
- **Agents talking across workspaces comes later**, separately.

Proposed, not yet confirmed by him:

- Adding a remote to a project covers both "agents know about it" and
  "agents may use the connection" (§4, §6).
- Two notes: one shared per remote, one per project (§4, §7).
- The view is called **HPC**; its jobs part **Slurm jobs**.

## 11. To check

- How an agent's `ssh` in a session can be made to ride the app's connection
  for one host and not others, without touching the user's own ssh
  configuration, and what happens after sleep or when the connection drops
  mid-command.
- How the app passes shared notes to a workspace opened without the app (the
  CLI, a browser).
- Which field gives a job's output file, for running and finished jobs,
  across the Slurm versions in use.
- Array jobs and job steps in the queue format: one row per array without
  asking the scheduler again.
- That a compute node can run `squeue`, `sacct` and `scancel`, and what
  Finished says where accounting is off.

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
