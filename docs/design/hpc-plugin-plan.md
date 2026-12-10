# HPC plugin — the compute a workspace can use, and what agents know about it

> **Built 2026-12-09, released as v0.1.0** (the plugin's public repository:
> `martinappberg/chimaera-plugin-hpc`); not yet in the curated list, which
> follows the Chimaera release that carries the host changes it needs. Written 2026-12-08 from a design conversation
> with the maintainer; revision 2 the same day, after he described the shape
> he had in mind (§2), revisions 3 and 4 after his limits on it (§6, §7), revision 5 on 2026-12-09
> (connections are masters, §6; all of it a plugin, §7 and §8). Section 10 lists the decisions, section 11 what has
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
starts empty, with one line and **Add an HPC…**, which takes the host as
the user would type it after `ssh` (a name from their ssh configuration
works) and an optional name.
Adding or connecting an HPC installs and starts nothing there. One row each:

- its name and what it is (`Slurm cluster`, `server`);
- `connected` while a signed-in connection to it is open (§6);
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
| `hpc_connect` | asks the user to open the connection to an HPC in the list; the user signs in themselves |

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
  `hpc_connect`, which only asks. A password or second-factor question is
  answered by the user in the view's sign-in box (§8); the agent never sees
  the answer.
- **The master is opened where the project runs,** because that is where its
  agents are.
  - A project on the user's machine: it is opened there, and a master the
    app or the user's own ssh setup already holds is used as it is.
  - A project running on an HPC: it is opened from that cluster to the
    other one. Cluster to cluster is allowed (the maintainer,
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

- **The project's list and "In this project"** belong to the workspace: the
  plugin's own folder for it, outside the repository.
- **"About this HPC" lives on that HPC**, as one text file in the user's
  home there (`~/.chimaera/hpc-about.md`). A project running on the HPC
  reads it as a local file; a project anywhere else reads it over its
  connection and keeps the last copy with its age. So every project that
  uses an HPC sees the same page, whichever machine it runs on and whether
  or not the app is in between.
- Agents only ever append dated lines; a user's edit replaces the text. What
  is written while not connected waits and is written at the next read. If
  the file changed on the HPC meanwhile, both are kept: the HPC's text, then
  ours below it.

This is the one thing the plugin leaves on an HPC: a notes file. It installs
and runs nothing there.

- **Project first.** A project running on a cluster has that cluster first
  in its list from the start, marked `this project runs here`; it cannot be
  removed, and any others the user adds follow it. A project on the user's
  own machine has the same list with nothing marked.
- A cluster's existing **Rules for agents** is untouched and stays where it
  is edited today. The plugin cannot read it, so it is not shown in the HPC
  view.

This is the only layering: one shared page, one project page. There is no
inheritance and nothing to configure.

## 8. How it is built

All of it is one first-party workbench plugin in its own repository,
curated in `plugins/plugins.lock`. **Nothing in the app or the daemon
changes** (the maintainer, 2026-12-09: as much as possible as a plugin). A
plugin runs in the daemon, and the daemon runs where the project runs, which
is exactly where a master has to be opened (§6).

| Piece | How |
|---|---|
| The HPC view, the tools, the chat line | the plugin (`ui/1`, agent tools, the `hook` event) |
| The project's list, "In this project", cached answers | the plugin's output folder and state |
| Scheduler reads | declared programs `squeue`, `sacct`, `scancel`, `scontrol` as jobs |
| Masters and reads over them | the declared program `ssh` as a job |
| "About this HPC" | a file on the HPC (§7) |
| A request from an agent (`hpc_add`, `hpc_connect`) | recorded by the tool and shown in the view, opened beside the chat, with Accept and Decline |

Running programs makes the plugin privileged, so every release is reviewed
at the lock's pin.

**Signing in.** A plugin's jobs have no terminal. The host now lets a
declared program ask (`asks = true` on its `[[programs]]` entry, `ask: true`
on the job): ssh's password, second-factor, passphrase and host-key
questions show in the plugin's view, in a `signin` node for that job, under
the program's name, and the host hands the answer to the user's own ssh
(never a copy the plugin downloaded; the plugin chooses ssh's options, so
it is trusted like a shell, as its card says). A master opened that way stays after its job
ends when the program also declares `keeps` and the job asks for `keep`
([the guide](../agent-guides/plugins.md#a-program-that-asks-and-a-connection-that-stays)).
These keys need a chimaera that knows them (`[requires] chimaera`); the
node's fallback still gives the exact command to run in a workspace
terminal, for an older one.

**Existing masters count.** Before opening its own, the plugin looks for a
live master from the user's own ssh configuration or from the app, and uses
that.

## 9. Stages

One plugin release carries all three parts: the list and notes, the
connections, and Slurm jobs. Verified on a local ssh server first, then live
on a real cluster.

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
- **As much as possible as a plugin,** so the rest of the app is not
  affected.

Proposed, not yet confirmed by him:

- Adding an HPC to a project covers both "agents know about it" and
  "agents may use the connection" (§4, §6).
- Two notes: one shared per HPC, one per project (§4, §7).
- The shared note is a file in the user's home on the HPC (§7), replacing
  the earlier plan of the app keeping it.
- A host that asks for a password is signed in to from the view's sign-in
  box, which hands the answer to the user's own ssh (§8).

## 11. To check

- That a master opened by a plugin job outlives the job, on macOS and on a
  compute node, and ends with the Slurm job there.
- Which field gives a job's output file, for running and finished jobs,
  across the Slurm versions in use.
- Array jobs and job steps: one row per array without asking the scheduler
  again.
- That a compute node can run `squeue`, `sacct` and `scancel`, and what
  Finished says where accounting is off.
- The whole flow live on a real cluster.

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
