# Workspace

An infinite-canvas workspace in Rust: projects on the left as a tree (Obsidian-style),
a blackboard in the middle with draggable, resizable widgets (text, sticky notes, images,
and boards that contain other boards), and an inspector on the right.

One codebase runs as a **native desktop app** and in the **browser** (WebAssembly).
Rendering goes through **wgpu**: DirectX 12 / Vulkan / Metal on desktop, WebGPU (WebGL2 fallback) on the web.

## Run it

Desktop:

```powershell
cargo run -p workspace            # dev build
cargo run -p workspace --release  # optimised
```

Browser (needs `trunk`: `cargo install trunk --locked`):

```powershell
trunk serve          # http://127.0.0.1:8080
trunk build --release   # static files in dist/, host anywhere
```

Desktop data lives in `%APPDATA%\Workspace` (override with the `WORKSPACE_DATA` env var).
The browser version saves to `localStorage`.

## Controls

| Action | How |
|---|---|
| Pan | drag empty space (any mouse button) |
| Zoom | mouse wheel / pinch, around the pointer |
| Select, move | click, drag |
| Resize | drag the white handles; images keep their aspect on corners (hold **Shift** to free it) |
| New note | double-click empty space, or **N** |
| New text / board | **T** / **B**, the toolbar, or right-click |
| Image | toolbar **+ Image**; drag image files onto the board (they land under the cursor); or **Ctrl+V** a screenshot, a copied image, or image files copied in Explorer (desktop) |
| Paste text | **Ctrl+V** with no text field focused makes a note at the cursor (a pasted path to an image file imports the image) |
| Edit text | double-click a note/text (or **Enter**); **Esc** to finish |
| Enter a nested board | double-click it (or **Enter**), or click it in the sidebar tree |
| Go up a level | **Esc** with nothing selected, or the breadcrumb |
| Delete | **Delete** / **Backspace** |
| Fit everything in view | **F** |

The inspector's *Load test* adds 1k–100k generated notes, which shows the sharding in action.

## Layout

```
crates/
  board_core/   platform-free model: projects, boards, widgets, chunked storage (unit-tested)
  app/          eframe/egui app: canvas, renderer, panels, storage backends, web entry point
```

`board_core` has no GPU, window or browser code, so it compiles unchanged everywhere and
is tested with `cargo test -p board_core`.

## How the big board stays fast: chunks

Each board is cut into a grid of 2048×2048 world-unit **chunks**
(`crates/board_core/src/chunk.rs`, `board.rs`).

* A widget lives in exactly one chunk: the one containing its **centre**. Widgets can stick out
  of their cell, so each chunk also records the **bounds of what it holds** (a "loose grid").
  Queries test those bounds, so they stay exact without copying a widget into several cells.
* Every board has a small **index** (`index.json`) listing its chunks with bounds, widget
  count and up to 24 **preview rects**. Opening a board reads only the index.
* Per frame, the view rectangle picks the chunks it touches. Only those get loaded
  (one file each); idle chunks are saved if edited, then evicted.
* **Level of detail:** when a chunk is smaller than ~160 px on screen, the renderer
  draws its preview rects from the index **without loading the chunk**. Zoomed all the way out
  over 100k widgets, nothing is loaded at all. Text below ~5 px is drawn as grey bars.
* World coordinates are `f64` and converted to screen space relative to the camera, so things
  don't jitter even millions of units from the origin.
* Saves are incremental: only edited chunks get rewritten (every ~1.5 s, and on exit).

On disk (desktop) the keys are plain files:

```
index.json                              projects list
p/<project>/manifest.json               board tree of the project
p/<project>/b/<board>/index.json        chunk directory for one board
p/<project>/b/<board>/c/<x>_<y>.json    one chunk's widgets
p/<project>/a/<asset>                   image bytes
```

## Nesting: who knows about which layer

You asked whether each layer should only know about the next one, and whether something
still needs to know about all of them. The design is both, split across two places
(`crates/board_core/src/project.rs`):

* **A board only knows its direct children.** A child appears on it as a `Board` widget,
  which just holds the child's id. A board's chunks never contain grandchildren. Every
  board also stores a link back to its parent (`BoardLink { board, widget }`).
* **The project manifest knows the whole tree, as metadata only**: names and parent/child
  links, never widgets. It stays small (one short entry per board), so the sidebar tree,
  breadcrumbs, "is A above B" checks and cascading deletes are all done there without
  loading any board's contents.
* **Each nested board is a full board**: its own infinite plane, its own chunk grid, its own
  camera. Going a level deeper costs nothing extra.
* **Drawing nested boards is limited by screen size, not depth.** A board widget shows its
  child's content fitted into it, which shows its own children, and so on, until a level
  is under ~48 px on screen (hard cap 16). Usually that view is far enough out that the child
  is drawn from its index previews, so previews hardly load any chunks.
* **Cycles can't happen today**: "+ Board" always creates a new child. If you later add
  "embed an existing board" or "move a board into another", check
  `Project::is_ancestor_or_self` first. It walks the manifest, so it costs O(depth).
* Deleting a board widget deletes that whole sub-tree (manifest entries and stored data).

## Known gaps / next steps

* **Browser storage** is `localStorage` (~5 MB): fine for trying it out, too small for images
  or big boards. Next step: IndexedDB or OPFS behind the same `Storage` trait.
* **No undo/redo** yet, and only single selection (no box-select or multi-move).
* **Orphaned images**: deleting an image widget leaves its asset file. A small GC pass can
  sweep assets no widget references.
* Rendering uses egui's tessellated shapes. That handles the thousands of widgets the chunk and
  LOD system lets through. If you need much more on screen at once, the next step is a custom
  instanced wgpu pass (`egui::PaintCallback`) for note/image quads.
* Markdown in notes, links/arrows between widgets, and search are natural next features.
* Debug builds on machines with the Vulkan SDK installed print a few validation messages
  at startup. They come from wgpu's validation layer and are harmless.
