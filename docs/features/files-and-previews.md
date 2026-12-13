# Files & previews

Browsing and managing the workspace's files. The file tree and the Finder browse, open,
and — via their right-click context menus — create, rename, delete, and download files
and folders; the preview service streams file bytes and renders them as code, markdown,
tables and spreadsheets, PDFs, images, Word documents, PowerPoint decks, Parquet,
video and audio, sandboxed HTML, Jupyter notebooks, program logs, Marp slide decks,
Mermaid diagrams, diagram boards, or a binary info card — plus a light single-file
editor. Reads and parsers have explicit size limits: large tables, PDFs and Parquet use
paging or ranges; Office documents and boards load bounded files in the browser, and
small editable text files load whole. The daemon streams raw bytes and bounds extraction
work for local, remote and cluster workspaces.

**Where it lives (shared):** UI `web-ui/src/lib/previews/` (`files.ts` loaders,
`fileStore.svelte.ts` the content store, `CodeView`, `MarkdownView` + `mdDoc.ts` /
`docLinks.ts` / `mdLive.ts` / `mdBlocks.ts` and the markdown engine in `doc/` (`parser.ts`,
`model.ts`, `render.ts`, `reader.ts`, `live.ts`, `embeds.ts`), `TableView`, `PdfView`, `ImageView`, `MediaView`, `HtmlView`, `BinaryView`,
`NotebookView` + `notebook.ts`, `LogView` + `logText.ts`, `SlidesView` + `marp.ts`,
`MermaidView`, `DocxView`, `PptxView` + `pptxDeck.ts` + `rangeZip.ts`, `BoardView` + `boards/`,
`ParquetView` + `parquet.ts`, `rawBytes.ts`, `RawTextView`, `ansi.ts`, `FinderView`, `cm.ts`) +
`web-ui/src/lib/workspace/FileTree.svelte` + glyphs in `web-ui/src/lib/shared/`
(`FileIcon`, `FolderIcon`, `icons.ts`). Daemon: **the preview endpoints are in
`crates/chimaera-server/src/fs.rs`**, except the notebook pager (`notebook.rs`). The file diff
viewer (`DiffView.svelte`) is shared with git — see [git.md](git.md).

## The file tree

- **What & when.** The rail's FILES section: a lazily-loaded directory tree of the workspace
  root. Browse the project and open files into panes.
- **How it's used.** Click a directory to expand/collapse; click a file to open it in the focused
  pane, or ⌘/Ctrl-click, ⌘/Ctrl+Enter, a middle click or **Open Beside** in its menu to open it
  beside ([open beside](workbench.md#splitting-tabs--drag-and-drop)). Start typing (or click the magnifier) to filter the loaded tree; the **collapse folders**
  button beside it folds every open dir and returns to the top. A directory link clicked
  in a terminal/chat reveals + flashes its row. File rows drag out (drop into a pane/split, or
  onto an agent to reference). Arrow keys move focus, expand/collapse folders, and return
  to the parent; Home/End jump to the ends. F2 renames and Delete asks for confirmation.
  Closing the confirmation returns focus to the row; after a delete it moves to the
  neighbouring row (the next one, or the new last one), so the arrow keys keep working.
- **Finding your place in a deep tree.** **Indent guides** — one hairline per depth under each
  level's chevron; hovering a row draws its parent folder's guide strong, so "which folder am I
  in" is answered without scrolling up. **Sticky ancestors** — while scrolled inside a folder,
  the ancestor dir rows of the first visible row pin to the top of the tree as a shelf (nearest
  three levels); click one to scroll to that folder's real row, click its chevron to collapse it.
  **Collapse anchoring** — collapsing a folder whose row has scrolled out of view (from its
  sticky copy, or the keyboard) brings that row back under its ancestors instead of leaving the
  viewport on unrelated content; a visible row stays put, and expanding never moves the row.
- **Where it lives.** `FileTree.svelte`; `fsList()` in `files.ts`. Route
  `GET /api/v1/fs/list?path=&hidden=` (server `fs.rs`).
- **Key behaviors.** Rendered as a flat list of rows (indent = `depth * 13px`, driven by a
  per-row `--depth` custom property that also draws the guides as a background gradient — no
  guide DOM), not recursive components. The tree is **its own scroller** (the rail body around
  it does not scroll): the sticky shelf is a zero-height `position: sticky` anchor at the
  scroller's top, recomputed once per frame on scroll or row change by probing
  `elementsFromPoint` (the inline create/error/listing rows make row arithmetic unreliable),
  and the scroller opts out of the browser's own scroll anchoring: the component anchors **every**
  row change itself (a pre-DOM snapshot of the first row under the shelf, restored once the new
  rows are in — WebKit has no anchoring of its own, so a relist above the viewport would
  otherwise shift the rows), and a collapse re-anchors on the collapsed row. **OS-desktop drops** (see
  [drag-drop-and-uploads.md](drag-drop-and-uploads.md)) name their destination: the targeted
  dir row gets an accent ring + wash and its expanded descendants a light wash (hovering a file
  targets its parent), the root target keeps the whole-tree frame, and a sticky
  `upload into <folder>/` label pins to the top of the tree for the length of the drag. App
  passes the exact folder via `dropDir` (null when no file drag is over the tree).
  Respects `files.showHidden`. Re-lists **only the dirs whose direct listing could
  have changed** — not the whole tree — when the workspace's git **epoch** bumps (parents of
  paths that entered/left the git dirty set: a symmetric diff, so both a new untracked file and a
  removal are caught), the client **fs epoch** bumps (the exact parent of that
  create/rename/delete — both parents for a rename; see "File management" below), or the daemon's
  mounted-path monitor reports that a visible directory changed on disk (covers ignored/non-Git
  paths and Finder locations outside the workspace). **Targeted +
  debounced (~250 ms) + coalesced** into one pass, so a working agent re-lists just the folder it
  touched, not every expanded dir — sparing a remote link a storm of `fs/list` calls. A
  modified-in-place file changes no listing (its badge updates reactively via `gitIndex`); a
  change under a collapsed dir needs no relist (its rollup dot is reactive too). Changed files show
  a right-aligned letter badge (M/A/D/R/C/T/U/!) and a recolored name; a collapsed dir containing
  changes shows a rollup dot.
- **Large-directory safety.** `fs/list` returns at most 1000 entries and carries an honest
  `truncated` flag. The tree and Finder surface that partial-listing state instead of silently
  looking complete, and offscreen Finder rows use browser layout containment. Filesystem preview
  requests share an eight-operation blocking-work ceiling, so a burst against a slow NFS/Lustre
  mount queues without consuming the daemon's async workers or an unbounded blocking-thread pool.

## File management (create / rename / move / copy / paste / delete / download)

- **What & when.** Right-click anywhere files show — tree rows, the tree background, Finder
  entries, Finder column backgrounds, file-backed pane tabs — for New File…/New Folder…,
  Copy/Cut/Paste, Rename…, Download (remote only), Copy Path, Reveal in Finder (the native app on
  a local workspace only), and Delete…. The FILES section
  header also carries new-file/new-folder buttons targeting the workspace root.
- **How it's used.** Creates are **inline**, VS Code-style: an editable row appears in place;
  the typed name may nest (`a/b/c.txt` creates the intermediate folders). A created file opens
  immediately (pinned). Rename swaps the row (or tab label) for an input with the stem
  preselected; renaming a *terminal/chat tab* pins the session name instead (the "master name"
  pattern — see [workbench.md](workbench.md)). **Copy/Cut/Paste** works from the menu and from
  ⌘/Ctrl+C/X/V while a tree row or Finder is focused (scoped so terminals keep their own
  copy): paste runs a server-side copy/move (bytes never round-trip the browser), copies get a
  macOS "name copy" sibling on collision, a cut row dims until it lands (Escape clears it), and
  a cut into the same folder is a no-op. **A copy also reaches the system clipboard** wherever it
  has a form there: in the native app on a local workspace the file or folder itself (it pastes
  into Finder, a mail, a chat app — what copying it in the file manager does); on a remote
  workspace or in a browser an image file (up to 64 MB) copies as a picture, and other files stay in-app only
  (their bytes are on another machine). Right-clicking any picture — the image preview, a chat
  message, a rendered document — offers **Copy Image**. **Reveal in Finder** ("Show in File
  Manager" on Linux) selects the file in the OS file manager; a remote window never offers it,
  and the shell refuses it from one. **Drag to move** between tree folders and Finder
  columns/rows/breadcrumbs; hold Option/Alt to copy. A file-preview tab can move its file into
  a folder too. The target and operation are named before release; hover opens folders,
  edges scroll, and invalid drops explain why. Files can also be **dragged from the OS desktop** onto
  a Finder column or a FILES-tree folder to upload into it (see
  [drag-drop-and-uploads.md](drag-drop-and-uploads.md)). Delete always confirms in a modal
  (permanent — no server-side trash), which names any file under the path with unsaved edits:
  the delete discards those buffers too. Whether it is asked from the context menu or the
  Delete key, focus goes back to the tree row on cancel and to the neighbouring row after
  the delete. Download streams a single file as-is (forced via the
  anchor `download` attribute so it never navigates the native webview), a folder as
  `<name>.zip`; it is **hidden on local workspaces** (the file already lives on this machine)
  and shown only on remote ones, where the window's origin *is* the ssh tunnel. On Windows a OneDrive online-only or deduplicated file downloads (and previews) with its real content, not as its empty stub: a reparse point that is not a link is reopened through its filter.
- **Symlinks.** A symlinked file/dir renders with an italic name and a small alias-arrow badge,
  its `→ target` on hover; navigation still resolves the target (a symlinked dir opens it). A
  **broken (dangling) symlink** is now visible — err-tinted, refuses to open — so it can be
  renamed or deleted (both act on the link itself, never its target; on Windows a junction or
  directory symlink is removed as the empty directory it is to Windows, `fs.rs` `is_directory_link`).
- **Where it lives.** UI: `shared/contextMenu.svelte.ts` + `ContextMenuHost.svelte` (the one
  right-click menu), `shared/ConfirmDialog.svelte`, `shared/fsNames.ts` (name validation +
  stem preselect), `workspace/fsEvents.ts` (the mutation bus), `workspace/fileClipboard.svelte.ts`
  (the in-app file clipboard + paste) + `workspace/fileTransfer.ts` (shared move/copy policy),
  `shared/clipboard.ts` (`copyFileToOs`, `copyImage`) over the shell's `copy_file_to_clipboard` /
  `reveal_in_file_manager` commands (`net/native.ts`; `hasLocalFiles()` gates the offer). Daemon: `fs.rs` handlers
  `create`/`rename`/`copy`/`move`/`delete` + `crates/chimaera-server/src/download.rs`.
- **Routes.** `POST /api/v1/fs/create {path, kind}` (makes parents; 409 if the target exists),
  `POST /api/v1/fs/rename {from, to}` (409 on existing target; symlink-safe; case-only renames
  allowed; cross-device moves refused), `POST /api/v1/fs/copy {from, to, on_conflict?}`
  (recursive; symlinks recreated as links, never followed; `unique` picks a free "name copy"
  sibling; refuses copying a dir into its own subtree; 250k-entry ceiling), `POST /api/v1/fs/move
  {from, to}` (rename, falling back to a guarded copy+delete across filesystems; refuses `$HOME`
  and dir-into-itself). Where the OS refuses to make a symbolic link (Windows without Developer
  Mode or an administrator; a junction needs neither and is always recreated), a copy puts the
  link's target in its place (a file always, a folder only when it lies inside the copied tree
  and doesn't hold the link) and leaves any other link out; the answer then carries `links`
  (`copied_targets`/`skipped` counts, up to 20 names each) and the paste's chip says what
  happened, so a copy never silently lacks entries. A move across drives that would leave a link
  out moves nothing (`fs.rs` `copy_recursive`, `workspace/fileTransfer.ts` `linkNotice`).
  `POST /api/v1/fs/delete {path}` (recursive; refuses `/` and `$HOME`),
  all bearer-authed. `fs/list` entries now carry `symlink`/`target`/`broken` (additive, absent
  on older daemons). Downloads ride the ticket pattern: `POST /api/v1/fs/ticket` accepts
  directories too, and the unauthenticated `GET /download/{ticket}` streams a file (with
  `Content-Disposition: attachment`, RFC 5987 unicode names) or a zip built on the fly
  (`async_zip` through a 64 KiB duplex — bounded memory, no disk spool). The ticket target is
  opened once without following symlinks; folder traversal stays anchored to that descriptor and
  opens every component relative to it with symlink following disabled. A 250k-entry ceiling plus
  separate 8 MiB ceilings for one directory's retained names and the DFS stack's full relative
  paths abort loudly before a wide/deep tree can amplify traversal memory. `/raw/{ticket}` stays
  file-only and streams byte ranges from disk instead of materializing the whole file.
- **Key behaviors.** Every mutation bumps the client `fsEpoch` (tree + Finder re-list from any
  surface's change) and nudges `git::mark_path_dirty`. App subscribes to `lastFsMutation`:
  a rename/move **rewrites open tabs** (file/diff/finder, prefix-aware for folder renames —
  `rewriteTabPaths` in `layout/layout.ts`); a delete closes tabs under the path and retargets
  Finders to the parent (`pruneDeletedPath`). A slow (remote) listing shows a delayed spinner —
  a per-node "listing…" row in the tree, an incoming-column spinner in the Finder. Unsaved
  buffers follow an in-app rename or move to the new path. Escape cancels any inline input; blur
  commits a non-empty valid name. Finder descents reveal the new column with the smallest possible
  horizontal movement; refreshes preserve the user's horizontal position and re-list only affected
  visible columns, coalescing mutation and disk-watch bursts.

## Find within a document

The [pane Find command](workbench.md#find-in-the-current-pane) opens the existing
CodeMirror search panel for code/source editors and the PDF viewer's document
search, even when focus is in pane chrome. Rendered markdown uses
`shared/DocumentFind.svelte` / `domFind.ts`: literal, case-optional matching across
inline formatting, with CSS range highlights that leave renderer-owned DOM and
reference selections intact. `readingWindow.ts` materializes parked paragraphs
while search is open, then resumes windowing on close. Search skips collapsed
content and is bounded to 2 million characters, 50,000 text nodes and 1,000
matches; a limit notice means results are partial. Closing or leaving the tab
clears highlights and observers. Opening or closing folded sections refreshes
matches, including nested folds. PDF keeps its existing page-text search limits.

## Finder navigation and controls

The Finder shows the directory chain in columns. Its toolbar exposes **parent folder**, the
full breadcrumb, **New folder**, and a **folder actions** menu with New File, New Folder,
Paste, Copy Path, and workspace/home jumps. The breadcrumb scrolls to keep the current folder
visible in narrow panes. The active column determines the toolbar and keyboard paste
destination; clicking an empty column activates it. Ancestor selections use a neutral fill;
the active selection has an accent edge and a stronger keyboard focus ring. The footer shows
the item count and selected name, or the current drop destination with the copy modifier.
Drag/copy guidance also appears in entry tooltips. Outside-workspace locations retain a quiet
return link in the footer.

Arrow keys select entries and traverse columns; Home/End jump to the first/last entry.
Selection scrolls into view and is exposed through the tree's active descendant. A single click
or keyboard selection previews a file inside the Finder. Double-click, Enter, the context menu's
Open, or the preview's **Open** button opens a pinned file tab (and pins an existing preview tab).
Cmd/Ctrl-click opens beside the Finder, reusing an already-open file as usual.
F2 renames and Delete opens the existing delete confirmation. Inline name inputs retain their
normal text-editing shortcuts. Broken links remain manageable but never open. A failed or
superseded folder navigation cannot start a create operation in a different directory.

The preview column shows the filename, size and modification time above a read-only excerpt.
Images, the first PDF page, Markdown, code/logs, table/spreadsheet rows, HTML reports, media and
notebook cells reuse `shared/embed/EmbedCard.svelte` and its bounded loaders; other formats show
file information with Open for the full viewer. Media waits for Play. The column's divider can be
dragged or adjusted with arrow keys (Home/End for the limits, double-click to reset); below 580px
of Finder width the preview sits beneath the columns. Its space stays reserved while browsing
folders so the file rows do not move between the two clicks of a double-click.

`previews/FinderPreview.svelte` debounces selections by 150ms, cancels superseded target
resolution, and mounts only the current file's card, keyed by path. Parked/hidden views release
their preview, including media and HTML frames. The preview sits outside the file tree's keyboard
scope, so interacting with its content never invokes file rename/delete or navigation shortcuts.
These are existing preview endpoints; no new daemon routes or persisted layout fields are needed.

## Raw reads & lightweight editing

- **What & when.** Ranged byte reads back the code viewer, image/PDF/HTML previews, and the small
  editor (code, markdown live/source, HTML edit/split — all one `CodeView`).
- **How it's used.** `GET /api/v1/fs/file?path=&offset=&limit=` returns a slice with
  `X-File-Size`/`X-Truncated`/`X-Mtime` headers, plus `X-Content-Hash` (SHA-256) when the body is
  the whole raw file; `.gz`/`.bgz` files are decompressed transparently (offsets address
  decompressed bytes). `PUT /api/v1/fs/file?path=&expect_hash=` (or `expect_mtime=` against a
  daemon that never sent a hash) writes atomically: a temp file renamed over the target (on Windows `ReplaceFileW`, so the file keeps its attributes, permissions and alternate data streams), except that a file with other hard links is rewritten in place on every platform, so its other names see the change. Cmd/Ctrl+S saves; Mod-f searches (every
  editor, read-only ones too); the **Autosave** setting (`editor.autosave` off | after a delay,
  `editor.autosaveDelay`) saves after idle typing and on blur / tab switch. **Word Wrap**
  (`editor.wordWrap`, on by default) wraps long lines to the pane in every CodeMirror surface (the
  editor, diffs, comparisons, the settings JSON); a wrapped line's continuation rows hang under its
  own indentation, up to half the pane width (`previews/wrap.ts`). Markdown live always wraps.
- **Where it lives.** `fs.rs` (`file`/`read_file_response`/`read_gz_slice`, `put_file`/
  `write_file_atomic`); UI `previews/buffers.svelte.ts` (the buffer store), `CodeView.svelte` (a
  view onto a buffer) + `cm.ts`, `textCodec.ts` (byte fidelity), `merge.ts` (three-way merge over
  `node-diff3`), `drafts.ts` (the journal), `CompareView.svelte`, `layout/CloseDirtyDialog.svelte`.
- **Buffers outlive views.** The buffer store owns each open file's `EditorState` (text, undo
  history, cursor) and what it knows about the disk (base text, content hash, mtime token, line
  endings/BOM). A `CodeView` attaches to it; unmounting detaches, and a buffer with unsaved edits
  lives on — closing a pane, the keep-alive cap, split, zoom, a tab drag, a workspace switch and a
  rename of the file or a parent (the buffer re-keys) all come back to the same text and undo
  stack. `shared/editing.ts`'s `dirtyFiles` mirrors the store, so the tab dot, beforeunload and
  the reload gate protect an unmounted dirty buffer too. A clean buffer is forgotten with its last
  view. Two views mounted on one buffer at once (a tab mid-move) never both edit: the newer takes
  over and the older shows "open in another pane" — and resumes, from the buffer's current state,
  if the newer one unmounts first.
- **Closing asks.** Every close of a tab whose file is dirty — ×, middle-click, Close / Close
  Others / Close All, Cmd/Ctrl+W and the close-view chord — opens **Save / Don't save / Cancel**
  (one dialog for several files). A save that fails keeps its tab open with the reason. Save
  waits at most 15 s (a dead link): past that it reports "not saved" and hands control back
  while the save carries on in the background. Cancel and Escape stay live while saving and
  only keep the tabs open. In the native app, closing a window or quitting asks the same way
  over every unsaved file in the window (see
  [native-app.md](native-app.md#unsaved-edits-on-close-and-quit)).
- **Saves are verified.** A save sends the base's content hash; success (whose reply carries the
  new hash) marks the buffer clean only if nothing was typed since it was sent (save
  generations). A save gets a 20 s timeout and one automatic retry once the events link is back
  (the precondition makes it idempotent: the daemon answers success without writing when the disk
  already holds the bytes), with a visible "not saved, retrying" / "offline" status. A save is
  refused — never a silent overwrite — while a conflict is open.
- **Disk changes merge instead of clobbering.** When the file moves on disk (an agent editing it),
  the buffer reads it whole and hashes it: a clean buffer reloads in place (cursor kept), a dirty
  one three-way merges base / mine / disk line-wise. A clean merge applies as minimal edits with
  a quiet "Merged changes from disk" notice (view diff, undo); overlapping or adjacent edits raise
  the conflict bar — **compare** (a side-by-side diff), **keep mine** (the disk becomes the base,
  so the next save deliberately wins), **take disk** (undoable). The disk token is adopted only
  together with the content it names, and a read that raced a save is discarded, so our own write
  never reads as a conflict. A 409 on save takes the same path.
- **Byte fidelity.** Files up to the 1 MB edit cap load in one request. Uniform CRLF or lone-CR
  line endings, a UTF-8 BOM and the final newline round-trip exactly (the editor holds LF text;
  the save re-joins with the file's own break). Mixed line endings, text that is not valid UTF-8,
  compressed files and anything past the cap open **view-only** with a note saying why.
- **The draft journal.** About a second after typing stops (and on hide/pagehide) dirty text is
  written to IndexedDB and mirrored to the daemon (`PUT /api/v1/fs/drafts`, ≤ 1 MiB, under
  `~/.chimaera/drafts`; a listing reads only each draft's small metadata sidecar, and the client
  reuses one for 3 s across opens) — a new tunnel port is a new origin with an empty IndexedDB.
  Opening a file whose draft differs from the disk shows "Recovered unsaved changes from …" with Restore /
  Discard, never a silent restore; a draft typed against an older disk version restores through
  the merge. Each layer holds one draft per path, so until the open's lookup settles, and while
  a draft is on offer, the window journals none of its own edits (they would overwrite the
  offer's only copy): the status bar says "draft not backed up" until restore, discard or a
  save. When both copies exist with different text the newer wins by the writers' own
  clocks (each PUT carries the client's `updated_ms`, answered back as `client_updated_ms`), not
  the daemon's arrival stamp, which runs on another machine's clock; a mirror copy from an older
  client falls back to that stamp. A save of exactly that text, a discard, or an edit (an undo,
  say) that takes the buffer back to the disk text clears both copies — but only the record this
  window wrote (each carries a per-page `writer` id; the mirror's `DELETE ?writer=` spares
  another window's) or one holding exactly the saved or discarded text, so one window's save
  never drops another window's draft of the same file.
  Mirror writes for a path land in issue order, so a late journal write never re-creates a
  cleared draft. A hide/pagehide flush re-journals every dirty buffer even when its text is
  unchanged (another window may have overwritten the path's one record) and sends drafts as
  keepalive requests only within a shared 56 KiB budget of
  encoded body bytes (the browser's keepalive quota); the rest go as normal requests, with the
  IndexedDB copy regardless. A journal that failed
  everywhere shows "draft not backed up" in the status bar. Older daemons without the routes fall
  back to IndexedDB only.
- **Other windows.** Same-origin windows announce dirty paths over a `BroadcastChannel`; a window
  showing a file another one holds unsaved shows "Unsaved edits in another window", and does not
  offer that window's live draft as a recovery. A window holding unsaved edits re-announces them
  every 10 s (60 s while hidden, the browser's own throttled pace); peers forget a window silent
  for 30 s (3 min if it said it was hidden), so one that crashed without its goodbye stops hiding
  its draft from recovery. Nothing beats while a window holds no unsaved edits.
- **Key behaviors.** Read chunk cap 2 MB (default 256 KB); PUT body cap 1 MB (editing is for small
  text files — 413 over). Writes go through a hidden tmp sibling + rename, keep the original
  mode, and call `git::mark_path_dirty` so the git panel refreshes without polling. Gzip
  decompress is capped at 64 MB/request (defuses gzip bombs). Open-at-line requests
  (`shared/reveal.ts`) place the cursor, center the range and flash it.
- **Languages.** Every code surface — the editor, compare and diff views, notebook cells,
  markdown fences, embed cards — picks a grammar through one module, `previews/languages.ts`:
  `languageFor(path, text)` for a file, `languageNamed(name)` for a fence or kernel. The list is
  CodeMirror's own (`@codemirror/language-data`, each loaded on first use) plus Typst and a few
  research dialects that borrow a shipped grammar under their own name: **Snakemake** (Snakefile,
  `.smk` → Python), **Nextflow** (`.nf`, `nextflow.config` → Groovy), **Makefile**, **Justfile**
  and **Apptainer** (`Singularity`, `.def`) → Shell, and **R Markdown** / **Quarto** (Markdown
  with `{r}` chunks highlighted). Names the list misses or gets wrong are mapped by table: cluster
  job scripts (`.sbatch`, `.slurm`, `.pbs`), shell dotfiles and `.env`, `Containerfile`, MATLAB
  `.m` (Octave's grammar), `.cfg`/`.conf`/ignore files/`requirements.txt` (INI), lockfiles, JSON
  and XML variants, `.pyi`, `.F90`, `.cu`, `.svelte`, `.bib`, and more; fences accept the short
  names agents write (```` ```py ````, `console`, `rs`, `matlab`). A file with no extension falls
  back to its `#!` line (`#!/usr/bin/env python3`, `-S snakemake`, `Rscript`). Languages with no
  close grammar (HCL, Nix, WDL) stay plain text rather than wear a wrong one. Linting is not core:
  the only marks in the gutter are plugins' `diagnostics/1`.
- **The language picker.** The editor's bottom bar names the file's language; picking another
  (or Plain text) re-highlights in place and is remembered per file in this browser
  (`languageOverrides`, a capped LRU in localStorage, `previews/pathMemory.ts`). Picking what the
  file is detected as goes back to detecting.

## Rendered previews

- **Markdown.** `MarkdownView.svelte`, with Obsidian-style modes **live | reading | source**.
  The 30px toolbar groups regular-weight mode labels with a flat selected fill,
  switching to a compact mode menu
  below 420px. Issue counts never shrink; Publish and Outline use named icon buttons
  below 620px. The editing hint appears only when it fits, with the full gesture described
  by the Live control. Error/status notes stay on one line with their full text on hover.
  A file opens in the mode it was last shown in — remembered per file in this browser's
  `localStorage` (the 300 most recently opened; `mdDoc.ts` `createModeMemory`, every access
  guarded, so a private window just forgets) — else in the **Markdown Default Mode** setting
  (`editor.markdownDefaultMode`: live, reading or source; **live** by default — it IS the
  reading view until you double-click). Opening in reading or live costs one request, the
  source (the store's first 256 KB chunk, which the editor modes reuse; a source past it and
  under the 1 MB edit cap is read whole once): the editor mounts on the first source click or
  double-click.
  Files over the 1 MB edit cap and binary-content files always open in reading and stay
  there (an editor click on one says why in the mode bar).
  **One parser for every view** (`previews/doc/parser.ts`): lang-markdown's GFM language plus
  the document extensions — `$`/`$$` math (`mdMath.ts`), comrak's single-tilde
  strikethrough (`~x~` strikes like `~~x~~`, flanking by the same rules; three tildes are
  text), footnote references and definitions (`[^id]`, `[^id]: …`, a definition's
  continuation lines indented four columns), and Obsidian wikilinks (`[[note]]`,
  `[[note|alias]]`, `[[note#heading]]`, `![[embed]]`). Live parses with it through
  lang-markdown, reading through the same configured parser, so the two can't disagree
  about what a line is.
  - **live** is the reading view with editing a double-click away. It shows the reading
    render itself (same DOM, same manners: a click selects, a link opens, a rest previews, a
    drag references) until you **double-click** a block — then the editor takes the render's
    place with that block where it was and the cursor on the character under the pointer
    (`MarkdownView` `editing`; mdBlocks `enterAtPoint`, the press mapping below); **Enter**
    with the pane focused is the keyboard's way in, the cursor at the top block's first
    line, scrolled into view — and
    **Esc**, or the live tab again, returns to the render with your place kept (the mode bar
    names both gestures). A document is read far more than it is edited, so live never
    turns a click into a cursor. In the editor, Typora's model: every top-level block
    the cursor is not in is the reading renderer's own DOM for it (block widgets from a state
    field, `mdBlocks.ts`, drawn by `doc/render.ts` with the same `.md-doc` CSS), so live and
    reading match block for block — same elements, same tops and heights, light and dark;
    only the block being edited shows as source, styled by `mdLive.ts`'s inline decorations
    (headings sized, marks hidden off the cursor's line, a table's pipes aligned). Nothing
    reveals while the editor is unfocused, so a document opens looking exactly like reading.
    Link reference definitions and comments, which render nothing, stay as muted source.
    - **Entering a block.** A click lands the cursor on the character clicked — mapped
      through the block's `data-sourcepos` lines, then the rendered text before the pointer
      aligned against the source minus its syntax (`doc/live.ts` `sourceOffset`); in a table,
      the clicked cell (a row shorter than the header gets its missing pipes first, so typing
      lands in that column) — and the clicked text stays where it was on screen. Arrow keys
      step into the adjacent block at the same column and reveal it; a selection reveals
      every block it touches; a double-click selects the word. **Mod+click follows** a link or
      wikilink through the same routing as reading, below (Mod+Shift+click opens a file link
      beside; a same-document `#heading` or `#L12` reveals its line in the editor, found in
      the buffer itself with the slugs reading gives it); a plain click edits. Right-click
      gives the same URL menu as reading. A **task box** toggles its source line (`- [ ]` ↔
      `- [x]`), a copy button copies, the properties header folds the panel.
    - **Nothing jumps.** A block's height is known before it paints: a cache of measured
      heights keyed by what the block renders and the column it rendered at, so a block
      rendered again (the cursor left it, it scrolled back into view) is exact, and its drawn
      DOM is kept to come back as it was — highlighted, typeset, loaded. The line being acted
      on — the clicked text, the block an arrow entered, the line being typed, the cursor's
      line under an agent's write above it — keeps its place through CodeMirror's scroll
      anchor. Margins collapse as in reading: each widget is a margin-free `flow-root` box
      that starts with a zero-height "ghost" of the previous block's trailing edge. An edit
      patches the block structure around itself instead of rebuilding it (a heading,
      definition, footnote or raw-HTML change recomputes the whole). A **figure** (a
      paragraph that is one image reference) stays drawn under its source line while you
      edit it — as it was when you entered it, so retyping a path redraws only when the
      cursor leaves — and stepping through a document of figures moves nothing but a line.
    - **Measured** headless (Chromium) on a 5,000-line document: a keystroke 4–5 ms (p95
      ~7 ms), typing that splits blocks ~5 ms (p95 ~9 ms), an arrow into the next block
      3–4 ms (p95 ~10 ms), a click into a rendered block ~6 ms (p95 ~18 ms), a warm open
      ~50 ms.
    **Equations** — `$…$` and `$$…$$`, Obsidian's dollar dialect, plus GitHub's
    ```` ```math ```` fence (the same block under another name; `` $`…`$ `` and Codex's
    `\(`/`\[` are not recognized in files) — render as reading typesets them; revealed, the
    LaTeX shows as mono source, with inline equations on the block's other lines typeset. A
    line opening with `$$` starts a **block** whose lines
    are raw until the first later line containing `$$` (so a continuation line like
    `+ \left(1-w\right)` can't become a bullet list), but only when that closer is in sight
    before the next blank line: prose that merely starts with `$$` stays prose, and a slip
    costs at most a paragraph. The server mirrors the block rule by promoting such blocks to
    comrak's math fence before parsing (`fs.rs` `promote_math_blocks`) and hands every
    equation over as the same `span`; being a line pass, it reads a block inside a list item
    indented four columns or more as code, where the editor still renders it. `mdMath.ts` is
    the parser extension; its delimiter rules mirror comrak's `math_dollars` so live and
    reading agree on what is math (`$5 and $10` stays currency, while `$HOME/$USER` in prose
    becomes math — as on GitHub), and one case list, `previews/mathBlocks.fixture.json`, pins
    the block grammar for both sides: the Vitest and Rust suites each run every case, with
    the known divergences named in it.
    **Mode switches keep your place**: the top visible block's first source line and its
    offset go from one mode to the next, so the same block sits at the same height; one
    scrolled partly past the top keeps that share of itself past it (a 90 px figure that is
    one line of source keeps that line in view — `mdDoc.ts` `placeOffset`).
  - **The column** (reading, the properties card and live's editor alike) is 48em of the
    document font — Claude.ai's reading measure, ~650 px / ~100 characters at the 13.5 px
    default — so A−/A+ keeps the line length, capped by the **Reading Width** setting
    (Appearance; the chat transcript's ceiling too, `chat.contentWidth`) so a document is
    never wider than a transcript; a narrower pane fills what it has.
  - **reading** is the complete non-editable render, drawn **in the browser** by the shared
    renderer (`previews/doc/`) from the document's *current* text: the editor's buffer once
    the editor holds the file (unsaved edits included — a live keystroke shows the next time
    reading does), else the file as last read, which the store refreshes on saves and agent
    writes (`MarkdownView` `currentText`, the one seam). `model.ts` turns the syntax tree into
    plain blocks with source ranges; `render.ts` draws them through one builder with two
    targets — real elements (createElement/textContent; the only parsed markup is the
    document's own raw HTML through DOMPurify, KaTeX and mermaid through their sanitized
    helpers) and an HTML string for the parity tests. `reader.ts` keeps the article in step
    **incrementally**: the parse reuses the previous tree (lezer fragments), and each
    top-level block is keyed by its source plus what it reads from the rest of the document
    (heading ids, footnote numbers, reference definitions) — a block whose key survives keeps
    its DOM nodes and only its line numbers shift, so an agent rewriting one paragraph never
    re-flows, re-decodes an image or re-typesets an equation elsewhere. Measured on a warm
    tab: a 5,000-line document renders in about 90–120 ms, an edit to one paragraph in 7–15 ms,
    a line inserted at the top (every block's lines shift) in about 18 ms. A file the client
    can't hold — over the 1 MB edit cap, binary content, a source that can't be read — falls
    back to the daemon's render: `GET /api/v1/fs/markdown?path=` → `{html, frontmatter}`,
    comrak GFM (+ `math_dollars`, alerts, footnotes, heading ids, `sourcepos`) →
    **ammonia-sanitized** HTML (source cap 4 MB), refreshed in place on saves/agent writes,
    with the same markup (below), so the view's chrome and logic run on either. Equations
    arrive as `span[data-math-style]` LaTeX literals in both, typeset under the one KaTeX
    policy every surface shares (`shared/math.ts`, loaded on demand at the first equation,
    memoized, time-sliced — the first 8 ms synchronously, the rest at idle).
    **Parity** is pinned by one case list, `previews/doc/parity.fixture.json` (159 cases,
    every construct): Vitest runs each through the client renderer's string target and the
    Rust suite through comrak + ammonia (`fs.rs` `markdown_parity_tests`), under one
    normalization; the few known divergences are named in the file (wikilinks exist only on
    the client; the string target can't run DOMPurify, so the sanitizer cases are checked in
    the browser). What the render carries:
    - **Properties.** A leading `---` YAML block (`---` alone on line 1, a closer exactly
      `---` within 200 lines, a `key:` line inside — the daemon's rule, `doc/model.ts`
      `frontmatterOf`; live uses it too) is never body: it shows as a compact, collapsible
      key/value panel above the document (collapsed state remembered in this browser). A
      tiny tolerant reader (`mdDoc.ts` `parseFrontmatter`, no YAML library) handles
      `key: value`, `key: [a, b]`, `- item` lists, `|`/`>` blocks and true/false (a check
      box); a nested value shows as its source, and a block it can't read at all shows whole
      as source. Every value is text, never markup. Live mode keeps frontmatter as muted
      source.
    - **Callouts.** GitHub's alerts and Obsidian's callouts are one construct
      (`doc/callouts.ts`): a quote whose first line opens `> [!type]` (any case, any type —
      letters of any script, digits, `-`, `_`; the marker right after the quote's `> `, as
      comrak reads it), an optional fold mark (`-` starts folded, `+` open) and an optional
      title, read as markdown. It renders as `div.markdown-alert.markdown-alert-<family>` with
      a `p.markdown-alert-title` — or, foldable, `details`/`summary` with a chevron — a tinted
      card with a colored rule and a title row led by the family's glyph. GitHub's five keep
      GitHub's colors (`important` purple, `caution` red); Obsidian's types and aliases get
      Obsidian's families (`abstract`/`summary`/`tldr`, `info`, `todo`, `success`/`check`/
      `done`, `question`/`help`/`faq`, `failure`/`fail`/`missing`, `danger`/`error`, `bug`,
      `example`, `quote`/`cite`); an unknown type draws as a note titled with its own name.
      Tints are semantic theme tokens (`--syn-*`, `--rate`, `--warn`, `--err`, `--muted`),
      so every curated theme restyles them; one table feeds the view's stylesheet and the
      exported page's. The daemon's fallback renders only GitHub's five, with a plain-text
      title (the parity corpus records the difference).
    - **Task boxes.** `- [x]` items render as `span.md-task[data-task=done|todo]` (never an
      `<input>`; a raw checkbox becomes the same span), drawn as a check box in place of the
      bullet; a done item's own text is muted and struck through. A click toggles the item's
      source line in reading too — an edit through the file's one buffer (the editor's, which
      mounts hidden if it hasn't yet), so the file turns dirty, undo takes it back, autosave
      applies.
    - **Footnotes.** `[^id]` references number in the order they are first made, as
      `sup.footnote-ref > a[href="#fn-id"]`; the definitions gather at the end in
      `section.footnotes`, each with a back-reference per reference; one nobody references is
      dropped. The jumps work both ways.
    - **Code.** Fences are highlighted by the same lezer highlighter live and the editor use
      (`cm.ts` `codeHighlight`, so colors match), the grammar loaded lazily per language,
      and painted in the same slices as equations (the first 8 ms with the render, so the
      first screen and an edited fence arrive colored; the rest at idle) — a long document's
      fences never paint in one task. A ```` ```mermaid ```` fence lays out as a
      diagram (`shared/mermaid.ts`: its own lazy chunk, strict security level, sanitized
      SVG), again on a theme change; one that won't parse shows its source under the parser's
      message.
    - **Raw HTML** in a document renders through DOMPurify under chat's policy (no `style`
      tags or attributes; http(s) links open outside with no opener) narrowed to what the
      daemon's ammonia allows — its tags and per-tag attributes, ids namespaced
      `user-content-`, classes limited to the render's own, schemes limited to its list. An
      HTML block that opens a wrapper around markdown (`<details>` ⏎ text ⏎ `</details>`, a
      README's `<div align="center">`) is sanitized as one run with it, so the markdown lands
      inside, as on the daemon.
    - **Wikilinks** (read for Obsidian vaults; the daemon shows them as text) are links
      carrying `data-wikilink`: `[[note]]` points at `note.md`, `#heading` at its slug (into
      any other file the fragment is a spot kept as written — `[[paper.pdf#page=34]]` opens
      and previews page 34), and a click resolves it like any document link, by name in the
      workspace when it isn't beside the document. `![[plot.png]]` is an embed (below), found
      by name when it isn't beside the document.
    - **Embeds.** An image-syntax block — a paragraph that is one `![alt](target#fragment)`
      or `![[name]]` and nothing else — draws as an [embed card](#embed-cards) (a PDF page, a
      table slice, a code excerpt, a notebook cell, a note's section…), the same in reading
      and live. An embed of a file that is not a picture draws its card wherever it stands in
      a paragraph, as Obsidian embeds — `![[paper.pdf#page=34]] *Figure: …*` is the page with
      its caption under it (`render.ts` `renderWithEmbeds`); an inline picture stays inline,
      and an embed in a heading or table cell stays a file link. A **picture** keeps drawing as a picture — through the card's image body, its
      frame and header dropped (`MarkdownView` CSS) — with its box reserved from the header
      dimensions before a byte loads, `|400` size hints, `#xywh=` crops, and a missing file
      said in place; a click opens it in a pane (in live: Mod+click; a plain click edits its
      line). Every image-shaped reference in the document, inline ones too, resolves in
      **one** `fs/resolve_targets` round trip (`doc/embeds.ts` `DocEmbeds`, shared by the two
      views; asked again when the set changes or the file changes on disk — not for this
      window's own saves; a `![[name]]` that misses beside the document costs one by-name
      lookup more). On Windows a network share is looked at only on a server the document's
      folder, a base or the workspace stands on; any other (`![x](file:////srv/s/a.png)`,
      `\\srv\s\a.png`, `\\srv@80\…`, escaped or not) is `missing` without a connection, since a
      look signs in to that server ([native app](native-app.md#windows)).
      What the daemon leaves unanswered (unreachable, out of time) is asked
      again with a bounded backoff, and at once when the daemon link returns — never while
      the page is hidden. A drawn-again block reuses its answer, so nothing flashes; an answer
      past its ticket's life is asked again before anything draws or opens from it; cards are
      destroyed with their block. A card's excerpt
      of another note is the card's own (marked), not a transclusion through this renderer.
    - **Anchors.** Heading and footnote ids carry GitHub's `user-content-` prefix (heading
      slugs GitHub's, `-1`, `-2` on repeats), so a document can't clobber the app's own ids;
      a `#my-heading` or `#fn-1` link finds `user-content-my-heading` inside *this* document
      (never a global lookup — every open document shares the page) and scrolls there
      without touching `location.hash`.
    - **Line mapping.** Every block element carries `data-sourcepos` (lines of the original
      file, frontmatter included — the properties panel stands in for its lines; raw HTML
      gets its block's). A selection's reference chip names the lines its two ends sit in,
      and a **reveal** (a `#L12` link, `shared/reveal.ts`) scrolls to the tightest block
      holding the line and flashes it — only while reading shows; in live/source the editor
      takes the reveal (`acceptReveal` on `CodeView`).
    **Tables scroll, never squeeze** — one recipe shared with the chat transcript and the
    live mode's table widget (`web-ui/src/app.css`, "Markdown tables"; [chat mode](chat-mode.md))
    minus their host wrapper: the `<table>` itself is the horizontal scroller, so a table whose
    columns can't fit the reading column scrolls in place (prose cells still wrap at spaces).
    GFM `:--:` / `--:` alignment is honoured through the `align` attribute both renders write
    (as comrak does); numerals are tabular. Unlike chat, headers wrap like any cell, and a
    hand-written `<table>` in the file gets the same scroller (the sanitizer still reshapes it:
    no `tfoot`, no `width` / `style`). A table, fence or display equation wider than the column
    is a tab stop while it overflows (`shared/scrollRegion.ts`, re-checked on pane resize, text
    size, and late layout); the reading pane itself is a region named after the file, so Tab
    reaches it and arrow keys scroll — WebKit never makes a scroller focusable on its own. The
    selection's reference chip follows any of them scrolled sideways, not only the pane's own
    scroll.
  - **source** is the same editor as plain raw markdown (an extension swap in CodeView's
    `extra` compartment — never a remount, so the buffer, undo history, and dirty state
    survive every toggle; the file is only written on Cmd/Ctrl+S).

  **The outline** (the mode bar's `outline` toggle, open or closed remembered in this
  browser) lists the document's headings beside it, in every mode: reading reads them off
  its render (the fallback's too), live and source off the editor's own syntax tree, with
  the ids reading gives them (`doc/model.ts` `outlineOf`; frontmatter skipped). The
  current heading — the one the view's top sits in, the last one in view at the very end —
  follows the scroll; a click jumps (reading scrolls to it and flashes it, the editor
  scrolls its line to the top without moving the cursor).

  **Links in documents open** (`previews/docLinks.ts`, both modes). A document-relative path
  (`other.md`, `../data/run.csv`, `figs/a%20b.png`, a local `file://` URL) resolves against
  the document's folder, a root-relative `/docs/x.md` also against the workspace root, and
  the daemon confirms it (`POST /fs/validate`, `strict`: only the exact join, so a broken
  `b/spec.md` never opens `spec.md`) before anything opens — except a **wikilink**, which
  names a note, not a path: it validates by name too (the window's workspace index, one
  unique match; several say so), as Obsidian resolves it. The file (or folder)
  then opens through the shared opener (`shared/openPath.ts`, registered by the app) —
  Cmd/Ctrl+click or a middle-click opens it beside. `#L12` / `#L12-L20` opens the file at
  those lines (a reveal); `other.md#heading` opens the document and then scrolls to the
  heading once it has rendered (a small pending-anchor map, keyed by path). A link that
  resolves to nothing shows a brief inline "not found" hint where it was clicked; web URLs
  keep their routing (a live local app in a browser pane, anything else in the real
  browser); mailto:/tel: stay the browser's; any other scheme is dropped.

  Rendered documents carry the workbench's reading chrome: fenced code blocks and blockquotes
  get the same hover copy button as the chat transcript (`shared/copyDecor.ts`, one decorator
  for both surfaces; never inside an embed card), and **document-relative images** (a
  `figs/plot.png`-style src, a relative src in raw HTML too — never requested from the app's
  origin first) resolve against the file's directory from the document's embed answers
  (above): a ticketed `/raw/` URL the daemon keeps while the file is unchanged, and a new one
  for a new version — http(s) URLs pass through, any scheme the daemon's sanitizer would
  strip (`data:`, `file:`, `javascript:`) loses its src or href. Live draws all of it with
  the reading renderer; raw HTML renders there as in reading once you leave its block. (The
  daemon-render fallback keeps its own ticketed images, `rawTicketUrl`.)

  The toolbar carries a quiet **"N issues"** chip (`previews/DocIssues.svelte`) when the
  daemon's portable-dialect check (`GET /api/v1/fs/check_document`) finds errors or warnings:
  broken links and embeds, missing anchors, absolute paths, missing alt text, syntax GitHub
  shows as literal text. Clicking an issue reveals its line; it re-checks after disk changes,
  only while visible. Details:
  [agents.md](agents.md#documents-the-portable-dialect-check_document-and-the-issues-chip).

  **Hover previews on links** (`previews/doc/hoverController.svelte.ts`, the popover
  `doc/HoverPreview.svelte`, pure pieces in `doc/hover.ts`). While the document shows its
  render (**reading**, or **live** before entering a block), rest the pointer on a link for
  400 ms. While editing in live mode, hold Mod (Cmd or Ctrl) over a link in a rendered block
  or the source; letting go of Mod keeps the popover open while the pointer stays. From the
  keyboard, **Mod+K** on a focused rendered link or with the cursor in an edited link shows
  it, and again hides it. What it shows: a `.md` link
  (or a `#heading` in this document) the section it names — its heading down to the next of
  the same rank — or the document's opening, drawn by the reading renderer (equations,
  highlighted fences, diagrams, pictures), a step smaller and height-capped; a footnote
  reference, its note; any other file, the compact body its [embed card](#embed-cards) gives
  it at the link's fragment (a PDF page, a picture or its `#xywh=` region, a table's rows, a
  code excerpt). Web links show nothing. The target resolves through the document's embed
  answers (one `fs/resolve_targets`, shared with the views; a wikilink by name), and a note's
  text is one bounded `fs/file` read (the last few kept by version) — all only once the
  preview is due, so passing over a link loads nothing and leaving first cancels it. The
  popover sits on the app's floating surface (`.overlay-surface`) inside the view's content
  box, below the link or above it when that has more room; its content is inert (links don't
  follow, nothing takes focus) but scrolls, and moving onto it keeps it. It goes on leave,
  Escape, any other key, a press elsewhere, a scroll, or a mode switch. The chat transcript
  hosts the same controller ([chat mode](chat-mode.md#inline-artifacts)): there the host names
  its own targets (`targetOf` — resolved path links and file chips, kept off the DOM), mounts
  the popover beside its scroller (`layer`), and asks it to carry the reading typography it has
  no reading view around it for (`standalone`).

  **Publishing** (the toolbar's **publish** menu, `previews/PublishButton.svelte`; the work,
  loaded on first use, is `previews/doc/publishRun.ts`, its pure pieces `doc/publish.ts` and
  the page's stylesheet `doc/publishCss.ts`). Everything is built in the browser from bytes
  the daemon already serves (`/raw` tickets), so on a remote workspace it crosses the tunnel
  once, the daemon writes nothing, and the file downloads through the browser (`saveBlob`, as
  the boards' and mermaid exports do). A short note by the button says what was saved and
  what was left out.
  - **Export HTML** — one self-contained `<name>.html` that opens anywhere, offline: the
    document as the view shows it (unsaved edits included) through the reading renderer's DOM
    target, serialized, in the reading view's look on a light theme (the app's own when it is
    light, else the default light), sized for a standalone page. Equations are KaTeX's
    **MathML** (the reading view's own output), which the browser draws with the system's
    math font — no KaTeX CSS or font files; code uses the system monospace. Mermaid is laid
    out as SVG, fences highlighted. Pictures (inline, image embeds, raw-HTML `<img>`) are
    inlined as `data:` URLs, in document order up to **50 MB** of picture bytes; past that,
    or when a file is missing, a picture becomes a link named by its alt text, and the note
    counts them. A web picture is inlined when its host allows the read (CORS), else linked.
    Any other embed becomes a link card (file name, the piece it showed, its caption);
    relative links stay relative; a by-name embed points at where the note is. The
    frontmatter's `title`, `summary` and `updated` become a small title block (under the
    document's own `# Title` when that already says it). Ids lose the app's `user-content-`
    namespace so `#heading` and footnote links work on the page. No script, and a
    `Content-Security-Policy` meta (`default-src 'none'; img-src data:; style-src
    'unsafe-inline'`) so nothing on the page loads or runs.
  - **Print / save as PDF** — that page in a hidden, script-free, same-origin frame handed to
    the print dialog (as the slides view prints). Print rules: page margins, no break right
    after a heading or inside a figure, fence, alert, diagram, table row or list item, table
    headers repeated, long code lines wrapped, colors kept (a done task's box, an alert's
    tint). In the native app (WKWebView) the dialog is the system print panel; PDF is under
    its PDF menu. WKWebView drops a frame's `print()` unless its host answers it, so the macOS
    app does (`crates/chimaera-app/src/shell/print_frame.rs`) — the slides view prints the same way.
  - **Export bundle (.zip)** — the document as saved (unsaved edits aren't in it; the note
    says so) plus every local file it links or embeds — links, images, reference
    definitions, wikilinks, raw HTML `src`/`href` (`doc/publish.ts` `docTargets`) — resolved
    as document links resolve (beside the document, a root-relative `/x` also under the
    workspace root, a wikilink by name), only inside the workspace (the document's folder
    when it has none). Files keep the places their links name, under one folder named after
    the document that mirrors the deepest directory holding them all, so relative links
    resolve unzipped, on GitHub and in Obsidian; only an absolute path is rewritten into a
    relative one, in the copy (an unchanged document keeps its exact bytes). Linked notes come
    along, not what they link in turn. Folders, files outside the workspace and files past
    **500 files / 100 MB** are left out and counted in the note. Built client-side with
    `jszip` (already shipped for Office files; already-compressed formats are stored), four
    reads at a time. The download name and the folder in the archive are safe on Windows: a
    document whose name starts, before its first dot, with a device name (`nul.tar.md`, `COM².md`,
    `CONIN$.md`) gets `-document` there (`nul-document.tar.zip`); board and Mermaid image exports
    do the same. Every file and folder name inside the archive follows the rule too (`con.png` is
    stored as `con-file.png`, two names that would meet get `-2`), and the document's links follow
    the renames; a wiki link to a renamed note stays as written.
- **Tables (CSV/TSV and bioinformatics text, incl. gzip).**
  `GET /api/v1/fs/table?path=&offset_rows=&limit_rows=&delim=auto` returns one page (header row +
  string cells; rows cap 1000/page; delimiter from the name, else sniffed from the first line that is
  not a comment; `.gz`/`.bgz` transparent). Bioinformatics reality — big delimited files are the
  norm. Additive options read the genomics formats: `comment=` (comma-separated line prefixes,
  skipped wherever they appear), `header=false` (every line is data; the columns are `names=` then
  `colN`), and `quote=false` (a SAM quality or VCF text may open a field with `"`). `files.ts`
  (`tablePreset`, `tableQuery`) routes them to the table view and sets the options: **VCF** (`##`
  lines skipped; the `#CHROM` line is the header, shown as `CHROM`; `.vcf.gz` too), **BED /
  bedGraph / narrowPeak / broadPeak** (`#`, `track` and `browser` lines skipped; the standard BED
  column names), **GFF / GFF3 / GTF** (`#` skipped; the nine standard names) and **SAM** (`@`
  header lines skipped; the eleven mandatory names, then `colN` for optional tags). Every answer
  carries `total_rows` once a scan has reached the end, else `est_rows` (a byte-rate estimate from
  the rows walked plus two sampled windows of the rest).
  **Deep pages seek.** A plain file keeps a sparse row-offset index in the daemon
  (`fs/row_index.rs`): a byte offset per 1,000 data rows, keyed by path + parse options and
  dropped when the file's version token changes; at most 16,384 offsets per file (past that the
  stride doubles) and 32 files (LRU) — ~4 MB at worst. A request seeks to the nearest checkpoint
  and walks at most 64 MB; one that runs out before its offset answers `scan_limited` with
  `scanned_to`, and asking again resumes where it stopped. Gzip cannot seek, so `.gz` still
  decodes from the start under its 64 MB decompression cap.
  **The grid** (`TableView.svelte`; its arithmetic in `tableGrid.ts`) keeps only the rows in view
  plus overscan in the DOM, between two spacer rows. The loaded window pages in both directions as
  you scroll, capped at 20,000 rows (paging past that drops the far end). Columns start at widths
  counted from the first page in the mono font's advance — a fixed layout, so nothing shifts while
  scrolling — widen as longer cells page in, and can be dragged or double-click auto-fit. The
  footer says what is loaded (`row 1,499,998 · 600 loaded rows of ~2M`, or `of 5,000` once all
  of it is), and its row field jumps: a loaded row scrolls into view; any other row fetches a
  window around it (asking again while the daemon reports `scan_limited`, with `indexing… row N`
  in the footer) and flashes. Measured live: row 1,500,000 of a 2M-row, 100 MB TSV in ~0.8 s cold
  (two budgeted scans) and ~50 ms once indexed. Double-click a cell to read all of it in a popover
  (column, row, length, copy; Escape or a click outside closes it). Drag or shift-click selects
  cells, the gutter selects rows, and ⌘/Ctrl+C copies them as TSV.
- **Spreadsheets (xlsx/xls/xlsm/ods).** `GET /api/v1/fs/xlsx?path=&sheet=&offset_rows=&limit_rows=`
  parses the workbook server-side (**calamine**) into the same paged `TablePage` (first row = header),
  plus the workbook's `sheets` list. `XlsxView.svelte` renders a sheet picker over the shared
  `TableView` grid — so selection, resizing, paging, virtualization, jump to row and cell expand
  come for free. calamine loads a whole sheet into
  memory, so the SOURCE file is size-capped (`MAX_XLSX_BYTES`, 8 MB) before parsing, and ZIP-backed
  workbooks are preflighted at 64 MiB expanded / 4096 entries before calamine runs off the reactor
  (`spawn_blocking`); over-cap files get an honest "too large" message. A disk change remounts the
  workbook preview on the fresh mtime; there is no editing (a spreadsheet isn't a text file).
  **Gotcha:** XlsxView must NOT hand
  its own `$state` page object to `TableView` — the shared deeply-reactive proxy cross-links the two
  components' reactive graphs into a freeze; `TableView` fetches its own plain page via a *stable*
  `fetchPage`.
- **PDF / image / HTML.** Fetched via a short-lived **ticket**: `POST /api/v1/fs/ticket {path}` →
  `{ticket, name}` (`name`: the canonical file's name) → `GET /raw/{ticket}` (no bearer header — iframes/`<img>`/pdf.js can't send one; ticket TTL 600s,
  range-aware). Every `/raw` response says `X-Content-Type-Options: nosniff`. HTML is sandboxed
  (`CSP: sandbox allow-scripts`, no-referrer); every other type a browser renders as markup (XML,
  XSL, SVG, MathML, any `+xml` — an XML file's XHTML `<script>` would run in the daemon's origin)
  gets a script-less `sandbox`.
  **Caching over a tunnel:** a ticket is minted with the file's version token, and minting again
  for the same path + version while it lives answers the *same* ticket (its expiry renewed, never
  shortened: an agent's file page holds the same ticket for an hour) — so
  the URL is stable for as long as the file is unchanged, and a re-render, a tab switch or a reload
  reuses the browser's copy instead of re-downloading. `/raw` responses carry a strong `ETag`
  (version + size), `Last-Modified` and `Cache-Control: private, max-age=<the ticket's remaining
  life>`; after that the browser revalidates and `If-None-Match` answers **304**. A changed file
  gets a new version, so a new ticket and a new URL: a cached copy never stands for new bytes.
  `PdfView`/`ImageView`/`HtmlView`. `ImageView` takes png, jpg, gif, webp, svg, bmp, ico and
  avif (formats every supported webview decodes). `HtmlView` carries a **preview | split | edit** toggle
  (`SplitEditPreview.svelte` owns the split geometry; a failed source fetch is retried on the
  next split/edit click);
  its split live-preview is a `sandbox="allow-scripts"` `srcdoc` iframe fed the (debounced) editor
  buffer — same origin-less isolation. **Relative assets load in preview mode:** the frame loads
  the page by its canonical name under its ticket (`/raw/{ticket}/report.html` — the name the
  ticket mint answers, so a page opened through `latest.html -> runs/42/report.html` is framed from
  runs/42), so a relative `app.js` or `figs/a.png` lands on `GET /raw/{ticket}/{*rest}`, which serves
  the ticket's own file by that name (even a hidden `.summary.html`) and files beside an HTML
  ticket's page — downward only (plain visible components: no `..`, no absolute path, no `.hidden` name),
  every component opened `O_NOFOLLOW` beneath the folder's descriptor (a symlink never leads out),
  and every response there is sandboxed whatever its type (HTML with `allow-scripts`, like the
  report; anything else script-less — inert on a script, style or image the page loads). Those
  files are `Cache-Control: private, no-cache` with their own `ETag`: revalidated on every load (a
  304 while unchanged), because their URL only changes when the page does — a rerun that rewrites
  `figs/umap.png` behind an unchanged report shows the new figure on the next load. Only an
  HTML ticket opens its folder. No CORS header is
  sent on purpose: the origin-less frame can *load* its neighbors (script, style, image, media
  tags) but never *read* them with `fetch`/XHR, so a report cannot read out the files around it —
  a report that fetches its data as JSON still needs it inline. The split live preview (`srcdoc`)
  has no URL, so its relative assets still do not load.
  **Zoom like a browser:** in the macOS and Windows apps ⌘+/⌘−/⌘0 (Ctrl there) zoom the page
  and a trackpad pinch magnifies it (per pane, kept across a move).
  **In the macOS and Windows apps, Preview is a web view of its own** (`shared/paneView.ts` over
  `chimaera-app` `shell/native_view.rs`), laid over the pane: its own web process, so a heavy page
  can only slow itself down. An iframe shares the window's process and main thread with chat,
  terminals and every pane — a 40 MB, 3.4 M-element report cost that process 1–1.7 GB, tipped it
  into WebKit's memory-pressure cache flushing and froze the whole window (2026-11-04; measured
  with the same report in a pane view: window process ~40 MB, report process ~950 MB). Same URL
  as the iframe, so remote windows load it through their tunnel the same way. The view follows
  the pane, stands down under a still of its page while a menu, dialog, tooltip or a drag's drop
  wash overlaps it, and closes with its
  tab or the window's page. Dragging the tab to another pane keeps the page — the same view is
  re-placed, not reloaded (`paneView`'s `keep`, see [browser-pane](browser-pane.md)) — unless the
  file changed on disk meanwhile, which loads the new version. In a browser tab, in the Linux app, or against an app build without
  pane views it stays the iframe.
  **Marking** (context bridge, like PDFs): a text selection in the page publishes the file, the
  quote and the nearest heading (`§ Heading`) with the usual `@ reference in agent` pill by the
  selection and the reference chord; the area tool (app only) freezes the view to a snapshot,
  and a dragged box sends its PNG crop, the text under it and `#xywh=` in document CSS px. Both
  ride the pane bridge (`chimaera_core::PANE_BRIDGE_JS`): in the app it runs in a script world
  of its own that the page's scripts can't see (a WebKit content world on macOS, a DevTools
  isolated world on Windows); on the framed path the daemon appends it to
  the page asked for with `?bridge=1` and it posts to the parent, which accepts only that frame.
  It acts only on trusted input: a selection right after real input, a chord the page didn't
  handle itself, and (in the app) only a link the user clicked opens the real browser — a
  script's own `a.click()` or navigation away is cancelled. A view whose own process keeps
  dying (a page over WebKit's limit) is reloaded at most twice a minute, then shows "This page
  stopped responding" with Reload. Closing a view (its pane, its card, its window) ends its
  process at once, even mid-layout: WebKit alone waited for the process to handle the close, ~4
  minutes for a busy 9.5 GB report ([native app](native-app.md)). Frames inside a report load as
  they would in its iframe, external ones included.
  **PDF** runs on pdf.js's **legacy** build: the modern build calls `Map.prototype.getOrInsertComputed`
  on every render and range read, which WebKit (the macOS app) and Chromium before 145 lack, so its
  pages stayed blank. pdf.js's standard fonts, CMaps, wasm decoders and ICC profiles ship with our
  own build under `assets/pdfjs-<version>/` (the `pdfjsAssets` plugin in `vite.config.ts` copies
  them from `pdfjs-dist`; never a CDN), so a PDF that names Helvetica without embedding it paints
  its text. Bytes load lazily — `disableAutoFetch` + `disableStream` over the ranged `/raw` ticket,
  so a remote tunnel carries only the 64 KB chunks the visible pages need. Every page gets a
  placeholder sized like page 1 at once (the scrollbar, jumps and reveals work immediately) and a
  background walk corrects odd-sized pages in batches. The toolbar shows **p / N** for the page
  being read (the one under a line a third of the way down the viewport, computed from the slot
  sizes, no DOM reads) and takes a page number: type it and press Enter to jump (Escape reverts).
  When a width change rescales the paper, the same point on the page stays under that
  reading line, including when you dock kai or zoom and restore the pane.
  A PDF opens at the pane's width capped at 125%, so a page in a wide pane stays at reading size;
  **fit** is the uncapped width (pressed again, back to the default), **100%** one CSS pixel per
  PDF point.
  - **Outline** — a toolbar button (only when the document has bookmarks) opens them as a sidebar,
    first level expanded and deeper levels on demand; a click resolves the destination (named or
    explicit; `XYZ`, `FitH` and `FitR` land on their point) and scrolls there. Open or closed is
    remembered per tab.
  - **Links** — pdf.js's `AnnotationLayer`, given only the page's link annotations (no forms, no
    scripting) and a small link service: internal destinations navigate in place; http(s) URLs go
    through `activateUrl` (a live local app opens in a pane, anything else in the real browser);
    any other scheme is inert.
  - **Find** — ⌘/Ctrl+F anywhere in the view (or the magnifier) opens a find bar. It walks every
    page's text starting at the page being read, one page per task so the UI stays responsive,
    and counts as it goes (`2 / 3`); Enter and Shift+Enter step, scrolling to matches on pages not
    rendered yet too. Matching is case-insensitive, lets words run together or break across lines,
    and knows the ﬁ/ﬂ/ﬀ ligatures (`pdfFind.ts`); matches are highlighted on the text layer, the
    current one stronger. Pages over the 5,000-item text ceiling are not searched, and the bar
    says how many; the count stops at 5,000 matches.
  - **Reveals** — a reveal carrying `page` (`#page=N`) jumps there, and a `region` (`#xywh=`, in
    PDF points from the page's top-left at 100%) is outlined on that page and scrolled into view;
    a reveal wins over the remembered scroll position.

  The text layer uses pdf.js's own sizing (font size and scale from `--total-scale-factor` on the
  page), so selection and highlights sit on the glyphs and follow a zoom at once. Rasters cap at
  12M pixels and inactive canvases use an 8-page LRU. Selectable text is a bounded
  enhancement: a page over 5,000 text items stays canvas-only, and the viewer keeps at most 12,000
  text items across retained pages; the toolbar says `selection limited` when either ceiling is hit.
  This protects highly-compressed vector plots whose small PDF stream expands into tens of thousands
  of browser nodes. Concurrent preview mounts also share and await one in-flight raw-file ticket, so
  the first mount cannot observe an unfinished URL mint and require a second open. Closing or
  evicting a PDF cancels its active pdf.js raster tasks, text reads, text layers, delayed rerenders,
  and restoration frame before destroying the document worker, so invisible work cannot keep a pane
  or webview busy.
  **Image region reveals** — a reveal carrying a `region` (`#xywh=`, in image pixels) is clipped
  to the image, outlined with an accent frame (a veil over the rest fades out), and framed so it
  fills about half the view (never below fit, never past 400%) (`imageRegion.ts`); the toolbar
  shows its coordinates with frame-again and clear buttons.
- **Video / audio.** mp4, webm, m4v, ogv and mov play in the native `<video>` player; mp3, wav,
  m4a, flac, ogg, oga, opus and aac in `<audio>` (`MediaView.svelte`). Bytes come from the same
  ticketed `/raw/` URL — the daemon serves single byte ranges, so seeking fetches only what it
  needs and nothing is buffered daemon-side. A player keeps issuing range requests for as long
  as it plays, past the ticket's 10 minutes: a load that fails on an aged ticket re-mints it
  and resumes at the same time (as does a re-mint after the file changes on disk). A failure on
  a fresh ticket is the format — a container is no promise of a codec (HEVC in a `.mov`,
  Vorbis in WebKit) — and gets a card saying so, with try again and, on a remote host, a
  download so it can play locally. A parked pane pauses its video (it doesn't resume by
  itself); audio keeps playing.
- **Notebooks.** `.ipynb` opens read-only in `NotebookView.svelte`: code cells highlighted
  (the editor's `--syn-*` palette, the kernel's language through `previews/languages.ts` `languageNamed`, via `highlight.ts`)
  beside their `[n]` execution counts; markdown cells through `marked` + DOMPurify with chat's
  profile (no `<style>`, web links in a new tab without an opener), math (`$…$`, `$$…$$`,
  `\(…\)`, `\[…\]`, `\begin{…}` blocks) typeset through the shared KaTeX policy only when a
  cell has any, `attachment:` images inlined and relative ones through `/raw` tickets, links
  followed like the markdown view's. Outputs: stdout/stderr and tracebacks in ANSI color
  (the theme's terminal palette, carriage-return progress bars collapsed to their last state);
  png/jpeg/gif as data URLs; SVG as an `<img>` (never live markup); `text/html` in an iframe
  sandboxed with **no** permissions (`sandbox=""`, `srcdoc`, the theme's colors written in),
  sized from a sanitized offscreen layout, capped at 440px with *show all* and a drag handle;
  `text/markdown` and `text/latex` rendered. The rail beside a cell's outputs folds them. The
  daemon pages cells — `GET /fs/notebook?path=&offset=&limit=` → `{cells, offset, total,
  language, nbformat}` — walking the file with serde's streaming visitor so only the page's
  cells are ever held: source ≤ 64 MB, ≤ 100 cells a page and ≤ 8 MB of payload (a page can
  come back short; the next starts at `offset + cells.length`), each output reduced to its
  richest drawable mime plus `text/plain`, a payload over 8 MB replaced by its size
  (`omitted`), text over 200 KB cut (`truncated`); one parse at a time. The first open is one
  page (up to 24 cells), then more page in while the end is within reach; a disk change
  re-reads the loaded cells in place; `#cell=N` (a reveal) loads up to the cell, scrolls to it and flashes it. nbformat 3
  is refused with how to upgrade it.
- **Logs.** `.log`, `.out`, `.err`, `.stdout`, `.stderr` (so `slurm-*.out` and `.nextflow.log`)
  open in `LogView.svelte`, read-only and tail-first: one 64 KB read (a small log arrives
  whole) then the last 256 KB, opened at the bottom. *Load earlier* pages back 256 KB at a
  time without moving the lines being read; the view keeps a 4 MB window sliding over a file
  of any size (pages fall off the far end), with *top*, *bottom* and *load later*. ANSI colors
  map to the theme's terminal palette (256-color and truecolor fold to its 16), other escapes
  are dropped, progress bars collapse, and error / warning lines are tinted, counted in the bar
  and jumped between (`logText.ts`: Python exceptions, Slurm cancellations, OOM kills; "0
  errors" stays quiet). **Follow** (on at open) polls the tail every 2 s — only while the pane
  and the window are visible — keeps the view pinned, shows a line still being written, and
  stops when the reader scrolls up (scrolling back to the bottom resumes it). With follow off,
  a disk change still appends the new lines without moving the view and shows a *new output*
  pill. Wrap is a per-browser preference; a tail that turns out binary falls back to the
  info card. A gzipped log stays in the text view (no known size to read a tail from).
- **Slides (Marp).** A markdown file whose frontmatter says `marp: true` opens in
  `SlidesView.svelte`, with a **slides | markdown** switch (the markdown side is the normal
  markdown view). FileView decides once per tab from whichever payload the markdown view
  fetches first (the reading render's frontmatter or the source chunk), so detection costs no
  request and an edit never swaps the view out from under the editor. `@marp-team/marp-core`
  renders in the browser (`html: false`, no script, math as KaTeX MathML, emoji as text — no
  CDN fetches) with relative images rewritten to `/raw` tickets first; the slides draw in
  script-less sandboxed iframes, the whole deck at native size in one frame that is moved and
  scaled to show a slide (instant paging, exact layout at any pane size, no WebKit
  foreignObject scaling bug). Arrows / PageUp / PageDown / Space / Home / End page the deck, a
  thumbnail strip jumps, **present** goes full screen (or covers the window where a webview
  refuses), **print** opens the browser's dialog with one slide per page (save as PDF there),
  `#slide=N` reveals a slide, and a disk change re-renders in place keeping the slide. Print
  overrides Marp's own print rules (their 100vw × 100vh slides collapse in WebKit's hidden print
  frame and the PDF comes out blank); where the engine ignores `@page` size (WebKit: Safari and
  the macOS app print on the panel's paper) each slide is scaled by transform to 900px so a whole
  slide fits any common paper, Chromium keeps one page per slide at the slide's own size. Decks
  over 2 MB of source are refused. The bundle stubs MathJax and the uncommon highlight.js
  grammars (see `vite.config.ts`), so the chunk is ~730 KB (226 KB gzipped), loaded only by
  a deck.
- **Mermaid files.** `.mmd` / `.mermaid` open in `MermaidView.svelte` through the shared,
  strict renderer (`shared/mermaid.ts`): redrawn when the theme flips or the file changes (the
  last good drawing stays up, dimmed while redrawing, with the parse error in the bar), fit to
  the pane without enlarging a small diagram, zoom steps and 1:1, export as SVG or as a 2× PNG
  (a diagram with HTML labels can't rasterize in every engine; the bar says so). A
  **diagram | source** switch shows the file in the editor.
- **Word documents.** `.docx` (and `.docm`, `.dotx`) open read-only in `DocxView.svelte`, drawn
  in the browser by `docx-preview` from one streamed `/raw` read (refused past 50 MB with an honest
  message and, on a remote host, a download): pages at their set size on the desk, white in both
  themes; zoom steps (⌘+ / ⌘− / ⌘0 when the page has focus), **fit width**, a **p / N** page
  indicator that follows the scroll, and the browser's own find (the text is real text). Pages are
  where the file's saved page breaks put them; line breaks are the browser's, so they can differ
  from Word's. The document is untrusted: it renders into detached nodes that
  `officeSafety.ts` (`sanitizeRendered`) strips of anything that could load or run — active
  elements and handlers go, sources stay only if they're the package's own `blob:`/`data:` parts
  (or, for an `href`, a same-document `#id` — a PowerPoint WordArt warp's `<textPath>` — never on an
  `<image>`),
  and every stylesheet is re-read through an inert document's CSSOM so a `url()` smuggled in
  through a font or theme name (escapes included) is dropped, with a quiet "N external resources
  not loaded" in the bar — and only then attaches them inside a shadow root, so the document's CSS
  can't touch the app. Alt chunks (embedded HTML) are never rendered. `#bookmark` links scroll,
  web links open like any other link, nothing else navigates. Word's Symbol/Wingdings bullets
  (private-use characters most systems can't draw) show as their Unicode equivalents. A disk
  change re-renders in place and keeps the reading position. docx-preview never revokes the `blob:`
  URLs it mints for images, fonts and bullets, so the view records them (`blobUrls.ts`) and revokes
  a render's set when the next render replaces it or the view unmounts.
- **PowerPoint decks.** `.pptx` (and `.pptm`, `.ppsx`, `.potx`) open in `PptxView.svelte`,
  drawn by `@aiden0z/pptx-renderer` in the Marp viewer's chrome: arrows / PageUp / PageDown /
  Space / Home / End page the deck, a thumbnail strip jumps, **present** goes full screen (a show
  skips hidden slides, as PowerPoint's does, and counts only the slides it shows; browsing walks
  every slide — `slideShow.ts`),
  `#slide=N` reveals a slide (clamped to the deck; `#slide=N&xywh=…` outlines a box on it),
  `#slide=id:257` the slide with that id of the deck's own (`p:sldId`: the same slide after
  others move; a deck with no such slide stays where it is) and `&click=K` lands it after that
  many clicks (0: as it opens; held to the slide's clicks; shown at once, never played), the
  slide's **@** and the area tool point an agent at the slide or part of it ([Pointing at part of
  a file](#pointing-at-part-of-a-file)), and **speaker notes** (read straight from the
  package; the renderer doesn't model them) show under the stage — under the deck's zip entry cap,
  one part at a time, each inflated only if it declares ≤1 MB (≤32 MB for all notes) and abandoned
  at 1 MB whatever it declared, so a zip bomb in `notesSlide*.xml` is skipped (that slide's notes
  say they're too large) instead of exhausting memory. Hidden slides are dimmed and
  tagged. The package is parsed with the renderer's zip limits for untrusted input, media and slide
  nodes decoded lazily, and every external relationship that would load something (a linked
  picture, video or audio) removed before the model is built (`pptxDeck.ts`,
  `stripExternalRels`), so a deck never fetches; web links route through the app. The stage keeps
  up to four rendered slides stacked in its slot and shows one — they stay attached, because the
  renderer finishes text layout asynchronously and a detached slide measures as empty and loses
  its text — and the strip mounts only the thumbnails near its visible span, two per tick. Charts
  draw with ECharts (most of the viewer's ~1.1 MB / 345 KB-gzip chunk, loaded only by a deck).
  **A placeholder looks as its layout says.** PowerPoint draws a slide's placeholder with every
  shape property the slide leaves unsaid taken from the layout's placeholder of the same `idx`,
  and from the master's of its kind after that; a theme builds its panels this way (a title
  layout whose title placeholder is filled dark with white text, a "takeaways" column on a
  tinted box). The renderer passes down a placeholder's position, size and text properties but
  not its fill, outline, geometry, effects or style, so such a slide lost its panel and its
  white title sat on white. Before a slide is laid out the viewer writes those properties into
  the render model's copy of the slide (`pptxInherit.ts` `inheritLooks`, pure, over the
  offset-carrying scan; called by `pptxDeck.ts` `materializeSlide`, the one way a slide's shapes
  are laid out), so the renderer parses them as the shape's own: each in its place in `p:spPr`,
  what the slide states (`a:noFill` included) kept, a picture fill given a relationship of the
  slide's own to the same target, namespaces declared on what is copied. It is bounded and
  fails safe: an element past 128 KiB, or one a browser's XML parser would refuse, is not
  copied; a slide whose placeholders would take more than 1 MiB together, or whose result does
  not parse, is drawn as written. Only the picture changes: the file, the edit history's parts
  (a save writes the edit and nothing inherited), the timing extract and Morph's shapes keep
  the slide as written. A bullet or a list number also takes the weight and slant of its
  paragraph's first run, as PowerPoint draws it (`pptxBullets.ts`, on the drawn slide). And a
  slide moved in edit mode keeps its own layout: the renderer finds a slide's layout by its
  place in the deck, so after a reorder each place is given the layout of the slide now
  standing there (`reindexLayouts`; before, two swapped slides were drawn on each other's
  background and layout shapes). Held to the PowerPoint extension's eight curated themes,
  every layout of each drawn in Chrome and WKWebView and compared with LibreOffice's rendering
  of the same slide.
  **Builds step click by click.** The show opens each slide as PowerPoint's
  does, before its first click; each click (→, Space, Enter, PageDown) lands on the state
  PowerPoint's show reaches after it (shapes and paragraphs appear and disappear, motion paths
  land at their ends), and at the last build the next click is the next slide's first state. Back
  lands on the previous build, or on the previous slide's last; Home, End and a jump land on a
  slide's first state; a slide with an advance time (`advTm`) moves on by itself that long after
  its last build, only while the show is on screen. **present** from edit mode leaves edit mode
  first. At load each slide keeps only its timing and transition XML (`extractTiming`, capped);
  the timing is parsed on demand by `pptxTiming.ts` (the contract and its PowerPoint-written
  corpus: `fixtures/pptx-timing/`): browsing, the current slide's only; in the show, also the
  slides a click can land on, hidden ones skipped, so a step back over a hidden slide lands on
  the last build before it.
  `pptxTag.ts` finds each top-level shape and paragraph in the drawn slide and `pptxPlay.ts`
  hides it (`opacity: 0` + `inert`) or offsets it (`translate`; a paragraph's offset is divided
  by the scale of a text body the renderer shrank to fit). A text box that grows to fit its text
  is drawn at the size its text measures here, so a shape is matched by its origin and a size no
  smaller than the file's. The bar shows a row of click dots for the slide, last in its left
  cluster so it shifts nothing as it grows or goes (a start mark, then one dot a click; past
  eight clicks the dots window around the build; none on a slide without clicks or in edit
  mode). Browsing shows every slide as drawn,
  as PowerPoint's normal view does, until a dot is used; the dot of the build on screen, clicked
  again, or Esc, goes back to as drawn. Thumbnails and edit mode always show the slide as drawn.
  Approximate, and said in the dots' tooltip: a slide whose timing is past the parser's caps (it
  plays as a plain slide); a slide whose drawn shapes didn't line up with the file's (found by
  their boxes instead); a text box whose background builds apart from its text (the renderer
  draws one box, so it shows with its text); paragraphs the renderer didn't draw one to one (the
  whole shape then comes with its first paragraph). Group members animate with their group.
  **A click in the show plays its effects as motion**, read from the effect's own behaviours in
  the file rather than a table of presets (`pptxMotion.ts`, the arithmetic of its time values in
  `pptxFormula.ts`), so an effect outside the vocabulary, like boomerang, still plays: fades;
  fly, float and rise (`ppt_x`/`ppt_y`, from off the slide on their side); zoom and grow
  (`ppt_w`/`ppt_h`, `animScale`); spin, teeter and other turns; motion paths (followed at a steady
  speed, curves sampled, ending where the build state puts the shape); wipe from the side it
  names (`wipe(down)`, PowerPoint's "From Bottom", shows the bottom first), split, box, circle,
  diamond, plus (`in` closes from the edges, `out` opens from the centre), blinds, wheel,
  wedge, checkerboard and strips laid out as PowerPoint's own film shows them, each moving edge
  a soft band 15% of its sweep as in that film (gradient masks; checkerboard's cells and strips'
  squares as pictures); dissolve and random bars through a random pattern of fine cells or bars,
  the same each time for a shape, filling at the film's pace (pattern pictures change 60 times
  a second, drawn while the show is idle and loaded before a click may show them: one shown
  before it is loaded paints a blank frame, a strobe, so a click that comes first fades); with the file's delays, durations, repeats, auto-reverse and ease in/out. An
  arrival by a click plays the slide's on-entry step first, and "after previous" chains run on
  their own times. A filter the viewer does not draw (the contract lists them in
  `fixtures/pptx-timing/fallbacks.json`, under `filters`: only `slide`) fades; an entrance or exit
  whose values can't be read fades over its duration; an emphasis that can't be read plays
  nothing; the dots' tooltip names each such effect. **Emphasis holds** until the slide is left,
  as in PowerPoint: a build state carries each target's size, turn, opacity and colours
  (`fixtures/pptx-timing/README.md` R24–R32: what is held is read from the file's `fill`,
  `autoRev`, `repeatCount` and never-ending sets, so a pulse or a full spin holds nothing; on a
  text box animated by paragraph, a paragraph grows and turns about the centre of its own words
  (as PowerPoint's film shows), an effect on the whole box acts on its body and never its
  text, as PowerPoint's own film shows, and overlapping paragraph changes keep the later),
  through later clicks, exits and re-entrances, on a jump, a step back and the presenter's
  "next". Grow and shrink scale about the shape's centre (two grows multiply), turns add on top
  of the shape's own rotation, transparency is instant, and colour changes blend during their
  click and stay: fill colour replaces any fill (solid, gradient, picture) with one colour,
  resolved against the slide's theme; line and font colour (by box or by paragraph) recolour the
  outline and the text (on all three, a theme colour the effect names lighter or darker plays as
  the plain theme colour, as PowerPoint's own show does, and an RGB colour keeps its shade); darken, lighten, desaturate and complementary colour shift a solid
  fill, a gradient (which goes solid in its first stop's colour, as PowerPoint's film shows: it
  writes `fill.type solid` beside each), the outline and the text (a picture fill gets a CSS filter
  instead, named in the tooltip). Every click ends on exactly its build state, and its motion
  ends there too (each animation's last frame is the landed value). Nothing animates on back,
  Home, End, a dot or strip jump, a window joining, browsing, the presenter's own view (its now
  and next show states at once), thumbnails or edit mode; forward clicks under 400 ms apart land
  without playing (a click after a pause plays again); a click while one plays lands it first;
  a slide's advance time starts once its last click has played; leaving the show, edit mode, a
  re-read deck, hiding the pane or page and closing the view all land a playing click on its
  state; `prefers-reduced-motion` plays nothing. A window resized while a click plays keeps it
  playing at the new size, as PowerPoint does (the click is planned in slide px inside the `zoom`
  fit, so nothing is re-planned; checked in Chrome and WKWebView: fitted and centred at each size,
  landed on its state, nothing left inline). A show window following the presenter plays
  the clicks the presenter makes and lands on the same state. Each moved element runs one Web
  Animation over the click (`fill: both`, then cancelled), so nothing is left inline. The show (and the presenter's now and next) fits the slide with CSS
  `zoom`, so it is laid out and painted at its real size: under a `transform: scale()` fit WebKit
  composites the scaled stage whenever a shape animates and every label on the slide thins,
  shifts and (above a fit of 1) blurs until the click lands. Browsing and edit mode keep the
  transform fit; text lays out the same under both, and at every fit (WebKit sets optical sizing
  off on every slide it draws, browse, edit, show, presenter and thumbnails alike, since it picks
  the optical size and tracking from the used font size), which a wrap probe holds for every corpus
  paragraph at fits 0.4–3 in Chrome and WebKit. In the native app this changed browsing from
  earlier releases for text in the system font: no corpus paragraph changes its line count, line
  widths move by up to 3.2% (largest at display sizes), so a line already at its box's edge can
  wrap differently than before; browse and the show then agree. A shape that
  grows or shrinks during a click repaints its shadow, glow or soft edge every frame: WebKit keeps
  an SVG filter's picture from the scale it was first painted at, so a zoom from nothing drew a
  pale smear the size of the shadow until it landed. A grow, shrink or turn is painted at the
  size and angle it stands at in every frame (it plays through registered custom properties that
  the shape's own `scale` and `rotate` read): played on `scale` itself WebKit stretched a picture
  of the text drawn at the click's start, so a grown label was soft until it landed and then
  sharpened (2,166 device px of a 1.5x grow's label changed at the landing; now 0, and a grown
  paragraph's words at rest are as sharp as the same words laid out at that size). The last
  animated frame and the landed one are the same picture (0 px apart in window captures of fade,
  zoom, float, fly, wipe, grow by box and by paragraph and a path in WebKit; a shrink and a turn
  differ 1 ms before their end only by the motion left). A paragraph's wipe, split or other filter sweeps its words padded by
  0.7 em on the left and right and its lines by 0.55 em above and below, at PowerPoint's pace (its
  film: 424 px/s for a 253 px line wiped from the side over 1 s, where the words alone gave 300; a
  wipe from the top or bottom reveals a 40 pt line in 0.35 s of 1 s, and the viewer now in 0.32–0.36
  against 0.60–0.64 unpadded; a split's edges move at 202 and 458 px/s on one and three lines,
  the viewer's at 212 and 461; blinds, box, circle and the rest follow the same box, unfilmed). A wipe, pattern or iris is laid over the shape's whole drawing, its
  outline and shadow included (a scaled shadow too), as PowerPoint's film lays it, and reveals the
  shadow with the shape: while it plays the shape's box is grown to the mask's by a transparent border,
  its content held in place to the device pixel, so nothing pops in when it lands; a shape wiped
  while it moves, grows or turns in the same click lands where its state says. The next click
  is planned while the show is idle, so a click only starts its animations.
  **A slide's transition plays** when a click in the show moves on to it: first the transition from
  the slide left (which keeps the state it was left in until the transition lands), then the new
  slide's on-entry step (`pptxStage.svelte.ts` `playArrival`). Each kind is drawn as PowerPoint's own
  exported film shows it (`pptxTransition.ts`; the measurements are in the contract's README):
  fade (the incoming slide's share on smoothstep), fade through black, cut through black (the
  old slide for half the time, black for the other half), push in four directions (both slides
  together, easing in and out evenly), wipe in four directions and split (horizontal or vertical,
  in or out) with PowerPoint's wide soft edge, cover and uncover in eight directions (only the
  covering or uncovering slide moves, on the path the film shows, drawn slightly darker while it
  moves), circle, diamond, plus and wedge growing from the centre with an edge a third of their
  reach wide, wheel with each spoke's sector swept clockwise, box in and out (closing over the
  first half, opening over the second), strips along the slide's diagonal, dissolve and random
  bars in PowerPoint's own fixed patterns (read off its films, cell by cell and line by line),
  comb (the old slide's strips sliding off alternately to each side, accelerating) and news flash
  (the incoming slide growing and spinning in as it fades in). Diamond, plus, box, dissolve and
  random bars play as pictures drawn and loaded while the show is idle (`maskImages`; a click
  that comes before they are loaded, within about a third of a second, fades); comb plays on copies
  of the outgoing slide, one a strip (a slide past 4,096 elements fades instead). The duration
  is the file's (`p14:dur`, else `spd`: R15), as are `dir` and a wheel's `spokes`. `cut` and a
  slide without a transition change at once. Every other kind (blinds and checkerboard, which
  PowerPoint turns over in 3D, random, and PowerPoint 2010's and later ones such as reveal, vortex
  or curtains) plays as a fade over its duration; the contract
  lists each with its reason (`fallbacks.json`, `transitions`) and the ⓘ in the bar and the dots'
  tooltip say so on such a slide. **Morph** plays by object (`pptxMorph.ts`): which shapes pair is
  the contract's R34 (`pptxMorphPairs.ts`, read from the two slide parts as PowerPoint's film pairs
  them: a `!!` name pairs two shapes whatever they are; otherwise only shapes of the same kind and
  content pair, the same look first, the nearest among equals; plain names and ids decide
  nothing). A paired shape moves, resizes, turns the short way and recolours from where the slide
  left has it (its build state included) to its own place, on PowerPoint's clock (a short ease in,
  a long ease out), laid out at every size so its text is never stretched; a shape without a
  partner fades out over the first third or in over the last third, and the background
  cross-fades. A `!!` pair of two different drawings cross-fades along its path (PowerPoint morphs
  the outline through in-between shapes); Morph by word and by character play by object, and the
  bar says so. Past its caps (256 shapes, 1,024 animations, 128 copied drawings), without a pair
  to move, or on slides past R34's caps, a Morph fades. The same rules hold as for a click: a
  transition lands on exactly the incoming slide's first state and its last frame is that picture;
  a click or key while one plays lands it first; back, Home, End, a jump, browsing, edit mode and
  the presenter's own view never play one (a show window following the presenter does); forward
  clicks under 400 ms apart and `prefers-reduced-motion` cut; a slide's advance time starts when
  its transition and last click have landed; leaving the show, a re-read deck, a hidden pane or
  page and closing the view land it; nothing is left inline and no animation keeps running (every
  value rides on Web Animations that are cancelled at the landing, and anything added to the
  stage is removed). Checked in Chrome and in WKWebView.
  Missing fonts fall back to the system's;
  the ⓘ in the bar says so, and counts shapes that couldn't be drawn. A deck opens whatever its
  file size: it is read by byte range (`rangeZip.ts`: the zip's directory and the slides' XML at
  open, each picture or video when a slide first shows it, the stage's before the thumbnails', the
  file pinned to one version; a deck of up to 24 MB on a fast local link is read whole in one go), and only
  a model past the renderer's limits (4,000 parts, a 32 MB part, 256 MB of XML) is refused, saying
  what was too large. A picture's directory sizes are checked before it is read (no more is fetched
  than its declared size can take), and the pictures' blob URLs are bounded (192 MB past what the
  drawn slides hold, the least recently used let go). A new version on disk reads only the pictures
  it changed or added: one whose directory record (name, CRC-32, sizes, method) is unchanged keeps
  the bytes and picture already loaded, so an agent rewriting a deck's slides costs only its XML.
  Edit mode reads the whole file once (up to
  512 MB) for the save's hash; a later version on disk is read whole again only while editing or
  while unsaved edits must follow it, otherwise at the next press of edit. A reveal's
  plain line (`deck.pptx:3`, a deck check's problem on slide 3) lands on that slide.
  A click in the show advances one build, as the clicker would, except on a link in the slide (a
  web link opens through the app, a slide link jumps) and when the press dragged or selected text.
- **Presenting a deck.** **presenter** (or P) is the speaker's side of the show, on the sunken
  surface the stage uses: this slide at its current build on the left, its top level with the next
  click on the right, drawn live (a second render of that slide with the state it reaches: the
  same slide one build on, or the next shown slide before its first click; after the last, the
  same frame says "End of the show"), the speaker notes under it (nothing when the slide has
  none), and a footer with the elapsed time, the place ("3 / 12") and the slide's click dots
  (the bar's, so the clicks left are seen), and the time of day; the strip of every slide below,
  hidden ones dimmed, jumps the show to a slide's first state. The timer starts the first time
  the view opens and keeps running through presenter off and on, the show and an edit; it ticks
  only while the view is visible, and a double-click starts it over. The keys work as in the show
  from anywhere in the view, and ⌘S / ⌘Z / ⇧⌘Z do what the bar's save and undo do. **show in
  window** opens the same tab in a new window that starts its own show (drag it to the
  projector) at the place the presenter stands, and makes this view the presenter's once that
  window is open; the button stays lit while that window answers. A localStorage invite (fresh
  for 60 s, taken only by a document created after it, carrying the place) starts the show; a
  blocked window clears it, leaves the view as it was and says so for a few seconds. The two
  windows keep step over a `BroadcastChannel` named for the workspace and the deck's path while
  either is in the show or the presenter's view: each click, jump and dot names the slide's part
  (`ppt/slides/slide3.xml`, stable when slides are reordered) and the build. The presenter's
  view leads: the show window always takes its place, the presenter never takes a place the show
  window answers with, and a click made in the show window is taken by the presenter and told
  back, so two clicks at once end on the same place in both. A deck saved again on disk mid-show
  keeps both windows on the same slide part, the build held to its clicks. The show window never
  edits (its edit tools stay hidden even with unsaved edits) until its show ends and it is a
  viewer again; **edit** from the presenter's view leaves it first. The show, the presenter's
  view, the timer, the sync and the invite are the shared show controller
  (`show/showController.svelte.ts`, messages and the leading rule in `show/showSync.ts`); the
  layout is `show/PresenterView.svelte` and the dots `show/ClickDots.svelte`.
- **A deck's animation timeline.** The bar's timeline switch (offered when any slide of the deck
  has an animation or a transition; off until asked for, and kept while the view lives, as the
  notes and thumbnails switches are) opens a rail beside the stage, under it in a narrow pane
  (`PptxTimeline.svelte`). It lists what PowerPoint's Animation Pane would for the slide on the
  stage, read-only: a deck's timeline is edited in PowerPoint, and nothing here writes `p:timing`.
  On top, one quiet line for the slide's transition: its name with its direction (`push up`,
  `split vertical in`, `morph by word`), a mark and a time when the show moves on by itself, and
  its duration. Then each click, numbered as the dots count them (a `start` row stands for the
  slide before its first click; what runs there by itself is listed in its place), one row an
  effect: the effect by the contract's name (`fly-in` `from left`, `wipe-out` `to top`,
  `other entrance` for a preset outside the vocabulary), its target (the shape's name, `¶2` or
  `¶2–4` and the paragraph's first words for a paragraph build, `background` for a text box's
  fill; a shape the deck doesn't name goes by `#id`), a clock where it starts after the previous
  effect (none where it starts with it), its own delay (`+0.5s`, in a column of its own on a
  slide that has any) and its duration (`∞` for one that lasts until the slide ends). An effect
  or transition the viewer plays as a fade carries `≈`, and every row's tooltip says all of it in
  words. In a narrow rail a row's parts give way in turn: the shape's name first, then the
  paragraph's words, the effect's name never. Sequences that a click on a shape starts are listed
  last, each under "on a click of <shape>", outside the click order. Pointing at a row (or moving
  to it with the keys) outlines its target on the stage, where the build on screen has put it and
  turned as it is: an overlay of the view's own, never a style on the slide's shapes; a paragraph
  is outlined on its own lines, and a member of a group by itself where the renderer drew one
  element a member, else by its group. A click on a row shows the slide after that row's click (a
  jump, so nothing plays), and the rail marks the click on the stage and keeps it in view as the
  dots step. In edit mode the stage shows the slide as drawn, so a row selects its shape instead
  (the rows of the selected shape are lit; nothing is selected while a shape's text is being
  typed) and no state changes. One Tab stop among the rows; ↑ ↓ Home End move along them, Enter
  or Space acts, Escape goes back to the slide as drawn. The rail is not part of the show, the
  presenter's view or a show window. Its rows are worked out only while it is open
  (`pptxTimelineRows.ts`, held to every corpus slide's golden by `pptxTimelineRows.test.ts`), 300
  effects of a slide at a time with the rest listed on request, and a deck's strings (shape
  names, paragraph words) are cut short and only ever rendered as text.
  **Thumbnails are marked**: a small picture for a transition (another for Morph) and one for
  builds with the number of clicks (`PptxSlideMarks.svelte`), laid over the thumbnail's corner so
  the strip's layout never changes; the thumbnail's tooltip says what they are (`fade 2s · 3
  clicks (5 effects)`). Each slide's marks are read from its timing a few slides at a time after
  the deck opens (`DeckMarks`, without building any slide's states).
- **Editing a deck.** The bar's **edit** turns the stage into an editor (`PptxEditLayer.svelte`):
  click a shape to select it (the grey around the slide deselects), drag it (snapping to the
  slide's edges and centre and to other shapes, with guides and a position readout in points;
  Shift keeps one axis, Alt turns snapping off, Esc puts it back), resize it from its handles
  (pictures keep their aspect unless Shift; resized edges snap too; tables and rotated shapes move
  only), nudge it with the arrows (Shift: 10 px; nudges within a second are one undo step), Delete
  it, Tab through shapes and out. Text is edited **where it is drawn**: double-click puts the caret
  at the click, a click on the selected shape does too, Enter selects all of it, and just typing
  on a selected text shape replaces it, as in PowerPoint. You type into the renderer's own text
  body in the slide's real fonts (bullet markers kept out of the text); Enter is a new paragraph
  (its bullet shows at once), Shift+Enter a line break, paste is plain text, formatting
  shortcuts are off, and Esc, a click elsewhere or focus leaving commits it; the slide redraws
  then. A shape whose drawn text doesn't read back as its XML gets a box editor under it instead,
  and that one redraws as you type. Empty text placeholders show dashed; a table, chart or group
  says where to edit it. A drag previews by moving the drawn shape and commits once on release.
  Drag a thumbnail to reorder slides (the strip scrolls at its ends). ⌘Z / ⇧⌘Z undo and redo
  anywhere in the viewer and show the slide they changed, ⌘S saves (also mid-typing), Esc steps
  back: text, selection, edit mode. While editing, slide-show keys (Backspace, Space, Enter, F) do
  nothing to the deck; edit mode and the area tool exclude each other, and the slide's @ hides.
  Layout and master shapes aren't selectable, nor is a shape whose id repeats on its slide.
  Edits are operations over the package's parts (`pptxEdits.ts`), applied as text splices to the
  part's own XML (`pptxXml.ts`): a move rewrites only the `<a:off>` values, a resize only
  `<a:ext>`, a text edit only the `<a:t>` text the change falls in (a new paragraph copies its
  neighbour's formatting), a reorder only `<p:sldIdLst>`; a placeholder that inherits its place
  gets the `<a:xfrm>` PowerPoint itself writes, and theme, layout and master parts are never
  touched. A part edits only when its bytes round-trip through UTF-8 exactly. A save sends just
  the touched parts to `POST /fs/package` with the SHA-256 the edits were based on; the daemon
  copies every other zip entry byte-for-byte (local header, data and descriptor) into a temp
  sibling and renames it over the deck, or answers 409. The history lives in
  `pptxEditStore.svelte.ts`, not the view: closing the tab keeps it (the tab's unsaved dot, the
  close and quit prompts offer Save), it is journaled through the drafts journal under
  `<path>#pptx-edits` (reopening the deck after a crash or reload brings the edits back at once,
  with the unsaved dot), and our own save coming back from disk is not re-read. Any other change
  on disk — an agent's python-pptx rewrite, PowerPoint — waits while you are mid-typing or
  mid-drag, then rebases the edits: each one replays over the new file, and one whose shape
  changed or vanished there waits in a banner naming its slide (**keep mine** / **use theirs**;
  a kept edit becomes an edit of the new file); nothing is overwritten or dropped silently. A
  refused save (409) rechecks the disk at once. While PowerPoint has the deck open
  (its `~$` owner file sits beside it) the bar says so, because PowerPoint's next save replaces
  the file without checking.
- **The same deck in PowerPoint.** In the app, **PowerPoint** in the bar opens the deck in
  Microsoft PowerPoint (or the system's app for it), saving unsaved edits here first. A deck on
  this machine opens in place, and PowerPoint's saves come back through the viewer's disk reload,
  on the same slide. A deck on a remote or cluster host takes a round trip run by the shell: a
  working copy on this Mac opened in PowerPoint, watched, and each save uploaded with the host's
  hash from the last download or upload as the precondition (`PUT /fs/file/stream`, streamed to
  disk). While PowerPoint has that working copy open, the shell also tells the host the deck is
  held (`POST /fs/hold`), since its `~$` owner file is on this Mac and not beside the host's
  file: a plugin's write to the deck is then refused or waits
  ([plugins](plugins.md#changing-documents-api-05)), though not for a deck PowerPoint has not
  shown open within 2 minutes (the hash check still guards the upload). If the host's file changed meanwhile,
  nothing is overwritten: the banner offers **save mine as a copy**, **open theirs** or
  **overwrite**. A save that reached the host whose answer was lost
  (a connection that dropped under a long upload) is not such a change: the retry is refused, but
  the host reports the hash of the very save being sent, and the trip treats that as saved.
  **done** ends the trip. In a plain browser the remote deck keeps its **download**.
- **Diagram boards.** JSON Canvas (`.canvas`), Excalidraw (`.excalidraw`, `.excalidraw.json`)
  and draw.io (`.drawio`, `.dio`; `.drawio.svg` / `.drawio.png` stay images) open on one pannable
  surface, `BoardView.svelte`: drag or scroll to pan, pinch or ⌘/Ctrl+scroll to zoom at the
  pointer, **fit** and **1:1** in the bar (keys: 0, 1, +/−, arrows), the view remembered per
  file, and a **board | source** switch to the editor. Each format parses in its own lazy module
  under `previews/boards/`; the file is read once (16 MB cap, 50 MB for Excalidraw's inline
  images) and re-read in place on a disk change, keeping the view. Nothing a board names is
  fetched from the network.
  - **JSON Canvas** (spec 1.0, `canvas.ts` + `CanvasBoard.svelte`): groups with their labels,
    cubic edges between the named sides (or the facing ones) with arrow ends and labels, then the
    cards. Text cards are markdown through `marked` + DOMPurify with chat's profile (a single
    newline breaks, as in Obsidian; a remote image shows as a note instead of loading); file
    cards resolve Obsidian's vault-relative paths against the canvas's folder and each parent
    (`fs/validate`, strict), open in a pane on click (⌘-click beside), show images inline through
    a `/raw` ticket, and mark a missing file; link cards show the address and open it like any
    link. The six preset colors are the theme's own hues. Double-click a text card to select its
    text.
  - **Excalidraw** (`excalidraw.ts`): drawn to SVG with Excalidraw's own engine — roughjs,
    seeded per element with Excalidraw's stroke options — and perfect-freehand for pen strokes:
    shapes with their fill styles and rounded corners, lines and arrows with every arrowhead, text
    at Excalidraw's baseline metrics, embedded images from the file's own data URLs (crop and
    flip kept), frames clipping their contents, arrow labels on a gap in the line. The official
    `exportToSvg` was measured and rejected: `@excalidraw/utils` is one 19.6 MB module (14 MB
    gzipped, every font subset inlined) and the full package needs React and a font CDN; this is
    ~7 KB gzipped plus roughjs (~11 KB). Text uses the drawing's font names with system fallbacks
    (a handwriting face where one is installed).
  - **draw.io** (`drawio.ts`, `xml.ts`, `drawioSvg.ts`): plain or compressed pages (URI-encoded,
    raw-deflated, base64'd — draw.io's default save), one tab per page. No renderer on npm fit:
    the diagrams.net viewer is a CDN script, mxGraph/maxGraph (~115 KB gzipped) don't know
    draw.io's own shapes or its label sanitizing, and the lighter converters are GPL. This draws
    the common subset: rectangles (rounded), ellipses, rhombi, triangles, hexagons, cylinders,
    clouds, process / document / parallelogram / trapezoid / step / note / card / actor shapes,
    swimlanes and groups, draw.io's flowchart stencils, and edges routed as draw.io would
    (straight, orthogonal with or without waypoints and fixed exit/entry points, elbow,
    entity-relation; rounded and curved) with its markers and labels. HTML labels go through
    DOMPurify with a text-only profile and a style filter that drops anything that could fetch;
    images draw only from `data:` URLs (a linked one is a dashed box, counted in the bar). An
    unknown stencil draws as a labelled box, and the bar says how many.
  - **Colors and export.** Excalidraw and draw.io drawings assume white paper: in a dark theme
    they're shown the way Excalidraw's own dark mode does it (inverted with hues kept, photos
    restored), with **original colors** in the bar to switch back. Both export as SVG and a 2×
    PNG in their own colors (a draw.io page with HTML labels may not rasterize in every engine;
    the bar says so). JSON Canvas is drawn with the theme's tokens.
- **Parquet.** `.parquet` opens in `ParquetView.svelte`, read in the browser with `hyparquet`
  over ranged requests to the file's `/raw` ticket (`parquet.ts`), so only the bytes a page of
  rows needs cross the tunnel and the daemon holds nothing. The first request is a 64 KB suffix
  read (the footer, and the file's size from `Content-Range`); the metadata gives the row count,
  schema and codecs at once. Rows page into the shared `TableView` through its `fetchPage`
  override (paging, virtualization, jump to row, cell expand and copy all come with it). A file
  with an offset index (Spark, parquet-mr, pyarrow's `write_page_index`) reads only the pages
  under the rows; for one without — pyarrow's default single row group of up to ~1M rows, where
  a plain read would fetch whole column chunks — the viewer walks the flat columns' page headers
  lazily and hands hyparquet the same page locations, header by header or through 512 KB windows
  depending on the link's measured bandwidth-delay product. A walk starts where hyparquet reads the
  chunk (its dictionary page, a `dictionary_page_offset` of 0 meaning none) and only when that span
  lies between the leading magic and the footer and holds the first data page (`chunkSpan`);
  otherwise that chunk is read whole. Read bytes go through a 48 MB range
  cache, and an aged ticket is re-minted on a 404. Measured on a 16 MB, 1M-row snappy file with
  one row group: the first screen reads 3.3 MB in 15 ranged requests; a jump to row 700,000
  takes ~0.8 s on a simulated 50 ms / 10 MB/s tunnel. Snappy and uncompressed are built in; gzip,
  zstd, LZ4 and LZ4_RAW ship with the viewer, Brotli loads on demand (~66 KB gzipped); LZO (or
  an encrypted file) gets a clear message, with the schema still readable. The bar shows rows,
  columns, row groups, codecs and **read X of Y**; a **schema** tab lists every column with its
  logical type (nested fields indented) and the file's facts (writer, page index, metadata keys).
  Values read as text: timestamps in UTC, dates without a clock, 32-bit floats at their own
  precision, nested values as JSON, binary as hex, and control characters as their Unicode
  pictures.
- **Release-safe lazy views.** File and other heavyweight workbench views load from immutable hashed
  chunks. The entry document is never cached and is stamped with the source build that served it,
  so a later health response cannot mistake a replacement daemon for that document's build. Vite's
  global preload signal catches nested PDF/editor/spreadsheet chunks as well as top-level pane
  surfaces. A pane keeps an in-place retry for ordinary tunnel loss; a shared notice offers reload
  when the current asset graph is unavailable. Reload waits behind unsaved file edits and chat
  drafts that exist only in memory, with an explicit reload-anyway escape hatch. The user's own
  Reload Window rides the same gate (reason `manual`, cancellable; see
  [native-app.md](native-app.md#reload-window)).
- **Binary / Finder.** Non-text files get an info card (`BinaryView`: name, size, modified time
  from the parent listing; no hex view yet) with **open as text** — a per-tab override
  (`RawTextView`): the bytes decoded read-only (the editor refuses binary content), control
  bytes drawn as their Unicode control pictures so a NUL stays visible, 256 KB at a time up
  to 4 MB, *file info* to go back — and, on a remote host (the `host=` window rule the
  downloads share), a **download** button; `FinderView` is a directory browser surface.

## Embed cards

- **What & when.** One card shows any file inside something else — agent prose in chat, the chat's
  hover preview of a file, and markdown documents (reading and live, `doc/reader.ts` `Hydrator`): a thin
  header (file icon, name, the piece shown, **open in a pane** at that spot, **download** on a
  remote host) over the file's own viewer in a compact mode. The target is standard markdown,
  `![caption](path#fragment)`, with Obsidian's size hint (`![caption|400](plot.png)`).
- **Bodies by kind.** Image (a `#xywh=x,y,w,h` region — pixels or `percent:` — drawn cropped);
  PDF page (`#page=N`, one pdf.js page at the card's width, legacy build, ranged reads, a
  `#page=N&xywh=` region in PDF points, rasterized only inside the selected region);
  code lines (`#L10-L30`, highlighted like notebook cells,
  line numbers; a whole file shows its first lines); a table slice (`#row=a-b`, `#col=`, `#cell=`,
  RFC 7111 — row 1 is the header line when the file has one, while the card's row numbers and its
  header's words count data rows as the full grid does, so `#row=2-6` shows rows 1–5;
  `#sheet=S&range=A1:F20` for
  spreadsheets, A1 counted from the sheet's corner and placed on the grid through `fs/xlsx`'s
  used-range `origin`, a range wholly outside the sheet's data saying so; else the first rows;
  a table with no rows to show says why where they would be — only the header, an empty file or
  sheet, the table ending before the slice, a row further in than one read goes — and one that
  fits the card is counted once, `3 rows`);
  an HTML report (the folder-scoped raw URL, fixed height, expand — see **HTML cards in the app**
  below);
  video/audio (`#t=start,end`, the browser seeks natively); a notebook cell (`#cell=N`, else the
  first cell that drew a figure); a Marp slide (`#slide=N`); a PowerPoint slide (`#slide=N` or
  `#slide=id:257`, at a click with `&click=K`; the first slide when none is named), drawn live
  by the `.pptx` viewer's renderer into a 16:9 box that is reserved before anything loads and is
  as large as a picture embedded the same way (as wide as the column, 420 px tall at most)
  (`shared/embed/DeckBody.svelte` holds the box and one button that opens the deck there;
  `previews/PptxSlideEmbed.svelte`, registered through the `shared/embed/deckSlide.ts` leaf and
  loaded on first use, draws through `pptxEmbedDecks.ts` and `pptxDraw.ts`: the viewer's loader
  and sanitizing, one read per deck, the click's landed state, nothing played, released when it
  scrolls away or its chat has been parked 5 minutes (30 s for a deck holding over 16 MB of parts and pictures); a deck version a newer write replaced is let
  go as soon as no slide shows it); a markdown excerpt (`#heading`, else
  the opening, clipped with a fade and **more**); a plain file or folder card for everything else.
  Missing files show a dashed card that says so (and looks again when it comes back on screen);
  failed loads say why, with **try again** — never a blank box. A file rewritten several times in
  a row is resolved again once the writes settle (600 ms quiet, at least every 3 s), so a burst
  gives the body one new version to load, not one per write.
- **HTML cards in the app.** In the macOS and Windows apps an HTML card is a web view of its own laid over the
  card, like an HTML preview (`shared/embed/HtmlBody.svelte` on `shared/paneView.ts`'s embedded
  mode): an iframe shares the window's web process, and a 52 MB, 3.6 M-element report in one card
  took that process to 8–9 GB and 20–75 % CPU at rest, freezing the window with the chat in it
  (2026-11-04; the same card as a view of its own: window process ~47 MB). The view is cropped
  to the part of the card its scroller shows (the page keeps its place) and hides once scrolled
  out, under a menu or while its layer is parked. The wheel over a card scrolls the document or
  transcript around it until you click into the card; then it scrolls the page, until the pointer
  is back outside the card. Once a page has shown, its snapshot is kept as the card's still
  (`shared/embed/liveViews.svelte.ts`, per `/raw` URL, a dozen per window): it stands in while
  the document scrolls (a view would trail the scroll by a frame), and for a card past the
  window's budget of three live views — the cards most recently on screen keep theirs, the
  rest close and load again when scrolled back. The expand toggle sits under the page there,
  since nothing draws over a view. A browser tab, the Linux and Windows apps, and an app build
  without pane views — or with pane views but older than this (`native_view_show` answers
  `fit`; an older shell drops the crop silently) — keep the sandboxed frame.
- **Pages under one fixed rule, reading the files beside them.** Every HTML page `/raw` serves gets the fixed CSP of [web views](web-views.md#an-agents-page-under-the-fixed-rule): scripts from the daemon and five library CDNs, requests and images to the daemon only (plus the declared hosts of a plugin library it imports), no forms, and no navigating away (a frame sits in `shared/guardFrame.ts`'s guard; the app's view refuses). A report that loads outside images or calls an outside API no longer reaches them here; it still opens fully in the browser pane. A preview or card asks the daemon for the page's key first (`POST /fs/page-key`, `shared/pageNeeds.ts`), so `await chimaera.url("data.csv")` reads a file in its folder by Range; `chimaera:lib/<name>/…` imports an active plugin's library, and where that plugin is off the card or preview offers "This page uses <plugin>. Turn it on here". `chimaera.reference({text, crop})` drafts with a picture.
- **Pages that wear the theme and answer back.** An HTML page a preview or a card shows gets
  `window.chimaera`, the page API (`chimaera-core` `page_api.js`), which the daemon appends to the
  ticket's own page: with the pane bridge for a framed page (`?bridge=1`), alone for an app view
  (`?api=1`, whose bridge the app injects). Pages still draw whatever they like, with any script.
  Appended after the document, it runs after the page's own inline scripts and before
  `DOMContentLoaded`: a page reads `window.chimaera` from that event or a click handler.
  - **Theme.** The app's tokens arrive as CSS variables on the page's root — `--ch-bg`, `--ch-fg`,
    `--ch-muted`, `--ch-accent`, `--ch-accent-text`, `--ch-edge`, `--ch-surface`, `--ch-hover`,
    `--ch-focus`, `--ch-err`, `--ch-warn`, `--ch-font`, `--ch-mono`, `--ch-text-sm/md/lg`,
    `--ch-radius` — with the mode as `data-chimaera-theme`, `chimaera.theme` and `onTheme(fn)`.
    Only variables, never an element style, so an old report renders exactly as before. A page
    that wears the theme — inline, any `--ch-` variable in its own `<style>` or `style`
    attributes, or `<meta name="chimaera" content="theme">` (a linked stylesheet can't be read
    from the page's sandbox) — also gets the theme's canvas wherever it is shown, a preview pane included: its
    root's background when it sets none of its own, and `color-scheme` for the browser's own
    light or dark defaults. A page that never mentions the theme keeps the browser's white. An
    app pane's placeholder is the workbench's surface while a page loads, not white. The
    names are a contract (`shared/pageTheme.ts`, read off the window's computed style, so custom
    themes and the accent come through): add, never rename. CSS that uses them follows a switch
    live. A chart library is never re-coloured token by token: a page picks the library's own
    light or dark theme from `chimaera.theme.mode` (Plotly's `plotly_dark`, Vega-Lite's dark config,
    GenomeSpy's `defaultThemeColors` parameter) and draws again in `chimaera.onTheme`; a library
    without a theme keeps its own light background, so nothing ends up dark on dark — the chat host
    frame tells agents so. A fuller mapping for a library, where it is worth it, is written once by
    its owner: the library's plugin, or the bundled plotting toolkit (issue 396). The page's URL carries the theme
    (`chimaera-theme`, base64url JSON) so it applies at once; a framed page hears later themes as
    messages and never reloads, while an app view loads again for a new theme.
  - **`chimaera.send(text)` / `chimaera.draft(text)`.** 4,000 characters at most, at most one a
    second, led by `[from the page “title”]` so the agent knows its source. A send goes over the
    chat socket with `origin: "page"` — the one origin a window may ask for (`ws.rs`
    `asked_origin`) — and journals as `UserMessage.origin = "page"`
    (`chimaera_agent::model::ORIGIN_PAGE`); the transcript shows the words without the lead and the
    page as a quiet "from <title>" tag under the bubble (`splitPageMessage`). A send needs the person's fresh press, one message
    per press: the app's bridge, in its own world, takes a pointer press or Enter/Space in the page
    and consumes it (`pane_bridge.js`; nothing while an agent drives the view); for a frame, which
    the window can't look inside, the parent takes the person at the frame (focus in it, or the
    pointer over it: a canvas such as GenomeSpy's keeps focus out), the window's transient
    activation with no press or key of the window's own for an activation's life (5 s), and one
    send per activation — and with no `navigator.userActivation` a frame never sends
    (`shared/paneFrame.ts`). Short of that evidence a send is a draft. Even then only a card in a
    chat's own answer whose file was written while that chat ran (its mtime against the session's
    start, `writtenDuringChat`) sends, to that chat (`shared/pageMessage.ts`, App's handler, the
    chat's live socket; a closed one drafts instead with a notice). Anywhere else — an older file
    the agent only embedded, a preview pane, a card in a document, a hover — both draft into the
    agent the person works with, who sends it or not: a page that isn't the agent's own must not
    message an agent as the person. Agents learn the variables and the two calls from the chat
    host frame (`launcher::CHAT_HOST_PROMPT`).
  - **Inline or a file.** `![quiz](learn/quiz.html#inline)` makes a page part of the answer: no
    file header, box, caption or expand; it sits on the app's background at its own height — the
    page API reports its body's height (`page_size`, clamped 48–720 px; past that it scrolls
    inside), and its browser defaults (text, controls) follow the theme's light or dark
    (`chimaera-inline=<max px>` in its URL, `color-scheme` on its root); up to that most it never
    shows a scrollbar (its root's `overflow-y` is hidden, so a scrollbar can't narrow the page,
    rewrap it and resize the card in a loop), the app's bridge always delivers the latest size
    (held to ten a second, never dropped), and a shrink under 3 px is ignored. With no background
    of its own the page is painted the colour behind its card (`backgroundBehind`: a chat paints
    its own, not the window's `--bg`), so a web view's default canvas never shows as a box. A small
    **open ↗** shows under its corner, in space the card keeps, while the pointer is over the page
    — the pane bridge reports `hover` from trusted pointer events, since the window sees no hover
    over a view or a site-isolated frame — and nothing moves when it does. A page laid out at
    `height: 100%` has no height of its own and stays at the 160 px start: give a plot an explicit
    height. Without `#inline` an HTML page is a file card, right for a report. The agent decides,
    per embed; Chimaera never guesses from size.
  - **Limits.** A sandboxed page can't load the app's own fonts: `--ch-mono` and `--ch-font` name
    them with their fallbacks, so a page shows the first one the system has. `--ch-text-*` are the
    window's root sizes; chat prose sets its own, so a page in an answer may read a step larger.
    An app view's URL carries the theme, so a page that wears the theme reloads once a theme
    change settles (400 ms) — it says so with `page_themed` — while a page that doesn't (an old
    report) is never reloaded for one and keeps its scroll and state; a framed page takes a new
    theme live either way.
- **PDF rendering.** Cards, panes and region snapshots share nonzero raster dimensions capped at
  12 million pixels and 8192 pixels per edge (`shared/pdfCanvas.ts`). Each draw owns a fresh canvas,
  and failed draws are cancelled before their handles are discarded: a graphics-initialization
  failure must not poison later redraws with pdf.js's "same canvas" error. Only a completed draw
  replaces the visible page; superseded card draws are discarded. A changed card target shows a
  loading state until its own pixels are ready. Zoom and fit-width changes also retry nearby
  pages whose first draw failed, and a completed canvas adopts the current display size even if
  zoom changed while it was rendering.
- **Remote budget.** `POST /api/v1/fs/resolve_targets {base, bases?, workspace_id?, targets}`
  answers every target of a document in one round trip: canonical path, kind, size, version (the
  `X-Mtime` token), `mtime_ms`, mime, image `width`/`height` read from ≤64 KB of header bytes (never
  decoded; JPEG EXIF rotation honored), and a `/raw` ticket for the kinds loaded through one —
  `{missing: true}` otherwise. Strict like document links (exact join onto `base`, then `bases`; an
  absolute path as-is, a root-relative `/x` also under the workspace root); fragments are ignored
  for resolution. A target is read as a link (cut at `#`/`?`, `%XX` decoded), so a card resolving
  a real filesystem path escapes what that reading would take (`pathTarget`: `%`, `#`, `?`,
  whitespace, `<>`) — `/scratch/run#2/plot.png` stays that file. ≤200 targets, 5 s budget,
  shared filesystem limiter. A card loads only near its
  scroller's viewport, reserves its box from the answer's dimensions (nothing jumps), and while on
  screen watches its file (inside the 64-path disk-monitor cap): an overwrite re-resolves it and
  the new version's new ticket reloads the bytes; an unchanged file keeps its cached copy.
- **Where.** `web-ui/src/lib/shared/embed/` — `EmbedCard.svelte` + one `*Body.svelte` per kind,
  `embed.ts` (the resolve client, a per-frame batcher for absolute paths, kinds, raw URLs, crops),
  `fragment.ts` (a card's reading of a fragment: the one grammar of `shared/locator.ts` plus
  `fileRef.ts`'s line ranges, and only what a card adds — heading anchors, `row=5-*`'s open end,
  the header label, the rows a table slice fetches), `mount.svelte.ts` (`mountEmbed(el, props) →
  {update, destroy}` for renderers that own raw DOM); `crates/chimaera-server/src/embed.rs`.
  **Open in a pane** lands where a reference to the same fragment would: the same `Reveal`
  (table rows as RFC 7111 rows, a `percent:` region, a sheet and A1 range, a notebook cell).

## Pointing at part of a file

- **What & when.** Point at part of any file — lines, a PDF passage, a box on an image or PDF
  page, table cells, a media moment, a notebook cell, a slide — and hand exactly that to an agent.
  The same **reference in agent** chip (and chord, `⇧⌘R` / `Ctrl+Shift+R`) as a code selection,
  typed into the target agent's input and never submitted.
- **How it's used.**
  - **Code, diff, markdown reading:** select text. Markdown sends its source lines plus the heading
    it sits under.
  - **PDF:** select text (sends the page and the quote), or turn on the **select area** tool in the
    bar (or Shift-drag) and draw a box: the page, the box in PDF points, the text under it, and a
    PNG of it rendered from the page's vectors at 2×. Esc clears the box, then the tool.
  - **Image:** the same area tool (or Shift-drag; a plain drag still pans): the box in the image's
    own pixels and a PNG of exactly those pixels (an SVG drawn at 2×). The box and chip follow zoom.
  - **CSV/TSV and spreadsheets:** select cells (or whole rows from the row numbers); the chip sits
    under the block. The values go along as TSV, header first.
  - **Video/audio:** the bar's **@ 0:12** button sends the playhead; **mark range** twice marks a
    range, which the button (and the chord) then sends.
  - **Notebook cell / slide:** hover it; its **@** button sends it, with its source or text. A
    PowerPoint slide sends its title, text and a still of the visible slide.
  - **Part of a PowerPoint slide:** the bar's **select area** tool (or Shift-drag) draws a box; a
    plain click (or Shift-click) picks the shape under the pointer, its own box. The box goes in
    points from the slide's top-left — the deck's PDF export has the same page in points, and
    python-pptx's EMU are 12700 per point — with the names of the shapes under it (as
    PowerPoint's selection pane and `shape.name` call them) and their text, a table as
    `a | b / c | d`. The existing reference action also attaches a crop of the rendered area when available.
- **What the agent gets.** One line, `@<path>#<locator> (<context>) "<quote>"`, each part after the
  path optional:

  | Pointed at | Typed |
  |---|---|
  | code lines | `@src/a.py#L40-L58 "def filter(…"` |
  | markdown lines | `@report.md#L11-L11 (§ Results) "The effect held…"` |
  | PDF text | `@paper.pdf#page=1 "The effect held across…"` |
  | PDF area | `@paper.pdf#page=3&xywh=72,272,320,220 "Figure 2: scores by group"` + the crop |
  | image area | `@figs/umap.png#xywh=380,120,120,100` + the crop |
  | table cells / rows | `@de.tsv#cell=6,2-10,4 "log2FC\tpadj\n2.05\t0.005…"`, `@de.tsv#row=13-15 "…"` |
  | spreadsheet | `@book.xlsx#sheet=Q1%20Summary&range=D6:E7 "score\tnote\n2.5\tsecond…"` |
  | media | `@talk.wav#t=3.5`, `@talk.wav#t=2,6.25` |
  | notebook cell / slide | `@analysis.ipynb#cell=2 "import pandas…"`, `@deck.md#slide=2 "Results…"` |
  | PowerPoint slide | `@deck.pptx#slide=2 (Results) "Effect held across cohorts · Figure 2…"` + slide image |
  | PowerPoint area / shape | `@deck.pptx#slide=3&xywh=43,115,433,109 (Gene table) "gene \| log2FC / TP53 \| 2.1"` + crop |

  The pixels: a **chat** target gets the crop as an image attachment (the pasted-screenshot
  pipeline and its caps), delivered in one insert with the locator so both land in the same
  composer and leave in the same message (`composerBus.ts`); a **terminal** agent (Claude, Codex, anything) gets it uploaded to the
  session's landing pad (`POST /sessions/{id}/upload`, `ref-N.png`) and ` (region image: <path>)`
  appended, so any agent can open it. A failed upload still types the locator; its chip says why.
- **Where it lives.** `web-ui/src/lib/shared/locator.ts` (the fragment grammar, both directions,
  and the TSV quote), `shared/reference.ts` (`FileSelection`'s `fragment` / `quote` / `context` /
  `crop` / `label`, `composeSelectionReference`, `referenceNow`), `shared/ReferenceChip.svelte` +
  `ReferenceButton.svelte`, `App.svelte` `referenceSelection` (the one handler: chat attach vs
  terminal upload), the viewers (`PdfView`, `ImageView`, `TableView` + `XlsxView`, `MediaView`,
  `NotebookView`, `SlidesView`, `PptxView` + `pptxRefs.ts`, `MarkdownView`), region math in
  `previews/imageRegion.ts`. The
  daemon's `fs/xlsx` reports the sheet's used-range `origin`, so A1 references are the sheet's own.
- **Key behaviors.**
  - **Locators are links too.** The same fragments open at the spot from chat, a terminal, or a
    document link (`fileRef.ts` via `locator.ts`, `docLinks.ts`): a PDF page and box, an image
    box (`percent:` too), a media time (a range plays to its end, then pauses), table rows and
    cells (jump, flash, outline), a sheet and A1 range, a notebook cell, a slide.
  - **Table rows are RFC 7111's**, as embed cards read them: the header line is row 1, so the
    grid's rows 5–9 go out as `#row=6-10` (a header-less format such as BED counts from its first
    record), and a `#row=` link lands back on the grid's own numbers. Spreadsheet A1 follows the
    sheet: a table whose used range starts at C4 references D6, not B2.
  - **Quotes are one line and capped.** Text quotes are the usual ~200-character excerpt. A table
    block's TSV escapes tabs and newlines as `\t` and `\n` (a real one would drive a terminal
    agent's input) and stops at 50 rows × 20 columns or 8 KB with an honest `…`; rows not loaded
    say so the same way. Crops cap at 1568 px on the long side.
  - **One selection at a time.** A newer selection anywhere replaces a box or block's chip; a
    one-click button (cell, slide, moment) publishes, sends and lets go.

## Preview keep-alive & live-update

- **What & when.** A pane keeps recently-viewed rendered views alive (hidden, not destroyed) across
  a tab switch, bounded by a per-pane LRU (cap 8) that never evicts a file with unsaved edits
  (its buffer would survive in the store anyway; the view keeps scroll and search state). This includes structured chat, which retains a
  bottom-anchored DOM window (64 blocks initially, 192 maximum) rather than a whole long transcript.
  PTY components remount instead: `termPool` re-parents their xterm element into a hidden stash while
  preserving its socket and scrollback. A shared, LRU-capped content store
  (`previews/fileStore.svelte.ts`, keyed by path) additionally caches the *bytes* so re-opening a
  view the live-set evicted re-renders warm rather than re-fetching.
- **Where it lives.** `layout/PaneViews.svelte` owns one persistent layer per tab across
  the window. `layout/viewLayers.ts` chooses which views stay mounted. A split, merge or
  zoom keeps the live view and its state, including the current slide in a deck.
  `layout/TabLayer.svelte` parks layers with `opacity:0` and `inert` and applies
  `visibility:hidden` after 30 s of parking at idle. Each layer starts and ends with a
  selectable 1px image, the "selection stop". Also see
  `previews/fileStore.svelte.ts` (`FileEntry`,
  `retain`/`release`/`noteWrite`); every `*View.svelte`. The store subscribes to
  `workspace/fsEvents.ts` (`fsEpoch`/`lastFsMutation`) + `workspace/git.ts` (`gitStatus`) +
  `workspace/diskWatch.ts`; the daemon half is `chimaera-server/src/fs_watch.rs` on `/ws/events`.
- **A parked view does no rendering, and its loads end with it.** `previews/viewLifecycle.svelte.ts`
  gives every rendered view its lifetime. `PaneViews` passes `visible` down (through `FileView`), each
  load carries the signal of its generation and is aborted when a newer one starts or the view
  unmounts, and a disk change that lands while the view is parked is read and parsed off screen,
  then applied in the reveal's own update, before it paints (Word, notebooks, boards, tables).
  A `.pptx` (its directory and XML read by range and modelled per read, rewritten many times a turn by
  an agent editing through the PowerPoint plugin) instead reads nothing while parked and reads the
  last version on reveal, the previous one showing until it lands; on screen, versions arriving
  within 600 ms of each other become one read of the last (a deck rewritten without pause still
  refreshes every 3 s). The PDF page-size walk pauses while parked; the log view's follow and the Finder's
  side preview stop. MarkdownView and the editor keep their own disk handling (they own "never
  lose an edit"); a parked Finder still re-lists its columns on fs events so the return is instant.
- **Large reading documents.** `previews/readingWindow.ts` keeps offscreen prose paragraphs
  in memory behind measured, same-tag placeholders once rendered text exceeds
  100,000 characters. Only blocks within 1,000 px of the reading viewport stay connected, so a
  tab's inherited `inert`/dormant flags no longer restyle every inline word in a long document.
  Reading mode tracks the first visible block and how far you are into it as lines
  rewrap (`previews/readingPlace.ts`). Large articles remeasure offscreen paragraphs
  once a resize settles or the tab returns. Font changes and disk refreshes also rebuild
  the window. Selection, Cmd/Ctrl+F/G, and printing restore the full text. Links, code fences,
  other keyboard targets, tables, lists, images, math, and Svelte's HTML range boundaries
  remain connected; editors keep their own viewport handling.
- **Key behaviors.** Switching pane-tabs (or panes) to a recently-viewed file reuses its view with
  **scroll position, image decode, finder columns, and editor state preserved** — cached reading
  blocks are reattached as needed, and no route is re-hit (a view only mounts while active, so nothing is measured at
  a degenerate size). Inactive PTY tabs park in the pool's hidden stash instead of leaving invisible
  WebGL renderers attached. Inactive chat tabs freeze their bounded transcript snapshot while the
  pooled reducer/socket continues; historical artifact previews load only near the viewport, and
  initial journal hydration mounts from the newest end once instead of painting oldest-to-newest.
- **Parking is opacity + inert, one layer per tab, fenced by selection stops.** A tab switch parks layers
  without `visibility:hidden`, `display:none`, `pointer-events`, `user-select` or a
  `z-index` on the shown one — every one of those inherits (WebKit re-resolves and re-shapes the
  whole parked subtree per switch) or traps a view's `position:fixed` overlay; a switch never
  inserts a sibling into the pane (positional selectors would re-resolve every parked document);
  a layer that parks releases DOM focus and selection (a caret left in an inert subtree is
  re-canonicalized through the whole parked document on every rendering commit); the selectable
  1px image at each end of a layer is where WebKit's editor-state caret walk ends instead of
  crossing every parked node (its empty alt keeps it out of copied text; parked text is inert,
  hence unselectable and never copied); and a layer parked for 30 s goes dormant
  (`visibility:hidden`, from a timer), which returns the backing stores WebKit keeps for a
  transparent scroller — the reveal of a dormant layer pays that subtree's restyle once, a quick
  switch-back never does. `inert` inherits too: a switch restyles the two switched layers' subtrees,
  never a bystander's. The terminal pool keeps xterm's `<style>` sheets out of
  the re-parented element for the same reason (see [terminals](terminals.md)). The measurements
  and the harness: [field notes](../history/field-notes.md#the-tab-switch-stall-reproduced-and-fixed-without-screen-control-2026-09-02-safari-harness),
  `scripts/perf/tab-switch/`.
  `chatPool` keeps the reducer/socket and view cursor warm if a view is eventually evicted or moved.
  Live-on-disk update is **mounted-path-scoped**, not Git-gated:
  each events
  socket registers only mounted preview files and visibly-listed tree/Finder directories. The daemon
  stats those exact paths every ~2 s and performs a capped directory-name/type hash every
  ~12 s as an NFS/Lustre metadata-cache backstop. Exact path invalidations cover repeated writes to
  an already-dirty file, ignored/non-repo files, and Finder paths outside the workspace; recognized
  agent writes and in-app mutations remain the immediate event-driven fast path. A moved mtime
  refreshes payloads **in place** (never nulling — a null chunk would unmount a live `CodeView`),
  while PDF/spreadsheet/Parquet/binary surfaces remount on a real change: `FileView` keys them on
  the entry's `changes` count since the tab bound it (`fileStore.svelte.ts`). Learning the first
  token on a cold open is not a change, so the file isn't read twice and a spreadsheet keeps the
  `#sheet=…&range=…` reveal it holds while it switches sheets; moving off a known token is one, and
  so is any token `revalidate()` publishes (it probes only after the disk changed, so a view whose
  first probe failed or was still in flight still gets the new bytes). The count moves only after
  the refreshed payloads land, so a remount never reuses the old ticket. An editor buffer is never
  clobbered: it retains its path (so a dirty buffer stays watched with no view mounted) and
  reconciles a moved token by reading the whole file — reload when clean, merge or conflict when
  dirty (see *Raw reads & lightweight editing* above). Embed cards (below) keep a cached output
  image from re-fetching and re-decoding (the flash) on re-render: the daemon hands back the same
  `/raw` ticket for an unchanged file, so the `<img>` URL is stable and the browser's copy answers.

## File & folder glyphs

- **What & when.** One visual language for files/folders across the tree, git rows, tabs, and
  quick-open, so a file looks the same everywhere.
- **Where it lives.** `web-ui/src/lib/shared/FileIcon.svelte`, `FolderIcon.svelte`; resolution
  `iconFor` in `files.ts` / `icons.ts`.
- **Key behaviors.** `FileIcon` picks a vendored Tabler glyph by exact filename first (Dockerfile,
  lockfiles, `.gitignore`) then extension (a gzip wrapper resolves by inner extension, e.g.
  `foo.tsv.gz` → table glyph), tinted per category (`--ficon-*`). Note the **`bio`** category — a
  bioinformatics-aware tint tier, consistent with the audience. `FolderIcon` has an open variant used
  while a tree dir is expanded. All colors are theme tokens.

## Key constraints

- Every listing/read runs under `spawn_blocking` behind one eight-permit semaphore — a slow Lustre
  `read_dir` must never wedge a Tokio worker or cause unbounded blocking-pool growth. Directory
  listings cap at `MAX_DIR_ENTRIES = 1000` with an honest `truncated` flag.
- Disk monitoring is per events client and hard-capped at 64 mounted files + 64 visible directories
  (64 KiB of retained path text); a closed window retains nothing. It never recursively walks a
  workspace, and its slow directory hash caps at the same 1000 entries as `fs/list`. New-directory
  baselines are limited to four per two-second poll, so registration churn cannot turn those caps
  into a continuous shared-filesystem scan.
- Preview work is **bounded**: raw responses stream; table and PDF pages, Parquet ranges and a
  `.pptx`'s parts load on demand; whole-file viewers and editing enforce their per-format caps. Neither daemon nor
  browser should materialize an unbounded file (see
  [rules/daemon.md](../../.claude/rules/daemon.md)).
- Capability tickets expire after 10 minutes and the in-memory store is capped at 4096; expiry-first
  eviction keeps unauthenticated preview URLs bounded even under repeated minting.
- On Windows every path the daemon sends is in one wire form (`C:/Users/me/x`, via
  `chimaera_core::paths::wire_path`); directory-confined writes (downloads, plugin output) run on
  cap-std there, so a junction or symlink can't lead out of a root. Listings leave out what Explorer
  hides (the hidden attribute: AppData, a home folder's legacy junctions, `desktop.ini`) the way they
  leave out dot names, until hidden entries are shown (`fs.rs` `is_hidden`).

---

## Intent — human-authored ground truth

> Captured from the people who built these features via the **capture-feature-intent**
> skill when a `feat:` ships in this area. **Never** inferred from code. Everything above
> this line is derived and may be regenerated; everything below is deliberate and must not
> be "helpfully" changed without asking.

### Previewing files while browsing — why it exists
_Captured 2026-10-15 (the maintainer; issue #274 and the implementation conversation)._

- **Problem it solves:** the maintainer requested previews of the last file clicked in the
  separate file browser, "in the rightmost view, like normal file browser", with double-click
  opening the file in a pane. The single-click preview / explicit-open proposal was accepted.
- **How settled it is:** an addition, open to improvement. Asked whether the preview gestures and
  layout should remain open or be preserved, the maintainer answered: "Keep the details open to
  improvement." No particular gesture, dimension or layout is frozen.

### Why previews (and lightweight editing) are shaped this way
_Captured 2026-07-09 — drafted from docs/design/README.md + code, confirmed live with the maintainer._

- **Problem it solves.** Previews are the durable **moat** — the part Anthropic won't build —
  because the deliverable of an agent session (especially in bioinformatics) is usually *files*
  (plots, MultiQC reports, tables, PDFs), not the conversation.
- **Core value, will extend.** The preview layer is core value and **will be extended** (more
  formats over time). Lightweight single-file editing is deliberately in scope; the firm **non-goal**
  is a real editor — no LSP, completions, multi-file refactor, or debugger (serious editing lives in
  real editors; agents write most code).
- **Do not change:** the no-IDE-editor boundary, and streaming (never whole-file loads). The set of
  preview formats is expected to grow.

### File management (context menus, create/rename/delete, downloads) — why it exists
_Captured 2026-07-10 (from the maintainer)._

- **Problem it solves:** downloads are the heart of it — *"when on a remote it is nice to get the
  files to your local desktop."* The shaping constraint: *"you don't have local files on your
  remote"* — a remote workflow strands your outputs on the cluster, and the download menu brings
  them home. The rest (create/rename/delete, the context menus, the master-name rename) rounds out
  the file surfaces around that.
- **How settled it is:** the maintainer intends to keep the current behavior but explicitly did not
  want hard promises (*"I intend to keep this but could change"*). Grade: everything here is an
  **addition**, not a core bet — improve freely if a better shape appears.
- **Do not change (or: open to change):** open to change (*"can change"*). Nothing in this
  capability is frozen; only the remote→local retrieval *why* is settled.
- **Folded in 2026-07-11 (#46):** copy/cut/paste of files & folders (server-side — bytes never
  round-trip the browser), symlink marking (+ visible broken symlinks), and OS-desktop drops **into a
  folder** are the same capability rounding out the file surfaces — same *why*, same **addition**
  grade (open to change). The download-hidden-on-local / shown-on-remote rule follows directly from
  the remote→local retrieval *why* above.

### Why markdown previews carry reading chrome (copy + inline images)
_Captured 2026-08-27 — confirmed with the maintainer as the feature shipped._

- **Problem it solves.** Markdown is a primary working surface ("we interact a lot with
  markdown files"), and quoted prose/figures must move cleanly into external documents
  (Word). Confirmed verbatim by the maintainer.
- **Nothing pinned.** No aspect of the quote-card look or the copy affordances is
  deliberately fixed — later passes may restyle or rework them freely (an Obsidian-like
  editable reading view is already on the wish list).

### Why markdown gets Obsidian-style modes (live | reading | source)
_Intent pending — drafted from the maintainer's request, 2026-08-27; questionnaire not yet run._

- **Problem it solves (from the request).** The maintainer asked for markdown to behave
  like Obsidian: "by default a nice reading view that is editable, but also a complete
  reading mode (that replaces split) and then an edit that shows the source." Markdown is a
  primary working surface, and the old default (a read-only render with editing a toggle
  away) put friction in front of the common case — read a document, touch it up in place.
- **Pending.** The mode names (`live`/`reading`/`source`), the default-to-live choice, and
  which constructs the live view renders vs leaves as source have not been confirmed with
  the maintainer — capture via **capture-feature-intent** when available.

### Why live edits on a double-click, and why documents and chat share one reading width
_Captured 2026-09-26 (the maintainer)._

- **Problem it solves:** live mode turned every click into a cursor and a revealed line,
  which made a document harder to move around in than the reading view; and markdown files
  were "so width compressed for no reason" (the 70ch column, ~460 px of text at the default
  font) while the chat read comfortably. The ask: live should be "exactly like reading mode"
  until a double-click, and a document should read like a transcript — but, pressed on it,
  "not too wide" either, on a desktop view. The maintainer then asked for the same measure
  in chat once it was framed as the better reading width, rather than two rules.
- **How settled it is (intended vs provisional):** the maintainer's words — "this should be
  nice for the user, all open to change." The intent is the reading experience, not any
  particular gesture or number. Double-click-to-edit with Esc back, the 48em column, and
  the shared Reading Width ceiling are all **additions**: deliberate today, improvable
  whenever something reads better.
- **Deliberately open / where it may go:** the double-click gesture, the Esc/live-tab exit,
  whether the live tab itself should ever enter the editor, the exact em measure and its
  default cap, and whether the reading tab still earns its place next to a live tab that
  reads identically.
- **Do not change (or: open to change):** open to change, wholesale. The one thing to keep
  is the direction: reading first, editing on an explicit gesture, and a column sized for
  reading rather than for the pane.

### Why live mode renders tables as the reading grid
_Intent pending — drafted from the maintainer's request, 2026-09-07; questionnaire not yet run._

- **Problem it solves (from the request).** "The live view for tables in the .md look quite
  weird" — live mode showed a table as monospace pipe rows, and since the editor soft-wraps,
  a wide table folded its rows and the columns fell apart. Offered a small fix (keep rows on
  one line) or a real table widget, the maintainer picked the widget ("bigger"): a table
  reads the way the reading view and chat draw it, and turns back into source the moment
  it is edited.
- **Pending.** The whole-table reveal (rather than Obsidian 1.5-style in-place cell editing),
  writing a short row's missing pipes on click, and rendering images inside cells have not
  been confirmed with the maintainer — capture via **capture-feature-intent** when available.

### Why documents read Obsidian's callouts and embed a PDF page in place
_Intent pending — drafted from the maintainer's request, 2026-09-28; questionnaire not yet run._

- **Problem it solves (from the request).** An Obsidian note's `> [!example]` callout showed
  as a plain quote with the marker visible ("it is an obsidian doc thing"), and a PDF page
  the note embedded beside its caption was only a hoverable link, its preview stuck on
  page 1 with a canvas error. The maintainer: "Should not a specific PDF page not just be
  hoverable (when in an actual .md reading document) but embed itself in there somehow?
  This does not apply to agent chat I feel." So documents embed wherever the `!` syntax
  stands, as Obsidian does; chat keeps its own rules (documents as chips, results embedded).
- **Pending.** Obsidian's families and colors beside GitHub's (`important` purple, `caution`
  red), folding as a disclosure, and that a plain link (no `!`) stays a link have not been
  confirmed with the maintainer — capture via **capture-feature-intent** when available.

### Finding your place in a deep tree — why it exists
_Intent pending — drafted from the maintainer's request, 2026-09-06; questionnaire not yet run._

- **Problem it solves (from the request).** "If you have a lot of directories it can be hard
  when they retract etc. — needs just a slight UI polish." Indent guides, sticky ancestor rows,
  collapse anchoring, and collapse-all answer "which folder am I in" and stop a collapse from
  throwing the viewport onto unrelated content.
- **Pending.** The three-level sticky cap, the hover-lit parent guide, and the collapse-all
  placement beside the filter have not been confirmed with the maintainer — capture via
  **capture-feature-intent** when available.

### Pointing at part of a file — why it exists
_Intent pending — drafted from the maintainer's request, 2026-09-26; questionnaire not yet run._

- **Problem it solves (from the request).** "Reference parts of any file, even parts of images,
  so it's super easy to interact with." Code selections already reached an agent; a figure, a PDF
  passage, table cells or a moment in a recording did not, so the user described them in words.
  Now pointing is the same gesture everywhere and the agent gets the exact spot (and the pixels).
- **Pending.** The one-selection model (no basket of several spots), crops uploaded rather than
  pasted into terminal agents, table fragments counting rows the RFC 7111 way (so they differ by
  one from the grid's row numbers), and the chip-only affordance (no context menu) have not been confirmed
  with the maintainer — capture via **capture-feature-intent** when available.

### Pointing at a PowerPoint slide or part of one — why it exists
_Captured 2026-11-04 (the maintainer, in the session that built it); questionnaire partly run._

- **Problem it solves:** the maintainer is "super interested in driving good .pptx through
  Chimaera", and a deck in the preview could not be pointed at ("Går ej att referera från en PP
  till agent", issue #345). The ask: "one should be able to reference like we do in other
  documents but parts of a pptx", and "reference stuff should be there by default".
- **Core bet:** references into a deck are built in and on by default, not part of an
  extension. Authoring help (themes, slide pictures for agents, deck checks) is a separate,
  opt-in first-party extension; editing in the viewer and opening the same file in PowerPoint
  are their own follow-up.
- **Pending.** How settled the rest is (the box in points, shape names as context, a click
  picking a shape), and whether anything is frozen, has not been asked yet —
  capture via **capture-feature-intent** when available.

### Editing a deck, and the same deck in PowerPoint — why it exists
_Captured 2026-11-04 (the maintainer, in the sessions that designed and built it)._

- **Problem it solves:** the maintainer wants Chimaera to be great for .pptx work with agents,
  and asked to be able to edit and drag things directly in the viewer, or to sync with local
  PowerPoint so the same file can be opened there.
- **Settled scope:** move, resize, retype, reorder slides and delete shapes; adding shapes isn't
  wanted here. Pictures and figures move like any shape, as native objects, and themes keep
  working. Editing sits behind an explicit **edit** toggle — the viewer stays a viewer by
  default. "Open in PowerPoint" opens the real Microsoft PowerPoint, one button even for a remote
  deck.
- **Core bet:** editing is core, not the PowerPoint extension's — extensions can't ship a viewer
  of their own — and every edit is a minimal diff: the file is the truth, an untouched zip entry
  stays byte-identical, and a save carries the hash it was based on.
- **Pending.** Whether the round-trip's conflict choices (copy, theirs, overwrite) are the right
  three hasn't been asked — capture via **capture-feature-intent** when available.

### HTML in a web view of its own, and marking HTML — why it exists
_Captured 2026-11-04 (the maintainer, in the session that built it)._

- **Problem it solves:** a large HTML report opened on a remote made the whole window
  unresponsive — "I cannot use that window"; the page "works but takes a LONG ass time to look
  at", and going back to chat was barely usable too. Separately: "be able to mark things in HTML
  like we do for PDFs". The ask was to "fix this properly once and for all", to make sure it
  works on remotes too, and to run all HTML this way rather than above a size threshold
  ("considering some people do web dev"). The browser fallback "still needs to be there".
- **How settled it is:** "Can change" — the whole implementation is provisional (pane views,
  the bridge, the pill, the area tool, the wording). Only the why above is settled.
- **Do not change (or: open to change):** nothing is frozen; the area is open to improvement.
- **Left open:** native pane views on Linux (it keeps the iframe for now). The agent browser's
  app engine (#273) builds on pane views in the macOS and Windows apps.

### Zooming an HTML page — why it exists
_Intent pending — drafted from the maintainer's request, 2026-11-05; questionnaire not yet run._

- **Problem it solves (from the request).** "Is it possible to zoom in on HTML with the normal
  controls? Does not need to add anything extra for this, just like how it would be on a webpage
  normally." Alongside it, the maintainer noted ⌘+/⌘− "not working correctly before" (the
  position-matched chords on a non-US layout) and that the dashboard may not need ⌘0 anymore.
- **Pending.** Which parts are a promise rather than "for now" — capture via
  **capture-feature-intent**.

### Code files in every common format, and a language picker — why it exists
_Captured 2026-11-04 (the maintainer, in the session that built it)._

- **Problem it solves:** code files are "not as big of a deal and not something people should
  use a lot, but sometimes you want to go into the code and understand what it does", and
  research files ("rust files, snakemake files etc.") are "quite common". The ask was to keep it
  "simple still and useful but that all of these work", with the file-name mapping made
  exhaustive.
- **How settled it is:** the why is settled; the language tables, the dialect choices and the
  picker are additions, free to change if improved.
- **Deliberately left out:** "we skip all real Linters" — "If something is out of scope it should
  be an extension". Core reads and highlights; checking code is not core.
- **Do not change (or: open to change):** nothing is frozen; the area is open to improvement.

### Pages in an answer (theme, inline, answering back) — why it exists
_Captured 2026-11-27 (the maintainer, in the session that built it; their words quoted)._

- **Problem it solves:** agents write HTML artifacts all the time, "something that lives within
  the answer, such as when you try to learn things". They "should be allowed to do that however
  they want … like when they do interactive plots with like things to teach you", and "own
  elements" meant the *theme*, not a fixed set of components. An HTML file that is part of the
  answer should show inline, while "sometimes … there are files we definitely should open! So
  needs to be a good distinction between those two". A click in such a page is an answer: "should
  this not be an automatic answer? since it is a click." The page-to-agent message is meant to be
  general, not only for quizzes.
- **How settled it is (intended vs provisional):** **provisional**, in the maintainer's word: an
  experiment, and most of it — the aim included — may change once it is used.
- **Deliberately open / where it may go:** users configure nothing ("we dont want it complicated
  for the users") — no modes, settings or prompts for pages. Chart libraries are themed through
  their own light/dark themes, never colour by colour ("if something has not a default theme, we
  cant go through all of these acrobatics"); the bundled plotting toolkit is a separate task
  (issue 396). The open button shows on hover rather than as a permanent row.
- **Do not change (or: open to change):** **open to change** — the maintainer named nothing as
  off limits; everything here may change if improved.

### A PowerPoint deck steps through its builds — why it exists
_Captured 2026-11-27 (the maintainer, in the session that planned and shipped it; PR #406)._

- **Problem it solves:** the maintainer's decks had been Manimble decks, whose animations are
  videos; presenting them from the app stayed rough ("the presenting view is still terrible") and
  "when I export Manimble to powerpoint it doesn't work at all". The ask was the same fluency for
  real PowerPoint files: "the agents REALLY understand, can inspect and see and use animations
  etc. and the layout. Would be so awesome to have something similar in powerpoint", with the
  deck staying a file a person opens and edits in PowerPoint ("easily edit in powerpoint
  ourselves and for this to then be picked up (so the builder doesn't just rebuild and overwrite
  things)"), and, for the show itself, "I just want to be able to go through the slides in a
  nice way". Stepping builds click by click in the viewer is the first visible part of that.
- **How settled it is (intended vs provisional):** **provisional.** Asked what here is a promise
  and what is just how it works for now, the maintainer answered: "All can change".
- **Decisions the maintainer made while planning** (choices, not frozen contracts): timelines
  are edited by hand in PowerPoint, and the viewer shows them read-only; the viewer is to play
  the common effects and Morph as motion with rare effects falling back to a fade, and every
  click ends on what PowerPoint would show (this page's first version only shows and hides,
  with no motion); agents write decks through the PowerPoint extension, never by regenerating
  the file; an agent's change waits while PowerPoint has the deck open.
- **Do not change (or: open to change):** **open to change.** The maintainer named nothing as
  off limits: "All can change".

