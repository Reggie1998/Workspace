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

const BOARD_BG: Color32 = crate::theme::PAGE;
const COLUMN_BG: Color32 = Color32::from_gray(22);
const CARD_BG: Color32 = Color32::from_gray(40);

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

fn priority_color(p: Option<u8>) -> Color32 {
    match p {
        Some(1) => Color32::from_rgb(240, 120, 110),
        Some(2) => Color32::from_rgb(240, 190, 90),
        Some(_) => Color32::from_rgb(120, 170, 235),
        None => Color32::from_gray(130),
    }
}

/// A card's priority, in a small frame. Returns where it is.
fn priority_mark(ui: &mut egui::Ui, p: Option<u8>) -> egui::Rect {
    let color = priority_color(p);
    let (r, _) = ui.allocate_exact_size(egui::vec2(18.0, 16.0), egui::Sense::hover());
    let text = p.map_or("-".to_owned(), |p| p.to_string());
    if p.is_some() {
        ui.painter().rect_filled(r, 4.0, color.gamma_multiply(0.22));
    } else {
        ui.painter().rect_stroke(r, 4.0, egui::Stroke::new(1.0, Color32::from_gray(65)), egui::StrokeKind::Inside);
    }
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(11.5), color);
    r
}

/// 1, 2, 3; clicking the one that's on takes it off.
fn priority_choice(ui: &mut egui::Ui, p: &mut Option<u8>) {
    ui.label(RichText::new("Priority").small().weak());
    for n in 1..=3 {
        let on = *p == Some(n);
        let color = if on { priority_color(Some(n)) } else { Color32::from_gray(140) };
        if ui.selectable_label(on, RichText::new(n.to_string()).color(color)).on_hover_text("1 is the most important").clicked() {
            *p = (!on).then_some(n);
        }
    }
}

fn short_title(t: &str) -> String {
    if t.chars().count() > 28 { format!("{}…", t.chars().take(27).collect::<String>().trim_end()) } else { t.to_owned() }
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
        let mut text = tasks::new_text(seed, Stage::Todo, tasks::order_at(&first, tasks::slot(&first, None)));
        text = tasks::set_prop(&text, "created", Some(&chrono::Local::now().format("%Y-%m-%d").to_string()));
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

    /// Say how important a task is, and put it below only the more important ones.
    pub fn set_priority(&mut self, path: &str, p: Option<u8>) {
        let cards = self.task_cards();
        let Some(c) = cards.iter().find(|c| c.path == path) else { return };
        let col: Vec<Card> = column(&cards, c.stage).into_iter().filter(|o| o.path != path && o.parent == c.parent).collect();
        let order = tasks::order_at(&col, tasks::slot(&col, p));
        self.edit_task(path, |t| {
            let t = tasks::set_prop(t, "priority", p.map(|p| p.to_string()).as_deref());
            tasks::set_prop(&t, "order", Some(&order.to_string()))
        });
    }

    /// Put a task under another (after the ones already there), or on its own.
    pub fn nest_task(&mut self, path: &str, parent: Option<String>, stage: Stage, order: Option<f64>) {
        let cards = self.task_cards();
        if parent.as_ref().is_some_and(|p| tasks::is_under(&cards, p, path)) {
            return self.notify("A task can't be under itself");
        }
        let order = order.unwrap_or_else(|| {
            let col: Vec<Card> = column(&cards, stage).into_iter().filter(|c| c.path != path && c.parent == parent).collect();
            tasks::order_at(&col, if parent.is_some() { col.len() } else { 0 })
        });
        self.edit_task(path, |t| {
            let t = tasks::set_prop(t, "parent", parent.as_deref().map(tasks::link_prop).as_deref());
            let t = tasks::set_prop(&t, "stage", Some(stage.key()));
            tasks::set_prop(&t, "order", Some(&order.to_string()))
        });
    }

    /// Put a task in a stage: at `order`, or on top (but below more important ones).
    pub fn move_task(&mut self, path: &str, stage: Stage, order: Option<f64>) {
        let order = order.unwrap_or_else(|| {
            let cards = self.task_cards();
            let priority = cards.iter().find(|c| c.path == path).and_then(|c| c.priority);
            let col: Vec<Card> = column(&cards, stage).into_iter().filter(|c| c.path != path).collect();
            tasks::order_at(&col, tasks::slot(&col, priority))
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
            let field = egui::TextEdit::singleline(&mut self.new_task)
                .id(egui::Id::unique("new-task"))
                .hint_text("Add a task…")
                .margin(egui::vec2(8.0, 6.0))
                .desired_width(f32::INFINITY);
            let r = ui
                .scope(|ui| {
                    crate::theme::edged_fields(ui);
                    ui.add(field)
                })
                .inner;
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.new_task.trim().is_empty() {
                let title = std::mem::take(&mut self.new_task).trim().to_owned();
                self.actions.push(Action::AddTask { title, priority: self.new_priority.take(), parent: None });
                r.request_focus(); // ready for the next one
            }
            if !self.new_task.trim().is_empty() {
                ui.horizontal(|ui| priority_choice(ui, &mut self.new_priority));
            }
            ui.add_space(2.0);
        }
        let all = self.task_cards();
        let mut rects: Vec<(egui::Rect, Card, usize)> = Vec::new();
        let list = egui::ScrollArea::vertical().id_salt("cards").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for (c, depth) in tasks::nested(&cards) {
                let inset = depth.min(3) as f32 * 16.0;
                let r = ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(inset);
                    ui.vertical(|ui| self.task_card(ui, &c, &all, depth > 0)).inner
                });
                let r = r.inner;
                if depth > 0 {
                    // An elbow from the one above.
                    let (x, y) = (r.left() - 9.0, r.top() + 18.0);
                    let line = egui::Stroke::new(1.0, Color32::from_gray(75));
                    ui.painter().vline(x, r.top() - 8.0..=y, line);
                    ui.painter().hline(x..=r.left() - 2.0, y, line);
                }
                rects.push((r, c, depth));
            }
        });

        // A card held over this column.
        let ctx = ui.ctx().clone();
        let Some(drag) = egui::DragAndDrop::payload::<CardDrag>(&ctx) else { return };
        let Some(p) = ctx.pointer_interact_pos().filter(|p| area.contains(*p)) else { return };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        let held = all.iter().find(|c| c.path == drag.0);
        let spots: Vec<&(egui::Rect, Card, usize)> = rects.iter().filter(|(_, c, _)| !tasks::is_under(&all, &c.path, &drag.0)).collect();
        let drop = ui.input(|i| i.pointer.any_released());
        ui.painter().rect_stroke(area, 8.0, egui::Stroke::new(1.0, stage_color(stage).gamma_multiply(0.6)), egui::StrokeKind::Inside);

        // Onto the middle of another: under that one.
        let onto = spots.iter().find(|(r, ..)| r.shrink2(egui::vec2(0.0, r.height() * 0.25)).y_range().contains(p.y));
        let action = if let Some((r, c, _)) = onto {
            ui.painter().rect_stroke(*r, 6.0, egui::Stroke::new(2.0, crate::render::ACCENT), egui::StrokeKind::Outside);
            let already = held.is_some_and(|h| h.parent.as_deref() == Some(c.path.as_str()) && h.stage == stage);
            (!already).then(|| Action::Nest { path: drag.0.clone(), parent: Some(c.path.clone()), stage, order: None })
        } else {
            // Between two: there. It stays under its parent as long as it's among its own.
            let index = spots.iter().position(|(r, ..)| p.y < r.center().y).unwrap_or(spots.len());
            let above = index.checked_sub(1).and_then(|i| spots.get(i));
            let was = held.and_then(|h| h.parent.clone());
            let parent = was.clone().filter(|w| above.is_some_and(|(_, c, _)| c.path == *w || c.parent.as_ref() == Some(w)));
            let sibling = |(_, c, depth): &(egui::Rect, Card, usize)| match &parent {
                Some(w) => c.parent.as_ref() == Some(w),
                None => *depth == 0,
            };
            let siblings: Vec<Card> = spots.iter().filter(|s| sibling(s)).map(|(_, c, _)| c.clone()).collect();
            let at = spots[..index].iter().filter(|s| sibling(s)).count();
            let y = match (above, spots.get(index)) {
                (_, Some((r, ..))) => r.top() - 4.0,
                (Some((r, ..)), None) => r.bottom() + 4.0,
                (None, None) => list.inner_rect.top() + 4.0,
            };
            let mut x = area.shrink(10.0).x_range();
            if parent.is_some() {
                x.min += 16.0;
            }
            ui.painter().hline(x, y, egui::Stroke::new(2.0, crate::render::ACCENT));
            let order = tasks::order_at(&siblings, at);
            let there = |i: usize, o: fn(f64, f64) -> bool| siblings.get(i).is_none_or(|s| held.is_some_and(|h| o(s.order, h.order)));
            let same = held.is_some_and(|h| h.stage == stage && h.parent == parent)
                && at.checked_sub(1).is_none_or(|i| there(i, |s, h| s <= h))
                && there(at, |s, h| s >= h);
            if same {
                None
            } else if parent == was {
                Some(Action::MoveTask { path: drag.0.clone(), stage, order: Some(order) })
            } else {
                Some(Action::Nest { path: drag.0.clone(), parent, stage, order: Some(order) })
            }
        };
        if drop && egui::DragAndDrop::take_payload::<CardDrag>(&ctx).is_some() {
            self.actions.extend(action);
        }
    }

    /// `under`: it's shown right below the task it's part of.
    fn task_card(&mut self, ui: &mut egui::Ui, c: &Card, all: &[Card], under: bool) -> egui::Rect {
        #[cfg(not(target_arch = "wasm32"))]
        let run = c.claude.as_ref().and_then(|log| {
            self.load_log(log);
            self.claude.get(log).map(|t| (t.status, t.elapsed(), t.setup.mode.label())).filter(|(s, ..)| *s != crate::claude::Status::Done)
        });
        let bg = ui.painter().add(egui::Shape::Noop);
        let mut chip = egui::Rect::NOTHING;
        let done = c.stage == Stage::Done;
        let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let title = RichText::new(&c.title).size(15.0).line_height(Some(20.0));
            let title = if done { title.color(Color32::from_gray(175)) } else { title.color(crate::theme::text()) };
            ui.add(egui::Label::new(title).wrap().selectable(false));
            if !done {
                let about = if c.about.is_empty() { "No description yet" } else { c.about.as_str() };
                let about = RichText::new(about).size(13.0).line_height(Some(18.0)).color(Color32::from_gray(if c.about.is_empty() { 150 } else { 190 }));
                ui.add(egui::Label::new(about).wrap().selectable(false));
            }
            let mut facts: Vec<(String, Color32)> = Vec::new();
            let weak = Color32::from_gray(175);
            #[cfg(not(target_arch = "wasm32"))]
            if let Some((s, secs, mode)) = run {
                ui.horizontal(|ui| {
                    crate::chat::status_label(ui, s, 11.5);
                    let time = if secs > 0 { format!("{}:{:02} · {mode}", secs / 60, secs % 60) } else { mode.to_owned() };
                    ui.add(egui::Label::new(RichText::new(time).size(11.5).color(weak)).selectable(false));
                });
            }
            let parts: Vec<&Card> = all.iter().filter(|o| o.parent.as_deref() == Some(c.path.as_str())).collect();
            if !parts.is_empty() {
                let finished = parts.iter().filter(|o| o.stage == Stage::Done).count();
                facts.push((format!("{finished}/{} parts done", parts.len()), weak));
            }
            if let Some(p) = c.parent.as_ref().filter(|_| !under).and_then(|p| all.iter().find(|o| o.path == *p)) {
                facts.push((format!("part of {}", short_title(&p.title)), weak));
            }
            if c.images > 0 {
                facts.push((format!("{} image{}", c.images, if c.images == 1 { "" } else { "s" }), weak));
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
            if let Some(a) = c.created.as_deref().filter(|_| !done).and_then(|d| tasks::age(d, chrono::Local::now().date_naive())) {
                facts.push((a, Color32::from_gray(165)));
            }
            {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    chip = priority_mark(ui, c.priority);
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
        let fill = if dragged { CARD_BG.gamma_multiply(0.4) } else if r.hovered() { Color32::from_gray(50) } else { CARD_BG };
        ui.painter().set(bg, egui::Shape::rect_filled(rect, 6.0, fill));
        if dragged && let Some(p) = ui.ctx().pointer_interact_pos() {
            let tip = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("card-drag")));
            let galley = tip.layout(c.title.clone(), egui::FontId::proportional(14.0), Color32::WHITE, 240.0);
            let at = egui::Rect::from_min_size(p + egui::vec2(12.0, 8.0), galley.size());
            tip.rect_filled(at.expand2(egui::vec2(10.0, 7.0)), 6.0, Color32::from_gray(58));
            tip.galley(at.min, galley, Color32::WHITE);
        }
        if r.clicked() {
            self.actions.push(Action::Open(c.path.clone()));
        }
        r.context_menu(|ui| self.card_menu(ui, c));
        // (After the card, so it's on top of it.)
        let chip = ui.interact(chip.expand(3.0), r.id.with("priority"), egui::Sense::click()).on_hover_text("Priority: 1 is the most important");
        chip.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Priority of {}", c.title)));
        egui::Popup::menu(&chip).show(|ui| self.priority_menu(ui, c));
        rect
    }

    fn priority_menu(&mut self, ui: &mut egui::Ui, c: &Card) {
        for p in [Some(1), Some(2), Some(3), None] {
            let label = match p {
                Some(1) => "1 · most important",
                Some(2) => "2",
                Some(_) => "3",
                None => "No priority",
            };
            if ui.selectable_label(c.priority == p, RichText::new(label).color(priority_color(p))).clicked() {
                self.actions.push(Action::SetPriority(c.path.clone(), p));
                ui.close();
            }
        }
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
        if c.parent.is_some() {
            pick(ui, "Take out of its parent", Action::Nest { path: c.path.clone(), parent: None, stage: c.stage, order: None });
        }
        ui.menu_button("Priority", |ui| self.priority_menu(ui, c));
        #[cfg(not(target_arch = "wasm32"))]
        if c.claude.is_none() {
            ui.separator();
            if ui.button("Run with Claude").clicked() {
                self.actions.push(Action::RunTask(c.path.clone()));
                ui.close();
            }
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
                self.family(ui, &note);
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
                let text = RichText::new(s.label()).color(if on { Color32::WHITE } else { crate::theme::muted() });
                if ui.selectable_label(on, text).clicked() && !on {
                    self.actions.push(Action::MoveTask { path: note.path.clone(), stage: s, order: None });
                }
            }
            ui.separator();
            let mut p = card.priority;
            priority_choice(ui, &mut p);
            if p != card.priority {
                self.actions.push(Action::SetPriority(note.path.clone(), p));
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
                .text_color(crate::theme::strong())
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

    /// The task this one is under, and the ones under it.
    fn family(&mut self, ui: &mut egui::Ui, note: &NotePage) {
        let cards = self.task_cards();
        let parent = tasks::card(&note.path, &note.text).parent;
        if let Some(p) = parent.as_ref().and_then(|p| cards.iter().find(|c| c.path == *p)) {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Part of").weak());
                if ui.link(&p.title).clicked() {
                    self.actions.push(Action::Open(p.path.clone()));
                }
            });
        }
        let children: Vec<Card> = cards.iter().filter(|c| c.parent.as_deref() == Some(note.path.as_str())).cloned().collect();
        ui.add_space(10.0);
        section_title(ui, "Parts");
        let r = ui.add(
            egui::TextEdit::singleline(&mut self.new_part)
                .id(egui::Id::unique("new-part"))
                .hint_text("Add a task under this one…")
                .margin(egui::vec2(8.0, 6.0))
                .desired_width(f32::INFINITY),
        );
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.new_part.trim().is_empty() {
            let title = std::mem::take(&mut self.new_part).trim().to_owned();
            self.actions.push(Action::AddTask { title, priority: None, parent: Some(note.path.clone()) });
            r.request_focus();
        }
        ui.add_space(4.0);
        for c in &children {
            self.task_card(ui, c, &cards, true);
            ui.add_space(4.0);
        }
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
            let log = card.claude.clone().filter(|log| self.vault.contains(log));
            let gap = std::mem::take(&mut ui.spacing_mut().item_spacing.y);
            crate::chat::bar(ui, |ui| {
                ui.selectable_value(&mut self.task_details, false, "Claude");
                ui.selectable_value(&mut self.task_details, true, "Details");
            });
            if !self.task_details
                && let Some(log) = &log
            {
                return self.chat(ui, log);
            }
            ui.spacing_mut().item_spacing.y = gap;
        }
        let edge = egui::Margin { left: 16, right: 12, top: 10, bottom: 0 };
        egui::Frame::new().inner_margin(edge).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                #[cfg(not(target_arch = "wasm32"))]
                if !self.task_details {
                    ui.label(RichText::new("Claude gets the title, the description, and the notes, images and board items it links to. You can follow what it does here, and write to it while it works.").weak());
                    ui.add_space(8.0);
                    return self.start_claude(ui, &path, "Run with Claude");
                }
                self.task_details_tab(ui, &path, &card, &links);
            });
        });
    }

    /// The choices for a run, and the button that starts it.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_claude(&mut self, ui: &mut egui::Ui, path: &str, label: &str) {
        self.setup_choices(ui);
        ui.add_space(8.0);
        crate::claude_ui::run_options(ui, &self.claude, &mut self.claude_opts);
        ui.add_space(8.0);
        if ui.button(RichText::new(label).strong()).clicked() {
            self.actions.push(Action::RunTask(path.to_owned()));
        }
    }

    fn task_details_tab(&mut self, ui: &mut egui::Ui, path: &str, card: &Card, links: &[(String, usize)]) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(log) = &card.claude {
                self.load_log(log);
                if let Some(t) = self.claude.get(log) {
                    heading(ui, "CLAUDE");
                    ui.separator();
                    let can_start = !t.status.is_busy() && t.copy.is_none();
                    crate::claude_ui::run_info(ui, t, &mut self.actions);
                    if can_start {
                        ui.add_space(6.0);
                        egui::CollapsingHeader::new("Start over").id_salt("start-over").show(ui, |ui| {
                            ui.label(RichText::new("A new conversation with the task as it is now. The old log stays in _claude.").small().weak());
                            self.start_claude(ui, path, "Run again");
                        });
                    }
                    ui.add_space(12.0);
                }
            }
            self.github_section(ui, card);
        }
        let _ = card;
        self.backlinks_list(ui, links);
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            crate::panels::place_buttons(ui, path, &mut self.actions);
            if ui.button("Delete").clicked() {
                self.actions.push(Action::Dialog(crate::app::Dialog::Trash { path: path.to_owned() }));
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
