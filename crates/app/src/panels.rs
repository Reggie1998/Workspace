//! Side panels, toolbar, status bar and dialogs.

use board_core::{BoardId, MIN_WIDGET_SIZE, Project, V2, WidgetKind, palette};
use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, Dialog, NewWidget, WorkspaceApp};
use crate::render::color;

impl WorkspaceApp {
    /// Left side: projects and, for the open project, its board tree.
    pub fn explorer(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("PROJECTS")
                    .small()
                    .strong()
                    .color(Color32::from_gray(150)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("+").on_hover_text("New project").clicked() {
                    self.actions.push(Action::NewProject);
                }
            });
        });
        ui.separator();

        let open = self.project.as_ref().map(|p| p.id());
        let mut actions = Vec::new();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for entry in &self.index.projects {
                    let is_open = open == Some(entry.id);
                    let label = entry.name.clone();
                    if is_open && let Some(p) = &self.project {
                        let id = ui.make_persistent_id(("project", entry.id.0));
                        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                            .show_header(ui, |ui| {
                                let r = ui.selectable_label(
                                    self.current == Some(p.root()),
                                    RichText::new(label).strong(),
                                );
                                if r.clicked() {
                                    actions.push(Action::OpenBoard(p.root()));
                                }
                                project_menu(&r, entry.id, &entry.name, &mut actions);
                            })
                            .body(|ui| {
                                let children =
                                    p.meta(p.root()).map(|m| m.children.clone()).unwrap_or_default();
                                if children.is_empty() {
                                    ui.label(RichText::new("No nested boards yet").small().weak());
                                }
                                for c in children {
                                    board_tree(ui, p, c, self.current, &mut actions);
                                }
                            });
                    } else {
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            let r = ui.selectable_label(false, label);
                            if r.clicked() {
                                actions.push(Action::OpenProject(entry.id));
                            }
                            project_menu(&r, entry.id, &entry.name, &mut actions);
                        });
                    }
                }
                if self.index.projects.is_empty() {
                    ui.label(RichText::new("No projects yet.").weak());
                    if ui.button("Create a project").clicked() {
                        actions.push(Action::NewProject);
                    }
                }
            });
        self.actions.extend(actions);
    }

    /// Right side: properties of the selection, or of the board.
    pub fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            ui.label(RichText::new("Open a project to start.").weak());
            return;
        };
        let st = &*self.storage;
        let mut actions = Vec::new();
        let mut rename: Option<(BoardId, String)> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let selected = self.selected;
                // Child-board names live in the manifest; read them before borrowing the board.
                let child_name =
                    selected
                        .and_then(|id| p.loaded_board(cur)?.widget(id))
                        .and_then(|w| match w.kind {
                            WidgetKind::Board { board } => Some((board, p.board_name(board).to_owned())),
                            _ => None,
                        });

                let Some(board) = p.board(cur, st) else { return };
                // Edit a copy and write back only on change, so merely selecting
                // something doesn't mark its chunk dirty.
                let original = selected.and_then(|id| board.widget(id).cloned());

                match original.clone() {
                    Some(mut edited) => {
                        let w = &mut edited;
                        ui.label(
                            RichText::new(w.kind_name().to_uppercase())
                                .small()
                                .strong()
                                .color(Color32::from_gray(150)),
                        );
                        ui.separator();
                        let mut rect = w.rect;
                        let mut moved = false;
                        egui::Grid::new("geom")
                            .num_columns(4)
                            .spacing([6.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("X");
                                moved |= ui.add(egui::DragValue::new(&mut rect.min.x).speed(1.0)).changed();
                                ui.label("Y");
                                moved |= ui.add(egui::DragValue::new(&mut rect.min.y).speed(1.0)).changed();
                                ui.end_row();
                                let (mut wd, mut ht) = (rect.width(), rect.height());
                                ui.label("W");
                                let cw = ui
                                    .add(
                                        egui::DragValue::new(&mut wd)
                                            .speed(1.0)
                                            .range(MIN_WIDGET_SIZE..=1e7),
                                    )
                                    .changed();
                                ui.label("H");
                                let ch = ui
                                    .add(
                                        egui::DragValue::new(&mut ht)
                                            .speed(1.0)
                                            .range(MIN_WIDGET_SIZE..=1e7),
                                    )
                                    .changed();
                                ui.end_row();
                                if moved {
                                    rect = board_core::Rect::from_min_size(rect.min, w.rect.size());
                                }
                                if cw || ch {
                                    rect = board_core::Rect::from_min_size(rect.min, V2::new(wd, ht));
                                    moved = true;
                                }
                            });
                        let id = w.id;
                        if moved {
                            w.rect = rect;
                        }
                        ui.add_space(6.0);

                        match &mut w.kind {
                            WidgetKind::Note { text, color: c } => {
                                ui.label("Text");
                                ui.add(
                                    egui::TextEdit::multiline(text)
                                        .desired_rows(6)
                                        .desired_width(f32::INFINITY),
                                );
                                ui.label("Colour");
                                ui.horizontal_wrapped(|ui| {
                                    for pc in palette::NOTE_COLORS {
                                        let (r, resp) = ui.allocate_exact_size(
                                            egui::vec2(22.0, 22.0),
                                            egui::Sense::click(),
                                        );
                                        ui.painter().rect_filled(r, 4.0, color(pc));
                                        if *c == pc {
                                            ui.painter().rect_stroke(
                                                r,
                                                4.0,
                                                (2.0, Color32::WHITE),
                                                egui::StrokeKind::Outside,
                                            );
                                        }
                                        if resp.clicked() {
                                            *c = pc;
                                        }
                                    }
                                });
                            }
                            WidgetKind::Text {
                                text,
                                font_size,
                                color: c,
                            } => {
                                ui.label("Text");
                                ui.add(
                                    egui::TextEdit::multiline(text)
                                        .desired_rows(4)
                                        .desired_width(f32::INFINITY),
                                );
                                ui.add(
                                    egui::Slider::new(font_size, 8.0..=200.0)
                                        .text("size")
                                        .logarithmic(true),
                                );
                                let mut rgb = [c.0[0], c.0[1], c.0[2]];
                                ui.horizontal(|ui| {
                                    ui.label("Colour");
                                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                                        c.0 = [rgb[0], rgb[1], rgb[2], 255];
                                    }
                                });
                            }
                            WidgetKind::Image { px_w, px_h, .. } => {
                                ui.label(format!("{px_w} × {px_h} px"));
                                if ui.button("Reset to original aspect").clicked() {
                                    let h = w.rect.width() * *px_h as f64 / (*px_w).max(1) as f64;
                                    w.rect = board_core::Rect::from_min_size(
                                        w.rect.min,
                                        V2::new(w.rect.width(), h),
                                    );
                                    moved = true;
                                }
                            }
                            WidgetKind::Board { board: child } => {
                                if let Some((_, name)) = &child_name {
                                    let mut name = name.clone();
                                    ui.label("Name");
                                    if ui.text_edit_singleline(&mut name).changed() {
                                        rename = Some((*child, name));
                                    }
                                }
                                if ui.button("Open board").clicked() {
                                    actions.push(Action::OpenBoard(*child));
                                }
                            }
                        }
                        if original.as_ref() != Some(&*w) {
                            if let Some(dst) = board.widget_mut(id) {
                                *dst = w.clone();
                            }
                            if moved {
                                board.update_geometry(id, st);
                            }
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.button("Bring to front").clicked() {
                                actions.push(Action::BringToFront(id));
                            }
                            if ui
                                .button(RichText::new("Delete").color(Color32::from_rgb(240, 120, 120)))
                                .clicked()
                            {
                                actions.push(Action::Delete(id));
                            }
                        });
                    }
                    None => {
                        ui.label(
                            RichText::new("BOARD")
                                .small()
                                .strong()
                                .color(Color32::from_gray(150)),
                        );
                        ui.separator();
                        egui::Grid::new("board-info")
                            .num_columns(2)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("Widgets");
                                ui.label(board.widget_count().to_string());
                                ui.end_row();
                                ui.label("Chunks");
                                ui.label(format!(
                                    "{} loaded / {} stored",
                                    board.loaded_chunks(),
                                    board.indexed_chunks()
                                ));
                                ui.end_row();
                                ui.label("Chunk size");
                                ui.label(format!("{} units", board.chunk_size()));
                                ui.end_row();
                                ui.label("Zoom");
                                ui.label(format!("{:.1}%", board.camera.zoom * 100.0));
                                ui.end_row();
                            });
                        ui.add_space(8.0);
                        ui.label(RichText::new("Select a widget to edit it.").weak());
                        ui.add_space(16.0);
                        ui.collapsing("Load test", |ui| {
                            ui.label(
                                RichText::new(
                                    "Scatter generated notes around the view to try the chunked renderer.",
                                )
                                .small()
                                .weak(),
                            );
                            ui.horizontal_wrapped(|ui| {
                                for n in [1_000, 10_000, 100_000] {
                                    if ui.button(format!("+{n}")).clicked() {
                                        actions.push(Action::Generate(n));
                                    }
                                }
                            });
                            if cfg!(target_arch = "wasm32") {
                                ui.label(
                                    RichText::new(
                                        "Browser storage holds ~5 MB, so large tests won't be saved there.",
                                    )
                                    .small()
                                    .weak(),
                                );
                            }
                        });
                    }
                }
            });

        if let Some((b, name)) = rename {
            p.rename_board(b, &name);
        }
        self.actions.extend(actions);
    }

    /// Top bar: breadcrumb of nested boards and add-widget buttons.
    pub fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if let (Some(p), Some(cur)) = (&self.project, self.current) {
                let path = p.path(cur);
                for (i, b) in path.iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new("›").color(Color32::from_gray(110)));
                    }
                    let last = i + 1 == path.len();
                    let text = RichText::new(p.board_name(*b));
                    let text = if last {
                        text.strong()
                    } else {
                        text.color(Color32::from_gray(160))
                    };
                    if ui.add(egui::Button::new(text).frame(false)).clicked() && !last {
                        self.actions.push(Action::OpenBoard(*b));
                    }
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .button("Fit")
                    .on_hover_text("Fit everything in view (F)")
                    .clicked()
                {
                    self.actions.push(Action::FitView);
                }
                ui.separator();
                if ui.button("+ Board").on_hover_text("Nested board (B)").clicked() {
                    self.actions.push(Action::Add(NewWidget::Board, None));
                }
                if ui
                    .button("+ Image")
                    .on_hover_text("Pick an image, or drop files onto the board")
                    .clicked()
                {
                    self.actions.push(Action::PickImage(None));
                }
                if ui.button("+ Note").on_hover_text("Sticky note (N)").clicked() {
                    self.actions.push(Action::Add(NewWidget::Note, None));
                }
                if ui.button("+ Text").on_hover_text("Text (T)").clicked() {
                    self.actions.push(Action::Add(NewWidget::Text, None));
                }
            });
        });
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let small = |s: String| RichText::new(s).small().color(Color32::from_gray(140));
            if let Some((msg, _)) = &self.message {
                ui.label(RichText::new(msg).small().color(Color32::from_rgb(240, 200, 120)));
                ui.separator();
            }
            let dt = ui.input(|i| i.stable_dt) * 1000.0;
            let s = self.stats;
            ui.label(small(format!("{dt:.1} ms")));
            ui.separator();
            ui.label(small(format!("{} widgets drawn", s.widgets)));
            if s.lod_chunks > 0 {
                ui.label(small(format!("· {} chunks as previews", s.lod_chunks)));
            }
            if s.nested > 0 {
                ui.label(small(format!("· {} nested boards", s.nested)));
            }
            if let Some(p) = &self.project {
                let chunks: usize = p.loaded_boards().map(|b| b.loaded_chunks()).sum();
                ui.separator();
                ui.label(small(format!(
                    "{} boards in memory · {chunks} chunks · {} textures",
                    p.loaded_boards().count(),
                    self.textures.len()
                )));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(small(self.storage.location()));
            });
        });
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.dialog else { return };
        let mut close = false;
        let mut confirmed = false;
        let title = match dialog {
            Dialog::RenameProject { .. } | Dialog::RenameBoard { .. } => "Rename",
            Dialog::DeleteProject { .. } => "Delete project",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, -80.0))
            .show(ctx, |ui| {
                match dialog {
                    Dialog::RenameProject { name, .. } | Dialog::RenameBoard { name, .. } => {
                        let r = ui.text_edit_singleline(name);
                        r.request_focus();
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            confirmed = true;
                        }
                    }
                    Dialog::DeleteProject { name, .. } => {
                        ui.label(format!(
                            "Delete \"{name}\" and everything in it?\nThis can't be undone."
                        ));
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let ok = if matches!(dialog, Dialog::DeleteProject { .. }) {
                        "Delete"
                    } else {
                        "Rename"
                    };
                    if ui.button(ok).clicked() {
                        confirmed = true;
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        close = true;
                    }
                });
            });

        if confirmed {
            match self.dialog.take() {
                Some(Dialog::RenameProject { id, name }) => {
                    let name = name.trim().to_owned();
                    if !name.is_empty() {
                        self.index.rename(id, &name);
                        if let Some(p) = &mut self.project
                            && p.id() == id
                        {
                            let root = p.root();
                            p.rename_board(root, &name);
                        } else if let Some(mut p) = Project::load(id, &*self.storage) {
                            let root = p.root();
                            p.rename_board(root, &name);
                            let _ = p.save(&mut *self.storage);
                        }
                        self.flush();
                    }
                }
                Some(Dialog::RenameBoard { id, name }) => {
                    let name = name.trim().to_owned();
                    if let Some(p) = &mut self.project
                        && !name.is_empty()
                    {
                        if id == p.root() {
                            let pid = p.id();
                            self.index.rename(pid, &name);
                        }
                        p.rename_board(id, &name);
                    }
                }
                Some(Dialog::DeleteProject { id, .. }) => self.delete_project(id),
                None => {}
            }
        } else if close {
            self.dialog = None;
        }
    }
}

fn project_menu(r: &egui::Response, id: board_core::ProjectId, name: &str, actions: &mut Vec<Action>) {
    r.context_menu(|ui| {
        if ui.button("Open").clicked() {
            actions.push(Action::OpenProject(id));
        }
        if ui.button("Rename…").clicked() {
            actions.push(Action::Dialog(Dialog::RenameProject {
                id,
                name: name.to_owned(),
            }));
        }
        if ui.button("Delete…").clicked() {
            actions.push(Action::Dialog(Dialog::DeleteProject {
                id,
                name: name.to_owned(),
            }));
        }
    });
}

fn board_tree(
    ui: &mut egui::Ui,
    p: &Project,
    b: BoardId,
    current: Option<BoardId>,
    actions: &mut Vec<Action>,
) {
    let Some(meta) = p.meta(b) else { return };
    let label = meta.name.clone();
    let item = |ui: &mut egui::Ui, actions: &mut Vec<Action>| {
        let r = ui.selectable_label(current == Some(b), label.clone());
        if r.clicked() || r.double_clicked() {
            actions.push(Action::OpenBoard(b));
        }
        r.context_menu(|ui| {
            if ui.button("Open").clicked() {
                actions.push(Action::OpenBoard(b));
            }
            if ui.button("Rename…").clicked() {
                actions.push(Action::Dialog(Dialog::RenameBoard {
                    id: b,
                    name: meta.name.clone(),
                }));
            }
            if ui.button("Delete").clicked() {
                actions.push(Action::DeleteBoard(b));
            }
        });
    };

    if meta.children.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            item(ui, actions);
        });
    } else {
        let id = ui.make_persistent_id(("board", b.0));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
            .show_header(ui, |ui| item(ui, actions))
            .body(|ui| {
                for c in &meta.children {
                    board_tree(ui, p, *c, current, actions);
                }
            });
    }
}
