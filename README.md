<p align="center">
  <a href="https://chimaera.sh/">
    <img src="site/assets/img/og-agentic-workspace-2026-12.png" alt="Chimaera. The agentic workspace for your whole project. A conversation beside a figure with one panel selected." width="1200">
  </a>
</p>

<p align="center">
  <a href="https://chimaera.sh/#download"><strong>Download</strong></a>
  &nbsp;·&nbsp;
  <a href="https://chimaera.sh/#workspace">Explore the workspace</a>
  &nbsp;·&nbsp;
  <a href="https://chimaera.sh/docs.html">Docs</a>
  &nbsp;·&nbsp;
  <a href="docs/agent-guides/plugins.md">Build an extension</a>
</p>

<p align="center">
  <a href="https://github.com/martinappberg/chimaera/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/martinappberg/chimaera"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0" src="https://img.shields.io/badge/license-AGPL--3.0-blue.svg"></a>
  <img alt="Platforms: macOS, Linux, Windows beta" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows%20(beta)-lightgrey.svg">
</p>

**The agentic workspace for your whole project.**

Chimaera is an open-source **agentic workspace**. Open a project folder and run
your agents inside it, with its files and notes as their context. What they
make opens beside the conversation as the real file: editable `.pptx` slide
decks, compiled papers, figures, spreadsheets, notebooks, terminals, and live
web apps. Select a slide shape, PDF passage, table row, or image region to pass
it straight into your prompt instead of describing where to look. Extensions
add views and agent tools for your field.

It runs your own **Claude Code, Codex, Antigravity, Grok Build, and Cursor
CLI**, with the accounts, skills, and connections you already set up. Chimaera
provides no model and resells nothing. Run workspaces on your own machine, on a
remote server over SSH, or inside a Slurm cluster job.

[Get started](#get-started) · [Inside the workspace](#inside-the-workspace) ·
[Run from the command line](#run-from-the-command-line) · [Build from source](#build-from-source) ·
[Development](#development)

## Get started

1. **[Download the native app](https://chimaera.sh/#download).** It bundles the
   daemon and provides signed updates.
2. **Open a folder**, locally or on a remote host. The app opens a workspace around it.
3. **Choose an agent.** Use the launcher to install a supported CLI if needed,
   sign in through the app, and start a conversation.
4. **Open the output beside the chat.** Arrange panes, reference files, and bring
   another agent into the same project when you need one.

| Platform | Native app |
|---|---|
| macOS | Apple Silicon, `.dmg` |
| Linux | x86_64, AppImage, `.deb`, or `.rpm` |
| Windows | x64 installer, with the daemon and agents running in WSL2; beta |

[Installation and platform setup](https://chimaera.sh/docs.html#platforms) ·
[All releases](https://github.com/martinappberg/chimaera/releases)

The app counts active installs with one anonymous ping a day (its version, operating system and CPU type, marked if it is the first this week or month; no ID); [what it sends and how to turn it off](TELEMETRY.md).

## Inside the workspace

### Run your agents in one project

Chimaera runs your own agent CLIs with the skills and connections you already
set up, and you can install or sign in to one from the app. All five run as a
chat, and Claude Code, Codex, and Antigravity (when its chat runs the CLI's
own `agy acp`) can switch a conversation to their own terminal interface and
back. Every chat agent has a Full access mode
that runs without approval prompts, confirmed the first time you pick it. Usage
limits and billing stay with each provider.

Your agents can see and message each other in a workspace, and any prompt can
reference another agent by name. Start a thread under an agent for a side task:
it nests under its parent, can open with the parent's context, and can send
its answer back up. Chat shows the agent's plan, its loops and
goals where the agent has them, and context and plan usage where the provider
reports it.

[Agents](docs/features/agents.md) · [Chat](docs/features/chat-mode.md) · [Coordination](docs/features/agent-communication.md) ·
[Loops and goals](docs/features/loops-and-goals.md)

### The project is the context

Every chat starts in the project folder, with the project instructions, skills,
and connections on that host. Session history keeps a record of each agent
session and what it changed, with or without Git, alongside a workspace
Timeline of activity. With the Mycelium extension your agents record findings
and decisions as they work and search them later.

Persistent terminals reconnect after network drops, and you can grant an agent
access to a specific terminal where its commands stay visible to you. Git views
show status, diffs, commit history, and worktrees, and the launcher can start a
chat on its own branch and worktree. Agents can see and drive web pages to
check their own work.

kai is a small assistant that knows what is running, what is open, and what you
have selected. It answers in a few sentences, opens the file or session an
answer is about, and hands real work to an agent. The dashboard lists what
waits on you, and the app notifies you, with its own sounds, when an agent
finishes or needs you.

[Session history](docs/features/session-history.md) · [Timeline and Knowledge](docs/features/timeline-and-knowledge.md) ·
[Git](docs/features/git.md) · [kai](docs/features/assistant.md) · [Dashboard](docs/features/dashboard.md) ·
[Notifications](docs/features/notifications.md)

### Point at exactly what you want changed

What an agent makes opens beside the chat as the real file. Inspect Markdown (with live editing, linked notes, callouts, math, and
diagrams), PDF, Word, PowerPoint, spreadsheets, CSV and TSV, Parquet, Jupyter
notebooks, images, video, audio, HTML reports, code in common and research
formats, and diagram boards without copying files off the host. Text and
Markdown are edited in place, and an agent's answer can show a file, an HTML
page, or a slide directly in the chat.

Slide decks open as editable `.pptx` files that step through builds click by
click and play entrance, exit, and emphasis effects, slide transitions, and
Morph, with a presenter view, a show window, and a read-only animation
timeline. Switch on Edit to move, resize, retype, or delete shapes and reorder
slides while touching only what you changed. One button opens the same file in
Microsoft PowerPoint, even on a remote host. If both sides changed the file,
Chimaera asks which version to keep.

Select code or text lines, a PDF passage or page box, an image region, table
cells or rows, a notebook cell, a video or audio timestamp range, or a slide
and its shapes to attach a reference chip straight to your message.

[Files and previews](docs/features/files-and-previews.md)

### Extend it for your field

Rich, agent-first extensions you can customize: each pairs an interactive view for you with native tools for your
agents on the same files. It is a WebAssembly component that runs in a sandbox,
is installed per host, and is switched on per workspace after it shows what it
can access. Curated extensions install on a click:

- **LaTeX and Typst:** compiles the PDF beside its source with build errors
  marked inline, gives your agents a compile tool, and installs the compiler
  for you.
- **PowerPoint and Manimble:** your agents see every slide and build as a
  picture, read each shape and its animation, see what changed in the file
  since they last looked, run a deck check, and build on curated themes or your
  own template. Manimble decks open as slides beside their code.
- **GenomeSpy:** opens BAM, VCF, BigWig, BigBed, GFF3, and FASTA files as
  interactive genome tracks. Your agents read file headers, check a view, and
  see which region you have open. A locus written in chat opens the view there.
- **Mycelium:** structured project memory that your agents record and search as
  they work, with findings and decisions browsable in the workspace.
- **Chromium:** installs a headless browser on servers or cluster nodes that
  have none.

Anyone can package a custom view and matching agent tools with the authoring
guide, written for both people and agents. The Extensions view also lists your
agents' own plugins, skills, and connections.

[Using extensions](docs/features/plugins.md) ·
[Extension authoring guide for people and agents](docs/agent-guides/plugins.md)

### Run Chimaera where the work lives

Open local folders on macOS, Linux, or Windows (beta, through WSL2), or pick
any host from your SSH configuration. Chimaera deploys a static binary in your
home directory with no root access and no containers, and opens the workspace
through an SSH tunnel so files, agents, and tools run on that host.

On a Slurm cluster, Chimaera leaves nothing running on the login node. Start a
Slurm job from the app and open one or more workspaces directly on its compute
node, with per-host, per-workspace, or per-launch startup commands
(`module load`, `conda activate`) running before each shell and agent.

Live web apps running on the host or compute node (Jupyter, marimo, Streamlit)
open right in a pane with no port forwarding to set up. Closing a window or
losing your connection leaves work running while that host stays awake and its
server stays up, or until a cluster job's allocation ends.

[SSH connections](docs/features/remote-connect.md) · [Slurm workspaces](docs/features/compute.md) ·
[Browser panes](docs/features/browser-pane.md)

## Run from the command line

The standalone `chimaera` binary serves the same web UI as the native app. Download
it for your host from the [latest release](https://github.com/martinappberg/chimaera/releases/latest)
and make it executable. For example, on **Linux x86_64**:

```sh
curl -fL https://github.com/martinappberg/chimaera/releases/latest/download/chimaera-x86_64-unknown-linux-musl -o chimaera
chmod +x chimaera
./chimaera serve
```

Open the `http://127.0.0.1:…/#token=…` URL printed in the terminal. The daemon binds
to loopback and chooses a free port; use `serve --port 9700` to choose one yourself.
The agent CLIs run on this host and need their own installation and provider login.

With `chimaera` on your `PATH`, connect to a remote host using its SSH alias:

```sh
chimaera connect work-server
```

Chimaera deploys a matching server, starts it, and opens a tunnel. Remote deployment
requires no root access or containers. Static Linux binaries support x86_64 and
aarch64 without a system glibc dependency. Scheduler-equipped hosts use the
[cluster workflow](docs/features/compute.md) to run workspaces inside Slurm jobs.

Useful commands:

```sh
chimaera status                 # inspect the local daemon
chimaera status work-server     # inspect a remote host
chimaera doctor                 # check local paths and prerequisites
chimaera plugin list            # list available and installed workbench plugins
```

[CLI reference](docs/features/cli.md) · [Remote setup](https://chimaera.sh/docs.html#connect)

## Build from source

You need **Node 26**, npm, Rust through **rustup**, and a C/C++ build toolchain.
The repository pins Rust in [rust-toolchain.toml](rust-toolchain.toml); rustup
selects it automatically. Run these commands on macOS, Linux, or inside WSL2 on
Windows. Build the UI first because the daemon embeds it.

```sh
git clone https://github.com/martinappberg/chimaera
cd chimaera
npm --prefix web-ui ci
npm --prefix web-ui run build
cargo build --locked --release -p chimaera
./target/release/chimaera serve
```

A source checkout uses isolated development state under `~/.chimaera-dev` until
release version stamping. It does not share the installed app's state. Building
or running the daemon does not require building plugins.

The native app is a separate Tauri workspace in `crates/chimaera-app`. See
[contributor setup](.github/CONTRIBUTING.md) for native development and verification.

## Development

The server is Rust, the web UI is Svelte 5, and the native shell is Tauri 2.
The same daemon and web UI power local and remote workspaces.

| Directory | Contents |
|---|---|
| [`crates/`](crates/) | CLI, daemon, PTY engine, agent protocols, remote connections, plugin API, and native app |
| [`web-ui/`](web-ui/) | Svelte workspace UI |
| [`plugins/`](plugins/) | Curated plugin lock and host test fixtures; released plugins live in their own repositories |
| [`site/`](site/) | Public website and usage docs |
| [`docs/`](docs/README.md) | Feature guides, developer guides, and design records |
| [`scripts/`](scripts/) | Build, verification, and repository maintenance tools |

After the UI build above, install [just](https://github.com/casey/just) and run:

```sh
npm --prefix web-ui run check   # Svelte and TypeScript checks
npm --prefix web-ui run test    # targeted Vitest suites
just check                     # plugin test assets, then Rust fmt, clippy, and tests
node scripts/check-doc-links.mjs
node scripts/check-agent-assets.mjs
```

For an isolated daemon or native-app preview, follow the
[development workflow](.claude/skills/develop/SKILL.md). It gives the checkout its
own state and port. The [contributing guide](.github/CONTRIBUTING.md) covers the
full loop and the checks required for each kind of change.

- **Changing the application:** start at [AGENTS.md](AGENTS.md), then read the
  relevant area map and [feature guide](docs/features/README.md).
- **Building an extension:** use the [extension authoring guide](docs/agent-guides/plugins.md),
  including the starter component, local install, permissions, and verification.
- **Adding an agent integration:** read the [integration guide](docs/agent-guides/agent-integrations.md)
  and the [protocol reference](crates/chimaera-agent/PROTOCOL.md).
- **Understanding the design:** read the [architecture guide](docs/agent-guides/architecture.md).
  Dated proposals and decisions live under [docs/design](docs/design/README.md).

## License

Chimaera is licensed under the [GNU AGPL-3.0](LICENSE). A commercial license is
available for closed-source products and services: [contact the author](mailto:mkjberg@gmail.com).
Contributions require the [Contributor License Agreement](CLA.md); see
[contributing](.github/CONTRIBUTING.md) for the process.
