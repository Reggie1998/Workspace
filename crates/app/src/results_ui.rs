//! A task's before and after: pictures next to each other or under a slider, and
//! tables with the change worked out. Click anything to write in it.

use board_core::storage::{parent, stem};
use eframe::egui::{self, Color32, RichText};

use crate::app::WorkspaceApp;
use crate::markdown::{self, Block, MdClick};
use crate::notes::NotePage;
use crate::results::{self, Comparison, Part};
use crate::tasks;
use crate::tasks_ui::section_title;

/// The open task's results file.
pub struct ResultsPage {
    file: String,
    list: Vec<Comparison>,
    /// The text it was read from or last written as.
    key: u64,
    edit: Option<Editing>,
}

/// The piece being written in.
struct Editing {
    i: usize,
    part: Part,
    text: String,
    focus: bool,
}

const SIDE_BG: Color32 = Color32::from_rgb(27, 29, 34);
const NEW_TABLE: &str = "| Metric | Before | After |\n|---|---|---|\n|  |  |  |";

fn key(text: &str) -> u64 {
    crate::text_cache::key(("results", text))
}

impl WorkspaceApp {
    /// A folder of its own for a task's results.
    pub fn new_results_dir(&self, task: &str) -> String {
        self.vault.unique_path(tasks::RESULTS_DIR, stem(task), "", &*self.storage)
    }

    fn write_results(&mut self) {
        let Some(p) = self.results.as_mut() else { return };
        let text = results::write(&p.list);
        p.key = key(&text);
        let file = p.file.clone();
        match self.vault.write_text(&file, &text, &mut *self.storage) {
            Ok(()) => {
                let mtime = self.storage.modified(&file);
                self.notes.set(&file, &text, mtime);
            }
            Err(e) => self.notify(format!("Could not save {file}: {e}")),
        }
    }

    /// Change one piece, on top of what the file says now (Claude may have added to it).
    fn set_result(&mut self, i: usize, part: Part, text: String) {
        let Some(p) = self.results.as_mut() else { return };
        let mut i = i;
        if let Some(disk) = self.vault.read_text(&p.file, &*self.storage)
            && key(&disk) != p.key
        {
            let title = p.list.get(i).map(|c| c.title.clone()).unwrap_or_default();
            p.list = results::parse(&disk);
            i = p.list.iter().position(|c| c.title == title).unwrap_or_else(|| {
                p.list.push(Comparison { title, ..Default::default() });
                p.list.len() - 1
            });
        }
        let Some(c) = p.list.get_mut(i) else { return };
        c.set(part, text.trim().to_owned());
        self.write_results();
    }

    /// Keep what's being written in the results.
    pub fn save_results(&mut self) {
        if let Some(e) = self.results.as_mut().and_then(|p| p.edit.take()) {
            self.set_result(e.i, e.part, e.text);
        }
    }

    /// Put an image (as markdown) on one side of a comparison.
    pub fn add_to_result(&mut self, i: usize, part: Part, embed: &str) {
        self.save_results();
        let Some(c) = self.results.as_ref().and_then(|p| p.list.get(i)) else { return };
        let text = format!("{}\n\n{embed}", c.part(part));
        self.set_result(i, part, text);
    }

    /// Take in the file if it's new or something else wrote it.
    fn sync_results(&mut self, dir: Option<&str>) {
        let Some(file) = dir.map(|d| format!("{d}/results.md")) else {
            self.results = None;
            return;
        };
        if self.results.as_ref().is_some_and(|p| p.file != file) {
            self.results = None;
        }
        self.notes.ensure(&file, &*self.storage);
        let text = self.notes.get(&file).map(|n| n.text.as_str()).unwrap_or("");
        match &mut self.results {
            Some(p) if p.edit.is_some() || p.key == key(text) => {}
            Some(p) => (p.list, p.key) = (results::parse(text), key(text)),
            None => self.results = Some(ResultsPage { list: results::parse(text), key: key(text), file, edit: None }),
        }
    }

    pub fn results_section(&mut self, ui: &mut egui::Ui, note: &mut NotePage) {
        let dir = tasks::card(&note.path, &note.text).results;
        self.sync_results(dir.as_deref());
        let count = self.results.as_ref().map_or(0, |p| p.list.len());

        ui.separator();
        ui.add_space(6.0);
        let mut add = None;
        ui.horizontal(|ui| {
            section_title(ui, "Before & after");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("+ Table").on_hover_text("Numbers: the change is worked out for you").clicked() {
                    add = Some(Comparison { title: "Measurements".into(), notes: NEW_TABLE.into(), ..Default::default() });
                }
                if ui.button("+ Comparison").on_hover_text("Two sides, for images or text").clicked() {
                    let side = Some(String::new());
                    add = Some(Comparison { title: "Comparison".into(), before: side.clone(), after: side, ..Default::default() });
                }
            });
        });
        if count == 0 {
            ui.label(RichText::new("Nothing recorded yet. Add images or numbers here, or Claude does when it works on this.").weak());
        }

        let mut delete = None;
        for i in 0..count {
            ui.add_space(10.0);
            ui.push_id(("result", i), |ui| {
                if self.comparison(ui, i) {
                    delete = Some(i);
                }
            });
        }

        if let Some(i) = delete {
            self.save_results();
            if let Some(p) = self.results.as_mut().filter(|p| i < p.list.len()) {
                p.list.remove(i);
                self.write_results();
            }
        }
        if let Some(c) = add {
            self.save_results();
            if self.results.is_none() {
                let dir = self.new_results_dir(&note.path);
                note.edit_head(|t| tasks::set_prop(t, "results", Some(&dir)));
                self.sync_results(Some(&dir));
            }
            if let Some(p) = self.results.as_mut() {
                p.list.push(c);
                self.write_results();
                ui.ctx().request_repaint();
            }
        }
    }

    /// One comparison. True if it's to be deleted.
    fn comparison(&mut self, ui: &mut egui::Ui, i: usize) -> bool {
        let Some(c) = self.results.as_ref().and_then(|p| p.list.get(i)).cloned() else { return false };
        let mut delete = false;
        let pair = match (&c.before, &c.after) {
            (Some(b), Some(a)) => results::only_image(b).zip(results::only_image(a)),
            _ => None,
        };
        let slide_id = ui.scope_id().with("slider");
        let mut slider = pair.is_some() && ui.data(|d| d.get_temp::<bool>(slide_id).unwrap_or(false));
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button("…", |ui| {
                    if !c.two_sided() && ui.button("Add two sides").clicked() {
                        self.save_results();
                        self.set_result(i, Part::Before, String::new());
                        self.set_result(i, Part::After, String::new());
                        ui.close();
                    }
                    if ui.button("Write a note").clicked() {
                        self.begin_result(i, Part::Notes);
                        ui.close();
                    }
                    if ui.button("Delete").clicked() {
                        delete = true;
                        ui.close();
                    }
                });
                if pair.is_some() {
                    for (on, label) in [(true, "Slider"), (false, "Side by side")] {
                        if ui.selectable_label(slider == on, RichText::new(label).small()).clicked() {
                            slider = on;
                            ui.data_mut(|d| d.insert_temp(slide_id, on));
                        }
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if self.result_editor(ui, i, Part::Title) {
                        return;
                    }
                    let name = if c.title.is_empty() { "Comparison" } else { &c.title };
                    let r = ui.add(egui::Label::new(RichText::new(name).size(15.5).strong()).truncate().selectable(false).sense(egui::Sense::click()));
                    if r.on_hover_cursor(egui::CursorIcon::Text).clicked() {
                        self.begin_result(i, Part::Title);
                    }
                });
            });
        });
        if !c.notes.is_empty() || self.editing_result(i, Part::Notes) {
            self.result_text(ui, i, Part::Notes, &c.notes);
        }
        if !c.two_sided() {
            return delete;
        }
        ui.add_space(4.0);
        if slider
            && let Some((b, a)) = &pair
            && self.slider(ui, b, a)
        {
            return delete;
        }
        let gap = 10.0;
        let width = (ui.available_width() - gap) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for part in [Part::Before, Part::After] {
                let name = if part == Part::Before { "BEFORE" } else { "AFTER" };
                let side = egui::Frame::new().fill(SIDE_BG).corner_radius(6.0).inner_margin(10).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(width - 20.0);
                        ui.label(RichText::new(name).size(10.5).strong().color(Color32::from_gray(140)));
                        ui.push_id(name, |ui| self.result_text(ui, i, part, c.part(part)));
                    });
                });
                self.result_zones.push((side.response.rect, i, part));
            }
        });
        delete
    }

    fn editing_result(&self, i: usize, part: Part) -> bool {
        self.results.as_ref().and_then(|p| p.edit.as_ref()).is_some_and(|e| e.i == i && e.part == part)
    }

    fn begin_result(&mut self, i: usize, part: Part) {
        self.save_results();
        if let Some(p) = self.results.as_mut()
            && let Some(c) = p.list.get(i)
        {
            p.edit = Some(Editing { i, part, text: c.part(part).to_owned(), focus: true });
        }
    }

    /// The text box, if this piece is the one being written in.
    fn result_editor(&mut self, ui: &mut egui::Ui, i: usize, part: Part) -> bool {
        if !self.editing_result(i, part) {
            return false;
        }
        let Some(e) = self.results.as_mut().and_then(|p| p.edit.as_mut()) else { return false };
        let id = egui::Id::unique("result-editor");
        if e.focus {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let edit = if part == Part::Title {
            egui::TextEdit::singleline(&mut e.text)
        } else {
            egui::TextEdit::multiline(&mut e.text).desired_rows(2).font(egui::FontId::monospace(13.0)).lock_focus(true)
        };
        let r = ui.add(edit.id(id).desired_width(f32::INFINITY));
        if std::mem::take(&mut e.focus) {
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let end = egui::text::CCursor::new(e.text.chars().count());
            let start = if part == Part::Title { egui::text::CCursor::new(0) } else { end };
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(start, end)));
            state.store(ui.ctx(), id);
        } else if !r.has_focus() && !egui::Popup::is_any_open(ui.ctx()) {
            self.save_results();
        }
        true
    }

    /// Rendered markdown; clicking it writes in it.
    fn result_text(&mut self, ui: &mut egui::Ui, i: usize, part: Part, text: &str) {
        if self.result_editor(ui, i, part) {
            return;
        }
        let from = self.results.as_ref().map(|p| p.file.clone()).unwrap_or_default();
        let blocks: Vec<Block> = markdown::parse(text).into_iter().map(results::with_change).collect();
        let (r, clicks) = self.with_md(&from, |md| {
            ui.scope(|ui| {
                ui.set_width(ui.available_width());
                if blocks.is_empty() {
                    ui.add_space(14.0);
                    ui.label(RichText::new("Paste or drop an image here, or click to write").weak());
                    ui.add_space(14.0);
                } else {
                    markdown::show(ui, &blocks, md);
                }
            })
            .response
        });
        let taken = !clicks.is_empty();
        let on_image = clicks.iter().any(|c| matches!(c, MdClick::Image { .. }));
        let ctx = ui.ctx().clone();
        let _ = self.md_clicks(&ctx, &from, clicks);
        let hit = ui.input(|i| i.pointer.primary_clicked()) && ui.rect_contains_pointer(r.rect) && !egui::Popup::is_any_open(&ctx);
        if hit && !taken && !on_image {
            self.begin_result(i, part);
        }
    }

    /// Both pictures on top of each other, with a line to drag between them.
    /// False if they can't be shown.
    fn slider(&mut self, ui: &mut egui::Ui, before: &str, after: &str) -> bool {
        let from = self.results.as_ref().map(|p| p.file.clone()).unwrap_or_default();
        let find = |t: &str| self.vault.resolve(t, &from).or_else(|| Some(format!("{}/{t}", parent(&from))).filter(|p| self.vault.contains(p)));
        let (Some(b), Some(a)) = (find(before), find(after)) else { return false };
        let b = self.textures.get(ui.ctx(), &*self.storage, &b, self.frame);
        let a = self.textures.get(ui.ctx(), &*self.storage, &a, self.frame);
        let (Some(b), Some(a)) = (b, a) else { return false };
        let width = ui.available_width().min(a.size[0].max(b.size[0]) as f32);
        let size = egui::vec2(width, width / a.aspect());
        let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let id = ui.scope_id().with("at");
        let mut at = ui.data(|d| d.get_temp::<f32>(id).unwrap_or(0.5));
        if let Some(p) = r.interact_pointer_pos() {
            at = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            ui.data_mut(|d| d.insert_temp(id, at));
        }
        let x = rect.left() + rect.width() * at;
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let clip = ui.clip_rect();
        let left = ui.painter().with_clip_rect(clip.intersect(egui::Rect::everything_left_of(x)));
        let right = ui.painter().with_clip_rect(clip.intersect(egui::Rect::everything_right_of(x)));
        left.image(b.id, rect, uv, Color32::WHITE);
        right.image(a.id, rect, uv, Color32::WHITE);
        let p = ui.painter();
        p.vline(x, rect.y_range(), egui::Stroke::new(2.0, Color32::WHITE));
        p.circle_filled(egui::pos2(x, rect.center().y), 7.0, Color32::WHITE);
        for (painter, text, pos, align) in [
            (&left, "BEFORE", rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP),
            (&right, "AFTER", rect.right_top() + egui::vec2(-8.0, 8.0), egui::Align2::RIGHT_TOP),
        ] {
            let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::proportional(10.5), Color32::WHITE);
            let at = align.anchor_size(pos, galley.size());
            painter.rect_filled(at.expand(4.0), 4.0, Color32::from_black_alpha(160));
            painter.galley(at.min, galley, Color32::WHITE);
        }
        r.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        true
    }
}
