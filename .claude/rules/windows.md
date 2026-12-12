---
description: Windows conventions for every crate — spawning, process trees, paths, shared Win32 helpers, confined file access, platform arms.
paths: ["crates/**", "plugins/**"]
---

# Windows conventions

Windows is a native host: the daemon, the app, terminals, agents and `ssh` all run as Windows
programs, with no console of their own. These rules hold in every crate; `clippy.toml` refuses
the first three, so a violation fails `clippy -D warnings`.

- **Spawn through `chimaera_core::proc::command`.** It sets `CREATE_NO_WINDOW` (a console program
  started without it opens a window on the user's desktop) and nothing on Unix. Async:
  `tokio::process::Command::from(proc::command(..))`. A site that needs its own creation flags
  keeps `CREATE_NO_WINDOW` in them (`proc::TREE_CREATION_FLAGS`, `proc::DETACHED_CREATION_FLAGS`);
  `node scripts/check-spawn-flags.mjs` checks it.
- **Start a tree with `proc::spawn_tree` (or `spawn_tree_with` for a tokio command) and a
  `proc::TreePolicy`.** The tree is a Job Object on Windows and a process group on Unix; the
  policy says whether it ends with its owner, may break away, has limits, or starts suspended
  until adopted (`contain`). Hold the returned `ProcessTree`; do not signal a pid.
- **`chimaera_core::paths::canonicalize` and `paths::home_dir`, never std's or `dirs`'.**
  std's `canonicalize` answers a `\\?\` path that never compares equal to one git, a shell or
  the user wrote; `home_dir` is the profile folder on Windows, never `HOME`, so `~` means one
  folder everywhere.
- **A path sent to the UI goes through `paths::wire_path`** (`C:/x`, UNC as `//srv/share/`;
  unchanged on Unix). The wire never carries a backslash path.
- **A path taken from text** (a document, a terminal, an agent's reply, a request) **passes
  `paths::may_touch(path, bases)` before any filesystem call.** A lookup of another machine's
  share makes Windows sign in to it, and text can name one.
- **Win32 helpers shared by two crates live in `chimaera_core::win`** (UTF-16 strings, the system
  folders, Windows PowerShell and its encoded commands, command-line quoting, the process table,
  registry reads). Do not copy one into another crate; large FFI that belongs to one place (the
  app's pane views and title bar) stays there.
- **Folder-confined file access goes through the server's `confined` module**
  (`crates/chimaera-server/src/confined.rs`): a folder opened once, every name beneath it opened
  through that folder and never through a link. Plugin output folders, data packs, tool unpacks and
  ticketed downloads use it.
- **Unix-only code is `cfg(unix)` with a real Windows arm,** never a silent no-op, and the other
  way round. Only the arm of the host you build on compiles locally; CI's `windows` and Linux
  jobs compile the rest, so read the other arm twice (names, imports, types).
- **No blocking filesystem or process work on the async reactor** (`spawn_blocking`): a share or a
  dead mapped drive can take the SMB timeout to answer.
- Feature page and depth: [native app](../../docs/features/native-app.md#windows).
