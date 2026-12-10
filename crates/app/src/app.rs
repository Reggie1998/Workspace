use std::sync::{Arc, Mutex};

use board_core::{
    BoardId, Camera, IdGen, Project, ProjectEntry, ProjectId, Rect, Storage, V2, Widget, WidgetId,
    WidgetKind, WorkspaceIndex, palette,
};
use eframe::egui::{self, Color32};
use web_time::{Duration, Instant};

use crate::images::{PendingImport, TextureCache, image_size};
use crate::render::{DrawStats, Handle};

/// How often edits are flushed to storage.
const SAVE_EVERY: Duration = Duration::from_millis(1500);
/// Eviction thresholds, in frames (the app only renders on input/animation).
const CHUNK_IDLE_FRAMES: u64 = 600;
const BOARD_IDLE_FRAMES: u64 = 1800;
const TEXTURE_IDLE_FRAMES: u64 = 900;

pub const MIN_ZOOM: f64 = 0.0005;
pub const MAX_ZOOM: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NewWidget {
    Text,
    Note,
    Board,
}

pub enum Drag {
    Pan,
    Move {
        id: WidgetId,
        last: V2,
    },
    Resize {
        id: WidgetId,
        handle: Handle,
        start_rect: Rect,
        start: V2,
    },
}

pub struct Editing {
    pub id: WidgetId,
    pub focus_pending: bool,
}

pub enum Dialog {
    RenameProject { id: ProjectId, name: String },
    RenameBoard { id: BoardId, name: String },
    DeleteProject { id: ProjectId, name: String },
}

/// Things the UI asks for; applied after the UI pass so nothing is borrowed twice.
pub enum Action {
    NewProject,
    OpenProject(ProjectId),
    OpenBoard(BoardId),
    GoUp,
    Add(NewWidget, Option<V2>),
    PickImage(Option<V2>),
    Delete(WidgetId),
    DeleteBoard(BoardId),
    Edit(WidgetId),
    BringToFront(WidgetId),
    FitView,
    Generate(usize),
    Dialog(Dialog),
}

pub struct WorkspaceApp {
    pub storage: Box<dyn Storage>,
    pub ids: IdGen,
    pub index: WorkspaceIndex,
    pub project: Option<Project>,
    pub current: Option<BoardId>,
    pub selected: Option<WidgetId>,
    pub editing: Option<Editing>,
    pub drag: Option<Drag>,
    pub textures: TextureCache,
    pub frame: u64,
    pub stats: DrawStats,
    pub canvas_rect: egui::Rect,
    pub pending_imports: Arc<Mutex<Vec<PendingImport>>>,
    pub dialog: Option<Dialog>,
    pub actions: Vec<Action>,
    pub message: Option<(String, Instant)>,
    /// Where (world) and on what the canvas context menu was opened.
    pub context_at: Option<V2>,
    pub context_target: Option<WidgetId>,
    last_save: Instant,
    #[cfg(windows)]
    paste_watch: crate::media::PasteKeyWatch,
    #[cfg(target_arch = "wasm32")]
    web_hooks: crate::media::WebHooks,
}

impl WorkspaceApp {
    pub fn new(cc: &eframe::CreationContext<'_>, storage: Box<dyn Storage>) -> Self {
        setup_style(&cc.egui_ctx);
        let seed = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678);

        let index = WorkspaceIndex::load(&*storage);
        let pending_imports: Arc<Mutex<Vec<PendingImport>>> = Arc::default();
        #[cfg(target_arch = "wasm32")]
        let web_hooks = crate::media::WebHooks::install(pending_imports.clone(), cc.egui_ctx.clone());
        let mut app = Self {
            storage,
            ids: IdGen::new(seed),
            index,
            project: None,
            current: None,
            selected: None,
            editing: None,
            drag: None,
            textures: TextureCache::default(),
            frame: 0,
            stats: DrawStats::default(),
            canvas_rect: egui::Rect::NOTHING,
            pending_imports,
            dialog: None,
            actions: Vec::new(),
            message: None,
            context_at: None,
            context_target: None,
            last_save: Instant::now(),
            #[cfg(windows)]
            paste_watch: Default::default(),
            #[cfg(target_arch = "wasm32")]
            web_hooks,
        };

        match app.index.last_open.or(app.index.projects.first().map(|p| p.id)) {
            Some(id) => app.open_project(id),
            None => app.create_welcome_project(),
        }
        app
    }

    pub fn notify(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        log::info!("{msg}");
        self.message = Some((msg, Instant::now()));
    }

    // ---------------------------------------------------------------- projects

    pub fn flush(&mut self) {
        let mut errors = Vec::new();
        if let Some(p) = &mut self.project
            && let Err(e) = p.save(&mut *self.storage)
        {
            errors.push(e);
        }
        if let Err(e) = self.index.save(&mut *self.storage) {
            errors.push(e);
        }
        if let Some(e) = errors.into_iter().next() {
            self.notify(format!("Save failed: {e}"));
        }
        self.last_save = Instant::now();
    }

    fn reset_view_state(&mut self) {
        self.selected = None;
        self.editing = None;
        self.drag = None;
    }

    pub fn open_project(&mut self, id: ProjectId) {
        if self.project.as_ref().is_some_and(|p| p.id() == id) {
            return;
        }
        self.flush();
        match Project::load(id, &*self.storage) {
            Some(p) => {
                let board = p
                    .manifest
                    .last_board
                    .filter(|b| p.meta(*b).is_some())
                    .unwrap_or(p.root());
                self.project = Some(p);
                self.index.last_open = Some(id);
                self.reset_view_state();
                self.open_board(board);
            }
            None => {
                self.notify("That project's data is missing; removed it from the list.");
                self.index.projects.retain(|e| e.id != id);
                if self.index.last_open == Some(id) {
                    self.index.last_open = None;
                }
            }
        }
    }

    pub fn create_project(&mut self, name: &str) -> ProjectId {
        self.flush();
        let p = Project::create(name, &mut self.ids);
        let id = p.id();
        let root = p.root();
        self.index.projects.push(ProjectEntry {
            id,
            name: name.to_owned(),
        });
        self.index.last_open = Some(id);
        self.project = Some(p);
        self.reset_view_state();
        self.open_board(root);
        self.flush();
        id
    }

    pub fn delete_project(&mut self, id: ProjectId) {
        if self.project.as_ref().is_some_and(|p| p.id() == id) {
            self.project = None;
            self.current = None;
            self.reset_view_state();
        }
        Project::delete_storage(id, &mut *self.storage);
        self.index.projects.retain(|e| e.id != id);
        if self.index.last_open == Some(id) {
            self.index.last_open = None;
        }
        if self.project.is_none()
            && let Some(next) = self.index.projects.first().map(|e| e.id)
        {
            self.open_project(next);
        }
        self.flush();
    }

    pub fn open_board(&mut self, b: BoardId) {
        if self.project.as_ref().is_none_or(|p| p.meta(b).is_none()) {
            return;
        }
        self.reset_view_state();
        self.current = Some(b);
        let Some(p) = &mut self.project else { return };
        p.set_last_board(b);
        // First visit of a board with content: frame it.
        if let Some(board) = p.board(b, &*self.storage)
            && board.camera == Camera::default()
            && board.widget_count() > 0
        {
            self.actions.push(Action::FitView);
        }
    }

    fn create_welcome_project(&mut self) {
        self.create_project("Welcome");
        let (Some(p), Some(root)) = (&mut self.project, self.current) else {
            return;
        };
        let st = &*self.storage;
        let ids = &mut self.ids;
        let note = |ids: &mut IdGen, x, y, w, h, text: &str, c| {
            let r = Rect::from_min_size(V2::new(x, y), V2::new(w, h));
            Widget::new(
                ids.widget(),
                r,
                WidgetKind::Note {
                    text: text.into(),
                    color: c,
                },
            )
        };
        let text = |ids: &mut IdGen, x, y, w, h, s: &str, size| {
            let r = Rect::from_min_size(V2::new(x, y), V2::new(w, h));
            Widget::new(
                ids.widget(),
                r,
                WidgetKind::Text {
                    text: s.into(),
                    font_size: size,
                    color: palette::CHALK,
                },
            )
        };

        let w1 = text(
            ids,
            -520.0,
            -330.0,
            900.0,
            70.0,
            "Welcome to your workspace",
            44.0,
        );
        let w2 = note(
            ids,
            -520.0,
            -220.0,
            300.0,
            260.0,
            "Getting around\nScroll to zoom, drag empty space to pan.\nDrag widgets to move them, pull the handles to resize.",
            palette::NOTE_YELLOW,
        );
        let w3 = note(
            ids,
            -190.0,
            -220.0,
            300.0,
            260.0,
            "Adding things\nDouble-click empty space for a note, or right-click for more. Drop images onto the board.",
            palette::NOTE_BLUE,
        );
        let w4 = text(
            ids,
            -520.0,
            70.0,
            640.0,
            90.0,
            "Double-click a note to edit it.\nDouble-click a board to step inside.",
            22.0,
        );
        for w in [w1, w2, w3, w4] {
            if let Some(b) = p.board(root, st) {
                b.insert(w, st);
            }
        }

        let r = Rect::from_min_size(V2::new(160.0, -220.0), V2::new(520.0, 380.0));
        let Some((_, inner)) = p.add_board_widget(root, r, "Nested board", ids, st) else {
            return;
        };
        let n1 = note(
            ids,
            0.0,
            0.0,
            320.0,
            260.0,
            "Inside a nested board\nPress Esc (or use the breadcrumb) to go back up.",
            palette::NOTE_GREEN,
        );
        if let Some(b) = p.board(inner, st) {
            b.insert(n1, st);
        }
        let r2 = Rect::from_min_size(V2::new(380.0, 0.0), V2::new(420.0, 300.0));
        if let Some((_, deeper)) = p.add_board_widget(inner, r2, "Deeper", ids, st) {
            let n2 = note(
                ids,
                0.0,
                0.0,
                300.0,
                240.0,
                "Boards nest as deep as you like.",
                palette::NOTE_PINK,
            );
            if let Some(b) = p.board(deeper, st) {
                b.insert(n2, st);
            }
        }
        self.actions.push(Action::FitView);
        self.flush();
    }

    // ---------------------------------------------------------------- widgets

    fn view_center(&self) -> V2 {
        self.project
            .as_ref()
            .zip(self.current)
            .and_then(|(p, b)| p.loaded_board(b))
            .map_or(V2::ZERO, |b| b.camera.center)
    }

    fn zoom(&self) -> f64 {
        self.project
            .as_ref()
            .zip(self.current)
            .and_then(|(p, b)| p.loaded_board(b))
            .map_or(1.0, |b| b.camera.zoom)
    }

    pub fn add_widget(&mut self, kind: NewWidget, at: Option<V2>) {
        let at = at.unwrap_or_else(|| self.view_center());
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        let st = &*self.storage;
        let id = match kind {
            NewWidget::Note => {
                let r = Rect::from_center_size(at, V2::new(240.0, 220.0));
                let w = Widget::new(
                    self.ids.widget(),
                    r,
                    WidgetKind::Note {
                        text: String::new(),
                        color: palette::NOTE_YELLOW,
                    },
                );
                p.board(cur, st).map(|b| b.insert(w, st))
            }
            NewWidget::Text => {
                let r = Rect::from_center_size(at, V2::new(360.0, 60.0));
                let kind = WidgetKind::Text {
                    text: String::new(),
                    font_size: 28.0,
                    color: palette::CHALK,
                };
                let w = Widget::new(self.ids.widget(), r, kind);
                p.board(cur, st).map(|b| b.insert(w, st))
            }
            NewWidget::Board => {
                let n = p.meta(cur).map_or(0, |m| m.children.len()) + 1;
                let r = Rect::from_center_size(at, V2::new(560.0, 380.0));
                p.add_board_widget(cur, r, &format!("Board {n}"), &mut self.ids, st)
                    .map(|(w, _)| w)
            }
        };
        self.selected = id;
        if let (Some(id), NewWidget::Note | NewWidget::Text) = (id, kind) {
            self.editing = Some(Editing {
                id,
                focus_pending: true,
            });
        }
    }

    pub fn import_image(&mut self, name: &str, bytes: &[u8], at: Option<V2>) {
        let Some((px_w, px_h)) = image_size(bytes) else {
            self.notify(format!("{name}: not an image this app can read"));
            return;
        };
        let at = at.unwrap_or_else(|| self.view_center());
        let zoom = self.zoom();
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        let asset = match p.put_asset(bytes, &mut self.ids, &mut *self.storage) {
            Ok(a) => a,
            Err(e) => {
                self.notify(format!("Could not store {name}: {e}"));
                return;
            }
        };
        // Natural size on screen, capped at half the canvas so a big photo doesn't cover everything.
        let longest = px_w.max(px_h) as f64;
        let canvas_side = self.canvas_rect.width().min(self.canvas_rect.height()) as f64;
        let cap = if canvas_side > 0.0 {
            (canvas_side * 0.5).min(640.0)
        } else {
            480.0
        };
        let fit = longest.min(cap) / zoom.max(1e-6) / longest;
        let size = V2::new(px_w as f64 * fit, px_h as f64 * fit);
        let w = Widget::new(
            self.ids.widget(),
            Rect::from_center_size(at, size),
            WidgetKind::Image { asset, px_w, px_h },
        );
        let st = &*self.storage;
        self.selected = p.board(cur, st).map(|b| b.insert(w, st));
    }

    pub fn pick_image(&mut self, ctx: &egui::Context, at: Option<V2>) {
        const EXT: &[&str] = crate::media::IMAGE_EXTENSIONS;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = ctx;
            if let Some(path) = rfd::FileDialog::new().add_filter("Images", EXT).pick_file() {
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.import_image(&name, &bytes, at);
                    }
                    Err(e) => self.notify(format!("Could not read {}: {e}", path.display())),
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let queue = self.pending_imports.clone();
            let ctx = ctx.clone();
            let at = at.and_then(|w| self.world_to_screen(w));
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(file) = rfd::AsyncFileDialog::new()
                    .add_filter("Images", EXT)
                    .pick_file()
                    .await
                {
                    let bytes = file.read().await;
                    queue.lock().unwrap().push(PendingImport {
                        name: file.file_name(),
                        bytes,
                        at,
                        paste: false,
                    });
                    ctx.request_repaint();
                }
            });
        }
    }

    pub fn delete_widget(&mut self, id: WidgetId) {
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        p.delete_widget(cur, id, &mut *self.storage);
        if self.selected == Some(id) {
            self.selected = None;
        }
        if self.editing.as_ref().is_some_and(|e| e.id == id) {
            self.editing = None;
        }
    }

    pub fn fit_view(&mut self) {
        let canvas = self.canvas_rect;
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        let Some(b) = p.board(cur, &*self.storage) else {
            return;
        };
        let Some(bounds) = b.content_bounds() else {
            b.camera = Camera::default();
            return;
        };
        let (w, h) = if canvas.is_positive() {
            (canvas.width() as f64, canvas.height() as f64)
        } else {
            (1200.0, 800.0)
        };
        let zoom = (w / (bounds.width() * 1.15))
            .min(h / (bounds.height() * 1.15))
            .clamp(MIN_ZOOM, 2.0);
        b.camera = Camera {
            center: bounds.center(),
            zoom,
        };
    }

    /// Stress test: scatter `n` widgets around the view.
    pub fn generate(&mut self, n: usize) {
        let center = self.view_center();
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        let st = &*self.storage;
        let Some(b) = p.board(cur, st) else { return };
        let side = (n as f64).sqrt() * 330.0;
        let ids = &mut self.ids;
        for i in 0..n {
            let pos = center + V2::new((ids.next_f64() - 0.5) * side, (ids.next_f64() - 0.5) * side);
            let size = V2::new(160.0 + ids.next_f64() * 160.0, 140.0 + ids.next_f64() * 140.0);
            let kind = if ids.next_f64() < 0.8 {
                let color = palette::NOTE_COLORS[(ids.next_u64() % 6) as usize];
                WidgetKind::Note {
                    text: format!("Note #{i}\nGenerated for a load test."),
                    color,
                }
            } else {
                WidgetKind::Text {
                    text: format!("Label {i}"),
                    font_size: 32.0,
                    color: palette::CHALK,
                }
            };
            b.insert(
                Widget::new(ids.widget(), Rect::from_center_size(pos, size), kind),
                st,
            );
        }
        self.notify(format!("Added {n} widgets"));
    }

    // ---------------------------------------------------------------- frame

    fn apply_actions(&mut self, ctx: &egui::Context) {
        for action in std::mem::take(&mut self.actions) {
            match action {
                Action::NewProject => {
                    let n = self.index.projects.len() + 1;
                    self.create_project(&format!("Project {n}"));
                }
                Action::OpenProject(id) => self.open_project(id),
                Action::OpenBoard(b) => self.open_board(b),
                Action::GoUp => {
                    let parent = self
                        .project
                        .as_ref()
                        .zip(self.current)
                        .and_then(|(p, b)| p.meta(b))
                        .and_then(|m| m.parent);
                    if let Some(link) = parent {
                        self.open_board(link.board);
                        self.selected = Some(link.widget);
                    }
                }
                Action::Add(kind, at) => self.add_widget(kind, at),
                Action::PickImage(at) => self.pick_image(ctx, at),
                Action::Delete(id) => self.delete_widget(id),
                Action::DeleteBoard(b) => {
                    let Some(p) = &mut self.project else { continue };
                    let path = p.path(self.current.unwrap_or(p.root()));
                    let parent = p.meta(b).and_then(|m| m.parent).map(|l| l.board);
                    if p.delete_board(b, &mut *self.storage) && path.contains(&b) {
                        // We were inside the deleted board: step out to its parent.
                        if let Some(parent) = parent {
                            self.open_board(parent);
                        }
                    }
                }
                Action::Edit(id) => {
                    self.editing = Some(Editing {
                        id,
                        focus_pending: true,
                    })
                }
                Action::BringToFront(id) => {
                    if let (Some(p), Some(cur)) = (&mut self.project, self.current)
                        && let Some(b) = p.board(cur, &*self.storage)
                    {
                        b.bring_to_front(id);
                    }
                }
                Action::FitView => self.fit_view(),
                Action::Generate(n) => self.generate(n),
                Action::Dialog(d) => self.dialog = Some(d),
            }
        }
    }

    /// Pasted and dropped content: images, copied image files, and text (which becomes a note).
    fn handle_media(&mut self, ctx: &egui::Context) {
        let (dropped, events, hover) = ctx.input(|i| {
            (
                i.raw.dropped_files.clone(),
                i.events.clone(),
                i.pointer.hover_pos(),
            )
        });
        let pointer = hover.filter(|p| self.canvas_rect.contains(*p));
        let typing = ctx.egui_wants_keyboard_input();

        // Drag-and-drop. The OS sends no mouse moves during a file drag, so ask it
        // (desktop) or the browser's drop event (web) where the files were released.
        if !dropped.is_empty() {
            #[cfg(not(target_arch = "wasm32"))]
            let drop_pos = crate::media::os_cursor_pos(ctx).or(pointer);
            #[cfg(target_arch = "wasm32")]
            let drop_pos = self.web_hooks.take_drop_pos().or(pointer);
            let drop_pos = drop_pos.filter(|p| self.canvas_rect.contains(*p));

            for (i, file) in dropped.into_iter().enumerate() {
                let at = drop_pos.map(|p| p + egui::vec2(i as f32 * 24.0, i as f32 * 24.0));
                let name = file
                    .path()
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                #[cfg(not(target_arch = "wasm32"))]
                match file.bytes() {
                    Ok(bytes) => {
                        let at = at.and_then(|p| self.screen_to_world(p));
                        self.import_image(&name, &bytes, at);
                    }
                    Err(e) => self.notify(format!("Could not read {name}: {e}")),
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let queue = self.pending_imports.clone();
                    let ctx = ctx.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        match file.bytes_async().await {
                            Ok(bytes) => {
                                queue.lock().unwrap().push(PendingImport {
                                    name,
                                    bytes,
                                    at,
                                    paste: false,
                                });
                                ctx.request_repaint();
                            }
                            Err(e) => log::warn!("could not read {name}: {e}"),
                        }
                    });
                }
            }
        }

        // Ctrl+V. Images go on the board even while typing (a text field can't hold them);
        // text only becomes a note when no text field has focus.
        let paste_at = pointer.and_then(|p| self.screen_to_world(p));
        #[cfg(windows)]
        let pasted = events
            .iter()
            .any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_)));
        for event in events {
            match event {
                egui::Event::PasteImage(img) => match crate::media::encode_png(&img) {
                    Some(png) => self.import_image("Pasted image", &png, paste_at),
                    None => self.notify("Could not read the pasted image"),
                },
                egui::Event::Paste(text) if !typing => self.paste_text(&text, paste_at),
                _ => {}
            }
        }

        // Files copied in Explorer: egui reports no event for those.
        #[cfg(windows)]
        if self.paste_watch.pressed(ctx) && !pasted {
            for path in crate::media::clipboard_files() {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if !crate::media::is_image_name(&name) {
                    self.notify(format!("{name} isn't an image"));
                    continue;
                }
                match std::fs::read(&path) {
                    Ok(bytes) => self.import_image(&name, &bytes, paste_at),
                    Err(e) => self.notify(format!("Could not read {name}: {e}")),
                }
            }
        }

        // Imports finished asynchronously (web file reads, web image paste, web file picker).
        let pending = std::mem::take(&mut *self.pending_imports.lock().unwrap());
        for p in pending {
            let at = match p.at {
                Some(screen) => self.screen_to_world(screen),
                None if p.paste => paste_at,
                None => None,
            };
            self.import_image(&p.name, &p.bytes, at);
        }
    }

    /// Pasted text: a path to an image file is imported, anything else becomes a note.
    fn paste_text(&mut self, text: &str, at: Option<V2>) {
        let trimmed = text.trim().trim_matches('"');
        if trimmed.is_empty() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if crate::media::is_image_name(trimmed) && !trimmed.contains('\n') {
            let path = std::path::Path::new(trimmed);
            if path.is_file() {
                match std::fs::read(path) {
                    Ok(bytes) => {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        self.import_image(&name, &bytes, at);
                    }
                    Err(e) => self.notify(format!("Could not read {trimmed}: {e}")),
                }
                return;
            }
        }
        self.add_note_with_text(text.trim(), at);
    }

    /// A note sized roughly to its text.
    pub fn add_note_with_text(&mut self, text: &str, at: Option<V2>) {
        let at = at.unwrap_or_else(|| self.view_center());
        let (Some(p), Some(cur)) = (&mut self.project, self.current) else {
            return;
        };
        // ~32 characters per line at the default width.
        let lines: usize = text
            .lines()
            .map(|l| l.chars().count() / 32 + 1)
            .sum::<usize>()
            .max(1);
        let size = V2::new(280.0, (60.0 + lines as f64 * 22.0).clamp(140.0, 900.0));
        let kind = WidgetKind::Note {
            text: text.to_owned(),
            color: palette::NOTE_YELLOW,
        };
        let w = Widget::new(self.ids.widget(), Rect::from_center_size(at, size), kind);
        let st = &*self.storage;
        self.selected = p.board(cur, st).map(|b| b.insert(w, st));
    }

    pub fn screen_to_world(&self, p: egui::Pos2) -> Option<V2> {
        let b = self.project.as_ref()?.loaded_board(self.current?)?;
        Some(crate::render::Xform::for_camera(&b.camera, self.canvas_rect).to_world(p))
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn world_to_screen(&self, w: V2) -> Option<egui::Pos2> {
        let b = self.project.as_ref()?.loaded_board(self.current?)?;
        Some(crate::render::Xform::for_camera(&b.camera, self.canvas_rect).to_screen(w))
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::Key;
        let (del, esc, enter, f, n, t, b) = ctx.input(|i| {
            (
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::F),
                i.key_pressed(Key::N),
                i.key_pressed(Key::T),
                i.key_pressed(Key::B),
            )
        });
        let hover = ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|p| self.canvas_rect.contains(*p));
        let at = hover.and_then(|p| self.screen_to_world(p));
        if del && let Some(id) = self.selected {
            self.actions.push(Action::Delete(id));
        }
        if esc {
            if self.selected.is_some() {
                self.selected = None;
            } else {
                self.actions.push(Action::GoUp);
            }
        }
        if enter && let Some(id) = self.selected {
            self.actions.push(self.open_or_edit(id));
        }
        if f {
            self.actions.push(Action::FitView);
        }
        if n {
            self.actions.push(Action::Add(NewWidget::Note, at));
        }
        if t {
            self.actions.push(Action::Add(NewWidget::Text, at));
        }
        if b {
            self.actions.push(Action::Add(NewWidget::Board, at));
        }
    }

    /// What double-click / Enter does on a widget.
    pub fn open_or_edit(&self, id: WidgetId) -> Action {
        let kind = self
            .project
            .as_ref()
            .zip(self.current)
            .and_then(|(p, b)| p.loaded_board(b))
            .and_then(|b| b.widget(id))
            .map(|w| w.kind.clone());
        match kind {
            Some(WidgetKind::Board { board }) => Action::OpenBoard(board),
            Some(WidgetKind::Note { .. } | WidgetKind::Text { .. }) => Action::Edit(id),
            _ => Action::BringToFront(id),
        }
    }

    fn housekeeping(&mut self, ctx: &egui::Context) {
        let frame = self.frame;
        if let (Some(p), Some(cur)) = (&mut self.project, self.current) {
            let evicted = p.evict(
                frame,
                CHUNK_IDLE_FRAMES,
                BOARD_IDLE_FRAMES,
                cur,
                &mut *self.storage,
            );
            let dirty = p.is_dirty();
            if let Err(e) = evicted {
                self.notify(format!("Save failed: {e}"));
            }
            if dirty {
                if self.last_save.elapsed() >= SAVE_EVERY {
                    self.flush();
                } else {
                    ctx.request_repaint_after(SAVE_EVERY);
                }
            }
        }
        self.textures.evict(frame, TEXTURE_IDLE_FRAMES);
        if let Some((_, t)) = &self.message {
            if t.elapsed() > Duration::from_secs(6) {
                self.message = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
    }
}

impl eframe::App for WorkspaceApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.frame += 1;
        self.textures.begin_frame();
        let ctx = ui.ctx().clone();

        self.handle_media(&ctx);
        self.shortcuts(&ctx);

        egui::Panel::left("explorer")
            .resizable(true)
            .default_size(250.0)
            .show(ui, |ui| self.explorer(ui));
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(270.0)
            .show(ui, |ui| self.inspector(ui));
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.canvas(ui));

        self.dialogs(&ctx);
        self.apply_actions(&ctx);
        self.housekeeping(&ctx);
    }

    fn on_exit(&mut self) {
        self.flush();
    }
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        v.panel_fill = Color32::from_rgb(24, 25, 29);
        v.window_fill = Color32::from_rgb(30, 32, 37);
        v.extreme_bg_color = Color32::from_rgb(16, 17, 20);
        v.selection.bg_fill = Color32::from_rgb(45, 85, 140);
        v.widgets.noninteractive.bg_stroke.color = Color32::from_rgb(40, 42, 48);
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    });
}
