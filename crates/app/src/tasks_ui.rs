//! The Tasks tab: every task by stage, and one task on its own page.

use board_core::{FileKind, WidgetId, WidgetKind, storage::stem};
use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, CanvasItem, Stage, TaskSeed, WorkspaceApp};
use crate::notes::{NotePage, page};
#[cfg(not(target_arch = "wasm32"))]
use crate::panels::heading;
use crate::tasks::{self, Card};

/// A card being dragged to another place.
struct CardDrag(String);

const BOARD_BG: Color32 = Color32::from_rgb(20, 21, 25);
const COLUMN_BG: Color32 = Color32::from_rgb(25, 27, 31);
const CARD_BG: Color32 = Color32::from_rgb(36, 38, 44);

fn stage_color(s: Stage) -> Color32 {
    match s {
        Stage::Todo => Color32::from_gray(150),
        Stage::Doing => Color32::from_rgb(185, 163, 255),
        Stage::Review => Color32::from_rgb(240, 190, 90),
        Stage::Done => Color32::from_rgb(110, 205, 140),
    }
}

/// By stage, in the order they're shown.
fn column(cards: &[Card], stage: Stage) -> Vec<Card> {
    let mut v: Vec<Card> = cards.iter().filter(|c| c.stage == stage).cloned().collect();
    v.sort_by(|a, b| a.order.total_cmp(&b.order).then_with(|| a.path.cmp(&b.path)));
    v
}

impl WorkspaceApp {
    /// Every task of the vault.
    pub fn task_cards(&mut self) -> Vec<Card> {
        let (_, files) = self.vault.children(tasks::DIR);
        let paths: Vec<String> = files.iter().filter(|p| tasks::is_task(p)).cloned().collect();
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            self.notes.ensure(&p, &*self.storage);
            if let Some(n) = self.notes.get(&p) {
                out.push(self.cards.get(&p, n));
            }
        }
        out
    }

    /// Tasks that aren't done, as (path, title), for menus.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn open_tasks(&mut self) -> Vec<(String, String)> {
        let cards = self.task_cards();
        [Stage::Doing, Stage::Todo, Stage::Review]
            .into_iter()
            .flat_map(|s| column(&cards, s))
            .map(|c| (c.path, c.title))
            .collect()
    }

    /// Change a task's text, whether it's open or not. `f` must leave the blocks of its
    /// description as they are unless nothing is being written in them.
    pub fn edit_task(&mut self, path: &str, f: impl FnOnce(&str) -> String) {
        if let Some(n) = self.note.as_mut().filter(|n| n.path == path) {
            n.settle(0);
            let new = f(&n.text);
            if new != n.text {
                n.text = new;
                n.edited();
                self.save_note(true);
            }
            return;
        }
        let Some(text) = self.vault.read_text(path, &*self.storage) else { return };
        let new = f(&text);
        if new == text {
            return;
        }
        match self.vault.write_text(path, &new, &mut *self.storage) {
            Ok(()) => {
                let mtime = self.storage.modified(path);
                self.notes.set(path, &new, mtime);
                self.task_saved(path);
            }
            Err(e) => self.notify(format!("Could not save {path}: {e}")),
        }
    }

    /// A note was just written; if it's a task, its issue may need to hear of it.
    pub fn task_saved(&mut self, path: &str) {
        #[cfg(not(target_arch = "wasm32"))]
        if tasks::is_task(path) {
            self.issue_changed(path);
        }
        let _ = path;
    }

    /// A new task file, at the top of To do. Returns its path.
    pub fn create_task(&mut self, seed: &TaskSeed) -> Option<String> {
        let first = column(&self.task_cards(), Stage::Todo);
        let mut text = tasks::new_text(seed, Stage::Todo, tasks::order_at(&first, 0));
        if self.vault.state.github_issues && self.vault.state.github_new {
            text = tasks::set_prop(&text, "issue", Some("new"));
        }
        let path = self.vault.unique_path(tasks::DIR, &tasks::file_name_for(&seed.title), "md", &*self.storage);
        if let Err(e) = self.vault.create_file(&path, text.as_bytes(), &mut *self.storage) {
            self.notify(format!("Could not create {path}: {e}"));
            return None;
        }
        self.notes.forget(&path);
        self.task_saved(&path);
        Some(path)
    }

    /// A new task, opened to write in.
    pub fn make_task(&mut self, seed: &TaskSeed) {
        self.save_note(true);
        let Some(path) = self.create_task(seed) else { return };
        self.open(&path, true);
        if let Some(n) = self.note.as_mut() {
            if seed.title.is_empty() {
                n.title_draft = Some(String::new());
                n.focus_editor = true;
            } else if seed.body.is_empty() {
                let end = n.text.len();
                n.begin_insert(end, "");
            }
        }
    }

    /// A task about an item on the board: what it says, and a link back to it.
    pub fn task_from_widget(&mut self, id: WidgetId) {
        let Some(b) = self.current_board().and_then(|b| self.vault.loaded_board(b)) else { return };
        let Some(w) = b.widget(id) else { return };
        let from = b.path.clone();
        let mut seed = match &w.kind {
            WidgetKind::Card { text } | WidgetKind::Label { text, .. } => {
                let (title, body) = crate::editor::title_and_body(text);
                TaskSeed { title, body }
            }
            WidgetKind::File { path, .. } | WidgetKind::Image { path } | WidgetKind::Board { path } => TaskSeed::about_file(path),
            WidgetKind::Group { label } => TaskSeed { title: label.clone(), body: String::new() },
            WidgetKind::Link { url } => TaskSeed { title: String::new(), body: url.clone() },
            WidgetKind::Other { .. } => TaskSeed::default(),
        };
        #[cfg(not(target_arch = "wasm32"))]
        let link = self.board_ref(Some(id)).map(|r| r.to_link());
        #[cfg(target_arch = "wasm32")]
        let link: Option<String> = None;
        let link = link.unwrap_or_else(|| format!("[[{from}]]"));
        seed.body = format!("{}\n\nFrom {link}", seed.body).trim().to_owned();
        self.make_task(&seed);
    }

    /// Put a task in a stage: at `order`, or on top.
    pub fn move_task(&mut self, path: &str, stage: Stage, order: Option<f64>) {
        let order = order.unwrap_or_else(|| {
            let col: Vec<Card> = column(&self.task_cards(), stage).into_iter().filter(|c| c.path != path).collect();
            tasks::order_at(&col, 0)
        });
        self.edit_task(path, |t| {
            let t = tasks::set_prop(t, "stage", Some(stage.key()));
            tasks::set_prop(&t, "order", Some(&order.to_string()))
        });
    }

    /// Name the file after the title, once it's been typed.
    pub fn fit_task_name(&mut self, path: &str) {
        self.save_note(true);
        let Some(text) = self.vault.read_text(path, &*self.storage) else { return };
        let want = tasks::file_name_for(tasks::title(&text, path));
        let now = stem(path);
        let numbered = now.strip_prefix(want.as_str()).is_some_and(|n| n.trim_start().chars().all(|c| c.is_ascii_digit()));
        if numbered {
            return; // it is already, give or take a number to tell two apart
        }
        // (Changing only the case would find the file itself in the way.)
        let new = if want.eq_ignore_ascii_case(now) { return } else { self.vault.unique_path(tasks::DIR, &want, "md", &*self.storage) };
        self.flush();
        match self.vault.rename(path, &new, &mut *self.storage, &mut self.ids) {
            Ok(()) => self.moved(path, &new),
            Err(e) => self.notify(format!("Couldn't rename the task's file: {e}")),
        }
    }

    // ---------------------------------------------------------------- the board of tasks

    pub fn tasks_view(&mut self, ui: &mut egui::Ui) {
        self.canvas_rect = ui.max_rect();
        ui.painter().rect_filled(ui.max_rect(), 0.0, BOARD_BG);
        let cards = self.task_cards();
        egui::Frame::new().inner_margin(egui::Margin { left: 20, right: 20, top: 16, bottom: 12 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Tasks").size(24.0).strong());
                #[cfg(not(target_arch = "wasm32"))]
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.github_bar(ui));
            });
            ui.add_space(10.0);
            let gap = 12.0;
            let width = ((ui.available_width() - gap * 3.0) / 4.0).max(200.0);
            let height = ui.available_height();
            egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for s in Stage::ALL {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 8.0, COLUMN_BG);
                        let inner = rect.shrink2(egui::vec2(10.0, 10.0));
                        let mut col = ui.new_child(
                            egui::UiBuilder::new().id_salt(s.key()).max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        col.set_clip_rect(rect.intersect(ui.clip_rect()));
                        self.task_column(&mut col, s, column(&cards, s), rect);
                    }
                });
            });
        });
    }

    fn task_column(&mut self, ui: &mut egui::Ui, stage: Stage, cards: Vec<Card>, area: egui::Rect) {
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 4.0, stage_color(stage));
            ui.label(RichText::new(stage.label()).strong());
            if !cards.is_empty() {
                ui.label(RichText::new(cards.len().to_string()).weak());
            }
        });
        ui.add_space(4.0);
        if stage == Stage::Todo {
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.new_task)
                    .id(egui::Id::unique("new-task"))
                    .hint_text("Add a task…")
                    .margin(egui::vec2(8.0, 6.0))
                    .desired_width(f32::INFINITY),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.new_task.trim().is_empty() {
                self.actions.push(Action::AddTask(std::mem::take(&mut self.new_task).trim().to_owned()));
                r.request_focus(); // ready for the next one
            }
            ui.add_space(2.0);
        }
        let mut rects: Vec<(egui::Rect, String)> = Vec::new();
        let list = egui::ScrollArea::vertical().id_salt("cards").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for c in &cards {
                let r = self.task_card(ui, c);
                rects.push((r, c.path.clone()));
            }
        });

        // A card held over this column.
        let ctx = ui.ctx().clone();
        let Some(drag) = egui::DragAndDrop::payload::<CardDrag>(&ctx) else { return };
        let Some(p) = ctx.pointer_interact_pos().filter(|p| area.contains(*p)) else { return };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let others: Vec<Card> = cards.iter().filter(|c| c.path != drag.0).cloned().collect();
        let spots: Vec<egui::Rect> = rects.iter().filter(|(_, path)| *path != drag.0).map(|(r, _)| *r).collect();
        let index = spots.iter().position(|r| p.y < r.center().y).unwrap_or(spots.len());
        let y = match (index.checked_sub(1).and_then(|i| spots.get(i)), spots.get(index)) {
            (_, Some(r)) => r.top() - 4.0,
            (Some(r), None) => r.bottom() + 4.0,
            (None, None) => list.inner_rect.top() + 4.0,
        };
        ui.painter().rect_stroke(area, 8.0, egui::Stroke::new(1.0, stage_color(stage).gamma_multiply(0.6)), egui::StrokeKind::Inside);
        ui.painter().hline(area.shrink(10.0).x_range(), y, egui::Stroke::new(2.0, crate::render::ACCENT));
        if ui.input(|i| i.pointer.any_released()) && egui::DragAndDrop::take_payload::<CardDrag>(&ctx).is_some() {
            let same = cards.iter().position(|c| c.path == drag.0) == Some(index);
            if !same {
                let order = Some(tasks::order_at(&others, index));
                self.actions.push(Action::MoveTask { path: drag.0.clone(), stage, order });
            }
        }
    }

    fn task_card(&mut self, ui: &mut egui::Ui, c: &Card) -> egui::Rect {
        #[cfg(not(target_arch = "wasm32"))]
        let run = c.claude.as_ref().and_then(|log| {
            self.load_log(log);
            self.claude.get(log).map(|t| t.status).filter(|s| *s != crate::claude::Status::Done)
        });
        let bg = ui.painter().add(egui::Shape::Noop);
        let done = c.stage == Stage::Done;
        let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let title = RichText::new(&c.title).size(14.5);
            let title = if done { title.color(Color32::from_gray(140)) } else { title.color(Color32::from_gray(225)) };
            ui.add(egui::Label::new(title).wrap().selectable(false));
            let mut facts: Vec<(String, Color32)> = Vec::new();
            let weak = Color32::from_gray(130);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(s) = run {
                facts.push((format!("● {}", s.label()), s.color()));
            }
            if c.checks.1 > 0 {
                facts.push((format!("{}/{} ticked", c.checks.0, c.checks.1), weak));
            }
            if self.has_results(c) {
                facts.push(("before & after".into(), weak));
            }
            if let Some(n) = c.issue {
                facts.push((format!("#{n}"), weak));
            }
            if !facts.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    for (t, col) in facts {
                        ui.add(egui::Label::new(RichText::new(t).size(11.5).color(col)).selectable(false));
                    }
                });
            }
        });
        let rect = frame.response.rect;
        let r = ui.interact(rect, ui.scope_id().with(("card", &c.path)), egui::Sense::click_and_drag());
        r.dnd_set_drag_payload(CardDrag(c.path.clone()));
        let dragged = ui.ctx().is_being_dragged(r.id);
        let fill = if dragged { CARD_BG.gamma_multiply(0.4) } else if r.hovered() { Color32::from_rgb(44, 47, 54) } else { CARD_BG };
        ui.painter().set(bg, egui::Shape::rect_filled(rect, 6.0, fill));
        if dragged && let Some(p) = ui.ctx().pointer_interact_pos() {
            let tip = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("card-drag")));
            let galley = tip.layout(c.title.clone(), egui::FontId::proportional(14.0), Color32::WHITE, 240.0);
            let at = egui::Rect::from_min_size(p + egui::vec2(12.0, 8.0), galley.size());
            tip.rect_filled(at.expand2(egui::vec2(10.0, 7.0)), 6.0, Color32::from_rgb(52, 56, 66));
            tip.galley(at.min, galley, Color32::WHITE);
        }
        if r.clicked() {
            self.actions.push(Action::Open(c.path.clone()));
        }
        r.context_menu(|ui| self.card_menu(ui, c));
        rect
    }

    fn card_menu(&mut self, ui: &mut egui::Ui, c: &Card) {
        let mut pick = |ui: &mut egui::Ui, label: &str, a: Action| {
            if ui.button(label).clicked() {
                self.actions.push(a);
                ui.close();
            }
        };
        pick(ui, "Open", Action::Open(c.path.clone()));
        for s in Stage::ALL.into_iter().filter(|s| *s != c.stage) {
            pick(ui, &format!("Move to {}", s.label()), Action::MoveTask { path: c.path.clone(), stage: s, order: None });
        }
        #[cfg(not(target_arch = "wasm32"))]
        if c.claude.is_none() {
            ui.separator();
            pick(ui, "Run with Claude", Action::RunTask(c.path.clone()));
        }
        ui.separator();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(url) = c.issue.and_then(|n| self.issue_url(n))
            && ui.button("Open on GitHub").clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            ui.close();
        }
        if let Some(a) = crate::notes::canvas_menu(ui, "Add to canvas", &self.boards(), || CanvasItem::File(c.path.clone())) {
            self.actions.push(a);
        }
        crate::panels::place_buttons(ui, &c.path, &mut self.actions);
        if ui.button("Delete").clicked() {
            self.actions.push(Action::Dialog(crate::app::Dialog::Trash { path: c.path.clone() }));
            ui.close();
        }
    }

    // ---------------------------------------------------------------- one task

    pub fn task_view(&mut self, ui: &mut egui::Ui) {
        self.canvas_rect = ui.max_rect();
        self.result_zones.clear();
        let Some(mut note) = self.note.take() else { return };
        ui.painter().rect_filled(ui.max_rect(), 0.0, BOARD_BG);
        page(ui, note.uid, |ui| {
            self.task_header(ui, &mut note);
            ui.add_space(8.0);
            self.note_body(ui, &mut note, true, "Describe it: click here to write, paste or drop images anywhere.");
            if !note.source {
                ui.add_space(8.0);
                self.results_section(ui, &mut note);
                #[cfg(not(target_arch = "wasm32"))]
                self.claude_section(ui, &note);
                ui.add_space(160.0);
            }
        });
        self.note = Some(note);
    }

    fn task_header(&mut self, ui: &mut egui::Ui, note: &mut NotePage) {
        let card = tasks::card(&note.path, &note.text);
        ui.horizontal(|ui| {
            for s in Stage::ALL {
                let on = s == card.stage;
                let text = RichText::new(s.label()).color(if on { stage_color(s) } else { Color32::from_gray(140) });
                if ui.selectable_label(on, text).clicked() && !on {
                    self.actions.push(Action::MoveTask { path: note.path.clone(), stage: s, order: None });
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.selectable_label(note.source, "Source").on_hover_text("The task's file as plain text (Ctrl+E)").clicked() {
                    self.actions.push(Action::ToggleSource);
                }
                let boards = self.boards();
                if let Some(a) = crate::notes::canvas_menu(ui, "To canvas", &boards, || CanvasItem::File(note.path.clone())) {
                    self.actions.push(a);
                }
            });
        });
        ui.add_space(6.0);
        if note.source {
            return;
        }
        let id = egui::Id::unique("task-title");
        if note.title_draft.is_some() && std::mem::take(&mut note.focus_editor) {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let mut title = note.title_draft.clone().unwrap_or_else(|| card.title.clone());
        let r = ui.add(
            egui::TextEdit::multiline(&mut title)
                .id(id)
                .font(egui::FontId::proportional(28.0))
                .text_color(Color32::from_gray(240))
                .hint_text(RichText::new("What needs doing?").size(28.0))
                .frame(egui::Frame::NONE)
                .desired_rows(1)
                .return_key(None)
                .desired_width(f32::INFINITY),
        );
        if r.changed() {
            let title = title.replace(['\n', '\r'], " ");
            note.edit_head(|t| tasks::set_title(t, &title));
            note.title_draft = Some(title);
        }
        // (Consumed, or the description would start with it.)
        if r.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            ui.memory_mut(|m| m.surrender_focus(id));
            note.title_draft = None;
            self.actions.push(Action::FitTaskName(note.path.clone()));
            // On to the description, if there's none yet.
            if !card.has_body && note.edit.is_none() {
                let end = note.text.len();
                note.begin_insert(end, "");
            }
        } else if r.lost_focus() {
            note.title_draft = None;
            self.actions.push(Action::FitTaskName(note.path.clone()));
        }
    }

    /// What Claude did and said, below the task.
    #[cfg(not(target_arch = "wasm32"))]
    fn claude_section(&mut self, ui: &mut egui::Ui, note: &NotePage) {
        let Some(log) = tasks::card(&note.path, &note.text).claude else { return };
        self.load_log(&log);
        let Some(t) = self.claude.get(&log) else { return };
        let (status, error) = (t.status, t.error.clone());
        let rounds = t.rounds.clone();
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            section_title(ui, "Claude");
            ui.label(RichText::new(format!("● {}", status.label())).color(status.color()));
        });
        let last = rounds.len().saturating_sub(1);
        for (i, r) in rounds.iter().enumerate() {
            ui.push_id(("round", i), |ui| {
                if i > 0 {
                    ui.add_space(8.0);
                    egui::Frame::new().fill(COLUMN_BG).corner_radius(6.0).inner_margin(10).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.show_markdown(ui, &r.prompt, &note.path);
                    });
                }
                let busy = i == last && status.is_busy();
                if !r.steps.is_empty() {
                    let n = r.steps.len();
                    let title = if n == 1 { "1 step".to_owned() } else { format!("{n} steps") };
                    egui::CollapsingHeader::new(RichText::new(title).weak()).id_salt("steps").show(ui, |ui| {
                        for s in &r.steps {
                            ui.label(RichText::new(format!("{}  {}", s.verb, s.arg)).small().color(Color32::from_gray(160)));
                        }
                    });
                }
                if busy {
                    let now = r.steps.last().map_or("Starting…".to_owned(), |s| format!("{} {}", s.verb, s.arg));
                    ui.label(RichText::new(now).color(Color32::from_gray(170)).italics());
                }
                if let Some(res) = &r.result {
                    self.show_markdown(ui, res, &note.path);
                }
            });
        }
        if let Some(e) = error {
            ui.label(RichText::new(e).color(crate::markdown::BAD));
        }
    }

    /// Rendered markdown that can't be written in.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    fn show_markdown(&mut self, ui: &mut egui::Ui, text: &str, from: &str) {
        let blocks = crate::markdown::parse(text);
        let (_, clicks) = self.with_md(from, |md| crate::markdown::show(ui, &blocks, md));
        self.md_clicks(&ui.ctx().clone(), from, clicks);
    }

    /// The right side while a task is open.
    pub fn task_inspector(&mut self, ui: &mut egui::Ui) {
        let Some((path, card, links)) =
            self.note.as_ref().map(|n| (n.path.clone(), tasks::card(&n.path, &n.text), n.backlinks.clone()))
        else {
            return;
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            heading(ui, "CLAUDE");
            ui.separator();
            let mut actions = Vec::new();
            let known = card.claude.clone().filter(|log| self.vault.contains(log));
            let mut can_start = known.is_none();
            if let Some(log) = &known {
                crate::claude_ui::panel(ui, &mut self.claude, &*self.storage, log, &mut actions);
                can_start = self.claude.get(log).is_none_or(|t| !t.status.is_busy() && t.copy.is_none());
                if can_start {
                    ui.add_space(6.0);
                }
            }
            if can_start {
                let start = |ui: &mut egui::Ui, app: &mut Self, actions: &mut Vec<Action>, label: &str| {
                    crate::claude_ui::run_options(ui, &app.claude, &mut app.claude_opts);
                    ui.add_space(6.0);
                    if ui.button(RichText::new(label).strong()).clicked() {
                        actions.push(Action::RunTask(path.clone()));
                    }
                };
                if known.is_some() {
                    egui::CollapsingHeader::new("Start over").id_salt("start-over").show(ui, |ui| {
                        ui.label(RichText::new("A new conversation with the task as it is now. The old log stays in _claude.").small().weak());
                        start(ui, self, &mut actions, "Run again");
                    });
                } else {
                    ui.label(
                        RichText::new("Claude gets the title, the description, and the notes, images and board items it links to. It records before and after here when it can.")
                            .small()
                            .weak(),
                    );
                    ui.add_space(4.0);
                    start(ui, self, &mut actions, "Run with Claude");
                }
            }
            self.actions.extend(actions);
            ui.add_space(12.0);
            self.github_section(ui, &card);
        }
        let _ = &card;
        self.backlinks_list(ui, &links);
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            crate::panels::place_buttons(ui, &path, &mut self.actions);
            if ui.button("Delete").clicked() {
                self.actions.push(Action::Dialog(crate::app::Dialog::Trash { path: path.clone() }));
            }
        });
    }

    /// Whether a task has anything recorded before and after.
    fn has_results(&self, c: &Card) -> bool {
        c.results.as_ref().is_some_and(|d| self.vault.kind(&format!("{d}/results.md")) == Some(FileKind::Note))
    }
}

pub fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(18.0).strong());
}
