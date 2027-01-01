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
installed font (default Lato and Cascadia Code; `""` for the built-in ones); restart to apply.
**Aa** at the top of the sidebar adjusts how text looks while you look at it: size, line and
letter spacing, brightness, soft or sharp letters, and the font. Ctrl +, − and 0 size the whole app. The browser version keeps its vault in `localStorage`.

## Controls

| Action | How |
|---|---|
| Find / open a file | click it in the tree, or **Ctrl+O** |
| Write in a note | click any paragraph, list or table and type; click below the text to add to the end. **Esc** stops writing. Saves ~0.7 s after you stop typing. **Ctrl+Z** / **Ctrl+Y** undo and redo |
| Move, copy, delete a block | drag the dots on its left; right-click it for the rest (*Add sticky note below*, *Make a task of this*, *Add to canvas ▸*) |
| See a note's source | **Ctrl+E** or *Source* |
| Put something on a canvas | *To canvas* on a note, or *Add to canvas ▸* when you right-click a block, an image or a file |
| Find a file on disk | right-click it → *Show in Explorer* / *Copy path*; the same buttons are in the side panel |
| Tasks | **Ctrl+T** or the *Tasks* tab, and again to go back. See below |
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
| Find a file by name | *Find a file* at the top of the sidebar; **Enter** opens the first one, **Esc** clears it |
| Fold the sidebar | click a folder, or a heading (*Pinned*, *Files*, *Kept by the app*). The app's own folders (`_attachments`, `_claude`, `_tasks`) are under *Kept by the app* |
| Pin | right-click a file or folder in the sidebar → *Pin*; pinned ones are at the top. Shared with Obsidian, which calls them bookmarks (`.obsidian/bookmarks.json`) |
| Image | toolbar *Image*; drag image files onto the board; **Ctrl+V** a screenshot, a copied image, or image files copied in Explorer. In a note, pasting or dropping puts the image where the pointer is |
| YouTube video | paste its link onto the board, or on a line of its own in a note: it shows the picture and title, and the button plays it right there (on Windows; elsewhere in the browser). Move it by the bar on top. Going to another page stops it. Titles and pictures come from YouTube the first time and are then kept in the app's data folder. A card with more than the link in it stays text |
| Copy | select an item and **Ctrl+C** (or right-click → *Copy image* / *Copy text*): an image goes on the system clipboard at full size, to paste into other apps, the browser, or another board (pasting it back here reuses the same file instead of saving a copy); a card or text label copies its text, a link its URL |
| Move / reorder files | drag a file or folder in the tree onto a folder to move it there (links and boards follow), or between rows to change the order. Hovering a closed folder while dragging opens it. The order is kept in `.workspace/state.json`; right-click a folder → *Sort by name* to go back to alphabetical |
| Edit card text | double-click (or **Enter**); **Esc** to finish |
| Open a note / enter a nested board | double-click it (or **Enter**) |
| Leave a nested board | **Esc** with nothing selected, or the breadcrumb |
| Remove from board | **Delete** / **Backspace** (files stay in the vault) |
| Fit everything in view | **F** |
| Make a task | right-click a block, a board item, a file or a note → *Make a task…*, the *Task* button, or *Add a task…* in the Tasks tab |

## Tasks

The *Tasks* tab is a small kanban: To do, Doing, Review, Done. Drag cards between columns, click one to open it. Each task is a note in `_tasks/` (its column is the `stage` property), so it's also readable in Obsidian and git. A task made from a note, block or board item links back to it.

A task's page is written like any note: title, description, checklists, images.

- **Cards** show how the description starts, the priority, ticked boxes, parts done, images, the GitHub issue, how old the task is, and what Claude is doing on it.
- **Priority** is 1 (most important) to 3. Click the small square on a card, or the numbers on the task's page. Setting it puts the card below only the more important ones; you can still drag it anywhere.
- **Parts.** Drag a card onto the middle of another to put it under that one; dropping it between cards only moves it. Or add parts under *Parts* on the task's page. Drag it away, or right-click → *Take out of its parent*, to have it on its own again.

### Before & after

Below the description, *+ Comparison* gives two sides for images or text: paste or drop an image on either side, or click to write. Two images can be seen side by side or under a slider. *+ Table* is for numbers: with a *Before* and an *After* column, the change is worked out and coloured. They're kept in `_tasks/results/<task>/results.md`. Claude is asked to fill this in when there is something to show.

### GitHub issues

Needs the [GitHub CLI](https://cli.github.com), signed in with `gh auth login`, and a project with a GitHub `origin`. Nothing is sent or fetched until you press *Connect GitHub issues* in the Tasks tab.

- Open issues come in as tasks. Title, description, and done or not (closed or open) are kept the same on both sides. It syncs when you look at the tasks (every 2 minutes), a few seconds after you edit one, and with *Sync*.
- Your own tasks stay local until you press *Create GitHub issue* on one, or tick *Create an issue for every new task* in the repo's menu. Images, before & after, and Claude's log are never sent.
- If a task changed on both sides, nothing is overwritten: the task shows both, and you pick *Use mine* or *Use GitHub's*.
- Deleting a task leaves its issue alone.

### Running Claude on a task

Write the task, then press *Run with Claude* in the side panel. It runs [Claude Code](https://docs.claude.com/en/docs/claude-code) in your project. The task moves to *Doing*, and to *Review* when Claude is finished.

- **A conversation.** The side panel is a chat: what Claude says as it says it, with its steps folded into a line in between. Click the line to see them, and a step for its output or diff. Images it looks at are shown (click for a large view), and what it's doing right now is above the box. Write to it at any time; while it works, it sees your message at its next step. **Enter** sends, **Shift+Enter** is a new line, and you can paste images: each is attached above the text, and its name goes in where you're writing (`[Pasted image 1]`), to say something about it. Click one to see it large. What you haven't sent yet is kept when the app closes. *Stop* stops what it's doing, and you can carry on from there.
- **Splitting off tasks.** Claude can add tasks itself, and have another Claude start on one, when part of the work stands on its own. They show up in the Tasks tab, linked to the task they came from. A split-off task works in the same folder after the first one is done, or right away in its own copy. To keep this in hand, one conversation starts at most 6 tasks, and it goes at most two levels deep.

- **Context.** Claude gets the title, the description, and the notes, images and board items it links to. It also knows the vault, and it works in the git project that holds the vault (or the vault itself if there's none).
- **References.** Right-click a board item (card, note, image, group) → *Copy reference*, then paste it into a task or a reply. It's a markdown link such as `[Recall Arrows](<Design/Archer Map.canvas#node-id>)`, and Claude gets that item in full: a group with everything in it, an image as a file it can look at. Right-clicking empty space gives a reference to everything on screen. *Add to task ▸* puts the reference straight into a task. Clicking it opens the board at that item.
- **How much it does by itself.** Choose before it starts, or at any time under the box. *Auto* gets on with it, while Claude Code checks each action and holds back what looks risky. *Plan first* changes nothing until you approve its plan. *Edit files* asks before running commands. *Ask first* asks about everything. Your choice is kept for the next task.
- **Never ask about.** Tick what it may always use: all commands, Unity (the `unity` command), the web, and each MCP server you've added to Claude Code, such as Blender. Greyed out ones can't be reached right now; Blender has to be open with its add-on connected. *All commands* really is all of them, so only tick it for work you trust Claude with.
- **When it asks**, allow that one thing, everything of its kind for this conversation, or everything that's waiting at once.
- **Notifications.** When a task needs you, is done or went wrong, it says so at the bottom of the app; *Answer* takes you there. If you're in another program, Windows shows it too, and clicking that brings the app up.
- **The row under the box**: `+` mentions a note or image, `/` lists the commands (Claude Code's own, your skills, and `/usage`, `/context`, `/model`, `/effort`, `/permissions`, `/agents`), then how full the context is (click for what's in it and your limits), Claude's helpers, and the model and effort. *cache 42m* at the top is how long a reply stays cheap.
- **Closing the app** doesn't stop Claude: it works on, and the conversation is there when you open the app again. If it has a question, it waits for you. Only *Stop* stops it. (Shutting down the computer does too.) A conversation in which nothing happens lets go of Claude after 5 minutes (10 with the app closed); replying picks it up again.
- **Several at once.** Every task writes what it's doing and which files it has changed to `.workspace/claude/tasks.md`. Each task is told to read it before editing and when a build fails, and to stay out of files another task is changing. They run side by side, and a reply never waits for another task. To have a new task start after the ones that are busy, tick *Wait for … to finish first* under *Details* before running it; *Start now* in its chat ends the wait.
- **Its own copy.** *Work in → Its own copy* runs the task in a git worktree next to the project (`<project>.claude/<name>`), on a branch `claude/<name>`. It starts from your current files, uncommitted changes included. When it's done, *Apply to project* brings its changes into the project and removes the copy; *Discard copy* throws them away. If the same files changed in the project meanwhile, *Apply to project* refuses and changes nothing.
- **Log.** Each task is a note in `_claude/` with its prompt, steps, replies and changed files. The task links to it with *Details → Open log*. Diffs and command output are only kept while the conversation is going on. Claude cards already on your boards keep working; *Make a task from it* turns an unstarted one into a task.

Needs the Claude Code CLI: `npm install -g @anthropic-ai/claude-code`, then run `claude` once to sign in. The app looks for `claude` on PATH, in the usual install folders, and in the Claude Code extension for VS Code; set `WORKSPACE_CLAUDE` to point it elsewhere.

**Updating.** Build a new version while the app is open (`cargo build -p workspace --release`) and *Update the app* appears at the top. It closes the window and opens the new version where you were; Claude works on meanwhile.

`cargo test -p workspace claude_tasks_side_by_side -- --ignored` runs three tasks (two in the project, one in its own copy) against a stand-in Claude in `crates/app/test-data` (needs git and Python).
`cargo test -p workspace claude_chats -- --ignored` does the chat and a split-off task in the app itself, with the same stand-in, and `the_real_claude` with your own Claude (a few cents).
`cargo test -p workspace issues_sync_both_ways -- --ignored` does the same for the GitHub sync, against a stand-in `gh`.
`cargo test -p workspace draw_the_screens -- --ignored` draws the main screens to PNG files without opening a window.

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
* **No undo/redo** on boards yet (notes have it), and single selection only (no box-select).
* Markdown is rendered by the app itself: no HTML, math rendering, Dataview or other plugins.
  `.base` files are listed but not shown.
* Rendering uses egui's tessellated shapes. For far more on screen at once, the next step is
  a custom instanced wgpu pass (`egui::PaintCallback`).
* Debug builds on machines with the Vulkan SDK installed print a few validation messages
  at startup. They come from wgpu's validation layer and are harmless.
