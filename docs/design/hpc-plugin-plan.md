# HPC plugin — the compute a workspace can use, and what agents know about it

> **Proposal, nothing built.** Written 2026-12-08 from a design conversation
> with the maintainer; revision 2 the same day, after he described the shape
> he had in mind (§2), revisions 3 and 4 after his limits on it (§6, §7), revision 5 on 2026-12-09
> (connections are masters, §6). Section 10 lists the decisions, section 11 what has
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
keep several HPCs and clusters; "this information is shared so they know
what is open and what it is, what different accounts, compute, rules, what
data lives where and what you can use, how you would copy over (just so the
agents know this, they should still use their own terminal, this is only for
context)", and "a clear view of what is connected right now". It is an
extension, "not in the product that everyone uses".

So the plugin is three things, all per workspace:

1. **Which of the user's HPCs this project may use,** and whether each
   is connected right now.
2. **Notes for each HPC**: one page shared by every project that uses it,
   one for this project. Agents read them and add to them.
3. **Slurm jobs** on each of the project's HPCs that has Slurm and can be
   read right now: what is running, what finished, what it used.

He was explicit about the point: it is so agents know what **compute** they
can use elsewhere, "NOT that you could inspect data from other hosts". The
project and its files stay where they are.

It gives agents knowledge and gives the user a view. It does not act for
them: agents submit, copy and cancel with their own commands in their own
terminals.

### Words

The plugin and its view are called **HPC**, and so is each entry in a
project's list: an HPC is a place this project can use compute, a cluster or
a plain server. The word "remote" is avoided on screen and in what agents
are told, because in Chimaera a remote is a host Chimaera runs on, and an
HPC here is only somewhere agents log in to. Chimaera need not be installed
there.

It is a convention more than a feature: a shared place where the user and
agents write down which HPCs a project uses and how, and a few tools so
agents can keep it and help set it up.

## 3. Principles

The rules in [cluster workspaces §2](hpc-portal-plan.md#2-principles-review-criteria-for-every-change-here)
hold here: nothing of ours keeps running on a login node, nothing
site-specific, probe and say "not supported here", at least 60 s between
scheduler checks, plain words. Added:

1. **Context, not control.** No tool here submits, copies or cancels for an
   agent. The plugin tells agents what is true; they act with the HPC's
   own commands.
2. **Never automatic.** Chimaera reaches no other host on its own (§6).
3. **The user decides what a project may use,** by adding an HPC to it.
4. **Loose, not a form.** Notes are free text the user and agents write.
5. **Invisible unless installed.** Nothing in the core product changes for
   people without the plugin.

## 4. What the user sees

The model is two sentences: **your HPCs are yours, with one page of notes
each; a project lists the ones it uses.**

One view in the workspace, **HPC**. It lists only the HPCs added to this
project, so hosts the user works on for other things never appear here. It
starts empty, with one line and **Add an HPC…**, which offers the hosts the
app knows and the ones in the user's ssh configuration, or takes a name.
Adding or connecting an HPC installs and starts nothing there. One row each:

- its name and what it is (`Slurm cluster`, `server`);
- `connected` while the app holds a signed-in connection to it;
- **Remove from this project** in its menu.

Adding an HPC to a project means two things, said once in the picker
(`Agents in this project may use this HPC, through your connection when
it is open.`):

- agents in this project are told it exists and get its notes (§5);
- while it is connected, agents get the `ssh` command that uses that
  signed-in connection, so nobody is asked to sign in again (§6).

HPCs that are not in the list are never mentioned to the project's
agents.

A row opens to two text boxes, both free text:

| Box | Is | Seen by |
|---|---|---|
| **About this HPC** | what compute is there, accounts, the rules, how to copy to and from it | every project that uses the HPC |
| **In this project** | which account this work charges, where its inputs and results go | this project only |

No fixed form in either. The user edits them like any text; agents add
dated lines at the end.

**Slurm jobs** — under each HPC that has Slurm, when it can be read (§6):
always for the HPC the project runs on, and for any other while it is
connected. A not-connected HPC shows what was last read and when.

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
knows at once: the HPCs this project may use, one line on each, whether
each is connected, and that the notes are one tool call away. HPCs not in the
project's list are not mentioned.

**Three tools** for reading and note-taking:

| Tool | What it does |
|---|---|
| `hpc_list` | the project's HPCs, with both notes for each |
| `hpc_note` | adds one dated line: about the HPC in general, or about this project's use of it |
| `slurm_jobs` | the jobs on one of the project's HPCs, from the shared 60 s answer, saying how old it is; one job in full, with what it used |

The paragraph tells agents: use your own terminal for everything you do on a
HPC; follow the rules in its notes; and when you learn something the next
chat would need, write it down — a refused partition or a memory limit under
the HPC, an account or a results folder under the project.

**Agents can help set it up, and the user can do all of it by hand.** Two
more tools, each of which only asks the user:

| Tool | What it does |
|---|---|
| `hpc_add` | proposes adding an HPC to the project; the user sees the name and the one-line meaning of adding it, and accepts or declines |
| `hpc_connect` | asks the user to open the connection to an HPC in the list; the user signs in themselves, in the app |

So "set up the GPU cluster for this project" in a chat becomes: the agent
proposes it, the user accepts and signs in, the agent looks around from its
own terminal and writes the notes. The same steps are **Add an HPC** and
**Connect** in the view.

**Filling the notes is an agent's job, when asked.** The user says "look at
what this cluster offers and write it down", in any chat. The agent works
from its own terminal, where the user sees every command, and records what
it finds with `hpc_note`. Nothing fills in by itself.

## 6. Connections

The maintainer's rule, 2026-12-08: using a connection "should never be
automatic from chimaera". And, 2026-12-09: sharing one is just "setting up
masters", through the UI so signing in is easy.

- **The plugin itself contacts nothing.** It shows what is connected; it
  opens no connection.
- **A connection is an ordinary ssh master, one per HPC.** Nothing of
  Chimaera's is installed or run on the other end, and the user's ssh
  configuration is not touched.
- **Projects share it.** Two projects on the same machine that both list
  an HPC use the same master: connect once and both show it connected.
  Removing the HPC from one project leaves the master and the other project
  alone; disconnecting ends it for both.
- **Connecting is the user's act.** **Connect** in the view, or an agent's
  `hpc_connect`, which only asks. Any password or second-factor prompt shows
  in the UI and is answered by the user; the agent never sees it.
- **The master is opened where the project runs,** because that is where its
  agents are.
  - A project on the user's machine: the app opens it there, like the
    connections it keeps for its own hosts.
  - A project running on an HPC: the workspace opens it from that cluster to
    the other one. Cluster to cluster is allowed (the maintainer,
    2026-12-09). It is opened only by the user's Connect, belongs to the
    workspace's job and ends with it.
- **Adding is the permission.** `hpc_list` gives agents the exact `ssh`
  command for each connected HPC in the project's list, pointing at its
  master. For an HPC that is not in the list or not connected there is no
  command, and `ssh` is an ordinary sign-in like any terminal's. This is a
  convention agents follow, not a lock.
- **When a master is gone** (sleep, a dropped network, the job ending), the
  row says not connected and the agent's `ssh` fails plainly. It asks again
  with `hpc_connect`; nothing reconnects by itself.
- **Reading the queue.** Two sources, one rule.
  - The HPC the project runs on: short local commands on its own compute
    node, as today's daemon does for the rail chip.
  - Any other HPC in the list, while connected: one read over its master,
    sharing the 60 s floor.
  - The rule for both: only while the HPC view is showing or an agent calls
    `slurm_jobs`, never in the background, and never by opening a
    connection. Not connected means the last answer and its age.

## 7. Where things are kept

- **HPCs and "About this HPC"** belong to the user, kept by the app
  beside its list of hosts. One copy, whichever project edits it.
- **The project's list and "In this project"** belong to the workspace.
- A workspace can live on another host than the app (inside a cluster job),
  so the app hands that workspace the notes of its listed HPCs while
  a window is open on it, and collects the lines agents added there. Lines
  are dated and only ever appended by agents, so two projects adding to the
  same HPC never conflict.

**A project that runs on the HPC itself** (a workspace inside a job there)
sees the same shared page as a project on the user's machine that has that
HPC added. There is one "About this HPC" per HPC, whichever kind of project
is looking, because the app is the one place that sees both.

- **Project first, in both cases.** A project running on a cluster has that
  cluster first in its list from the start, marked `this project runs
  here`; it cannot be removed, and any others the user adds follow it. A
  project on the user's own machine has the same list with nothing marked.
  One view and one set of rules; the only difference is which row is first.
- A cluster's existing **Rules for agents** is not copied or replaced. It
  stays where it is edited today and shows at the top of that HPC's page, so
  there is still one place for rules and one for notes.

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

1. **The known hosts and each HPC's connected state**, readable by the
   plugin, and for stage 3 a queue read over a connected HPC's master.
2. **"About this HPC" kept by the app** and passed to and from a
   workspace's plugin (§7).
3. **Masters for a project's HPCs** (§6): opened on the user's Connect,
   with sign-in prompts shown in the UI, by the app for a project on the
   user's machine and by the workspace for a project running on an HPC.

The jobs part makes the plugin privileged (it runs programs). A plugin's
file reads stop at the workspace folder, so **Log** opens a file inside the
workspace and shows a path otherwise.

## 9. Stages

1. **The project's HPCs and both notes.** The list, the chat paragraph,
   `hpc_list` and `hpc_note`. Host additions 1 and 2.
2. **Connections.** Host addition 3: first for projects on the user's
   machine, then cluster to cluster. Separate because it is the one step
   that grants access, and deserves its own review.
3. **Slurm jobs.** The jobs part of the view and `slurm_jobs`: first for
   the HPC the project runs on (no host change), then for other connected
   HPCs (the app's queue answer). Verified live on a real cluster.

Stages 1 and 3 do not depend on each other and can ship in either order.

## 10. Decisions

The maintainer's, 2026-12-08:

- **It is an extension**, not part of the core product.
- **Context first.** What matters most is that agents started in a project
  know which HPCs they may use.
- **Agents use their own terminals;** the plugin gives them knowledge, not
  actions.
- **It is about compute, not data.** No inspecting files on other hosts.
- **Never automatic.** Chimaera does not use a connection on its own.
- **A connection can be allowed for a specific project,** and one HPC can
  be used by several projects.
- **It is called HPC,** the plugin and each entry; not "remotes", which
  reads as if Chimaera runs there.
- **Agents can help set HPCs up** (add one, ask for a connection) when the
  plugin is on; everything can also be done by hand.
- **A project shows only its own HPCs.** No list of every host with
  switches: HPCs used for other work would clutter it.
- **Notes are loose.** No strict form; this varies widely between users.
- **Not too much abstraction.**
- **No notifications** for these jobs.
- **Not knowing which chat started a job is fine.**
- **Both the notes and the jobs view are wanted,** the jobs for connected
  HPCs too, not only the one the project runs on.
- **Project first.** The HPC a project runs on is its first entry; extra
  ones follow.
- **Agents talking across workspaces comes later**, separately.

The maintainer's, 2026-12-09:

- **Sharing a connection is setting up a master,** through the UI so that
  passwords and second factors are easy to answer.
- **Cluster to cluster is allowed** when the user wants it.

Proposed, not yet confirmed by him:

- Adding an HPC to a project covers both "agents know about it" and
  "agents may use the connection" (§4, §6).
- Two notes: one shared per HPC, one per project (§4, §7).

## 11. To check

- That the app's connect flow, and its way of showing ssh prompts in the
  UI, work for a host Chimaera does not run on.
- How a workspace inside a job opens a master to another cluster and gets
  its sign-in prompts to the UI, and that the master ends with the job.
- How the app passes shared notes to a workspace opened without the app (the
  CLI, a browser).
- Which field gives a job's output file, for running and finished jobs,
  across the Slurm versions in use.
- Array jobs and job steps in the queue format: one row per array without
  asking the scheduler again.
- That a compute node can run `squeue`, `sacct` and `scancel`, and what
  Finished says where accounting is off.

## 12. What this is not

- **Not a remote controller.** It steers nothing, and the only connections
  held open are the masters the user asked for.
- **Not a second way to start Chimaera jobs.** Those stay on the cluster
  page.
- **Not a window onto other hosts' files.** Nothing here browses, previews
  or reads data on another HPC.
- **Not sync.** Nothing copies or watches files.
- **Not a scheduler abstraction.** Slurm only, with its calls in one module
  so another scheduler could follow.
- **Not monitoring.** No charts, node views or fair-share explorer.
