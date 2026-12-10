//! Note pages: a markdown file shown rendered (read mode) or as text (edit mode),
//! plus a cache of note text for the note cards drawn on boards.

use std::collections::HashMap;

use board_core::Storage;
use eframe::egui::{self, Color32, RichText};
use web_time::{Duration, Instant};

use crate::app::{Action, WorkspaceApp};
use crate::markdown::{self, Block, MdClick, MdCtx};

/// Edits are written this long after the last keystroke.
pub const NOTE_SAVE_DELAY: Duration = Duration::from_millis(700);
/// Readable line length, like Obsidian's.
const PAGE_WIDTH: f32 = 760.0;

/// A note's text as shown on boards, with a content key computed once when read
/// (so drawing never has to hash or copy the text).
pub struct NoteText {
    pub text: String,
    pub key: u64,
    mtime: Option<u64>,
}

impl NoteText {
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
    pub editing: bool,
    pub dirty: bool,
    pub last_edit: Instant,
    pub disk_mtime: Option<u64>,
    /// Heading to scroll to on the next frame.
    pub scroll_to: Option<String>,
    pub focus_editor: bool,
    pub backlinks: Vec<(String, usize)>,
    blocks: Vec<Block>,
    parsed_len: usize,
    parsed_hash: u64,
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

pub const EDITOR_ID: &str = "note-editor";

impl NotePage {
    pub fn new(path: String, text: String, mtime: Option<u64>) -> Self {
        Self {
            path,
            text,
            editing: false,
            dirty: false,
            last_edit: Instant::now(),
            disk_mtime: mtime,
            scroll_to: None,
            focus_editor: false,
            backlinks: Vec::new(),
            blocks: Vec::new(),
            parsed_len: usize::MAX,
            parsed_hash: 0,
        }
    }

    /// Parsed blocks, re-parsed only when the text changed.
    pub fn blocks(&mut self) -> &[Block] {
        let h = hash(&self.text);
        if self.parsed_len != self.text.len() || self.parsed_hash != h {
            self.blocks = markdown::parse(&self.text);
            self.parsed_len = self.text.len();
            self.parsed_hash = h;
        }
        &self.blocks
    }

    pub fn edited(&mut self) {
        self.dirty = true;
        self.last_edit = Instant::now();
    }

    /// Insert text at the editor's cursor (or the end), e.g. an `![[image]]` embed.
    pub fn insert_at_cursor(&mut self, ctx: &egui::Context, snippet: &str) {
        let id = egui::Id::unique(EDITOR_ID);
        let state = egui::TextEdit::load_state(ctx, id);
        let char_idx = state
            .as_ref()
            .and_then(|s| s.cursor.char_range())
            .map(|r| r.primary.index.0)
            .unwrap_or_else(|| self.text.chars().count());
        let byte = self.text.char_indices().nth(char_idx).map_or(self.text.len(), |(b, _)| b);
        self.text.insert_str(byte, snippet);
        if let Some(mut s) = state {
            let c = egui::text::CCursor::new(char_idx + snippet.chars().count());
            s.cursor.set_char_range(Some(egui::text::CCursorRange::one(c)));
            s.store(ctx, id);
        }
        self.edited();
    }

    /// Flip `- [ ]` / `- [x]` at a byte offset of the `[`.
    pub fn toggle_task(&mut self, offset: usize) {
        let Some(rest) = self.text.get(offset..offset + 3) else { return };
        let new = match rest {
            "[ ]" => "[x]",
            "[x]" | "[X]" => "[ ]",
            _ => return,
        };
        self.text.replace_range(offset..offset + 3, new);
        self.edited();
    }
}

impl WorkspaceApp {
    /// The middle area when a note is open.
    pub fn note_view(&mut self, ui: &mut egui::Ui) {
        let Some(note) = self.note.as_mut() else { return };
        let mut clicks = Vec::new();
        let mut actions = Vec::new();

        egui::Frame::new().fill(Color32::from_rgb(20, 21, 25)).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            let width = ui.available_width().min(PAGE_WIDTH);
            let margin = ((ui.available_width() - width) * 0.5).max(16.0);
            egui::ScrollArea::vertical()
                .id_salt(("note", note.path.as_str()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(margin);
                        ui.vertical(|ui| {
                            ui.set_max_width(width);
                            ui.add_space(24.0);
                            let title = board_core::storage::stem(&note.path).to_owned();
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&title).size(30.0).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let label = if note.editing { "Read" } else { "Edit" };
                                    if ui.button(label).on_hover_text("Switch mode (Ctrl+E)").clicked() {
                                        actions.push(Action::ToggleEdit);
                                    }
                                    if note.dirty {
                                        ui.label(RichText::new("unsaved").small().weak());
                                    }
                                });
                            });
                            ui.add_space(10.0);

                            if note.editing {
                                let id = egui::Id::unique(EDITOR_ID);
                                if note.focus_editor {
                                    ui.memory_mut(|m| m.request_focus(id));
                                    note.focus_editor = false;
                                }
                                let r = ui.add(
                                    egui::TextEdit::multiline(&mut note.text)
                                        .id(id)
                                        .font(egui::FontId::monospace(14.0))
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(30)
                                        .lock_focus(true)
                                        .frame(egui::Frame::NONE),
                                );
                                if r.changed() {
                                    note.edited();
                                }
                            } else {
                                let vault = &self.vault;
                                let storage = &*self.storage;
                                let from = note.path.clone();
                                let resolve = |t: &str| vault.resolve(t, &from);
                                let load_text = |p: &str| vault.read_text(p, storage);
                                let scroll_to = note.scroll_to.take();
                                let blocks = note.blocks().to_vec();
                                let mut md = MdCtx {
                                    resolve: &resolve,
                                    load_text: &load_text,
                                    textures: &mut self.textures,
                                    storage,
                                    frame: self.frame,
                                    clicks: &mut clicks,
                                    scroll_to,
                                    depth: 0,
                                    tasks_clickable: true,
                                };
                                if blocks.is_empty() {
                                    ui.label(RichText::new("Empty note. Press Ctrl+E to write.").weak());
                                }
                                markdown::show(ui, &blocks, &mut md);
                            }
                            ui.add_space(200.0);
                        });
                    });
                });
        });

        let from = note.path.clone();
        for c in clicks {
            match c {
                MdClick::Wiki { target } => actions.push(Action::FollowLink { target, from: from.clone() }),
                MdClick::Url(url) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
                MdClick::ToggleTask(offset) => {
                    if let Some(n) = self.note.as_mut() {
                        n.toggle_task(offset);
                    }
                }
            }
        }
        self.actions.extend(actions);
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
            }
            Err(e) => self.notify(format!("Could not save {path}: {e}")),
        }
    }
}
