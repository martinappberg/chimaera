# web-ui/src/lib/previews — file views and the editor

Orientation for coding agents. This area owns every file surface: the extension dispatcher, the editor and its buffers, the markdown reading and live views, tables, notebooks, PDF, Office, media, boards, and the Finder. It also owns the file service client (`files.ts`) and the file-content cache. Path syntax (`basename`, `dirname`, `joinPath`, `parentName`) is `shared/paths.ts`'s, not `files.ts`'s. It does not own the files tree or git (`workspace/`), embed cards (`shared/embed/`), or the math policy (`shared/math.ts`). Parent map: repo-root [AGENTS.md](../../../../AGENTS.md). Rules: [.claude/rules/web-ui.md](../../../../.claude/rules/web-ui.md). Feature page: [files-and-previews](../../../../docs/features/files-and-previews.md). All detail, by topic: [REFERENCE.md](REFERENCE.md).

## File map

**Entry points.** `FileView.svelte` dispatches a file tab to its view by extension. It sniffs the first 256KB and sends binary content to `BinaryView`. `FinderView.svelte` (Miller columns; `FinderPreview.svelte` is its side preview) and `DiffView.svelte` (git side-by-side, `@codemirror/merge`) are separate pane surfaces.

One line per family; the full ownership per file is in the [reference](REFERENCE.md#file-map-in-full).

| Family | Files |
|---|---|
| Data and cache | `files.ts` (the `/fs/*` client; extension → view kind; no path helpers: those are `shared/paths.ts`), `fileStore.svelte.ts` (one `FileEntry` per open path, LRU), `rawBytes.ts` (whole and ranged `/raw` reads), `rangeZip.ts` (a zip read by range), `paneVisible.ts` (is this pane layer on screen) |
| View lifecycle | `viewLifecycle.svelte.ts`: the store claim, one abort signal per load, the on-disk version loop, pane visibility, reveal queues, owned object URLs |
| Editor | `CodeView.svelte`, `buffers.svelte.ts` (one `Buffer` per path), `drafts.ts`, `merge.ts`, `textCodec.ts`, `CompareView.svelte`, `SplitEditPreview.svelte`, `cm.ts`, `wrap.ts`, `languages.ts`, `pathMemory.ts`, `highlight.ts` |
| Markdown | `MarkdownView.svelte` (reading / live / source), `mdLive.ts` + `mdBlocks.ts`, the `md*.ts` helpers, `docLinks.ts`, `readingWindow.ts`, `readingPlace.ts`, and `doc/` (the shared parser, model, renderers, hover and publish) |
| Slides | `SlidesView.svelte` + `marp.ts` (Marp) and `PptxView.svelte` with its `pptx*.ts` modules: ranged loading, layout and drawing, in-place editing, builds and animation, transitions, Morph, the timeline rail, `show/` (the show and the presenter), and slide embeds ([in full](REFERENCE.md#slides)) |
| Tables | `TableView.svelte` + `tableGrid.ts` (paged, virtualized grid), `XlsxView.svelte`, `ParquetView.svelte` + `parquet.ts` + `parquetGrid.ts` + `codecs.d.ts` |
| Documents | `PdfView.svelte` + `pdfFind.ts`, `DocxView.svelte` + `blobUrls.ts`, `officeSafety.ts`, `HtmlView.svelte` (a native pane view in the macOS and Windows apps, else a sandboxed iframe; both carry the page API) + `htmlRegion.ts`, `NotebookView.svelte` + `NotebookHtml.svelte` + `notebook.ts` |
| Media and diagrams | `ImageView.svelte` + `imageRegion.ts`, `MediaView.svelte`, `MermaidView.svelte`, `BoardView.svelte` with `boards/` (`format.ts`, `canvas.ts` + `CanvasBoard.svelte`, `excalidraw.ts`, `drawio.ts` + `drawioSvg.ts` + `xml.ts`) |
| Text and other | `LogView.svelte` + `logText.ts` + `ansi.ts`, `RawTextView.svelte` (open binary as text), `BinaryView.svelte`, `Spinner.svelte` (delayed loading spinner) |

Tests: `*.test.ts` beside the modules, plus the fixtures listed in the [reference](REFERENCE.md#file-map-in-full); show timing, transitions and Morph are verified live.

## State owners

| State | Owner | Who mutates |
|---|---|---|
| Editor text, undo, dirty, conflict, save state | `buffers.svelte.ts` (`Buffer`) | The buffer's methods. Views attach and detach; they do not own the text. |
| Dirty-path set (`dirtyFiles`) | `shared/editing.ts` | Mirrored by the buffer store. |
| Last-known-on-disk content | `fileStore.svelte.ts` (`FileEntry`) | `retain` / `release` / `noteWrite` and the store's own disk-change handling. |
| `presence` (which other same-origin windows hold unsaved edits to a path) | `buffers.svelte.ts` | `Presence` methods. |
| Pending document anchors (`anchorRequests`) | `docLinks.ts` | `docLinks.ts`. |
| Deck edits (operations, undo, dirty, conflicts, save state) | `pptxEditStore.svelte.ts` (`DeckEdits`) | Its methods; `PptxView` attaches each loaded version, `PptxEditLayer` pushes operations. |

## Invariants / gotchas

- Register only preview content with `shared/visualView.ts`. Finished boxes carry `data-visual-mark`. Reuse existing PNG crops where possible. A rendered selection can supply `FileSelection.capture` for an explicit reference before the target chat opens. Capture failure leaves the quote and locator usable.

- **Never lose an edit:** a buffer outlives its view while it holds unsaved edits ([detail](REFERENCE.md#never-lose-an-edit)).
- **`EditorState`, `EditorView`, and `MergeView` are plain fields, never `$state`** (xterm too) ([detail](REFERENCE.md#editor-objects-are-plain-fields)).
- **The file is the truth:** an unchanged file is never rewritten differently; mixed line endings open read-only ([detail](REFERENCE.md#the-file-is-the-truth)).
- **A deck's slide is drawn only through `drawSlide`** (`pptxDraw.ts`), so nothing of a deck reaches the page unsanitized ([detail](REFERENCE.md#slides-are-drawn-only-through-drawslide)).
- **A deck's embedded fonts stay registered while it is shown:** every surface that draws slides takes a `holdFonts` hold ([detail](REFERENCE.md#embedded-fonts-stay-registered-while-shown)).
- **A deck's slide is laid out only through `materializeSlide`,** never the renderer's `materializeSlideNodes` ([detail](REFERENCE.md#slides-are-laid-out-only-through-materializeslide)).
- **A ranged read is pinned to one version of the file:** `RawRanges` pins every read to the first one's `ETag` and size, so a rewrite mid-read fails it with `FileChangedError` ([detail](REFERENCE.md#file-map-in-full)).
- **A deck edit is a splice, never a re-serialization;** unsaved deck edits rebase onto a disk change or are held, never dropped ([detail](REFERENCE.md#a-deck-edit-is-a-splice)).
- **A save carries a content-hash precondition** ([detail](REFERENCE.md#a-save-carries-a-content-hash-precondition)).
- **A journal failure shows** as "not journaled", never as safe ([detail](REFERENCE.md#a-journal-failure-shows)).
- **Office files and notebook HTML are untrusted** ([detail](REFERENCE.md#office-files-and-notebook-html-are-untrusted)).
- **Live and reading modes parse with one configuration** (`doc/parser.ts`) ([detail](REFERENCE.md#live-and-reading-modes-share-one-parser)).
- **Live mode is decoration-only** ([detail](REFERENCE.md#live-mode-is-decoration-only)).
- **Do not touch `location.hash`:** it is the app's bootstrap channel ([detail](REFERENCE.md#do-not-touch-locationhash)).
- **A parked view stops its recurring work** (`paneVisibility(...).shown`) ([detail](REFERENCE.md#a-parked-view-stops-its-recurring-work)).
- **A preview's loads end with the view; disk changes while parked are applied on reveal** ([detail](REFERENCE.md#loads-end-with-the-view-parked-changes-apply-on-reveal)).
- **A continuation that outlives the view checks disposal before it reads a `$derived`** ([detail](REFERENCE.md#continuations-check-disposal-before-reading-a-derived)).
- **The presence heartbeat is a deliberate visibility exemption** ([detail](REFERENCE.md#the-presence-heartbeat-is-a-visibility-exemption)).
- **Large reading documents window their DOM** (`readingWindow.ts`) ([detail](REFERENCE.md#large-reading-documents-window-their-dom)).
- **The `.pptx` thumbnail strip is a layout island;** any new always-mounted copy of a slide needs the same isolation ([detail](REFERENCE.md#the-pptx-thumbnail-strip-is-a-layout-island)).

## Checks

```sh
npm --prefix web-ui run check
npm --prefix web-ui run test -- src/lib/previews
```

A preview change needs a live check in the isolated preview with a real file of that type (**verify-app**).

## Neighbours

[layout](../layout/AGENTS.md) (`PaneViews.svelte` and `TabLayer.svelte` keep views alive) · [workspace](../workspace/AGENTS.md) (`fsEvents.ts`, `diskWatch.ts`, `git.ts`) · [shared](../shared/AGENTS.md) (`editing.ts`, `math.ts`, `embed/`, `locator.ts`) · [chat](../chat/AGENTS.md) · [plugins](../plugins/AGENTS.md).
