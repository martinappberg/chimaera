# Slurm Jobs plugin — the jobs your agents submit, where you can see them

> **Proposal, nothing built.** Written 2026-12-08 from a design conversation
> with the maintainer. Sections 10 and 11 list what he has not decided and
> what has not been checked on a real cluster. For what ships today see
> [compute](../features/compute.md); for the cluster model this builds on see
> [cluster workspaces](hpc-portal-plan.md).

## 1. Why

On a cluster, Chimaera knows the jobs that run Chimaera: you start a job, open
workspaces in it, move them, and get told when it ends. It knows almost
nothing about the other jobs — the pipeline an agent submitted an hour ago,
the array job from a terminal, the copy that is still running. The cluster
page shows those as one count (`Your other Slurm jobs: 37 running · 4
waiting`), and the rail chip is a passive indicator by the maintainer's own
rule ("queue browsing belongs elsewhere").

Those are the jobs the work is actually in. Today the user finds them with
`squeue` in a terminal, and each agent finds them by writing its own polling
loop, which is the behavior cluster admins object to.

The maintainer's words for what he wants: a jobs plugin, "similar to the
slurm we already have"; jobs that can "use data nodes, like transfer stuff
around"; and agents that "have full HPC context and know how you like it".

## 2. Principles

Everything in [cluster workspaces §2](hpc-portal-plan.md#2-principles-review-criteria-for-every-change-here)
holds here unchanged: nothing of ours keeps running on a login node, nothing
site-specific, probe and say "not supported here", a person starts every
Chimaera job, at least 60 s between scheduler checks, plain words. Added for
this plugin:

1. **Collect what exists.** The pane shows the jobs Slurm already reports.
   The user sets nothing up and tags nothing.
2. **Agents keep it, the user can read it.** What a cluster is like and how
   the user likes to work there is written down by agents as they learn it,
   opt-out, the way the task list works. No form to fill in.
3. **One question to the scheduler, shared.** Every chat in a workspace reads
   the same cached answer. An agent asking "is it done?" ten times costs the
   cluster one `squeue` a minute.
4. **Never in the way of `sbatch`.** Agents and users keep submitting with
   Slurm's own commands. The plugin's tools are a better way, never the only
   way, and nothing wraps or replaces a scheduler command.
5. **Invisible off a cluster.** Where no Slurm is found the plugin shows
   nothing and offers no tools.

## 3. What the user sees

One view in the workspace, **Jobs**, with three short lists.

**Running and waiting** — one row per job that belongs to this workspace
(§5):

- its name and Slurm id;
- one status line in the cluster page's words: `Running on node-12 · 2 h 10
  min left`, `Waiting for a node · Slurm estimates 2:20 pm`, with Slurm's
  reason when it isn't ordinary priority;
- who submitted it, when known: the chat's name, or `from a terminal`;
- **Log** (opens the job's output file in the workbench when it is inside
  the workspace; otherwise shows its path) and **Cancel**.

Array jobs are one row with a count (`48 tasks · 30 running · 2 failed`),
opening to the tasks that need attention.

**Finished** — the last jobs that ended, newest first: how it ended in plain
words (the same vocabulary as an ended Chimaera job: time limit, cancelled,
failed, out of memory, its node failed), how long it ran, and what it used
against what it asked for (`used 6 of 64 GB · 2 of 16 CPUs`). That last line
is the one that teaches the next submit.

**Elsewhere on this cluster** — one quiet line with the count of the user's
jobs that belong to no open workspace here, opening to a plain list. No
attribution is guessed for them.

Cancel asks once for a job that has been running (`Cancel this job? It has
run for 3 h.`) and not at all for one still waiting, matching the cluster
page.

## 4. What agents get

Four tools, offered only on a cluster:

| Tool | What it answers |
|---|---|
| `jobs` | this workspace's jobs: state, time left, why waiting, log path; from the shared 60 s answer, and saying how old it is |
| `job` | one job in full: how it ended, what it used against what it asked for, the tail of its log when that is inside the workspace |
| `submit_job` | submits a script with `sbatch` and records which chat did it; returns the id and the log path |
| `cancel_job` | cancels one of this workspace's jobs |

The paragraph agents read with the tools replaces the "check at most once a
minute" advice in today's cluster text with something they can act on: *ask
`jobs`; it is already fresh enough; never loop on `squeue`*. It also says to
submit with `submit_job` so the user can see which chat a job came from, and
that plain `sbatch` still works.

A job's failure is the moment an agent learns something about the cluster.
`job` on a failed job ends with one line pointing the agent at the cluster
notes (§7) when the cause is the cluster's, not the script's: a refused
partition, memory too low, a time limit hit.

## 5. Which jobs belong to a workspace, and to a chat

**Workspace: by working folder.** A job belongs to this workspace when its
working directory is the workspace folder or inside it. The daemon's queue
read already asks for that field (`%Z` in `SQUEUE_FORMAT`,
`crates/chimaera-core/src/slurm.rs`), and accounting keeps it for finished
jobs. No tag, no setup, and it holds for jobs submitted from a terminal.

**Chat: by the tool.** A job submitted with `submit_job` is recorded against
the calling chat. That is exact and needs nothing from Slurm.

**The gap: plain `sbatch` from a chat.** Such a job is known to belong to the
workspace but not to a chat, and the pane says `from a terminal or a chat`.
Closing this gap needs a host change, and each candidate has a cost:

- *A tag in the job's comment.* Every session already carries
  `CHIMAERA_SESSION`, but Slurm has no input environment variable for
  `--comment` that I know of, so the environment cannot set it. To verify
  (§11); I said earlier in conversation that one exists and I no longer
  think so.
- *The hook tells the plugin what ran.* A plugin's hook event today carries
  the session and the hook's name only. Passing the command and its output
  through would let the plugin read `Submitted batch job N`, at the price of
  plugins seeing agents' commands.
- *A shim around `sbatch`.* Rejected: it breaks principle 4, and clusters
  already wrap these commands in their own shell functions.

Recommendation: ship with the gap, and decide after use whether it matters
(§10).

## 6. Moving data

A transfer is a job like any other: something long-running the user wants to
see, attribute and cancel. It appears in the same pane, marked as a copy,
with source and destination in its row.

- **Where it runs.** On the partition or node the cluster provides for
  moving data. That differs on every cluster, so it is never coded: it is in
  the cluster notes (§7), written by the user or found in the cluster's own
  published guidance. With no route known, the tool says so and suggests the
  user name one.
- **The tool.** `transfer` takes a source, a destination and optionally a
  dry run; it writes a small job script around the copy command the notes
  name (`rsync` unless they say otherwise) and submits it. It returns a job
  id, so everything in §3 and §4 applies to it.
- **Bounded, one-off.** A transfer has a start and an end. Nothing here
  watches a folder or repeats a copy: continuous sync was rejected for
  clusters and some forbid it by name.
- **What is out of reach.** A cluster whose only route is "ssh to the data
  node and run it there" has no home in this design: a plugin's own programs
  stop after ten minutes (§8), and a session held open from a compute node
  to a data node is the unattended-access pattern clusters prohibit. There
  the tool says `not supported here` and the agent tells the user what to
  run.

## 7. Cluster notes: "know how you like it"

Today agents on a cluster are told the job they are in, the partitions and
limits the cluster reported, and the user's **Rules for agents**. That is
what the cluster allows. It does not say how this user works there.

**Cluster notes** are one short file per cluster, shared by every workspace
on it, in three parts:

| Part | Examples | Written by |
|---|---|---|
| What the cluster is like | where scratch is and when it is purged, the route for moving data, which partition suits short GPU work | the user, or an agent that read the cluster's own guidance |
| How I like it | default partition and account, usual sizes, where results go, conda or modules | the user, or an agent that was told |
| Learned | `--mem` under 8 GB fails this pipeline; partition X refuses jobs over 2 days | agents, when a job fails for a cluster reason |

- Agents read the notes with the rest of the cluster text and add to
  **Learned** through a tool, one line per lesson, dated, capped (oldest
  lines go). The user sees and edits the file from the cluster page, beside
  **Rules for agents**, and can switch the writing off.
- **Rules for agents** stays what it is: rules. Notes never override it, and
  the agent text says so.
- It is per cluster, not per workspace, on purpose. A lesson learned in one
  project applies in the next, and it gives a later cross-workspace feature
  (planned for Pro, not designed here) one obvious place to read from.

## 8. How it is built

### Plugin or host

| Piece | Where | Why |
|---|---|---|
| Jobs view, the four job tools, `transfer` | the plugin | Slurm-specific, optional, releases on its own schedule |
| Cluster notes: the file, its editor, telling agents | the host | it lives in the cluster folder beside `cluster.json`, is shared across workspaces and is edited from the cluster page — a plugin sees one workspace and its own output folder only |
| Adding clusters, any all-clusters view | the host (unchanged) | hosts and connections are the app's; a plugin runs inside one workspace's daemon |

### The plugin

A first-party, privileged workbench plugin in its own repository, curated in
`plugins/plugins.lock` under the data category.

- **Programs:** `squeue`, `sacct`, `scancel`, `sbatch`. Declared by name, no
  shell. Each is a short command that exits, run inside the workspace's own
  job on its compute node, so the login node sees nothing new.
- **When it asks the scheduler.** Only when the view is showing or an agent
  calls a tool, and then at most once a minute: the answer is kept in the
  plugin's state with its time, and every caller in between reads that. One
  `squeue` for the user's jobs, in the daemon's existing format. `sacct` is
  asked once per finished job and the answer kept, since a final state does
  not change.
- **What it keeps.** Which chat submitted which job, and each finished job's
  final record, as durable plugin state within its 64 KiB (the newest few
  hundred jobs; older ones drop off the Finished list).
- **Limits that shape it.** A plugin's program runs at most 600 s and one at
  a time, which suits these commands and rules out running a copy directly
  (§6). Its file reads stop at the workspace folder, which is why a log
  outside the workspace is shown as a path and not opened.

### What the host would add, by stage

- Stage 1: nothing. The plugin interface at 0.6 is enough.
- Stage 2: cluster notes in the cluster folder, their place in the agent
  text, the editor on the cluster page, and a way for the plugin's tools to
  read the notes and append a learned line (one small import, so a new
  interface version).
- Later, if wanted: the daemon's own queue answer handed to the plugin, so
  the rail chip and the plugin share one `squeue` instead of each running
  its own; and a check while one of the workspace's jobs is alive, so a
  finished job can raise a notification (§10).

## 9. What this is not

- **Not a remote controller.** Nothing here reaches into other hosts, holds
  connections open or steers agents across clusters. The app stays the
  control plane.
- **Not a second way to start Chimaera jobs.** Those stay on the cluster
  page.
- **Not a scheduler abstraction.** Slurm only. The plugin keeps its Slurm
  calls in one module so another scheduler could be added later; the connect
  probe already detects PBS and LSF, and nothing else in Chimaera drives
  them yet.
- **Not monitoring.** No charts, no node views, no fair-share explorer.

## 10. Stages

1. **Jobs view and tools.** §3, §4, §5 without the gap closed. No host
   change. Verified live on a real cluster, per the project's rule.
2. **Cluster notes.** §7, with the host work in §8.
3. **Moving data.** §6, once notes can name a route.
4. **Local workspaces.** The same view in a workspace on the user's own
   machine whose agent works on clusters over ssh. Not designed: it has to
   ride the app's existing connection and a 60 s floor shared per cluster,
   and must never open a fresh login.

## 11. Open decisions

For the maintainer:

1. **A notification when a job ends.** It needs a check while one of the
   workspace's jobs is alive even when nobody is looking (every five minutes,
   as the app does for its own jobs), and a timer the plugin interface does
   not have. Wanted in stage 1, later, or not at all?
2. **Chat attribution for plain `sbatch`** (§5). Ship with the gap, or pick
   one of the host changes?
3. **Who may cancel.** Agents can cancel jobs of their own workspace through
   `cancel_job`. Should cancelling a job another chat submitted ask the user
   first?
4. **Where notes are edited.** Only the cluster page, or also inside a
   workspace window?
5. **Its name on screen.** `Jobs` reads naturally in a workspace but the
   cluster page also says "job" for a Chimaera job. `Slurm jobs`?

## 12. To check on a real cluster

- That no environment variable sets `--comment` for `sbatch` (§5).
- Which field gives a job's output file, for running jobs and for finished
  ones, across the Slurm versions in use; and the fallback when none does.
- That `sacct` keeps the working directory for finished jobs where
  accounting is on, and what the view says where accounting is off.
- That compute nodes can run `squeue`, `sacct`, `scancel` and `sbatch` (the
  job already probes the last one at start).
- Array jobs and job steps in the queue format: one row per array, without
  asking the scheduler again.
