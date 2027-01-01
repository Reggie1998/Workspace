//! Note pages: a markdown file shown rendered, where clicking a block writes in it, or
//! as plain source, plus a cache of note text for the note cards drawn on boards.

use std::collections::HashMap;
use std::ops::Range;

use board_core::{FileKind, Storage};
use eframe::egui::{self, Color32, RichText};
use web_time::{Duration, Instant};

use crate::app::{Action, CanvasItem, TaskSeed, WorkspaceApp};
use crate::editor::{self, BlockEdit, CursorAt, Spanned};
use crate::markdown::{self, Block, MdClick, MdCtx};

/// Edits are written this long after the last keystroke.
pub const NOTE_SAVE_DELAY: Duration = Duration::from_millis(700);
/// Readable line length, like Obsidian's.
/// A page's width, in text sizes: longer lines are hard to follow back to the next.
const PAGE_WIDTH: f32 = 44.0;

/// A note's text as shown on boards, with a content key computed once when read
/// (so drawing never has to hash or copy the text).
pub struct NoteText {
    pub text: String,
    pub key: u64,
    mtime: Option<u64>,
}

impl NoteText {
    /// Text shown in place of a note (a Claude task's live card).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn from_text(text: String) -> Self {
        Self::new(text, None)
    }

    fn new(text: String, mtime: Option<u64>) -> Self {
        Self { key: crate::text_cache::key(("note", &text)), text, mtime }
    }
}

/// Text of notes shown on boards, read on demand.
#[derive(Default)]
pub struct NoteCache {
    /// `None`: the file doesn't exist.
    map: HashMap<String, Option<NoteText>>,
}

impl NoteCache {
    pub fn ensure(&mut self, path: &str, storage: &dyn Storage) {
        if !self.map.contains_key(path) {
            let entry = storage
                .read(path)
                .map(|b| NoteText::new(String::from_utf8_lossy(&b).into_owned(), storage.modified(path)));
            self.map.insert(path.to_owned(), entry);
        }
    }

    pub fn get(&self, path: &str) -> Option<&NoteText> {
        self.map.get(path)?.as_ref()
    }

    pub fn is_missing(&self, path: &str) -> bool {
        matches!(self.map.get(path), Some(None))
    }

    pub fn set(&mut self, path: &str, text: &str, mtime: Option<u64>) {
        self.map.insert(path.to_owned(), Some(NoteText::new(text.to_owned(), mtime)));
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Drop entries whose file changed on disk (re-read on next use).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn refresh(&mut self, storage: &dyn Storage) {
        self.map.retain(|path, e| match e {
            Some(n) => storage.modified(path) == n.mtime,
            None => !storage.exists(path),
        });
    }

    /// Forget one file (it changed or went away); it's re-read on next use.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn forget(&mut self, path: &str) {
        self.map.remove(path);
    }
}

pub struct NotePage {
    pub path: String,
    pub text: String,
    /// Showing the whole file as plain text.
    pub source: bool,
    /// The block being written in, when the page is shown rendered.
    pub edit: Option<BlockEdit>,
    pub dirty: bool,
    pub last_edit: Instant,
    pub disk_mtime: Option<u64>,
    /// Heading to scroll to on the next frame.
    pub scroll_to: Option<String>,
    pub focus_editor: bool,
    pub backlinks: Vec<(String, usize)>,
    /// Where blocks were last drawn and where they end, for things pasted or dropped
    /// on them while nothing is being written.
    spots: Vec<(egui::Rect, usize)>,
    /// A task's title while it's being typed.
    pub title_draft: Option<String>,
    /// Stays the same when the file is renamed. How far down the page is goes by it.
    pub uid: u64,
    /// What the open right-click menu is about.
    menu: Option<MenuAt>,
    undo: Vec<String>,
    redo: Vec<String>,
    edits: u64,
    spanned: Spanned,
    parsed: Option<u64>,
}

#[derive(Clone, Debug)]
struct MenuAt {
    block: Range<usize>,
    /// The list item under the pointer.
    item: Option<Range<usize>>,
    image: Option<String>,
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

pub const EDITOR_ID: &str = "note-editor";
const MAX_UNDO: usize = 100;
static NEXT_PAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl NotePage {
    pub fn new(path: String, text: String, mtime: Option<u64>) -> Self {
        Self {
            path,
            text,
            source: false,
            edit: None,
            dirty: false,
            last_edit: Instant::now(),
            disk_mtime: mtime,
            scroll_to: None,
            focus_editor: false,
            backlinks: Vec::new(),
            spots: Vec::new(),
            title_draft: None,
            uid: NEXT_PAGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            menu: None,
            undo: Vec::new(),
            redo: Vec::new(),
            edits: 0,
            spanned: Spanned::default(),
            parsed: None,
        }
    }

    /// Parsed blocks and where they are, re-parsed only when the text changed.
    pub fn blocks(&mut self) -> Spanned {
        let h = hash(&self.text);
        if self.parsed != Some(h) {
            self.spanned = std::sync::Arc::new(markdown::parse_spanned(&self.text));
            self.parsed = Some(h);
        }
        self.spanned.clone()
    }

    pub fn edited(&mut self) {
        self.dirty = true;
        self.last_edit = Instant::now();
    }

    /// The file changed on disk: show what it says now.
    pub fn reload(&mut self, text: String) {
        // (A block just added and still empty isn't on disk, and is no reason to stop.)
        if text != self.text && self.edit.as_ref().is_none_or(|e| e.finish() != text) {
            self.edit = None;
            self.text = text;
        }
    }

    fn checkpoint(&mut self) {
        if self.undo.last() != Some(&self.text) {
            self.undo.push(self.text.clone());
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
    }

    fn change(&mut self, text: String) {
        if text != self.text {
            self.checkpoint();
            self.text = text;
            self.edited();
        }
    }

    /// Ctrl+Z outside the editor: step back over moved, deleted and written blocks.
    pub fn step_back(&mut self, forward: bool) -> bool {
        self.settle(0);
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        while let Some(text) = from.pop() {
            if text != self.text {
                to.push(std::mem::replace(&mut self.text, text));
                self.edited();
                return true;
            }
        }
        false
    }

    /// Stop writing in the block. `offset` is a place in the text as it was shown;
    /// returns where that is now (a block left empty is removed).
    pub fn settle(&mut self, offset: usize) -> usize {
        let Some(e) = self.edit.take() else { return offset };
        let (start, before) = (e.start(), self.text.len());
        let text = e.finish();
        if text != self.text {
            self.text = text;
            self.edited();
        }
        if offset > start { (offset + self.text.len()).saturating_sub(before) } else { offset.min(self.text.len()) }
    }

    /// Write in the block at `range`.
    pub fn begin_edit(&mut self, range: Range<usize>, cursor: CursorAt) {
        let start = self.settle(range.start);
        let range = start..(start + range.len()).min(self.text.len());
        self.checkpoint();
        self.edits += 1;
        self.edit = BlockEdit::open(&self.text, range, cursor, self.edits);
    }

    /// Write a new block at byte `at`, starting with `text`.
    pub fn begin_insert(&mut self, at: usize, text: &str) {
        let at = self.settle(at);
        self.checkpoint();
        self.edits += 1;
        self.edit = BlockEdit::insert(&self.text, at, text, self.edits);
        self.sync_edit(!text.is_empty());
    }

    /// Take over what was written in the block.
    fn sync_edit(&mut self, changed: bool) {
        if let Some(e) = &self.edit {
            self.text = e.compose();
            if changed {
                self.edited();
            }
        }
    }

    /// Change the part of the text above the blocks: properties and title.
    pub fn edit_head(&mut self, f: impl FnOnce(&str) -> String) {
        match self.edit.as_mut() {
            Some(e) => {
                e.edit_before(f);
                self.sync_edit(true);
            }
            None => {
                self.text = f(&self.text);
                self.edited();
            }
        }
    }

    /// Insert text where it's being written, else as a block of its own after the one at
    /// `pos` on screen (or at the end), e.g. an `![[image]]` embed.
    pub fn insert_at_cursor(&mut self, ctx: &egui::Context, snippet: &str, pos: Option<egui::Pos2>) {
        let (id, text) = match &mut self.edit {
            Some(e) => (e.id, &mut e.text),
            None if self.source => (egui::Id::unique(EDITOR_ID), &mut self.text),
            None => {
                let spot = pos.and_then(|p| self.spots.iter().find(|(r, _)| r.expand2(egui::vec2(40.0, 3.0)).contains(p)));
                let at = spot.map_or(self.text.len(), |s| s.1).min(self.text.len());
                if let Some(e) = BlockEdit::insert(&self.text, at, snippet, 0) {
                    let before = self.text.len();
                    self.change(e.finish());
                    // The next of several dropped together goes after this one.
                    for s in self.spots.iter_mut().filter(|s| s.1 >= at) {
                        s.1 = (s.1 + self.text.len()).saturating_sub(before);
                    }
                }
                return;
            }
        };
        let state = egui::TextEdit::load_state(ctx, id);
        let char_idx =
            state.as_ref().and_then(|s| s.cursor.char_range()).map(|r| r.primary.index.0).unwrap_or_else(|| text.chars().count());
        let byte = text.char_indices().nth(char_idx).map_or(text.len(), |(b, _)| b);
        text.insert_str(byte, snippet);
        if let Some(mut s) = state {
            let c = egui::text::CCursor::new(char_idx + snippet.chars().count());
            s.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
            s.store(ctx, id);
        }
        self.sync_edit(true);
        self.edited();
    }

    /// Flip `- [ ]` / `- [x]` at a byte offset of the `[`.
    pub fn toggle_task(&mut self, offset: usize) {
        let offset = self.settle(offset);
        let Some(rest) = self.text.get(offset..offset + 3) else { return };
        let new = match rest {
            "[ ]" => "[x]",
            "[x]" | "[X]" => "[ ]",
            _ => return,
        };
        let mut text = self.text.clone();
        text.replace_range(offset..offset + 3, new);
        self.change(text);
    }
}

/// A block being dragged by its handle to another place in the note.
#[derive(Clone, Debug)]
struct BlockDrag(Range<usize>);

/// A block as drawn this frame.
struct Hit {
    rect: egui::Rect,
    range: Range<usize>,
    /// The click went to something in it (a link, a checkbox, an image).
    taken: bool,
    items: Vec<(egui::Rect, Range<usize>)>,
    image: Option<String>,
    /// Clicking it doesn't write in it (the properties).
    fixed: bool,
}

/// How the block being written in was left with the keyboard.
enum Leave {
    Up,
    Down,
    /// Backspace at its start: join it to the block above.
    Merge,
    Done,
}

/// What a page's right-click menu asked for.
enum MenuCmd {
    Edit(Range<usize>),
    NoteBelow(usize),
    TextBelow(usize),
    Delete(Range<usize>),
    Do(Action),
}

fn shifted(r: &Range<usize>, by: usize) -> Range<usize> {
    r.start + by..r.end + by
}

/// "Add to canvas ▸": every board of the vault, or a new one.
pub fn canvas_menu(ui: &mut egui::Ui, label: &str, boards: &[String], item: impl Fn() -> CanvasItem) -> Option<Action> {
    let mut out = None;
    ui.menu_button(label, |ui| {
        if ui.button("New canvas").clicked() {
            out = Some(Action::ToCanvas { item: item(), board: None });
            ui.close();
        }
        if !boards.is_empty() {
            ui.separator();
        }
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for b in boards {
                if ui.button(board_core::storage::stem(b)).on_hover_text(b).clicked() {
                    out = Some(Action::ToCanvas { item: item(), board: Some(b.clone()) });
                    ui.close();
                }
            }
        });
    });
    out
}

impl WorkspaceApp {
    /// The vault's boards, for "Add to canvas": those opened last first.
    pub fn boards(&self) -> Vec<String> {
        let mut all: Vec<String> =
            self.recent_boards.iter().filter(|b| self.vault.kind(b) == Some(FileKind::Canvas)).cloned().collect();
        let rest = self.vault.files().filter(|(p, k)| *k == FileKind::Canvas && !self.recent_boards.iter().any(|r| r == p));
        all.extend(rest.map(|(p, _)| p.to_owned()));
        all
    }

    /// Draw markdown that belongs to the file `from` (links resolve from there).
    /// `videos`: links to videos are shown as videos.
    pub fn with_md<R>(&mut self, from: &str, videos: bool, f: impl FnOnce(&mut MdCtx<'_>) -> R) -> (R, Vec<MdClick>) {
        let vault = &self.vault;
        let storage = &*self.storage;
        let resolve = |t: &str| vault.resolve(t, from);
        let load_text = |p: &str| vault.read_text(p, storage);
        let mut clicks = Vec::new();
        let mut md = MdCtx {
            resolve: &resolve,
            load_text: &load_text,
            textures: &mut self.textures,
            videos: videos.then_some(&mut self.videos),
            storage,
            frame: self.frame,
            clicks: &mut clicks,
            scroll_to: None,
            depth: 0,
            tasks_clickable: false,
            selected_image: self.picked_image.clone(),
            items: Vec::new(),
            images: Vec::new(),
        };
        let r = f(&mut md);
        (r, clicks)
    }

    /// Follow clicks on rendered markdown. Returns a checkbox to flip, if one was clicked.
    pub fn md_clicks(&mut self, ctx: &egui::Context, from: &str, clicks: Vec<MdClick>) -> Option<usize> {
        let mut toggle = None;
        for c in clicks {
            match c {
                MdClick::Wiki { target } => self.actions.push(Action::FollowLink { target, from: from.to_owned() }),
                MdClick::Video { key, video } => self.videos.play(ctx, key, video, self.view.path().unwrap_or_default().to_owned()),
                MdClick::StopVideo => self.videos.stop(),
                MdClick::Url(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
                MdClick::ToggleTask(offset) => toggle = Some(offset),
                MdClick::Image { path, open } => {
                    if open {
                        // Over the page, which stays where it is.
                        #[cfg(not(target_arch = "wasm32"))]
                        {
                            let title = board_core::storage::stem(&path).to_owned();
                            let source = crate::previews::Source::Vault(path);
                            self.preview = Some(crate::previews::Preview { title, source, big: false, back_to: None });
                        }
                        #[cfg(target_arch = "wasm32")]
                        self.actions.push(Action::Open(path));
                    } else {
                        self.picked_image = Some(path);
                    }
                }
            }
        }
        toggle
    }

    /// The middle area when a note is open.
    pub fn note_view(&mut self, ui: &mut egui::Ui) {
        self.canvas_rect = ui.max_rect();
        let Some(mut note) = self.note.take() else { return };
        egui::Frame::new().fill(crate::theme::PAGE).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            page(ui, note.uid, |ui| {
                self.note_header(ui, &mut note);
                ui.add_space(10.0);
                self.note_body(ui, &mut note, false, "Click here and start writing. Paste or drop images anywhere.");
            });
        });
        self.note = Some(note);
    }

    fn note_header(&mut self, ui: &mut egui::Ui, note: &mut NotePage) {
        let title = board_core::storage::stem(&note.path).to_owned();
        let boards = self.boards();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.selectable_label(note.source, "Source").on_hover_text("The whole file as plain text (Ctrl+E)").clicked() {
                    self.actions.push(Action::ToggleSource);
                }
                let path = note.path.clone();
                if let Some(a) = canvas_menu(ui, "To canvas", &boards, || CanvasItem::File(path.clone())) {
                    self.actions.push(a);
                }
                if ui.button("Task").on_hover_text("Make a task about this note").clicked() {
                    self.actions.push(Action::MakeTask(TaskSeed::about_file(&note.path)));
                }
                ui.menu_button("Add", |ui| {
                    let end = note.text.len();
                    for (label, text) in [
                        ("Text", ""),
                        ("Sticky note", "> [!note] \n> "),
                        ("Checklist", "- [ ] "),
                        ("Table", "|   |   |\n|---|---|\n|   |   |"),
                    ] {
                        if ui.button(label).clicked() {
                            note.source = false;
                            note.begin_insert(end, text);
                            ui.close();
                        }
                    }
                    if ui.button("Image…").clicked() {
                        self.actions.push(Action::PickImage(None));
                        ui.close();
                    }
                });
                if note.dirty {
                    ui.label(RichText::new("unsaved").small().weak());
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let r = ui.add(
                        egui::Label::new(RichText::new(&title).size(30.0).family(crate::theme::bold())).truncate().selectable(false).sense(egui::Sense::click()),
                    );
                    let r = r.on_hover_text("Double-click to rename");
                    if r.double_clicked() {
                        self.actions.push(Action::Dialog(crate::app::Dialog::Rename { path: note.path.clone(), name: title.clone() }));
                    }
                    r.context_menu(|ui| crate::panels::item_menu(ui, &note.path, &mut self.actions));
                });
            });
        });
    }

    /// The note's blocks, to read and write in. `task`: it's a task's description, so
    /// its properties and title are shown elsewhere.
    pub fn note_body(&mut self, ui: &mut egui::Ui, note: &mut NotePage, task: bool, hint: &str) {
        if note.source {
            let id = egui::Id::unique(EDITOR_ID);
            if std::mem::take(&mut note.focus_editor) {
                ui.memory_mut(|m| m.request_focus(id));
            }
            let r = ui.add(
                egui::TextEdit::multiline(&mut note.text)
                    .id(id)
                    .font(egui::FontId::monospace(crate::reading::body() * 0.9))
                    .desired_width(f32::INFINITY)
                    .desired_rows(30)
                    .lock_focus(true)
                    .frame(egui::Frame::NONE),
            );
            if r.changed() {
                after_enter(ui, id, &mut note.text);
                note.edited();
            }
            ui.add_space(200.0);
            return;
        }

        let ctx = ui.ctx().clone();
        let from = note.path.clone();
        let boards = self.boards();
        let scroll_to = note.scroll_to.take();
        let mut edit = note.edit.take();
        let mut hits: Vec<Hit> = Vec::new();
        let mut cmd: Option<MenuCmd> = None;
        let mut leave = None;
        let mut changed = false;
        let mut editor_rect = None;

        let (_, clicks) = self.with_md(&from, true, |md| {
            md.tasks_clickable = true;
            md.scroll_to = scroll_to;
            match &mut edit {
                None => {
                    let blocks = note.blocks();
                    draw_blocks(ui, &blocks, 0, task, true, note, md, &mut hits, &boards, &mut cmd);
                }
                Some(e) => {
                    let (before, after) = (e.before_blocks.clone(), e.after_blocks.clone());
                    draw_blocks(ui, &before, 0, task, true, note, md, &mut hits, &boards, &mut cmd);
                    ui.add_space(6.0);
                    let (r, left, dirty) = block_editor(ui, e, &from, &boards, &mut cmd);
                    (editor_rect, leave, changed) = (Some(r), left, dirty);
                    draw_blocks(ui, &after, e.after_offset(), task, false, note, md, &mut hits, &boards, &mut cmd);
                }
            }
        });
        note.edit = edit;
        if changed {
            note.sync_edit(true);
        }

        // The empty page below the last block: click to add to the end.
        let empty = hits.iter().all(|h| h.fixed) && note.edit.is_none();
        if empty {
            ui.label(crate::reading::prose(hint, crate::reading::body()).weak());
        }
        let (rest, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), if task { 36.0 } else { 220.0 }), egui::Sense::hover());

        let clip = ui.clip_rect();
        let here = |p: &egui::Pos2| clip.contains(*p) && ctx.layer_id_at(*p) == Some(ui.layer_id());
        let (pos, clicked, released) =
            ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_clicked(), i.pointer.any_released()));
        let pos = pos.filter(here);

        // A dragged block: show where it would land, and move it on release.
        if let Some(drag) = egui::DragAndDrop::payload::<BlockDrag>(&ctx) {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            let spots: Vec<&Hit> = hits.iter().filter(|h| !h.fixed).collect();
            if let (Some(p), Some(last)) = (pos, spots.last()) {
                let next = spots.iter().find(|h| p.y < h.rect.center().y);
                let (to, y) = next.map_or((note.text.len(), last.rect.bottom() + 3.0), |h| (h.range.start, h.rect.top() - 3.0));
                ui.painter().hline(last.rect.x_range(), y, egui::Stroke::new(2.0, crate::render::ACCENT));
                if released && egui::DragAndDrop::take_payload::<BlockDrag>(&ctx).is_some() {
                    note.change(editor::move_block(&note.text, drag.0.clone(), to));
                    return;
                }
            }
        }

        note.spots = hits.iter().filter(|h| !h.fixed).map(|h| (h.rect, h.range.end)).collect();

        let taken = hits.iter().any(|h| h.taken);
        if clicked && !clicks.iter().any(|c| matches!(c, MdClick::Image { .. })) {
            self.picked_image = None;
        }
        let in_page = pos.filter(|p| ui.max_rect().x_range().expand(40.0).contains(p.x));
        let on_editor = pos.is_some_and(|p| editor_rect.is_some_and(|r: egui::Rect| r.expand(4.0).contains(p)));
        let open_menu = egui::Popup::is_any_open(&ctx);
        if let Some(offset) = self.md_clicks(&ctx, &from, clicks) {
            note.toggle_task(offset);
        } else if let Some(c) = cmd {
            match c {
                MenuCmd::Edit(r) => note.begin_edit(r, CursorAt::End),
                MenuCmd::TextBelow(at) => note.begin_insert(at, ""),
                MenuCmd::NoteBelow(at) => note.begin_insert(at, "> [!note] \n> "),
                MenuCmd::Delete(r) => {
                    let start = note.settle(r.start);
                    let end = (start + r.len()).min(note.text.len());
                    note.change(editor::remove_block(&note.text, start..end));
                    self.notify("Deleted (Ctrl+Z brings it back)");
                }
                MenuCmd::Do(a) => self.actions.push(a),
            }
        } else if let Some(l) = leave {
            leave_block(note, l, task);
        } else if clicked && !taken && !on_editor && !open_menu {
            match in_page {
                Some(p) if rest.contains(p) || (empty && p.y < rest.bottom()) => {
                    let at = note.text.len();
                    note.begin_insert(at, "");
                }
                Some(p) => {
                    let hit = hits.iter().find(|h| !h.fixed && p.y >= h.rect.top() - 3.0 && p.y <= h.rect.bottom() + 3.0);
                    if let Some(h) = hit {
                        let item = innermost(&h.items, p);
                        let cursor = match item {
                            Some((r, span)) => CursorAt::Item {
                                chars: note.text[h.range.start..span.start].replace("\r\n", "\n").chars().count(),
                                x: p.x,
                                dy: p.y - r.top(),
                            },
                            None => CursorAt::Pos(p),
                        };
                        note.begin_edit(h.range.clone(), cursor);
                    } else {
                        note.settle(0);
                    }
                }
                None => {
                    if pos.is_some() {
                        note.settle(0);
                    }
                }
            }
        } else {
            // The keyboard went elsewhere (another field, a dialog).
            let idle = !ui.input(|i| i.pointer.any_down()) && !open_menu;
            if idle && note.edit.as_ref().is_some_and(|e| e.cursor.is_none() && !ui.memory(|m| m.has_focus(e.id))) {
                note.settle(0);
            }
        }
        if note.edit.as_ref().is_some_and(|e| e.cursor.is_some()) {
            ctx.request_repaint(); // the editor shows, and takes the keyboard, next frame
        }
    }

    /// Write the open note if it has unsaved edits (`force`: don't wait for the typing pause).
    pub fn save_note(&mut self, force: bool) {
        let Some(note) = self.note.as_mut() else { return };
        if !note.dirty || (!force && note.last_edit.elapsed() < NOTE_SAVE_DELAY) {
            return;
        }
        let (path, text) = (note.path.clone(), note.text.clone());
        match self.vault.write_text(&path, &text, &mut *self.storage) {
            Ok(()) => {
                let mtime = self.storage.modified(&path);
                if let Some(n) = self.note.as_mut() {
                    n.dirty = false;
                    n.disk_mtime = mtime;
                }
                self.notes.set(&path, &text, mtime);
                self.task_saved(&path);
            }
            Err(e) => self.notify(format!("Could not save {path}: {e}")),
        }
    }
}

/// A page of readable width in the middle of the area, scrolling.
pub fn page(ui: &mut egui::Ui, id: u64, add: impl FnOnce(&mut egui::Ui)) {
    let width = (ui.available_width() - 64.0).clamp(120.0, PAGE_WIDTH * crate::reading::body());
    let margin = ((ui.available_width() - width) * 0.5).max(32.0);
    egui::ScrollArea::vertical().id_salt(("note", id)).auto_shrink([false, false]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(margin);
            ui.vertical(|ui| {
                ui.set_max_width(width);
                ui.add_space(24.0);
                add(ui);
            });
        });
    });
}

fn innermost(items: &[(egui::Rect, Range<usize>)], p: egui::Pos2) -> Option<(egui::Rect, Range<usize>)> {
    items.iter().filter(|(r, _)| r.y_range().contains(p.y)).min_by_key(|(_, s)| s.len()).cloned()
}

#[allow(clippy::too_many_arguments)]
fn draw_blocks(
    ui: &mut egui::Ui,
    blocks: &[(Block, Range<usize>)],
    base: usize,
    task: bool,
    from_top: bool,
    note: &mut NotePage,
    md: &mut MdCtx<'_>,
    hits: &mut Vec<Hit>,
    boards: &[String],
    cmd: &mut Option<MenuCmd>,
) {
    let mut title_seen = !(task && from_top);
    for (i, (b, range)) in blocks.iter().enumerate() {
        if task && from_top && matches!(b, Block::Front(_)) {
            continue;
        }
        if !title_seen && matches!(b, Block::Heading(1, _)) {
            title_seen = true;
            continue;
        }
        if !hits.is_empty() || base > 0 {
            ui.add_space(markdown::gap(ui));
        }
        let range = shifted(range, base);
        let (clicks, items, images) = (md.clicks.len(), md.items.len(), md.images.len());
        let r = ui.push_id(("block", base > 0, i), |ui| {
            ui.set_width(ui.available_width());
            markdown::show_block(ui, b, md);
        });
        let fixed = matches!(b, Block::Front(_));
        for c in &mut md.clicks[clicks..] {
            if let MdClick::ToggleTask(o) = c {
                *o += base;
            }
        }
        let pos = ui.input(|i| i.pointer.interact_pos());
        let hit = Hit {
            rect: r.response.rect,
            taken: md.clicks.len() > clicks,
            items: md.items[items..].iter().map(|(r, s)| (*r, shifted(s, base))).collect(),
            image: pos.and_then(|p| md.images[images..].iter().find(|(r, _)| r.contains(p)).map(|(_, path)| path.clone())),
            range: range.clone(),
            fixed,
        };
        if !fixed {
            if ui.input(|i| i.pointer.secondary_clicked())
                && let Some(p) = pos
                && hit.rect.contains(p)
            {
                note.menu =
                    Some(MenuAt { block: range.clone(), item: innermost(&hit.items, p).map(|(_, s)| s), image: hit.image.clone() });
            }
            r.response.container_context_menu(|ui| {
                let at = note.menu.clone().filter(|m| m.block == range);
                if let Some(c) = block_menu(ui, note, range.clone(), at, boards) {
                    *cmd = Some(c);
                }
            });
            drag_handle(ui, &hit, i);
        }
        hits.push(hit);
    }
}

/// Six dots left of the block under the pointer, to drag it by.
fn drag_handle(ui: &mut egui::Ui, hit: &Hit, i: usize) {
    let area = egui::Rect::from_min_max(hit.rect.min - egui::vec2(30.0, 2.0), hit.rect.max + egui::vec2(0.0, 2.0));
    let id = ui.scope_id().with(("handle", i, hit.range.start));
    let dragging = ui.ctx().is_being_dragged(id);
    let near = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.contains(p) && ui.clip_rect().contains(p));
    if !near && !dragging {
        return;
    }
    let spot = egui::Rect::from_min_size(hit.rect.min + egui::vec2(-24.0, 1.0), egui::vec2(16.0, 20.0));
    let r = ui.interact(spot, id, egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::Grab).on_hover_text("Drag to move");
    r.dnd_set_drag_payload(BlockDrag(hit.range.clone()));
    let col = Color32::from_gray(if r.hovered() || dragging { 190 } else { 90 });
    for (dx, dy) in [(-2.5, -5.0), (2.5, -5.0), (-2.5, 0.0), (2.5, 0.0), (-2.5, 5.0), (2.5, 5.0)] {
        ui.painter().circle_filled(spot.center() + egui::vec2(dx, dy), 1.3, col);
    }
}

fn block_menu(ui: &mut egui::Ui, note: &NotePage, range: Range<usize>, at: Option<MenuAt>, boards: &[String]) -> Option<MenuCmd> {
    let mut out = None;
    let mut pick = |ui: &mut egui::Ui, label: &str, c: MenuCmd| {
        if ui.button(label).clicked() {
            out = Some(c);
            ui.close();
        }
    };
    let image = at.as_ref().and_then(|m| m.image.clone());
    // In a list, tasks and cards are about the item under the pointer.
    let item = at.and_then(|m| m.item);
    let piece = note.text.get(item.clone().unwrap_or(range.clone())).unwrap_or_default().to_owned();
    if let Some(path) = &image {
        pick(ui, "Copy image", MenuCmd::Do(Action::CopyImage(path.clone())));
        pick(ui, "Open image", MenuCmd::Do(Action::Open(path.clone())));
        #[cfg(not(target_arch = "wasm32"))]
        pick(ui, crate::panels::SHOW_IN_FOLDER, MenuCmd::Do(Action::Reveal(path.clone())));
        #[cfg(not(target_arch = "wasm32"))]
        pick(ui, "Copy image path", MenuCmd::Do(Action::CopyPath(path.clone())));
        ui.separator();
    }
    pick(ui, "Edit", MenuCmd::Edit(range.clone()));
    pick(ui, "Copy text", MenuCmd::Do(Action::CopyText(piece.clone())));
    ui.separator();
    let task = if item.is_some() { "Make a task of this item" } else { "Make a task of this" };
    pick(ui, task, MenuCmd::Do(Action::MakeTask(TaskSeed::from_text(&piece, &note.path))));
    let to_canvas = canvas_menu(ui, "Add to canvas", boards, || match &image {
        Some(p) => CanvasItem::Image(p.clone()),
        None => CanvasItem::Card(piece.clone()),
    });
    ui.separator();
    pick(ui, "Add text below", MenuCmd::TextBelow(range.end));
    pick(ui, "Add sticky note below", MenuCmd::NoteBelow(range.end));
    ui.separator();
    pick(ui, "Delete", MenuCmd::Delete(range));
    to_canvas.map(MenuCmd::Do).or(out)
}

/// Keep a list going after Enter, in the editor `id`.
fn after_enter(ui: &egui::Ui, id: egui::Id, text: &mut String) {
    if !ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.is_none()) {
        return;
    }
    let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) else { return };
    let Some(at) = state.cursor.char_range() else { return };
    if let Some(c) = editor::continue_list(text, at.primary.index.0) {
        state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(c))));
        state.store(ui.ctx(), id);
    }
}

/// The block being written in. Returns where it is, how it was left, and if it changed.
fn block_editor(
    ui: &mut egui::Ui,
    e: &mut BlockEdit,
    from: &str,
    boards: &[String],
    cmd: &mut Option<MenuCmd>,
) -> (egui::Rect, Option<Leave>, bool) {
    use egui::{Key, text::CCursor, text::CCursorRange};
    let ctx = ui.ctx().clone();
    if e.cursor.is_some() {
        ui.memory_mut(|m| m.request_focus(e.id));
    }
    let was = egui::TextEdit::load_state(&ctx, e.id).and_then(|s| s.cursor.char_range());
    let was_empty = e.text.is_empty();
    let bar = ui.painter().add(egui::Shape::Noop);
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        let job = editor::source_job(buf.as_str(), wrap);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let out = egui::TextEdit::multiline(&mut e.text)
        .id(e.id)
        .frame(egui::Frame::NONE)
        .desired_width(f32::INFINITY)
        .desired_rows(1)
        .lock_focus(true)
        .hint_text(crate::reading::prose("Write…", crate::reading::body()))
        .layouter(&mut layouter)
        .show(ui);
    let rect = out.response.rect;
    let x = rect.left() - 10.0;
    ui.painter().set(bar, egui::Shape::line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(2.0, crate::render::ACCENT)));
    let changed = out.response.changed();
    if changed {
        after_enter(ui, e.id, &mut e.text);
    }

    if let Some(c) = e.cursor.take() {
        let at = match c {
            CursorAt::Pos(p) => out.galley.cursor_from_pos(p - out.galley_pos),
            CursorAt::Item { chars, x, dy } => {
                let row = out.galley.pos_from_cursor(CCursor::new(chars));
                out.galley.cursor_from_pos(egui::vec2(x - out.galley_pos.x, row.top() + dy.max(1.0)))
            }
            CursorAt::Char(n) => CCursor::new(n),
            CursorAt::End => out.galley.end(),
        };
        let mut state = out.state;
        state.cursor.set_char_range(Some(CCursorRange::one(at)));
        state.store(&ctx, e.id);
        out.response.scroll_to_me(None);
        ctx.request_repaint();
        return (rect, None, changed);
    }

    if !ui.input(|i| i.pointer.button_down(egui::PointerButton::Secondary) || i.pointer.secondary_clicked()) && !egui::Popup::is_any_open(&ctx) {
        let range = out.cursor_range.map(|r| r.as_sorted_char_range());
        e.selection = range.map_or(String::new(), |r| e.text.chars().skip(r.start.0).take(r.end.0 - r.start.0).collect());
    }
    let piece = if e.selection.trim().is_empty() { e.text.clone() } else { e.selection.clone() };
    out.response.context_menu(|ui| {
        if ui.button("Make a task of this").on_hover_text("The selected text, or the whole block").clicked() {
            *cmd = Some(MenuCmd::Do(Action::MakeTask(TaskSeed::from_text(&piece, from))));
            ui.close();
        }
        if ui.button("Copy text").clicked() {
            *cmd = Some(MenuCmd::Do(Action::CopyText(piece.clone())));
            ui.close();
        }
        if let Some(a) = canvas_menu(ui, "Add to canvas", boards, || CanvasItem::Card(piece.clone())) {
            *cmd = Some(MenuCmd::Do(a));
        }
    });

    let (up, down, back, esc) = ui.input(|i| {
        let plain = i.modifiers.is_none();
        (
            plain && i.key_pressed(Key::ArrowUp),
            plain && i.key_pressed(Key::ArrowDown),
            plain && i.key_pressed(Key::Backspace),
            i.key_pressed(Key::Escape),
        )
    });
    let row = was.map(|r| out.galley.layout_from_cursor(r.primary).row);
    let leave = if esc {
        Some(Leave::Done)
    } else if changed {
        None
    } else if up && row == Some(0) {
        Some(Leave::Up)
    } else if down && row == Some(out.galley.rows.len().saturating_sub(1)) {
        Some(Leave::Down)
    } else if back && (was_empty || was.is_some_and(|r| r.is_empty() && r.primary.index.0 == 0)) {
        Some(Leave::Merge)
    } else {
        None
    };
    (rect, leave, changed)
}

/// Go on to the block above or below, or stop writing.
fn leave_block(note: &mut NotePage, leave: Leave, task: bool) {
    let Some(e) = &note.edit else { return };
    let writable = |b: &Block| !(matches!(b, Block::Front(_)) || task && matches!(b, Block::Heading(1, _)));
    let above = e.before_blocks.iter().rev().find(|(b, _)| writable(b)).cloned();
    let below = e.after_blocks.first().map(|(_, r)| shifted(r, e.after_offset()));
    match leave {
        Leave::Done => {
            note.settle(0);
        }
        Leave::Up => {
            if let Some((_, r)) = above {
                note.begin_edit(r, CursorAt::End);
            }
        }
        Leave::Down => match below {
            Some(r) => note.begin_edit(r, CursorAt::Char(0)),
            None if !e.text.trim().is_empty() => {
                let end = note.text.len();
                note.begin_insert(end, "");
            }
            None => {}
        },
        Leave::Merge => {
            let Some((b, r)) = above else { return };
            let text = e.text.clone();
            if text.trim().is_empty() {
                return note.begin_edit(r, CursorAt::End);
            }
            let Some(head) = note.text.get(r.clone()).map(|t| t.replace("\r\n", "\n")) else { return };
            let gap = if matches!(b, Block::Para(_) | Block::Heading(..)) { "" } else { "\n" };
            let end = e.after_offset();
            note.begin_edit(r.start..end, CursorAt::Char(head.chars().count() + gap.len()));
            if let Some(e) = &mut note.edit {
                e.text = format!("{head}{gap}{text}");
            }
            note.sync_edit(true);
        }
    }
}
