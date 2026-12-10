# Workspace

An infinite-canvas notes app in Rust that works directly on an **Obsidian vault**:
a file tree on the left, notes rendered as pages, `.canvas` boards in the middle with
cards, notes, images, groups, connections and boards nested inside boards, and an
outline / backlinks / inspector panel on the right.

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

## Vaults: plain files, edited in place

A vault is any folder. Open one from the vault name at the top left (*Open folder as vault…*),
or start the app with `WORKSPACE_VAULT=<folder>`. The last vault is reopened next time; the
first run creates a small `Welcome` vault in `%APPDATA%\Workspace`.

Nothing is converted or imported. The app reads and writes the same files Obsidian does:

| What | On disk |
|---|---|
| Notes | `.md` files, with `[[wikilinks]]`, `![[embeds]]`, callouts, tasks, tables, frontmatter |
| Boards | `.canvas` files ([JSON Canvas](https://jsoncanvas.org)). Unknown fields are kept, unchanged nodes are written back byte for byte, and both Obsidian's compact style and pretty-printed files keep their formatting |
| Images | pasted / dropped images go to the attachments folder from `.obsidian/app.json` (default `_attachments`), named `Pasted image YYYYMMDDHHMMSS.png` like Obsidian |
| Deleted files | moved to `.trash/` in the vault |
| App state | cameras, open folders, last file: `.workspace/state.json` (has its own `.gitignore`) |

Renaming a note or board rewrites the `[[links]]` and canvas file nodes that point to it.
In Unity projects the matching `.meta` file is moved along, and `*.meta` files are hidden from the tree.
Files changed by other programs (git, an editor, Obsidian) are picked up within ~2 s.

App settings (recent vaults, fonts) live in `%APPDATA%\Workspace\config.json`
(override the folder with `WORKSPACE_DATA`). `"text_font"` and `"code_font"` name any
installed font (default Lato and Cascadia Code; `""` for the built-in ones); restart to apply. The browser version keeps its vault in `localStorage`.

## Controls

| Action | How |
|---|---|
| Find / open a file | click it in the tree, or **Ctrl+O** |
| Note: read / edit | **Ctrl+E** or the *Edit* button; edits save ~0.7 s after you stop typing |
| Back / forward | **Alt+←/→**, mouse back/forward buttons, or the toolbar arrows |
| Follow a link | click it; a link to a missing note creates the note |
| Pan | drag empty space (any mouse button) |
| Zoom | mouse wheel / pinch, around the pointer |
| Select, move | click, drag; dragging a group carries everything inside it |
| Resize | drag the white handles; images keep their aspect (hold **Shift** to free it) |
| Align / snap | moving or resizing snaps to other items' edges and centres, with violet guide lines; toolbar *Snap* turns that off, turns on grid snapping and sets the grid size (default 20). Hold **Ctrl** while dragging to place freely |
| Connect | select an item, drag one of its four dots onto another item (or onto empty space for a new card) |
| New card / text / group | double-click empty space or **N** / **T** / **G**, the toolbar, or right-click |
| Put a file on a board | drag it from the tree onto the board |
| Bookmark | right-click a file or folder in the tree → *Bookmark*; bookmarks list at the top of the tree. Shared with Obsidian (`.obsidian/bookmarks.json`) |
| Image | toolbar *Image*; drag image files onto the board; **Ctrl+V** a screenshot, a copied image, or image files copied in Explorer. In a note being edited, pasting inserts `![[image]]` |
| Edit card text | double-click (or **Enter**); **Esc** to finish |
| Open a note / enter a nested board | double-click it (or **Enter**) |
| Leave a nested board | **Esc** with nothing selected, or the breadcrumb |
| Remove from board | **Delete** / **Backspace** (files stay in the vault) |
| Fit everything in view | **F** |

## Layout

```
crates/
  board_core/   platform-free model: vault index, links, JSON Canvas, chunked boards (unit-tested)
  app/          eframe/egui app: canvas, renderer, markdown, panels, storage backends, web entry point
```

`board_core` has no GPU, window or browser code, so it compiles unchanged everywhere and
is tested with `cargo test -p board_core`. Set `WORKSPACE_TEST_VAULT=<folder>` to also check
that every `.canvas` in a real vault survives a load/save round trip byte for byte.

## How big boards stay fast: chunks

On disk a board is one `.canvas` file. In memory it is cut into a grid of 2048×2048
world-unit **chunks** (`crates/board_core/src/chunk.rs`, `board.rs`).

* A widget lives in the chunk containing its **centre**. Each chunk also records the bounds of
  what it holds (a "loose grid"), so view and hit queries stay exact.
* Per frame, the view rectangle picks the chunks it touches; only their widgets are drawn.
* **Level of detail:** when a chunk is smaller than ~160 px on screen it is drawn from a summary
  of up to 24 coloured rects. Text below ~5 px is drawn as grey bars.
* World coordinates are `f64`, converted relative to the camera, so nothing jitters far from the origin.
* Boards load when first shown and unload when idle; edited boards are saved every ~1.5 s and on exit.

## Nested boards

A board is shown inside another as a file node pointing at a `.canvas` file (Obsidian shows
the same node as an embedded canvas). It draws the child board's content fitted into it, which
draws its own nested boards, until a level is under ~48 px on screen (hard cap 16 levels, which
also stops a board that contains itself).

## Known gaps / next steps

* **Browser storage** is `localStorage` (~5 MB). Next step: IndexedDB / OPFS, or the
  File System Access API to open a real folder.
* **No undo/redo** yet, and single selection only (no box-select).
* Markdown is rendered by the app itself: no HTML, math rendering, Dataview or other plugins.
  `.base` files are listed but not shown.
* Rendering uses egui's tessellated shapes. For far more on screen at once, the next step is
  a custom instanced wgpu pass (`egui::PaintCallback`).
* Debug builds on machines with the Vulkan SDK installed print a few validation messages
  at startup. They come from wgpu's validation layer and are harmless.
