//! The sidebar: what's pinned, and the vault's files with a box for every top folder.

use board_core::{
    FileKind,
    storage::{extension, file_name, parent},
};
use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, RichText, Stroke, pos2, vec2};

use crate::app::{Action, CanvasItem, TaskSeed, View, WorkspaceApp};
use crate::panels::{bookmark_button, display_name, folder_menu, item_menu, place_buttons, sort_button};
use crate::theme;

/// What a file tree row carries while it's dragged: onto a folder to move it there,
/// between rows to reorder, or (a file) onto the board to show it there.
#[derive(Clone, Debug)]
pub struct TreeDrag {
    pub path: String,
    pub folder: bool,
}

/// A row of the file tree as drawn this frame, for working out where a drag would drop.
struct TreeRow {
    rect: egui::Rect,
    path: String,
    folder: bool,
    open: bool,
    /// Left edge of the row's text, where a drop line starts.
    indent_x: f32,
}

/// Where a dragged tree entry would go.
struct TreeTarget {
    dir: String,
    before: Option<String>,
    /// A line between rows (y), or a folder row (or empty space) to highlight.
    line: Option<(f32, f32)>,
    highlight: Option<egui::Rect>,
}

/// Hovering a closed folder this long while dragging unfolds it.
const SPRING_OPEN_SECS: f64 = 0.6;

/// How tall a row is, and the head of a folder's box.
const ROW: f32 = 29.0;
const HEAD: f32 = 34.0;
/// Where rows start, and how much further in each level is.
const PAD: f32 = 10.0;
const INDENT: f32 = 16.0;
/// Letters sit a little above the middle of their line.
pub const LOWER: f32 = 1.5;
/// At most this many files are listed while searching.
const FOUND: usize = 80;

/// The little arrow before a folder; files next to folders keep its place free.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    No,
    Blank,
    Closed,
    Open,
}

struct Row<'a> {
    name: &'a str,
    /// Small, at the right: how many files are in a folder, or where a file is.
    note: String,
    icon: Icon,
    turn: Turn,
    pad: f32,
    bold: bool,
    selected: bool,
    /// Pinned, but no longer there.
    gone: bool,
    /// The top of a folder's box.
    head: Option<CornerRadius>,
}

impl<'a> Row<'a> {
    fn new(name: &'a str, icon: Icon, turn: Turn, pad: f32) -> Self {
        Self { name, note: String::new(), icon, turn, pad, bold: false, selected: false, gone: false, head: None }
    }

    fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let h = if self.head.is_some() { HEAD } else { ROW };
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::click_and_drag());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, self.selected, self.name));
        if !ui.is_rect_visible(rect) {
            return r;
        }
        let p = ui.painter();
        if let Some(round) = self.head {
            p.rect_filled(rect, round, theme::BOX_HEAD);
        }
        let round = self.head.unwrap_or_default();
        if self.selected {
            p.rect_filled(rect, round, theme::SELECTED);
        } else if r.hovered() || r.has_focus() {
            p.rect_filled(rect, round, Color32::from_white_alpha(12));
        }
        let (y, mut x) = (rect.center().y, rect.left() + self.pad);
        if self.turn != Turn::No {
            if matches!(self.turn, Turn::Closed | Turn::Open) {
                arrow(p, pos2(x + 6.0, y), self.turn == Turn::Open);
            }
            x += 20.0;
        }
        self.icon.paint(p, pos2(x + 8.5, y), self.selected.then_some(Color32::WHITE));
        x += 25.0;
        let mut right = rect.right() - 12.0;
        if !self.note.is_empty() {
            let ink = if self.selected { Color32::WHITE } else { theme::muted() };
            let mut job = egui::text::LayoutJob::simple_singleline(self.note, FontId::proportional(13.0), ink);
            job.wrap = egui::text::TextWrapping::truncate_at_width(((right - x) * 0.45).max(20.0));
            let g = p.layout_job(job);
            right -= g.size().x;
            p.galley(pos2(right, y - g.size().y / 2.0 + LOWER), g, ink);
            right -= 8.0;
        }
        let ink = if self.selected { Color32::WHITE } else if self.gone { theme::muted() } else { theme::text() };
        let font = if self.bold { FontId::new(15.0, theme::bold()) } else { FontId::proportional(15.0) };
        let mut format = egui::TextFormat::simple(font, ink);
        if self.gone {
            format.strikethrough = Stroke::new(1.0, ink);
        }
        let mut job = egui::text::LayoutJob::single_section(self.name.to_owned(), format);
        job.wrap = egui::text::TextWrapping::truncate_at_width((right - x).max(10.0));
        let g = p.layout_job(job);
        p.galley(pos2(x, y - g.size().y / 2.0 + LOWER), g, ink);
        r
    }
}

/// What kind of thing a row is, as a small line drawing.
#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Folder,
    Note,
    Board,
    Image,
    Page,
    Base,
    Other,
}

impl Icon {
    fn of(kind: FileKind, path: &str) -> Self {
        match kind {
            FileKind::Note => Icon::Note,
            FileKind::Canvas => Icon::Board,
            FileKind::Image => Icon::Image,
            _ => match extension(path).as_str() {
                "html" | "htm" => Icon::Page,
                "base" => Icon::Base,
                _ => Icon::Other,
            },
        }
    }

    fn paint(self, p: &egui::Painter, center: Pos2, ink: Option<Color32>) {
        let amber = Color32::from_rgb(229, 184, 102);
        let color = ink.unwrap_or(match self {
            Icon::Folder => Color32::from_gray(208),
            Icon::Note | Icon::Other => Color32::from_gray(168),
            Icon::Board => Color32::from_rgb(130, 180, 255),
            Icon::Image => Color32::from_rgb(143, 207, 159),
            Icon::Page | Icon::Base => amber,
        });
        let stroke = Stroke::new(1.3, color);
        // Drawn on a grid of 16.
        let at = |(x, y): (f32, f32)| center + vec2(x - 8.0, y - 8.0);
        let line = |pts: &[(f32, f32)]| {
            p.add(egui::Shape::line(pts.iter().map(|&q| at(q)).collect(), stroke));
        };
        let shape = |pts: &[(f32, f32)]| {
            p.add(egui::Shape::closed_line(pts.iter().map(|&q| at(q)).collect(), stroke));
        };
        let sheet = [(4.0, 2.0), (9.5, 2.0), (12.5, 5.0), (12.5, 14.0), (4.0, 14.0)];
        let frame = [(2.5, 3.0), (13.5, 3.0), (13.5, 13.0), (2.5, 13.0)];
        match self {
            Icon::Folder => shape(&[(2.0, 4.0), (6.0, 4.0), (7.5, 5.8), (14.0, 5.8), (14.0, 13.0), (2.0, 13.0)]),
            Icon::Note => {
                shape(&sheet);
                line(&[(6.3, 7.5), (10.3, 7.5)]);
                line(&[(6.3, 10.3), (10.3, 10.3)]);
            }
            Icon::Other => shape(&sheet),
            Icon::Board => {
                shape(&[(2.0, 3.0), (7.0, 3.0), (7.0, 7.0), (2.0, 7.0)]);
                shape(&[(9.0, 9.0), (14.0, 9.0), (14.0, 13.0), (9.0, 13.0)]);
                line(&[(7.0, 5.0), (11.5, 5.0), (11.5, 9.0)]);
            }
            Icon::Image => {
                shape(&frame);
                line(&[(3.0, 11.5), (6.0, 8.3), (8.4, 10.7), (10.4, 8.7), (13.0, 11.5)]);
            }
            Icon::Page => {
                line(&[(6.0, 4.5), (2.5, 8.0), (6.0, 11.5)]);
                line(&[(10.0, 4.5), (13.5, 8.0), (10.0, 11.5)]);
            }
            Icon::Base => {
                shape(&frame);
                line(&[(2.5, 6.3), (13.5, 6.3)]);
                line(&[(6.3, 6.3), (6.3, 13.0)]);
            }
        }
    }
}

/// A thin arrow: right when closed, down when open.
pub fn arrow(p: &egui::Painter, c: Pos2, open: bool) {
    let pts = if open { [vec2(-3.6, -1.8), vec2(0.0, 1.8), vec2(3.6, -1.8)] } else { [vec2(-1.8, -3.6), vec2(1.8, 0.0), vec2(-1.8, 3.6)] };
    p.add(egui::Shape::line(pts.map(|v| c + v).to_vec(), Stroke::new(1.7, Color32::from_gray(215))));
}

/// "Misty Valley - Build" in the folder Misty Valley is "Build".
fn name_in(name: &str, folder: &str) -> String {
    let short = name.strip_prefix(folder).and_then(|n| n.strip_prefix(" - ")).filter(|n| !folder.is_empty() && !n.trim().is_empty());
    short.unwrap_or(name).to_owned()
}

/// A bordered box of rows.
fn boxed(ui: &mut egui::Ui, edge: Color32, pad: f32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(theme::BOX).stroke(Stroke::new(1.0, edge)).corner_radius(8).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(pad);
        add(ui);
        ui.add_space(pad);
    });
}

/// The title of a part of the sidebar. A click folds the part away; whether it's unfolded.
fn part(ui: &mut egui::Ui, title: &str) -> bool {
    let id = egui::Id::unique(("sidebar-part", title));
    let folded = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    ui.add_space(6.0);
    let r = ui
        .horizontal(|ui| {
            ui.add_space(4.0);
            let text = RichText::new(title).family(theme::bold()).size(14.0).color(theme::muted());
            let r = ui.add(egui::Label::new(text).selectable(false).sense(egui::Sense::click()));
            if folded || r.hovered() {
                arrow(ui.painter(), r.rect.right_center() + vec2(12.0, 0.0), !folded);
            }
            r
        })
        .inner;
    if r.on_hover_text(if folded { "Show" } else { "Hide" }).clicked() {
        ui.data_mut(|d| d.insert_temp(id, !folded));
    }
    ui.add_space(2.0);
    !folded
}

/// What drawing the tree collects.
#[derive(Default)]
struct Drawn {
    actions: Vec<Action>,
    toggles: Vec<(String, bool)>,
    rows: Vec<TreeRow>,
}

impl WorkspaceApp {
    /// Left side: the vault's files and folders.
    pub fn explorer(&mut self, ui: &mut egui::Ui) {
        let mut out = Drawn::default();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let name = RichText::new(&self.vault_name).family(theme::bold()).size(16.0);
            #[cfg(not(target_arch = "wasm32"))]
            ui.scope(|ui| {
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.menu_button(name, |ui| {
                    ui.label(RichText::new(self.storage.location()).small().weak());
                    ui.separator();
                    for v in self.config.vaults.iter().take(8) {
                        if ui.button(v).clicked() {
                            out.actions.push(Action::OpenVault(v.clone()));
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button("Open folder as vault…").clicked() {
                        out.actions.push(Action::OpenVaultPicker);
                        ui.close();
                    }
                })
                .response
                .on_hover_text("Open another vault");
            });
            #[cfg(target_arch = "wasm32")]
            ui.label(name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.menu_button(RichText::new("+").size(20.0), |ui| folder_menu(ui, "", &mut out.actions))
                    .response
                    .on_hover_text("New note, board or folder");
                egui::containers::menu::MenuButton::new(RichText::new("Aa").size(15.0))
                    .config(egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
                    .ui(ui, |ui| self.look_menu(ui))
                    .0
                    .on_hover_text("Text size, spacing, brightness and font");
            });
        });
        ui.add_space(4.0);
        let wanted = self.find_box(ui, &mut out.actions);
        ui.add_space(4.0);

        let current = self.view.path().map(str::to_owned);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            if !wanted.is_empty() {
                self.found(ui, &wanted, current.as_deref(), &mut out);
                return;
            }
            self.pinned(ui, current.as_deref(), &mut out.actions);
            self.files(ui, current.as_deref(), &mut out);
            // Right-click on empty space below the tree.
            let rest = ui.allocate_response(ui.available_size().max(vec2(1.0, 40.0)), egui::Sense::click());
            rest.context_menu(|ui| {
                folder_menu(ui, "", &mut out.actions);
                sort_button(ui, "", self.vault.has_custom_order(""), &mut out.actions);
            });
            self.tree_drop(ui, &out.rows, rest.rect, &mut out.actions, &mut out.toggles);
        });
        for (dir, open) in out.toggles {
            self.vault.set_folder_open(&dir, open);
        }
        self.actions.extend(out.actions);
    }

    /// Where to type what to look for. Returns it in lower case.
    fn find_box(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) -> String {
        let id = egui::Id::unique("find-file");
        let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
        let r = ui
            .scope(|ui| {
                theme::edged_fields(ui);
                let hint = RichText::new("Find a file").color(theme::muted());
                ui.add(egui::TextEdit::singleline(&mut text).id(id.with("box")).hint_text(hint).margin(egui::Margin::symmetric(12, 8)).desired_width(f32::INFINITY))
            })
            .inner;
        if r.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                text.clear();
            } else if ui.input(|i| i.key_pressed(egui::Key::Enter))
                && let Some((p, _)) = self.matching(&text.trim().to_lowercase()).into_iter().find(|(_, folder)| !folder)
            {
                actions.push(Action::Open(p));
            }
        }
        let wanted = text.trim().to_lowercase();
        ui.data_mut(|d| d.insert_temp(id, text));
        wanted
    }

    /// Files and folders by part of their name, in the tree's order, and which are folders.
    fn matching(&self, wanted: &str) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        let mut left = vec![String::new()];
        while let Some(dir) = left.pop() {
            let (dirs, files) = self.vault.children(&dir);
            let has = |p: &&String, name: &str| !wanted.is_empty() && !p.is_empty() && name.to_lowercase().contains(wanted);
            out.extend(dirs.iter().filter(|d| has(d, file_name(d))).map(|d| (d.clone(), true)));
            out.extend(files.iter().filter(|f| has(f, display_name(f))).map(|f| (f.clone(), false)));
            left.extend(dirs.iter().rev().cloned());
        }
        out
    }

    fn found(&self, ui: &mut egui::Ui, wanted: &str, current: Option<&str>, out: &mut Drawn) {
        let all = self.matching(wanted);
        ui.add_space(6.0);
        if all.is_empty() {
            ui.label(RichText::new("Nothing is called that.").weak());
            return;
        }
        boxed(ui, theme::BOX_EDGE, 3.0, |ui| {
            for (p, folder) in all.iter().take(FOUND) {
                let note = file_name(parent(p)).to_owned();
                if *folder {
                    let r = Row { note, ..Row::new(file_name(p), Icon::Folder, Turn::No, 12.0) }.show(ui).on_hover_text(p);
                    if r.clicked() {
                        out.actions.push(Action::ShowFolder(p.clone()));
                        ui.data_mut(|d| d.remove::<String>(egui::Id::unique("find-file")));
                    }
                    self.folder_row_menu(&r, p, &mut out.actions);
                } else {
                    self.file_row(ui, p, display_name(p), note, Turn::No, 12.0, current, &mut out.actions);
                }
            }
        });
        if all.len() > FOUND {
            ui.label(RichText::new(format!("{} more; type more of the name", all.len() - FOUND)).small().weak());
        }
    }

    /// Pinned files and folders, above the tree (shared with Obsidian's bookmarks).
    fn pinned(&self, ui: &mut egui::Ui, current: Option<&str>, actions: &mut Vec<Action>) {
        let marks = self.vault.bookmarks.list();
        if marks.is_empty() || !part(ui, "Pinned") {
            return;
        }
        boxed(ui, theme::BOX_EDGE, 3.0, |ui| {
            let mut group: Option<&str> = None;
            for b in &marks {
                if b.group.as_deref() != group {
                    group = b.group.as_deref();
                    if let Some(g) = group {
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(RichText::new(g).size(13.0).weak());
                        });
                    }
                }
                let exists = if b.folder { self.vault.is_folder(&b.path) } else { self.vault.contains(&b.path) };
                let name = b.title.clone().unwrap_or_else(|| {
                    if b.folder { file_name(&b.path).to_owned() } else { display_name(&b.path).to_owned() }
                });
                let icon = if b.folder { Icon::Folder } else { Icon::of(self.vault.kind(&b.path).unwrap_or(FileKind::of(&b.path)), &b.path) };
                let pad = if group.is_some() { 24.0 } else { 12.0 };
                let r = Row { selected: current == Some(b.path.as_str()), gone: !exists, ..Row::new(&name, icon, Turn::No, pad) }.show(ui);
                if !b.folder && exists {
                    r.dnd_set_drag_payload(b.path.clone());
                }
                let open = || if b.folder { Action::ShowFolder(b.path.clone()) } else { Action::Open(b.path.clone()) };
                if r.clicked() && exists {
                    actions.push(open());
                }
                let hover = if exists { b.path.clone() } else { format!("{} (not found)", b.path) };
                r.on_hover_text(hover).context_menu(|ui| {
                    if exists && ui.button(if b.folder { "Show in tree" } else { "Open" }).clicked() {
                        actions.push(open());
                        ui.close();
                    }
                    place_buttons(ui, &b.path, actions);
                    bookmark_button(ui, &b.path, true, actions);
                });
            }
        });
    }

    /// Every top folder in a box of its own, then the files beside them, then the folders
    /// the app keeps its own things in.
    fn files(&self, ui: &mut egui::Ui, current: Option<&str>, out: &mut Drawn) {
        let (dirs, files) = self.vault.children("");
        let (own, dirs): (Vec<_>, Vec<_>) = dirs.iter().partition(|d| self.kept_as(d).is_some());
        if part(ui, "Files") {
            for d in dirs {
                let open = self.vault.state.open_folders.contains(d);
                boxed(ui, if open { theme::BOX_EDGE_OPEN } else { theme::BOX_EDGE }, 0.0, |ui| {
                    let round = if open { CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 } } else { CornerRadius::same(7) };
                    self.folder_row(ui, d, file_name(d), Some(round), PAD, out);
                    if open {
                        let line = ui.cursor().top();
                        ui.painter().hline(ui.max_rect().x_range(), line, Stroke::new(1.0, theme::BOX_EDGE_OPEN));
                        ui.add_space(4.0);
                        self.tree(ui, d, 1, current, out);
                        ui.add_space(4.0);
                    }
                });
            }
            if !files.is_empty() {
                boxed(ui, theme::BOX_EDGE, 3.0, |ui| {
                    for f in files {
                        self.tree_file(ui, f, Turn::No, 12.0, current, out);
                    }
                });
            }
        }
        if !own.is_empty() && part(ui, "Kept by the app") {
            boxed(ui, theme::BOX_EDGE, 3.0, |ui| {
                for d in own {
                    self.folder_row(ui, d, self.kept_as(d).unwrap_or(d), None, PAD, out);
                    if self.vault.state.open_folders.contains(d) {
                        self.tree(ui, d, 1, current, out);
                    }
                }
            });
        }
    }

    /// What a top folder that the app fills itself is called here.
    fn kept_as(&self, dir: &str) -> Option<&'static str> {
        match dir {
            crate::tasks::DIR => Some("Task files"),
            "_claude" => Some("Claude logs"),
            d if d.starts_with('_') && d == self.vault.attachments_dir => Some("Attachments"),
            _ => None,
        }
    }

    /// The contents of an open folder, `depth` levels down.
    fn tree(&self, ui: &mut egui::Ui, dir: &str, depth: usize, current: Option<&str>, out: &mut Drawn) {
        let (dirs, files) = self.vault.children(dir);
        let pad = PAD - 8.0 + depth as f32 * INDENT;
        for d in dirs {
            self.folder_row(ui, d, &name_in(file_name(d), file_name(dir)), None, pad, out);
            if self.vault.state.open_folders.contains(d) {
                self.tree(ui, d, depth + 1, current, out);
            }
        }
        for f in files {
            self.tree_file(ui, f, Turn::Blank, pad, current, out);
        }
    }

    fn folder_row(&self, ui: &mut egui::Ui, d: &String, name: &str, head: Option<CornerRadius>, pad: f32, out: &mut Drawn) {
        let open = self.vault.state.open_folders.contains(d);
        let turn = if open { Turn::Open } else { Turn::Closed };
        let seen = ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, vec2(1.0, HEAD)));
        let note = if open || !seen { String::new() } else { self.count(d).to_string() };
        let r = Row { note, head, bold: head.is_some(), ..Row::new(name, Icon::Folder, turn, pad) }.show(ui);
        r.dnd_set_drag_payload(TreeDrag { path: d.clone(), folder: true });
        out.rows.push(TreeRow { rect: r.rect, path: d.clone(), folder: true, open, indent_x: r.rect.left() + pad });
        if r.clicked() {
            out.toggles.push((d.clone(), !open));
        }
        self.folder_row_menu(&r, d, &mut out.actions);
    }

    fn folder_row_menu(&self, r: &egui::Response, d: &str, actions: &mut Vec<Action>) {
        r.context_menu(|ui| {
            folder_menu(ui, d, actions);
            sort_button(ui, d, self.vault.has_custom_order(d), actions);
            ui.separator();
            bookmark_button(ui, d, self.vault.bookmarks.contains(d), actions);
            item_menu(ui, d, actions);
        });
    }

    /// How many files are in a folder, and in the folders in it.
    fn count(&self, dir: &str) -> usize {
        let (dirs, files) = self.vault.children(dir);
        files.len() + dirs.iter().map(|d| self.count(d)).sum::<usize>()
    }

    fn tree_file(&self, ui: &mut egui::Ui, f: &str, turn: Turn, pad: f32, current: Option<&str>, out: &mut Drawn) {
        let name = name_in(display_name(f), file_name(parent(f)));
        let rect = self.file_row(ui, f, &name, String::new(), turn, pad, current, &mut out.actions);
        out.rows.push(TreeRow { rect, path: f.to_owned(), folder: false, open: false, indent_x: rect.left() + pad });
    }

    #[allow(clippy::too_many_arguments)]
    fn file_row(
        &self,
        ui: &mut egui::Ui,
        f: &str,
        name: &str,
        note: String,
        turn: Turn,
        pad: f32,
        current: Option<&str>,
        actions: &mut Vec<Action>,
    ) -> egui::Rect {
        let kind = self.vault.kind(f).unwrap_or(FileKind::Other);
        let r = Row { note, selected: current == Some(f), ..Row::new(name, Icon::of(kind, f), turn, pad) }.show(ui);
        r.dnd_set_drag_payload(TreeDrag { path: f.to_owned(), folder: false });
        if r.clicked() {
            actions.push(Action::Open(f.to_owned()));
        }
        let r = r.on_hover_text(f);
        r.context_menu(|ui| {
            if ui.button("Open").clicked() {
                actions.push(Action::Open(f.to_owned()));
                ui.close();
            }
            if matches!(self.view, View::Board(_)) && ui.button("Add to current board").clicked() {
                actions.push(Action::AddFile { path: f.to_owned(), at: None });
                ui.close();
            }
            if let Some(a) = crate::notes::canvas_menu(ui, "Add to canvas", &self.boards(), || CanvasItem::File(f.to_owned())) {
                actions.push(a);
            }
            if !crate::tasks::is_task(f) && ui.button("Make a task").on_hover_text("A new task that links to this").clicked() {
                actions.push(Action::MakeTask(TaskSeed::about_file(f)));
                ui.close();
            }
            if ui.button("Copy link").clicked() {
                let link = self.vault.link_text(f);
                let embed = if kind == FileKind::Image { "!" } else { "" };
                actions.push(Action::CopyText(format!("{embed}[[{link}]]")));
                ui.close();
            }
            bookmark_button(ui, f, self.vault.bookmarks.contains(f), actions);
            ui.separator();
            item_menu(ui, f, actions);
        });
        r.rect
    }

    /// A tree entry being dragged: show where it would land, unfold folders it lingers
    /// on, scroll at the edges, and move it on release.
    fn tree_drop(
        &self,
        ui: &mut egui::Ui,
        rows: &[TreeRow],
        empty_space: egui::Rect,
        actions: &mut Vec<Action>,
        toggles: &mut Vec<(String, bool)>,
    ) {
        let ctx = ui.ctx().clone();
        let Some(drag) = egui::DragAndDrop::payload::<TreeDrag>(&ctx) else {
            return;
        };
        let Some(pos) = ctx.pointer_interact_pos() else { return };
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);

        // What's being dragged, by the pointer (wherever it is: over the board too).
        let name = if drag.folder { file_name(&drag.path) } else { display_name(&drag.path) };
        let tip = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("tree-drag"));
        let painter = ctx.layer_painter(tip);
        let galley = painter.layout_no_wrap(name.to_owned(), egui::FontId::proportional(13.0), Color32::WHITE);
        let at = pos + egui::vec2(14.0, 6.0);
        painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand2(egui::vec2(6.0, 3.0)), 4.0, Color32::from_black_alpha(200));
        painter.galley(at, galley, Color32::WHITE);

        let clip = ui.clip_rect();
        if !clip.contains(pos) {
            ui.data_mut(|d| d.remove::<(String, f64)>(egui::Id::unique("tree-spring")));
            return;
        }
        // Scroll when held near the top or bottom edge.
        let edge = 28.0;
        let dy = if pos.y < clip.top() + edge { 10.0 } else if pos.y > clip.bottom() - edge { -10.0 } else { 0.0 };
        if dy != 0.0 {
            ui.scroll_with_delta(egui::vec2(0.0, dy));
            ctx.request_repaint();
        }

        let target = self.tree_target(&drag, rows, empty_space, pos);

        // Linger on a closed folder to unfold it.
        let spring = target.as_ref().and_then(|t| {
            let row = rows.iter().find(|r| r.folder && !r.open && r.path == t.dir && t.highlight == Some(r.rect))?;
            Some(row.path.clone())
        });
        let now = ui.input(|i| i.time);
        let key = egui::Id::unique("tree-spring");
        match spring {
            Some(dir) => {
                let since = ui.data_mut(|d| {
                    let e = d.get_temp_mut_or_insert_with(key, || (dir.clone(), now));
                    if e.0 != dir {
                        *e = (dir.clone(), now);
                    }
                    e.1
                });
                if now - since >= SPRING_OPEN_SECS {
                    toggles.push((dir, true));
                    ui.data_mut(|d| d.remove::<(String, f64)>(key));
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                }
            }
            None => ui.data_mut(|d| d.remove::<(String, f64)>(key)),
        }

        let Some(target) = target else { return };
        let accent = crate::render::ACCENT;
        let p = ui.painter();
        if let Some((x, y)) = target.line {
            p.hline(x..=clip.right() - 4.0, y, egui::Stroke::new(2.0, accent));
            p.circle_stroke(egui::pos2(x, y), 3.0, egui::Stroke::new(1.5, accent));
        }
        if let Some(r) = target.highlight {
            p.rect_filled(r, 3.0, accent.gamma_multiply(0.18));
            p.rect_stroke(r, 3.0, egui::Stroke::new(1.0, accent), egui::StrokeKind::Inside);
        }
        if ui.input(|i| i.pointer.any_released()) && egui::DragAndDrop::take_payload::<TreeDrag>(&ctx).is_some() {
            actions.push(Action::MoveItem { path: drag.path.clone(), dir: target.dir, before: target.before });
        }
    }

    /// Where `drag` would land with the pointer at `pos`. A file dropped on a folder goes
    /// into it, and between files to that spot. A folder dropped on a folder's middle
    /// goes into it, near its top or bottom edge beside it.
    fn tree_target(&self, drag: &TreeDrag, rows: &[TreeRow], empty_space: egui::Rect, pos: egui::Pos2) -> Option<TreeTarget> {
        let inside_dragged = |p: &str| drag.folder && (p == drag.path || p.starts_with(&format!("{}/", drag.path)));
        // The entry after `path` among its folder's entries of the same kind.
        let next_sibling = |path: &str, folder: bool| -> Option<String> {
            let (dirs, files) = self.vault.children(parent(path));
            let list = if folder { dirs } else { files };
            let i = list.iter().position(|p| p == path)?;
            list.get(i + 1).cloned()
        };
        let into = |dir: &str, highlight: Option<egui::Rect>| TreeTarget { dir: dir.to_owned(), before: None, line: None, highlight };
        let folder_row = |dir: &str| rows.iter().find(|r| r.folder && r.path == dir).map(|r| r.rect);

        let Some(row) = rows.iter().find(|r| r.rect.y_range().contains(pos.y)) else {
            // Below the tree: the vault root.
            return empty_space.contains(pos).then(|| into("", Some(empty_space)));
        };
        if inside_dragged(&row.path) {
            return None;
        }
        let dir = parent(&row.path);
        let t = (pos.y - row.rect.top()) / row.rect.height().max(1.0);
        Some(match (drag.folder, row.folder) {
            (false, true) => into(&row.path, Some(row.rect)),
            (false, false) => {
                if t < 0.5 {
                    TreeTarget { dir: dir.to_owned(), before: Some(row.path.clone()), line: Some((row.indent_x, row.rect.top())), highlight: None }
                } else {
                    let before = next_sibling(&row.path, false);
                    TreeTarget { dir: dir.to_owned(), before, line: Some((row.indent_x, row.rect.bottom())), highlight: None }
                }
            }
            (true, true) if t < 0.25 => {
                TreeTarget { dir: dir.to_owned(), before: Some(row.path.clone()), line: Some((row.indent_x, row.rect.top())), highlight: None }
            }
            (true, true) if t > 0.75 && !row.open => {
                let before = next_sibling(&row.path, true);
                TreeTarget { dir: dir.to_owned(), before, line: Some((row.indent_x, row.rect.bottom())), highlight: None }
            }
            (true, true) => {
                // An open folder's lower edge: first inside it.
                let (dirs, _) = self.vault.children(&row.path);
                let first = if t > 0.75 { dirs.first().cloned() } else { None };
                match first {
                    Some(f) => TreeTarget { dir: row.path.clone(), before: Some(f), line: Some((row.indent_x + INDENT, row.rect.bottom())), highlight: None },
                    None => into(&row.path, Some(row.rect)),
                }
            }
            // A folder over a file: into that file's folder (folders stay above files).
            (true, false) => into(dir, if dir.is_empty() { Some(empty_space) } else { folder_row(dir) }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_leave_out_their_folder() {
        assert_eq!(name_in("Misty Valley - Build", "Misty Valley"), "Build");
        assert_eq!(name_in("Misty Valley", "Misty Valley"), "Misty Valley");
        assert_eq!(name_in("Misty Valley - ", "Misty Valley"), "Misty Valley - ");
        assert_eq!(name_in("Misty Valleys", "Misty Valley"), "Misty Valleys");
        assert_eq!(name_in(" - a", ""), " - a");
    }
}
