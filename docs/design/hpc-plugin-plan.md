# HPC plugin — the compute a workspace can use, and what agents know about it

> **Proposal, nothing built.** Written 2026-12-08 from a design conversation
> with the maintainer; revision 2 the same day, after he described the shape
> he had in mind (§2), revision 3 after his limits on it (§6, §7). Section 10 lists the decisions, section 11 what has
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

1. **A list of remotes** this project works with.
2. **Notes for each remote**: what it is, and how this user and this project
   use it. Agents read them and add to them.
3. **Slurm jobs** on the cluster the workspace is on: what is running, what
   finished, what it used.

Not in this revision: showing which remotes the app is connected to right
now. The plugin cannot see the app's connections today, and reading that
state would be the one host addition. It can follow if the list alone is not
enough.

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
3. **The user decides what a project knows about.** A remote is in the list
   because the user put it there.
4. **Loose, not a form.** Notes are free text the user and agents write.
5. **Invisible unless installed.** Nothing in the core product changes for
   people without the plugin.

## 4. What the user sees

One view in the workspace, **HPC**.

**Remotes** — one row per remote the user added to this project: a name and
one line they or an agent wrote (`GPU cluster · use for training`). **Add a
remote…** takes a name; that is all it needs.

A row opens to its **notes**: one free page of text per remote. No fixed
form, because what matters differs between users and sites. Typical
content, none of it required:

- what compute is there and which account to charge;
- the rules there, for people and for agents;
- how this project gets work there and back: where inputs and results go,
  how to copy.

The user edits it like any text. Agents add dated lines at the end.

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

**A short paragraph at the start of each chat**: the remotes this project
uses, one line on each, and that the notes are one tool call away.

**Three tools**, all reading or note-taking:

| Tool | What it does |
|---|---|
| `remotes` | the list and each remote's notes |
| `remote_note` | adds one dated line to a remote's notes |
| `slurm_jobs` | this cluster's jobs from the shared 60 s answer, saying how old it is; one job in full, with what it used |

The paragraph tells agents: use your own terminal for everything you do on a
remote; follow the rules in its notes; and when you learn something the next
chat would need (a refused partition, a job that ran out of memory, the
account that works), write it down with `remote_note`.

**Filling the notes is an agent's job, when asked.** The user says "look at
what this cluster offers and write it down", in any chat. The agent logs in
from its own terminal, where the user sees every command, reads what the
cluster reports and the user's job history, and records it with
`remote_note`. Nothing fills in by itself.

## 6. Chimaera reaches nowhere on its own

The maintainer's rule, 2026-12-08: using a connection "should never be
automatic from chimaera".

- The plugin opens no connection and uses none of the app's. A remote in the
  list is a name and a page of notes. Adding one contacts nothing.
- Everything that touches another host is an agent's command in its own
  terminal, or the user's. Signing in works as it does for any terminal.
- The one thing the plugin reads is the scheduler of the cluster the
  workspace itself runs on, with short local commands at the 60 s floor,
  only while the view shows or an agent asks. That is what today's daemon
  already does for the rail chip. A workspace on the user's own machine has
  no local scheduler, so it has the list and the notes and no jobs part.

## 7. One list per project

Remotes and their notes belong to the workspace. Nothing is shared between
workspaces.

- A note is true for a project: which account this work is charged to, where
  this project's results go. Shared per host, one project's habits would
  leak into another's agents, and every workspace would learn about every
  remote the user has, whether or not it should use it.
- It is one concept to explain: this project uses these remotes. No layers,
  no inheritance.
- The cost is repeating a cluster's notes in a second project. An agent can
  be asked to fill them again (§5), or the user pastes them.

## 8. How it is built

A first-party workbench plugin in its own repository, curated in
`plugins/plugins.lock`. No host change.

| Piece | Where |
|---|---|
| The HPC view, the three tools, the chat paragraph | the plugin: a `ui/1` view, instructions, a session-start line |
| The list and the notes | the plugin's output folder for the workspace, one text file per remote; outside the repository, so nothing lands in the project's git |
| The queue answer, kept 60 s; finished jobs' final records | the plugin's state |
| Scheduler reads | plugin programs `squeue`, `sacct`, `scancel`: short commands on the workspace's own compute node |

Stage 1 runs no programs, so it can ship sandboxed; the jobs part makes the
plugin privileged. A plugin's file reads stop at the workspace folder, so
**Log** opens a file inside the workspace and shows a path otherwise.

## 9. Stages

1. **Remotes and notes.** The list, the notes pages, the chat paragraph,
   `remotes` and `remote_note`. Works in any workspace, local or on a
   cluster.
2. **Slurm jobs.** The jobs part of the view and `slurm_jobs`, in a
   workspace on a cluster. Verified live on a real cluster.

## 10. Decisions

The maintainer's, 2026-12-08:

- **It is an extension**, not part of the core product.
- **Context only.** Agents use their own terminals; the plugin gives them
  knowledge, not actions.
- **It is about compute, not data.** No inspecting files on other hosts.
- **Never automatic.** Chimaera does not use a connection on its own (§6).
- **Notes are loose.** No strict form; this varies widely between users.
- **Not too much abstraction.**
- **No notifications** for these jobs: agents submit many, and a notice for
  each would be noise.
- **Not knowing which chat started a job is fine.** Jobs are matched to the
  project by working folder only.
- **Both the notes and the jobs view are wanted.**
- **Agents talking across workspaces comes later**, separately.

Proposed, not yet confirmed by him:

- One list per project, nothing shared between workspaces (§7).
- The view is called **HPC**; its jobs part **Slurm jobs**.
- Agents' own `ssh` stays an ordinary sign-in; it does not borrow the app's
  connection.

## 11. To check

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
