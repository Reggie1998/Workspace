//! Side panels, toolbar, status bar, dialogs and the quick switcher.

use board_core::{
    FileKind, MIN_WIDGET_SIZE, V2, WidgetKind,
    storage::{file_name, join, parent, stem},
};
use eframe::egui::{self, Color32, RichText};

use crate::app::{Action, Dialog, NewWidget, View, WorkspaceApp};
use crate::canvas::color_swatches;

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().strong().color(Color32::from_gray(150)));
}

/// How a file is listed: notes without `.md`, like Obsidian.
fn display_name(path: &str) -> &str {
    if path.ends_with(".md") || path.ends_with(".canvas") { stem(path) } else { file_name(path) }
}

fn badge(kind: FileKind, path: &str) -> Option<String> {
    match kind {
        FileKind::Note => None,
        FileKind::Canvas => Some("CANVAS".into()),
        _ => Some(board_core::storage::extension(path).to_uppercase()),
    }
}

impl WorkspaceApp {
    /// Left side: the vault's files and folders.
    pub fn explorer(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let mut actions = Vec::new();
        ui.horizontal(|ui| {
            let name = RichText::new(&self.vault_name).strong();
            #[cfg(not(target_arch = "wasm32"))]
            ui.menu_button(name, |ui| {
                ui.label(RichText::new(self.storage.location()).small().weak());
                ui.separator();
                for v in self.config.vaults.iter().take(8) {
                    if ui.button(v).clicked() {
                        actions.push(Action::OpenVault(v.clone()));
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Open folder as vault…").clicked() {
                    actions.push(Action::OpenVaultPicker);
                    ui.close();
                }
            });
            #[cfg(target_arch = "wasm32")]
            ui.label(name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(RichText::new("+").strong(), |ui| folder_menu(ui, "", &mut actions))
                    .response
                    .on_hover_text("New note, board or folder");
            });
        });
        ui.separator();

        let current = self.view.path().map(str::to_owned);
        let mut toggles = Vec::new();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            self.bookmarks(ui, current.as_deref(), &mut actions);
            self.tree(ui, "", 0, current.as_deref(), &mut actions, &mut toggles);
            // Right-click on empty space below the tree.
            let rest = ui.allocate_response(ui.available_size().max(egui::vec2(1.0, 40.0)), egui::Sense::click());
            rest.context_menu(|ui| folder_menu(ui, "", &mut actions));
        });
        for (dir, open) in toggles {
            self.vault.set_folder_open(&dir, open);
        }
        self.actions.extend(actions);
    }

    /// Bookmarked files and folders, above the tree (shared with Obsidian's bookmarks).
    fn bookmarks(&self, ui: &mut egui::Ui, current: Option<&str>, actions: &mut Vec<Action>) {
        let marks = self.vault.bookmarks.list();
        if marks.is_empty() {
            return;
        }
        egui::CollapsingHeader::new(RichText::new("Bookmarks").strong())
            .id_salt("bookmarks")
            .default_open(true)
            .show_unindented(ui, |ui| {
                let mut group: Option<&str> = None;
                for b in &marks {
                    if b.group.as_deref() != group {
                        group = b.group.as_deref();
                        if let Some(g) = group {
                            ui.horizontal(|ui| {
                                ui.add_space(14.0);
                                ui.label(RichText::new(g).small().color(Color32::from_gray(140)));
                            });
                        }
                    }
                    let exists = if b.folder { self.vault.is_folder(&b.path) } else { self.vault.contains(&b.path) };
                    let name = b.title.clone().unwrap_or_else(|| {
                        if b.folder { file_name(&b.path).to_owned() } else { display_name(&b.path).to_owned() }
                    });
                    let text = if exists { RichText::new(name) } else { RichText::new(name).weak().strikethrough() };
                    let r = ui
                        .horizontal(|ui| {
                            ui.add_space(if group.is_some() { 28.0 } else { 14.0 });
                            let r = ui.add(
                                egui::Button::selectable(current == Some(b.path.as_str()), text)
                                    .frame_when_inactive(false)
                                    .sense(egui::Sense::click_and_drag()),
                            );
                            let tag = if b.folder {
                                Some("FOLDER".to_owned())
                            } else {
                                self.vault.kind(&b.path).and_then(|k| badge(k, &b.path))
                            };
                            if let Some(t) = tag {
                                ui.label(RichText::new(t).size(9.0).color(Color32::from_gray(120)));
                            }
                            r
                        })
                        .inner;
                    if !b.folder && exists {
                        r.dnd_set_drag_payload(b.path.clone());
                    }
                    if r.clicked() && exists {
                        actions.push(if b.folder { Action::ShowFolder(b.path.clone()) } else { Action::Open(b.path.clone()) });
                    }
                    let hover = if exists { b.path.clone() } else { format!("{} (not found)", b.path) };
                    r.on_hover_text(hover).context_menu(|ui| {
                        if exists {
                            let label = if b.folder { "Show in tree" } else { "Open" };
                            if ui.button(label).clicked() {
                                actions.push(if b.folder {
                                    Action::ShowFolder(b.path.clone())
                                } else {
                                    Action::Open(b.path.clone())
                                });
                                ui.close();
                            }
                        }
                        if ui.button("Remove bookmark").clicked() {
                            actions.push(Action::Bookmark { path: b.path.clone(), on: false });
                            ui.close();
                        }
                    });
                }
            });
        ui.add_space(4.0);
        ui.separator();
    }

    fn tree(
        &self,
        ui: &mut egui::Ui,
        dir: &str,
        depth: usize,
        current: Option<&str>,
        actions: &mut Vec<Action>,
        toggles: &mut Vec<(String, bool)>,
    ) {
        let (dirs, files) = self.vault.children(dir);
        let indent = depth as f32 * 14.0;
        for d in dirs {
            let open = self.vault.state.open_folders.contains(d);
            let r = ui
                .horizontal(|ui| {
                    ui.add_space(indent);
                    let r = ui.add(
                        egui::Button::selectable(false, format!("    {}", file_name(d))).frame_when_inactive(false),
                    );
                    let at = egui::pos2(r.rect.min.x + 9.0, r.rect.center().y);
                    chevron(ui.painter(), at, if open { Dir::Down } else { Dir::Right }, Color32::from_gray(150));
                    r
                })
                .inner;
            if r.clicked() {
                toggles.push((d.clone(), !open));
            }
            r.context_menu(|ui| {
                folder_menu(ui, d, actions);
                ui.separator();
                bookmark_button(ui, d, self.vault.bookmarks.contains(d), actions);
                item_menu(ui, d, actions);
            });
            if open {
                self.tree(ui, d, depth + 1, current, actions, toggles);
            }
        }
        for f in files {
            let kind = self.vault.kind(f).unwrap_or(FileKind::Other);
            let r = ui
                .horizontal(|ui| {
                    ui.add_space(indent + 14.0);
                    let r = ui.add(
                        egui::Button::selectable(current == Some(f.as_str()), display_name(f))
                            .frame_when_inactive(false)
                            .sense(egui::Sense::click_and_drag()),
                    );
                    if let Some(b) = badge(kind, f) {
                        ui.label(RichText::new(b).size(9.0).color(Color32::from_gray(120)));
                    }
                    r
                })
                .inner;
            r.dnd_set_drag_payload(f.clone());
            if r.clicked() {
                actions.push(Action::Open(f.clone()));
            }
            let r = r.on_hover_text(f.as_str());
            r.context_menu(|ui| {
                if ui.button("Open").clicked() {
                    actions.push(Action::Open(f.clone()));
                    ui.close();
                }
                if matches!(self.view, View::Board(_)) && ui.button("Add to current board").clicked() {
                    actions.push(Action::AddFile { path: f.clone(), at: None });
                    ui.close();
                }
                if ui.button("Copy link").clicked() {
                    let link = self.vault.link_text(f);
                    let embed = if kind == FileKind::Image { "!" } else { "" };
                    ui.ctx().copy_text(format!("{embed}[[{link}]]"));
                    ui.close();
                }
                bookmark_button(ui, f, self.vault.bookmarks.contains(f), actions);
                ui.separator();
                item_menu(ui, f, actions);
            });
        }
    }

    /// Right side: the open note's outline and backlinks, or the board selection.
    pub fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.view.clone() {
            View::Note(_) => self.note_inspector(ui),
            View::Board(_) => self.board_inspector(ui),
            View::Image(p) | View::File(p) => {
                heading(ui, "FILE");
                ui.label(&p);
                let links = self.vault.backlinks(&p, &*self.storage);
                self.backlinks_list(ui, &links);
            }
            View::Empty => {}
        });
    }

    fn backlinks_list(&mut self, ui: &mut egui::Ui, links: &[(String, usize)]) {
        ui.add_space(10.0);
        heading(ui, &format!("LINKED MENTIONS ({})", links.len()));
        ui.separator();
        if links.is_empty() {
            ui.label(RichText::new("Nothing links here yet.").weak());
        }
        for (path, n) in links {
            let label = if *n > 1 { format!("{}  ×{n}", display_name(path)) } else { display_name(path).to_owned() };
            if ui.link(label).on_hover_text(path.as_str()).clicked() {
                self.actions.push(Action::Open(path.clone()));
            }
        }
    }

    fn note_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(note) = self.note.as_mut() else { return };
        heading(ui, "OUTLINE");
        ui.separator();
        let outline = crate::markdown::outline(note.blocks());
        if outline.is_empty() {
            ui.label(RichText::new("No headings").weak());
        }
        for (level, title) in outline {
            ui.horizontal(|ui| {
                ui.add_space((level.saturating_sub(1)) as f32 * 12.0);
                if ui.link(&title).clicked() {
                    note.editing = false;
                    note.scroll_to = Some(title.clone());
                }
            });
        }
        let links = note.backlinks.clone();
        self.backlinks_list(ui, &links);
    }

    fn board_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(cur) = self.current_board() else { return };
        let selected = self.selected;
        let selected_edge = self.selected_edge.clone();
        let mut actions = Vec::new();
        let mut recolor = None;
        let Some(board) = self.vault.board(cur, &*self.storage, &mut self.ids) else { return };

        if let Some(eid) = selected_edge
            && let Some(edge) = board.edge(&eid).cloned()
        {
            heading(ui, "CONNECTION");
            ui.separator();
            let mut e = edge.clone();
            let mut label = e.label.clone().unwrap_or_default();
            ui.label("Label");
            if ui.text_edit_singleline(&mut label).changed() {
                e.label = (!label.is_empty()).then_some(label);
            }
            ui.checkbox(&mut e.from_arrow, "Arrow at start");
            ui.checkbox(&mut e.to_arrow, "Arrow at end");
            ui.label("Colour");
            ui.horizontal(|ui| {
                let current = e.color.clone();
                color_swatches(ui, current.as_deref(), |c| e.color = c);
            });
            if (e.label != edge.label || e.from_arrow != edge.from_arrow || e.to_arrow != edge.to_arrow || e.color != edge.color)
                && let Some(dst) = board.edge_mut(&eid)
            {
                *dst = e;
            }
            ui.add_space(8.0);
            if ui.button("Delete connection").clicked() {
                actions.push(Action::DeleteEdge(eid));
            }
            self.actions.extend(actions);
            return;
        }

        let Some(original) = selected.and_then(|id| board.widget(id).cloned()) else {
            heading(ui, "BOARD");
            ui.separator();
            ui.label(RichText::new(board.path.as_str()).weak());
            ui.label(format!("{} items, {} connections", board.widget_count(), board.edges().len()));
            ui.add_space(8.0);
            ui.label(RichText::new("Double-click empty space: new card\nDrag a file from the left onto the board\nPaste or drop images\nDrag a dot on a selected item to connect it\nN card · T text · G group · F fit · Esc back").weak().small());
            return;
        };

        heading(ui, &original.kind_name().to_uppercase());
        ui.separator();
        // Edit a copy and write back only on change, so merely selecting
        // something doesn't mark the board as changed.
        let mut w = original.clone();
        let mut rect = w.rect;
        egui::Grid::new("geom").num_columns(4).spacing([6.0, 4.0]).show(ui, |ui| {
            let mut moved = false;
            ui.label("X");
            moved |= ui.add(egui::DragValue::new(&mut rect.min.x).speed(1.0)).changed();
            ui.label("Y");
            moved |= ui.add(egui::DragValue::new(&mut rect.min.y).speed(1.0)).changed();
            ui.end_row();
            let (mut wd, mut ht) = (w.rect.width(), w.rect.height());
            ui.label("W");
            let cw = ui.add(egui::DragValue::new(&mut wd).speed(1.0).range(MIN_WIDGET_SIZE..=1e7)).changed();
            ui.label("H");
            let ch = ui.add(egui::DragValue::new(&mut ht).speed(1.0).range(MIN_WIDGET_SIZE..=1e7)).changed();
            ui.end_row();
            if moved || cw || ch {
                w.rect = board_core::Rect::from_min_size(rect.min, V2::new(wd, ht));
            }
        });
        ui.add_space(6.0);
        ui.label("Colour");
        ui.horizontal(|ui| {
            color_swatches(ui, w.color.as_deref(), |c| recolor = Some(c));
        });
        if let Some(c) = recolor {
            w.color = c;
        }
        ui.add_space(6.0);

        match &mut w.kind {
            WidgetKind::Card { text } => {
                ui.label("Text (markdown)");
                ui.add(egui::TextEdit::multiline(text).desired_rows(8).desired_width(f32::INFINITY));
            }
            WidgetKind::Label { text, font_size } => {
                ui.label("Text");
                ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    ui.label("Size");
                    ui.add(egui::DragValue::new(font_size).range(6.0..=2000.0).speed(0.5));
                });
            }
            WidgetKind::Group { label } => {
                ui.label("Label");
                ui.text_edit_singleline(label);
            }
            WidgetKind::Link { url } => {
                ui.label("URL");
                ui.text_edit_singleline(url);
                if ui.button("Open in browser").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url.clone()));
                }
            }
            WidgetKind::File { path, .. } | WidgetKind::Image { path } | WidgetKind::Board { path } => {
                ui.label(RichText::new(path.as_str()).weak());
                if ui.button("Open").clicked() {
                    actions.push(match &original.kind {
                        WidgetKind::Board { .. } => Action::Enter(path.clone()),
                        _ => Action::Open(path.clone()),
                    });
                }
            }
            WidgetKind::Other { kind } => {
                ui.label(RichText::new(format!("A \"{kind}\" node. It's kept as is.")).weak());
            }
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Bring to front").clicked() {
                actions.push(Action::BringToFront(w.id));
            }
            if ui.button("Remove").on_hover_text("Removes it from this board (files stay)").clicked() {
                actions.push(Action::Delete(w.id));
            }
        });

        if w.rect != original.rect || w.kind != original.kind || w.color != original.color {
            let id = w.id;
            if let Some(dst) = board.widget_mut(id) {
                dst.rect = w.rect;
                dst.kind = w.kind;
                dst.color = w.color;
            }
            board.update_geometry(id);
        }
        self.actions.extend(actions);
    }

    pub fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(self.can_go_back(), |ui| {
                if arrow_button(ui, Dir::Left).on_hover_text("Back (Alt+Left)").clicked() {
                    self.actions.push(Action::Back);
                }
            });
            ui.add_enabled_ui(self.can_go_forward(), |ui| {
                if arrow_button(ui, Dir::Right).on_hover_text("Forward (Alt+Right)").clicked() {
                    self.actions.push(Action::Forward);
                }
            });
            ui.separator();

            // Breadcrumb: the folders, then any boards we stepped through.
            if let Some(path) = self.view.path().map(str::to_owned) {
                let dir = parent(&path);
                for part in dir.split('/').filter(|p| !p.is_empty()) {
                    ui.label(RichText::new(part).weak());
                    ui.label(RichText::new("/").weak());
                }
                let trail = self.trail.clone();
                for (i, b) in trail.iter().enumerate() {
                    if ui.link(display_name(b)).clicked() {
                        // Step back out to that level.
                        for _ in i..trail.len() {
                            self.actions.push(Action::GoUp);
                        }
                    }
                    ui.label(RichText::new("›").weak());
                }
                ui.label(RichText::new(display_name(&path)).strong());
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Search").on_hover_text("Find a file (Ctrl+O)").clicked() {
                    self.actions.push(Action::QuickSwitcher);
                }
                if self.current_board().is_some() {
                    ui.separator();
                    if ui.button("Fit").on_hover_text("Zoom to fit (F)").clicked() {
                        self.actions.push(Action::FitView);
                    }
                    let s = self.config.snap;
                    let label = if s.grid { format!("Snap {}", fmt_units(s.grid_size)) } else { "Snap".to_owned() };
                    ui.menu_button(label, |ui| self.snap_menu(ui))
                        .response
                        .on_hover_text("Alignment guides and grid snapping");
                    if ui.button("Group").on_hover_text("G").clicked() {
                        self.actions.push(Action::Add(NewWidget::Group, None));
                    }
                    if ui.button("Board").on_hover_text("A new board file, shown on this one").clicked() {
                        self.actions.push(Action::Add(NewWidget::Board, None));
                    }
                    if ui.button("Image").on_hover_text("Or paste / drop images").clicked() {
                        self.actions.push(Action::PickImage(None));
                    }
                    if ui.button("Note").on_hover_text("A new note file, shown on this board").clicked() {
                        self.actions.push(Action::Add(NewWidget::Note, None));
                    }
                    if ui.button("Text").on_hover_text("T").clicked() {
                        self.actions.push(Action::Add(NewWidget::Text, None));
                    }
                    if ui.button("Card").on_hover_text("N").clicked() {
                        self.actions.push(Action::Add(NewWidget::Card, None));
                    }
                }
            });
        });
    }

    /// Guides on or off, grid snapping on or off, and the grid size.
    fn snap_menu(&mut self, ui: &mut egui::Ui) {
        use crate::snap::{GRID_PRESETS, MAX_GRID, MIN_GRID};
        let mut s = self.config.snap;
        ui.checkbox(&mut s.guides, "Align with other items")
            .on_hover_text("Snap to other items' edges and centres, and show guide lines");
        ui.checkbox(&mut s.grid, "Snap to grid");
        ui.add_enabled_ui(s.grid, |ui| {
            ui.horizontal(|ui| {
                ui.label("Grid size");
                ui.add(egui::DragValue::new(&mut s.grid_size).range(MIN_GRID..=MAX_GRID).speed(0.5).max_decimals(1));
            });
            ui.horizontal(|ui| {
                for p in GRID_PRESETS {
                    if ui.selectable_label(s.grid_size == p, fmt_units(p)).clicked() {
                        s.grid_size = p;
                    }
                }
            });
        });
        ui.separator();
        ui.label(RichText::new("Hold Ctrl while dragging to place freely.").weak());
        if s != self.config.snap {
            self.config.snap = s;
            crate::save_config(&self.config);
        }
    }

    pub fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some((msg, _)) = &self.message {
                ui.label(RichText::new(msg).color(Color32::from_rgb(230, 200, 120)));
            } else if let Some(b) = self.current_board().and_then(|b| self.vault.loaded_board(b)) {
                ui.label(
                    RichText::new(format!(
                        "{:.0}%  ·  {} items  ·  drawn {}  ·  {} nested",
                        b.camera.zoom * 100.0,
                        b.widget_count(),
                        self.stats.widgets,
                        self.stats.nested,
                    ))
                    .small()
                    .weak(),
                );
            } else if let Some(n) = &self.note {
                let words = n.text.split_whitespace().count();
                ui.label(RichText::new(format!("{words} words")).small().weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let unsaved = self.vault.is_dirty() || self.note.as_ref().is_some_and(|n| n.dirty);
                ui.label(RichText::new(if unsaved { "saving…" } else { "saved" }).small().weak());
                ui.label(RichText::new(format!("{} files", self.vault.file_count())).small().weak());
            });
        });
    }

    pub fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_mut() else { return };
        let is_rename = matches!(dialog, Dialog::Rename { .. });
        let mut close = false;
        let mut confirm = false;
        let title = match dialog {
            Dialog::Rename { .. } => "Rename",
            Dialog::Trash { .. } => "Delete",
            Dialog::NewFolder { .. } => "New folder",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 120.0])
            .show(ctx, |ui| {
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                match dialog {
                    Dialog::Rename { path, name } | Dialog::NewFolder { dir: path, name } => {
                        if is_rename {
                            ui.label(RichText::new(path.as_str()).weak());
                        }
                        let r = ui.add(egui::TextEdit::singleline(name).desired_width(320.0));
                        if !r.has_focus() && !r.lost_focus() {
                            r.request_focus();
                        }
                        if r.lost_focus() && enter {
                            confirm = true;
                        }
                        if path.ends_with(".md") || path.ends_with(".canvas") {
                            ui.label(RichText::new("Links to it are updated everywhere.").small().weak());
                        }
                    }
                    Dialog::Trash { path } => {
                        ui.label(format!("Move \"{path}\" to the vault's .trash folder?"));
                        ui.label(RichText::new("You can restore it from there.").small().weak());
                        if enter {
                            confirm = true;
                        }
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        close = true;
                    }
                });
            });
        if confirm {
            match self.dialog.take() {
                Some(Dialog::Rename { path, name }) => self.rename(&path, &name),
                Some(Dialog::Trash { path }) => self.trash(&path),
                Some(Dialog::NewFolder { dir, name }) => {
                    let name = name.trim();
                    if !name.is_empty() {
                        let path = join(&dir, name);
                        match self.vault.create_folder(&path, &mut *self.storage) {
                            Ok(()) => self.vault.set_folder_open(&path, true),
                            Err(e) => self.notify(format!("Could not create {path}: {e}")),
                        }
                    }
                }
                None => {}
            }
        } else if close {
            self.dialog = None;
        }
    }

    /// Ctrl+O: type part of a name, Enter to open.
    pub fn quick_switcher(&mut self, ctx: &egui::Context) {
        let Some(sw) = self.switcher.as_mut() else { return };
        let q = sw.query.to_lowercase();
        let mut hits: Vec<(i32, &str)> = self
            .vault
            .files()
            .filter_map(|(p, _)| {
                let lp = p.to_lowercase();
                let name = display_name(&lp).to_owned();
                if q.is_empty() {
                    return Some((0, p));
                }
                let score = if name.starts_with(&q) {
                    3
                } else if name.contains(&q) {
                    2
                } else if subsequence(&q, &lp) {
                    1
                } else {
                    return None;
                };
                Some((score, p))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(b.1)));
        hits.truncate(30);
        let hits: Vec<String> = hits.into_iter().map(|(_, p)| p.to_owned()).collect();

        let (up, down, enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if down {
            sw.selected = (sw.selected + 1).min(hits.len().saturating_sub(1));
        }
        if up {
            sw.selected = sw.selected.saturating_sub(1);
        }
        sw.selected = sw.selected.min(hits.len().saturating_sub(1));
        let mut open = None;
        let mut create = false;
        egui::Window::new("Open file")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .fixed_size([460.0, 0.0])
            .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0])
            .show(ctx, |ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut sw.query)
                        .hint_text("Find a note, board or image…")
                        .desired_width(f32::INFINITY),
                );
                r.request_focus();
                if r.changed() {
                    sw.selected = 0;
                }
                ui.separator();
                for (i, p) in hits.iter().enumerate() {
                    let r = ui.add(
                        egui::Button::selectable(i == sw.selected, display_name(p)).frame_when_inactive(false),
                    );
                    if i == sw.selected {
                        r.scroll_to_me(None);
                    }
                    let r = r.on_hover_text(p.as_str());
                    if r.clicked() {
                        open = Some(p.clone());
                    }
                }
                if hits.is_empty() && !sw.query.trim().is_empty() {
                    ui.label(RichText::new(format!("Enter: create note \"{}\"", sw.query.trim())).weak());
                    create = enter;
                }
            });
        if enter && open.is_none() {
            open = hits.get(sw.selected).cloned();
        }
        if create {
            let name = sw.query.trim().to_owned();
            self.switcher = None;
            self.actions.push(Action::FollowLink { target: name, from: self.view.path().unwrap_or_default().to_owned() });
        } else if let Some(p) = open {
            self.switcher = None;
            self.actions.push(Action::Open(p));
        } else if esc {
            self.switcher = None;
        }
    }
}

#[derive(Clone, Copy)]
pub enum Dir {
    Left,
    Right,
    Down,
}

/// A small filled triangle (drawn, so it doesn't depend on font coverage).
pub fn chevron(painter: &egui::Painter, c: egui::Pos2, dir: Dir, color: Color32) {
    let s = 4.0;
    let pts = match dir {
        Dir::Right => vec![c + egui::vec2(-s * 0.6, -s), c + egui::vec2(s * 0.8, 0.0), c + egui::vec2(-s * 0.6, s)],
        Dir::Left => vec![c + egui::vec2(s * 0.6, -s), c + egui::vec2(-s * 0.8, 0.0), c + egui::vec2(s * 0.6, s)],
        Dir::Down => vec![c + egui::vec2(-s, -s * 0.6), c + egui::vec2(s, -s * 0.6), c + egui::vec2(0.0, s * 0.8)],
    };
    painter.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
}

/// A button showing a triangle.
fn arrow_button(ui: &mut egui::Ui, dir: Dir) -> egui::Response {
    let r = ui.add(egui::Button::new("").min_size(egui::vec2(24.0, 20.0)));
    let col = if ui.is_enabled() { Color32::from_gray(200) } else { Color32::from_gray(90) };
    chevron(ui.painter(), r.rect.center(), dir, col);
    r
}

fn subsequence(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    needle.chars().filter(|c| !c.is_whitespace()).all(|c| it.any(|h| h == c))
}

fn folder_menu(ui: &mut egui::Ui, dir: &str, actions: &mut Vec<Action>) {
    if ui.button("New note").clicked() {
        actions.push(Action::NewNote(dir.to_owned()));
        ui.close();
    }
    if ui.button("New board").clicked() {
        actions.push(Action::NewBoard(dir.to_owned()));
        ui.close();
    }
    if ui.button("New folder").clicked() {
        actions.push(Action::Dialog(Dialog::NewFolder { dir: dir.to_owned(), name: String::new() }));
        ui.close();
    }
}

fn bookmark_button(ui: &mut egui::Ui, path: &str, marked: bool, actions: &mut Vec<Action>) {
    if ui.button(if marked { "Remove bookmark" } else { "Bookmark" }).clicked() {
        actions.push(Action::Bookmark { path: path.to_owned(), on: !marked });
        ui.close();
    }
}

fn item_menu(ui: &mut egui::Ui, path: &str, actions: &mut Vec<Action>) {
    if ui.button("Rename…").clicked() {
        let name = if path.ends_with(".md") || path.ends_with(".canvas") { stem(path) } else { file_name(path) };
        actions.push(Action::Dialog(Dialog::Rename { path: path.to_owned(), name: name.to_owned() }));
        ui.close();
    }
    #[cfg(windows)]
    if ui.button("Show in Explorer").clicked() {
        actions.push(Action::Reveal(path.to_owned()));
        ui.close();
    }
    if ui.button("Delete").clicked() {
        actions.push(Action::Dialog(Dialog::Trash { path: path.to_owned() }));
        ui.close();
    }
}

/// A grid size for display: "20", "12.5".
fn fmt_units(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.1}") }
}
