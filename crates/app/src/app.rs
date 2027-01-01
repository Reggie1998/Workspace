use std::sync::{Arc, Mutex};

use board_core::{
    BoardId, Camera, Edge, FileKind, IdGen, Rect, Storage, V2, Vault, Widget, WidgetId, WidgetKind,
    storage::{file_name, join, parent, stem},
};
use eframe::egui;
use web_time::{Duration, Instant};

use crate::images::{Fingerprint, PendingImport, TextureCache, image_size};
use crate::markdown::RunCache;
use crate::notes::{NoteCache, NotePage};
use crate::render::{DrawStats, Handle};
pub use crate::tasks::{Stage, TaskSeed};

/// How often board edits are flushed to disk.
const SAVE_EVERY: Duration = Duration::from_millis(1500);
/// How often to look for changes made by other programs, if the OS file watcher
/// couldn't be started (normally the watcher reports them as they happen).
#[cfg(not(target_arch = "wasm32"))]
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// Unloading thresholds, in frames (the app only renders on input/animation).
const BOARD_IDLE_FRAMES: u64 = 1800;
const TEXTURE_IDLE_FRAMES: u64 = 900;

pub const MIN_ZOOM: f64 = 0.0005;
pub const MAX_ZOOM: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NewWidget {
    Card,
    Text,
    Note,
    Board,
    Group,
}

/// What the middle of the window shows.
#[derive(Clone, Debug, PartialEq)]
pub enum View {
    Empty,
    Board(String),
    Note(String),
    Image(String),
    File(String),
    /// Every task, by stage.
    Tasks,
    Task(String),
}

impl View {
    pub fn path(&self) -> Option<&str> {
        match self {
            View::Empty | View::Tasks => None,
            View::Board(p) | View::Note(p) | View::Image(p) | View::File(p) | View::Task(p) => Some(p),
        }
    }

    pub fn in_tasks(&self) -> bool {
        matches!(self, View::Tasks | View::Task(_))
    }
}

/// Something put on a canvas from elsewhere.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasItem {
    File(String),
    /// Markdown, as a card of its own.
    Card(String),
    Image(String),
}

/// Where an image that arrived goes.
enum ImageTarget {
    Board,
    Note,
    /// One side of a task's before and after.
    Result(usize, crate::results::Part),
    /// The message to Claude being typed.
    #[cfg(not(target_arch = "wasm32"))]
    Prompt(String),
}

pub enum Drag {
    Pan,
    /// Moving widgets (a group carries what's inside it). Positions are worked out
    /// from where the drag started each frame, so snapping never accumulates drift.
    Move {
        ids: Vec<WidgetId>,
        /// Each widget's rect when the drag started; the first one leads the snapping.
        origins: Vec<Rect>,
        start: V2,
        /// Rects of the other widgets on screen, to align with.
        targets: Vec<Rect>,
    },
    Resize {
        id: WidgetId,
        handle: Handle,
        start_rect: Rect,
        start: V2,
        targets: Vec<Rect>,
    },
    /// Drawing a new edge from one widget's side.
    Connect {
        from: WidgetId,
        side: board_core::Side,
        to: egui::Pos2,
    },
}

pub struct Editing {
    pub id: WidgetId,
    pub focus_pending: bool,
}

pub enum Dialog {
    Rename { path: String, name: String },
    Trash { path: String },
    NewFolder { dir: String, name: String },
}

pub struct Switcher {
    pub query: String,
    pub selected: usize,
}

/// Things the UI asks for; applied after the UI pass so nothing is borrowed twice.
pub enum Action {
    Open(String),
    /// Step into a board shown on the current one (Esc steps back out).
    Enter(String),
    Back,
    Forward,
    GoUp,
    FollowLink { target: String, from: String },
    Add(NewWidget, Option<V2>),
    AddFile { path: String, at: Option<V2> },
    PickImage(Option<V2>),
    Delete(WidgetId),
    DeleteEdge(String),
    Edit(WidgetId),
    BringToFront(WidgetId),
    FitView,
    /// Switch the open note between its page and its plain text.
    ToggleSource,
    NewNote(String),
    NewBoard(String),
    Dialog(Dialog),
    QuickSwitcher,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    OpenVaultPicker,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    OpenVault(String),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Reveal(String),
    /// Put a file's or folder's full path on the clipboard.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    CopyPath(String),
    /// Add (`on`) or remove a bookmark of a file or folder.
    Bookmark { path: String, on: bool },
    /// Unfold a folder and its parents in the file tree.
    ShowFolder(String),
    /// Copy an item to the system clipboard: an image as an image, a card or text as text.
    CopyWidget(WidgetId),
    /// Move a file or folder into `dir` (dragged in the file tree), just before `before`.
    MoveItem { path: String, dir: String, before: Option<String> },
    /// Sort a folder's entries by name again.
    ClearOrder(String),
    /// Put something on a board (`None`: a new one) without leaving the page.
    ToCanvas { item: CanvasItem, board: Option<String> },
    CopyImage(String),
    CopyText(String),
    ShowTasks,
    /// Back to the note or board that was open before the tasks.
    ShowDocs,
    /// A new task, opened to add to.
    MakeTask(TaskSeed),
    /// A new task about an item on the board.
    TaskFrom(WidgetId),
    /// A new task by name, at the top of its stage.
    AddTask { title: String, priority: Option<u8>, parent: Option<String> },
    SetPriority(String, Option<u8>),
    /// Put a task under another, or on its own.
    Nest { path: String, parent: Option<String>, stage: Stage, order: Option<f64> },
    MoveTask { path: String, stage: Stage, order: Option<f64> },
    /// Name a task's file after its title.
    FitTaskName(String),
    /// Let Claude work on a task.
    #[cfg(not(target_arch = "wasm32"))]
    RunTask(String),
    #[cfg(not(target_arch = "wasm32"))]
    Github(crate::github_ui::GhCmd),
    #[cfg(not(target_arch = "wasm32"))]
    Claude { path: String, cmd: crate::claude_ui::ClaudeCmd },
    /// Close, and start the new version.
    #[cfg(not(target_arch = "wasm32"))]
    Update,
    /// Copy a reference to an item (`None`: to what's on screen), to paste into a task.
    #[cfg(not(target_arch = "wasm32"))]
    CopyClaudeRef(Option<WidgetId>),
    /// Add a reference to an item (`None`: to what's on screen) to a task's description.
    #[cfg(not(target_arch = "wasm32"))]
    AddClaudeRef { target: Option<WidgetId>, task: String },
}

/// App settings (not vault data): which vaults were opened, and the fonts.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub vaults: Vec<String>,
    #[serde(default)]
    pub last: Option<String>,
    /// Installed font for text, by family name ("" for the built-in one).
    #[serde(default = "default_text_font")]
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub text_font: String,
    /// Installed font for code, by family name ("" for the built-in one).
    #[serde(default = "default_code_font")]
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub code_font: String,
    /// How text looks.
    #[serde(default)]
    pub look: crate::reading::Look,
    /// Alignment guides and grid snapping while moving and resizing.
    #[serde(default)]
    pub snap: crate::snap::SnapSettings,
    /// How the last task was handed to Claude; the next one starts from that.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default)]
    pub claude: crate::claude_info::Setup,
}

fn default_text_font() -> String {
    "Lato".into()
}

fn default_code_font() -> String {
    "Cascadia Code".into()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            vaults: Vec::new(),
            last: None,
            text_font: default_text_font(),
            code_font: default_code_font(),
            look: Default::default(),
            snap: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            claude: Default::default(),
        }
    }
}

pub struct WorkspaceApp {
    pub storage: Box<dyn Storage>,
    pub vault: Vault,
    pub vault_name: String,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub config: AppConfig,
    pub ids: IdGen,
    pub view: View,
    back: Vec<View>,
    forward: Vec<View>,
    /// Boards we stepped into from, outermost first (the breadcrumb).
    pub trail: Vec<String>,
    pub note: Option<NotePage>,
    pub notes: NoteCache,
    pub runs: RunCache,
    /// Whether how text looks was saved since it last changed.
    pub look_saved: bool,
    /// The notes and tasks that were open, with their pages' ids.
    pub pages: std::collections::HashMap<String, u64>,
    pub text_cache: crate::text_cache::TextCache,
    pub selected: Option<WidgetId>,
    pub selected_edge: Option<String>,
    pub editing: Option<Editing>,
    pub drag: Option<Drag>,
    pub textures: TextureCache,
    pub videos: crate::videos::Videos,
    /// An image that's open large.
    #[cfg(not(target_arch = "wasm32"))]
    pub preview: Option<crate::previews::Preview>,
    /// What to write in again after that, and for how many frames to ask for it.
    #[cfg(not(target_arch = "wasm32"))]
    pub write_on: Option<(egui::Id, u8)>,
    pub frame: u64,
    pub stats: DrawStats,
    /// Alignment guide lines to draw while a widget is being moved or resized.
    pub guides: Vec<crate::snap::Guide>,
    pub canvas_rect: egui::Rect,
    pub pending_imports: Arc<Mutex<Vec<PendingImport>>>,
    pub dialog: Option<Dialog>,
    pub switcher: Option<Switcher>,
    pub actions: Vec<Action>,
    pub message: Option<(String, Instant)>,
    /// Where (world) and on what the canvas context menu was opened.
    pub context_at: Option<V2>,
    pub context_target: Option<WidgetId>,
    /// Boards opened lately, for "Add to canvas".
    pub recent_boards: Vec<String>,
    /// The image clicked in a note: Ctrl+C copies it.
    pub picked_image: Option<String>,
    /// Shown before the tasks were opened.
    pub last_doc: View,
    pub cards: crate::tasks::CardCache,
    /// The name being typed for a new task.
    pub new_task: String,
    pub new_priority: Option<u8>,
    /// A task being added under the open one.
    pub new_part: String,
    /// The open task's before and after.
    pub results: Option<crate::results_ui::ResultsPage>,
    /// Where its sides are on screen, to paste and drop images on.
    pub result_zones: Vec<(egui::Rect, usize, crate::results::Part)>,
    /// Where on screen the image being imported was dropped or pasted.
    media_pos: Option<egui::Pos2>,
    /// A text field had the keyboard last frame (Esc then only leaves the field).
    was_typing: bool,
    /// Messages from background threads.
    outbox: Arc<Mutex<Vec<String>>>,
    /// The image last copied with Ctrl+C, so pasting it back places the same file.
    copied_image: Option<(String, Fingerprint)>,
    last_save: Instant,
    #[cfg(not(target_arch = "wasm32"))]
    last_watch: Instant,
    #[cfg(not(target_arch = "wasm32"))]
    watcher: Option<crate::watch::DiskWatcher>,
    #[cfg(not(target_arch = "wasm32"))]
    egui_ctx: egui::Context,
    /// Claude's work on tasks, and the Claude Code processes behind it.
    #[cfg(not(target_arch = "wasm32"))]
    pub claude: crate::claude::Tasks,
    #[cfg(not(target_arch = "wasm32"))]
    pub claude_opts: crate::claude_ui::RunOptions,
    /// A task's side panel shows its details, not the conversation.
    #[cfg(not(target_arch = "wasm32"))]
    pub task_details: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub alerts: crate::alerts::Alerts,
    /// There's a newer version of the app's program file.
    #[cfg(not(target_arch = "wasm32"))]
    pub update_ready: Arc<std::sync::atomic::AtomicBool>,
    /// Fonts just chosen and read, with the text font's name.
    #[cfg(not(target_arch = "wasm32"))]
    pub new_fonts: Arc<Mutex<Option<(String, egui::FontDefinitions)>>>,
    /// How each run was last seen, to notice it finishing.
    #[cfg(not(target_arch = "wasm32"))]
    pub claude_seen: std::collections::HashMap<String, crate::claude::Status>,
    #[cfg(not(target_arch = "wasm32"))]
    pub gh: crate::github_ui::GhState,
    #[cfg(windows)]
    paste_watch: crate::media::PasteKeyWatch,
    #[cfg(target_arch = "wasm32")]
    web_hooks: crate::media::WebHooks,
}

impl WorkspaceApp {
    pub fn new(cc: &eframe::CreationContext<'_>, storage: Box<dyn Storage>, vault_name: String, config: AppConfig) -> Self {
        crate::theme::setup(&cc.egui_ctx);
        crate::reading::apply(&cc.egui_ctx, config.look);
        cc.egui_ctx.set_zoom_factor(crate::reading::look().zoom);
        let seed = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678);
        let pending_imports: Arc<Mutex<Vec<PendingImport>>> = Arc::default();
        #[cfg(target_arch = "wasm32")]
        let web_hooks = crate::media::WebHooks::install(pending_imports.clone(), cc.egui_ctx.clone());

        let vault = Vault::open(&*storage);
        #[cfg(not(target_arch = "wasm32"))]
        let vault_root = std::path::PathBuf::from(storage.location());
        let mut app = Self {
            storage,
            vault,
            vault_name,
            config,
            ids: IdGen::new(seed),
            view: View::Empty,
            back: Vec::new(),
            forward: Vec::new(),
            trail: Vec::new(),
            note: None,
            notes: NoteCache::default(),
            runs: RunCache::default(),
            text_cache: Default::default(),
            look_saved: true,
            pages: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            new_fonts: Arc::default(),
            selected: None,
            selected_edge: None,
            editing: None,
            drag: None,
            textures: TextureCache::default(),
            videos: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            preview: None,
            #[cfg(not(target_arch = "wasm32"))]
            write_on: None,
            frame: 0,
            stats: DrawStats::default(),
            canvas_rect: egui::Rect::NOTHING,
            pending_imports,
            recent_boards: Vec::new(),
            picked_image: None,
            last_doc: View::Empty,
            cards: Default::default(),
            new_task: String::new(),
            new_priority: None,
            new_part: String::new(),
            results: None,
            result_zones: Vec::new(),
            media_pos: None,
            was_typing: false,
            outbox: Arc::default(),
            copied_image: None,
            dialog: None,
            switcher: None,
            actions: Vec::new(),
            message: None,
            guides: Vec::new(),
            context_at: None,
            context_target: None,
            last_save: Instant::now(),
            #[cfg(not(target_arch = "wasm32"))]
            last_watch: Instant::now(),
            #[cfg(not(target_arch = "wasm32"))]
            watcher: None,
            #[cfg(not(target_arch = "wasm32"))]
            egui_ctx: cc.egui_ctx.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            claude: crate::claude::Tasks::new(cc.egui_ctx.clone(), vault_root),
            #[cfg(not(target_arch = "wasm32"))]
            claude_opts: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            task_details: false,
            #[cfg(not(target_arch = "wasm32"))]
            update_ready: Arc::default(),
            #[cfg(not(target_arch = "wasm32"))]
            alerts: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            claude_seen: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            gh: Default::default(),
            #[cfg(windows)]
            paste_watch: Default::default(),
            #[cfg(target_arch = "wasm32")]
            web_hooks,
        };
        #[cfg(not(target_arch = "wasm32"))]
        {
            app.watch_vault();
            app.meet_claude();
        }
        app.start();
        app
    }

    /// Ask the OS to report changes in the vault folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn watch_vault(&mut self) {
        let root = std::path::PathBuf::from(self.storage.location());
        self.watcher = crate::watch::DiskWatcher::new(root, self.egui_ctx.clone());
    }

    /// Open the last file, seeding an empty vault with a welcome note and board.
    fn start(&mut self) {
        if self.vault.file_count() == 0 {
            crate::welcome::seed(&mut self.vault, &mut *self.storage, &mut self.ids);
        }
        let last = self.vault.state.last_open.clone().filter(|p| self.vault.kind(p).is_some());
        if let Some(p) = last.or_else(|| self.first_doc()) {
            self.open(&p, false);
        }
    }

    /// What to show when nothing was open.
    fn first_doc(&self) -> Option<String> {
        let usual = ["Welcome.canvas", "Home.md", "README.md"].into_iter().find(|p| self.vault.kind(p).is_some());
        usual.map(str::to_owned).or_else(|| {
            let mut notes = self.vault.files().filter(|(p, k)| *k == FileKind::Note && !crate::tasks::is_task(p));
            notes.next().map(|(p, _)| p.to_owned())
        })
    }

    /// A vault path (`dir/file.md`) as a path on disk, with the OS's separators.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn full_path(&self, path: &str) -> std::path::PathBuf {
        let mut full = std::path::PathBuf::from(self.storage.location());
        full.extend(path.split('/').filter(|p| !p.is_empty()));
        full
    }

    pub fn notify(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        log::info!("{msg}");
        self.message = Some((msg, Instant::now()));
    }

    // ---------------------------------------------------------------- saving

    pub fn flush(&mut self) {
        self.save_note(true);
        self.save_results();
        #[cfg(not(target_arch = "wasm32"))]
        self.claude.keep_unsent(true);
        if let Err(e) = self.vault.save(&mut *self.storage) {
            self.notify(format!("Save failed: {e}"));
        }
        self.last_save = Instant::now();
    }

    // ---------------------------------------------------------------- navigation

    pub fn current_board(&self) -> Option<BoardId> {
        match &self.view {
            View::Board(p) => self.vault.known_board_id(p),
            _ => None,
        }
    }

    fn reset_selection(&mut self) {
        self.selected = None;
        self.selected_edge = None;
        self.editing = None;
        self.drag = None;
    }

    /// Show a file. `remember`: push the current view on the back stack.
    pub fn open(&mut self, path: &str, remember: bool) {
        let Some(kind) = self.vault.kind(path) else {
            self.notify(format!("{path} doesn't exist"));
            return;
        };
        let view = match kind {
            FileKind::Canvas => View::Board(path.to_owned()),
            FileKind::Note if crate::tasks::is_task(path) => View::Task(path.to_owned()),
            FileKind::Note => View::Note(path.to_owned()),
            FileKind::Image => View::Image(path.to_owned()),
            FileKind::Other => View::File(path.to_owned()),
        };
        self.go_to(view, remember);
    }

    pub fn go_to(&mut self, view: View, remember: bool) {
        if view == self.view {
            return;
        }
        if remember && self.view != View::Empty {
            self.back.push(self.view.clone());
            self.forward.clear();
        }
        self.trail.clear();
        self.show(view);
    }

    /// The note or board that was open before the tasks, or the one to start with.
    fn show_docs(&mut self) {
        let last = std::mem::replace(&mut self.last_doc, View::Empty);
        if last.path().is_some_and(|p| self.vault.contains(p)) {
            self.go_to(last, true);
        } else if let Some(p) = self.first_doc() {
            self.open(&p, true);
        } else {
            self.go_to(View::Empty, true);
        }
    }

    fn show(&mut self, view: View) {
        self.save_note(true);
        self.save_results();
        self.reset_selection();
        if let Some(n) = self.note.take() {
            self.pages.insert(n.path, n.uid);
        }
        self.results = None;
        self.result_zones.clear();
        self.picked_image = None;
        if !self.view.in_tasks() && view.in_tasks() {
            self.last_doc = self.view.clone();
        }
        if let View::Board(p) = &view {
            self.recent_boards.retain(|b| b != p);
            self.recent_boards.insert(0, p.clone());
        }
        if let Some(p) = view.path() {
            self.vault.set_last_open(p);
        }
        if let Some(p) = view.path().filter(|_| !view.in_tasks()) {
            // Reveal the file in the tree.
            let mut dir = parent(p);
            while !dir.is_empty() {
                self.vault.set_folder_open(dir, true);
                dir = parent(dir);
            }
        }
        match &view {
            View::Note(p) | View::Task(p) => {
                let text = self.vault.read_text(p, &*self.storage).unwrap_or_default();
                let mut page = NotePage::new(p.clone(), text, self.storage.modified(p));
                page.backlinks = self.vault.backlinks(p, &*self.storage);
                self.note = Some(page);
            }
            View::Board(p) => {
                let id = self.vault.board_id(p);
                if let Some(b) = self.vault.board(id, &*self.storage, &mut self.ids) {
                    if b.camera == Camera::default() && b.widget_count() > 0 && !self.vault.state.cameras.contains_key(p) {
                        self.actions.push(Action::FitView);
                    }
                } else if let Some(e) = self.vault.board_error(p) {
                    let msg = format!("Can't read {p}: {e}. It won't be changed.");
                    self.notify(msg);
                }
            }
            _ => {}
        }
        self.view = view;
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Show a page that was open before, as far down as it was.
    fn show_again(&mut self, view: View) {
        self.trail.clear();
        self.show(view);
        if let Some(n) = self.note.as_mut()
            && let Some(uid) = self.pages.get(&n.path)
        {
            n.uid = *uid;
        }
    }

    fn go_back(&mut self) {
        if let Some(v) = self.back.pop() {
            self.forward.push(self.view.clone());
            self.show_again(v);
        }
    }

    fn go_forward(&mut self) {
        if let Some(v) = self.forward.pop() {
            self.back.push(self.view.clone());
            self.show_again(v);
        }
    }

    fn enter_board(&mut self, path: &str) {
        let View::Board(cur) = self.view.clone() else { return };
        if self.vault.kind(path) != Some(FileKind::Canvas) {
            self.notify(format!("{path} doesn't exist"));
            return;
        }
        let trail = {
            let mut t = std::mem::take(&mut self.trail);
            t.push(cur);
            t
        };
        self.show(View::Board(path.to_owned()));
        self.trail = trail;
    }

    /// Esc: leave the nested board we stepped into, else go back.
    fn go_up(&mut self) {
        let leaving = self.view.path().map(str::to_owned);
        if let Some(parent_board) = self.trail.pop() {
            let trail = std::mem::take(&mut self.trail);
            self.show(View::Board(parent_board.clone()));
            self.trail = trail;
            // Select the widget we came out of.
            if let (Some(leaving), Some(id)) = (leaving, self.current_board())
                && let Some(b) = self.vault.loaded_board(id)
            {
                self.selected = b
                    .all_widgets()
                    .iter()
                    .find(|w| matches!(&w.kind, WidgetKind::Board { path } if *path == leaving))
                    .map(|w| w.id);
            }
        } else {
            self.go_back();
        }
    }

    /// Show a file in the file manager, off the UI thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reveal_on_disk(&self, full: std::path::PathBuf) {
        let (out, ctx) = (self.outbox.clone(), self.egui_ctx.clone());
        std::thread::spawn(move || {
            if let Some(msg) = crate::shell::reveal(&full) {
                out.lock().unwrap_or_else(|e| e.into_inner()).push(msg);
                ctx.request_repaint();
            }
        });
    }

    fn follow_link(&mut self, target: &str, from: &str) {
        let (file, heading) = match target.split_once('#') {
            Some((f, h)) => (f, Some(h.to_owned())),
            None => (target, None),
        };
        if file.is_empty() {
            // `[[#Heading]]` inside the same note.
            if let Some(n) = self.note.as_mut() {
                n.scroll_to = heading;
            }
            return;
        }
        match self.vault.resolve(file, from) {
            Some(path) if path.ends_with(".canvas") => {
                // `board.canvas#node-id` (a reference from a Claude task): open it at that item.
                self.open(&path, true);
                if let Some(node) = heading
                    && let Some(b) = self.current_board()
                    && let Some(board) = self.vault.board(b, &*self.storage, &mut self.ids)
                {
                    let area = node.strip_prefix("area=").map(|nums| nums.split(',').filter_map(|n| n.parse::<f64>().ok()).collect::<Vec<_>>());
                    let found = match area {
                        Some(v) if v.len() == 4 => Some((None, V2::new(v[0] + v[2] / 2.0, v[1] + v[3] / 2.0))),
                        Some(_) => None,
                        None => board.all_widgets().into_iter().find(|w| w.node_id == node).map(|w| (Some(w.id), w.rect.center())),
                    };
                    if let Some((id, center)) = found {
                        board.camera.center = center;
                        self.selected = id;
                        self.selected_edge = None;
                    }
                }
            }
            Some(path) => {
                self.open(&path, true);
                if let Some(n) = self.note.as_mut() {
                    n.scroll_to = heading;
                }
            }
            None => {
                // Like Obsidian: following a link to a missing note creates it next to the linking file.
                let name = file_name(file).trim_end_matches(".md");
                // (From a task it goes to the top folder: notes in `_tasks` are tasks.)
                let near = if from.starts_with("_tasks/") { "" } else { parent(from) };
                let dir = if file.contains('/') { parent(file).to_owned() } else { near.to_owned() };
                let path = join(&dir, &format!("{name}.md"));
                match self.vault.create_file(&path, b"", &mut *self.storage) {
                    Ok(()) => {
                        self.open(&path, true);
                        if let Some(n) = self.note.as_mut() {
                            n.begin_insert(0, "");
                        }
                    }
                    Err(e) => self.notify(format!("Could not create {path}: {e}")),
                }
            }
        }
    }

    /// After a rename/move, point everything we remember at the new path.
    fn remap(&mut self, old: &str, new: &str) {
        let map = |p: &str| -> Option<String> {
            if p == old {
                Some(new.to_owned())
            } else {
                p.strip_prefix(&format!("{old}/")).map(|rest| format!("{new}/{rest}"))
            }
        };
        let fix_view = |v: &mut View| {
            let replacement = v.path().and_then(&map);
            if let Some(n) = replacement {
                match v {
                    View::Board(p) | View::Note(p) | View::Image(p) | View::File(p) | View::Task(p) => *p = n,
                    View::Empty | View::Tasks => {}
                }
            }
        };
        fix_view(&mut self.view);
        self.back.iter_mut().for_each(fix_view);
        self.forward.iter_mut().for_each(fix_view);
        fix_view(&mut self.last_doc);
        for b in &mut self.recent_boards {
            if let Some(n) = map(b) {
                *b = n;
            }
        }
        for t in &mut self.trail {
            if let Some(n) = map(t) {
                *t = n;
            }
        }
        if let Some(note) = &mut self.note
            && let Some(n) = map(&note.path)
        {
            note.path = n;
        }
        self.notes.clear();
        self.textures.clear();
    }

    // ---------------------------------------------------------------- vaults

    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_vault(&mut self, path: &str) {
        self.flush();
        let storage = crate::storage::NativeStorage::new(std::path::PathBuf::from(path));
        self.storage = Box::new(storage);
        self.vault = Vault::open(&*self.storage);
        self.claude = crate::claude::Tasks::new(self.egui_ctx.clone(), std::path::PathBuf::from(path));
        self.meet_claude();
        self.gh = Default::default();
        self.cards = Default::default();
        self.recent_boards.clear();
        self.last_doc = View::Empty;
        self.results = None;
        self.new_task.clear();
        self.watch_vault();
        self.vault_name = file_name(&path.replace('\\', "/")).to_owned();
        self.config.vaults.retain(|v| v != path);
        self.config.vaults.insert(0, path.to_owned());
        self.config.last = Some(path.to_owned());
        crate::save_config(&self.config);
        self.back.clear();
        self.forward.clear();
        self.trail.clear();
        self.notes.clear();
        self.textures.clear();
        self.view = View::Empty;
        self.note = None;
        self.reset_selection();
        self.start();
    }

    // ---------------------------------------------------------------- widgets

    fn view_center(&self) -> V2 {
        self.current_board()
            .and_then(|b| self.vault.loaded_board(b))
            .map_or(V2::ZERO, |b| b.camera.center)
    }

    fn zoom(&self) -> f64 {
        self.current_board()
            .and_then(|b| self.vault.loaded_board(b))
            .map_or(1.0, |b| b.camera.zoom)
    }

    /// Folder for new files: the one holding what's open (Obsidian's "same folder as current file").
    pub fn current_dir(&self) -> String {
        let doc = if self.view.in_tasks() { &self.last_doc } else { &self.view };
        doc.path().map(|p| parent(p).to_owned()).unwrap_or_default()
    }

    pub(crate) fn insert_widget(&mut self, rect: Rect, kind: WidgetKind) -> Option<WidgetId> {
        let id = self.current_board()?;
        let node = self.ids.canvas_id();
        let w = Widget::new(self.ids.widget(), node, rect, kind);
        let b = self.vault.board(id, &*self.storage, &mut self.ids)?;
        let wid = b.insert(w);
        self.selected = Some(wid);
        self.selected_edge = None;
        Some(wid)
    }

    pub fn add_widget(&mut self, kind: NewWidget, at: Option<V2>) {
        if self.current_board().is_none() {
            return;
        }
        let at = at.unwrap_or_else(|| self.view_center());
        let dir = self.current_dir();
        match kind {
            NewWidget::Card => {
                if let Some(id) = self.insert_widget(Rect::from_center_size(at, V2::new(260.0, 120.0)), WidgetKind::Card { text: String::new() }) {
                    self.editing = Some(Editing { id, focus_pending: true });
                }
            }
            NewWidget::Text => {
                let kind = WidgetKind::Label { text: String::new(), font_size: 28.0 };
                if let Some(id) = self.insert_widget(Rect::from_center_size(at, V2::new(360.0, 60.0)), kind) {
                    self.editing = Some(Editing { id, focus_pending: true });
                }
            }
            NewWidget::Group => {
                self.insert_widget(
                    Rect::from_center_size(at, V2::new(640.0, 420.0)),
                    WidgetKind::Group { label: "Group".into() },
                );
            }
            NewWidget::Note => {
                let path = self.vault.unique_path(&dir, "Untitled", "md", &*self.storage);
                if let Err(e) = self.vault.create_file(&path, b"", &mut *self.storage) {
                    return self.notify(format!("Could not create {path}: {e}"));
                }
                self.insert_widget(Rect::from_center_size(at, V2::new(400.0, 400.0)), WidgetKind::File { path: path.clone(), subpath: None });
                let name = stem(&path).to_owned();
                self.dialog = Some(Dialog::Rename { path, name });
            }
            NewWidget::Board => {
                let path = self.vault.unique_path(&dir, "Untitled board", "canvas", &*self.storage);
                let empty = board_core::canvas_file::serialize(&board_core::Board::new(BoardId(0), String::new()));
                if let Err(e) = self.vault.create_file(&path, &empty, &mut *self.storage) {
                    return self.notify(format!("Could not create {path}: {e}"));
                }
                self.insert_widget(Rect::from_center_size(at, V2::new(560.0, 380.0)), WidgetKind::Board { path: path.clone() });
                let name = stem(&path).to_owned();
                self.dialog = Some(Dialog::Rename { path, name });
            }
        }
    }

    /// Put an existing vault file on the board (dragged from the file tree).
    pub fn add_file(&mut self, path: &str, at: Option<V2>) {
        let at = at.unwrap_or_else(|| self.view_center());
        if self.view.path() == Some(path) {
            return self.notify("A board can't contain itself");
        }
        if let Some((kind, size)) = self.file_widget(path, self.zoom()) {
            self.insert_widget(Rect::from_center_size(at, size), kind);
        }
    }

    /// How a vault file shows on a board, and how big.
    fn file_widget(&self, path: &str, zoom: f64) -> Option<(WidgetKind, V2)> {
        let file = path.to_owned();
        Some(match self.vault.kind(path)? {
            FileKind::Canvas => (WidgetKind::Board { path: file }, V2::new(560.0, 380.0)),
            FileKind::Image => {
                let size = self.storage.read(path).and_then(|b| image_size(&b)).unwrap_or((400, 300));
                (WidgetKind::Image { path: file }, self.image_world_size(size, zoom))
            }
            FileKind::Note => (WidgetKind::File { path: file, subpath: None }, V2::new(400.0, 400.0)),
            FileKind::Other => (WidgetKind::File { path: file, subpath: None }, V2::new(400.0, 120.0)),
        })
    }

    /// Put something on a board, in free space near where that board was last looked at.
    fn send_to_canvas(&mut self, item: CanvasItem, board: Option<String>) {
        self.save_note(true);
        let created = board.is_none();
        let path = match board {
            Some(b) => b,
            None => {
                let name = match &item {
                    CanvasItem::File(p) => format!("{} canvas", stem(p)),
                    _ => "Untitled canvas".to_owned(),
                };
                let path = self.vault.unique_path(&self.current_dir(), &name, "canvas", &*self.storage);
                let empty = board_core::canvas_file::serialize(&board_core::Board::new(BoardId(0), String::new()));
                if let Err(e) = self.vault.create_file(&path, &empty, &mut *self.storage) {
                    return self.notify(format!("Could not create {path}: {e}"));
                }
                path
            }
        };
        let (kind, size) = match item {
            CanvasItem::File(f) | CanvasItem::Image(f) => {
                if f == path {
                    return self.notify("A board can't contain itself");
                }
                match self.file_widget(&f, 1.0) {
                    Some(w) => w,
                    None => return self.notify(format!("{f} doesn't exist")),
                }
            }
            CanvasItem::Card(text) => {
                let size = card_size(&text);
                (WidgetKind::Card { text: text.trim().to_owned() }, size)
            }
        };
        let id = self.vault.board_id(&path);
        let (wid, node) = (self.ids.widget(), self.ids.canvas_id());
        let Some(b) = self.vault.board(id, &*self.storage, &mut self.ids) else {
            return self.notify(format!("Can't read {path}, so nothing was added"));
        };
        let others: Vec<Rect> = b.all_widgets().iter().map(|w| w.rect).collect();
        let at = free_spot(&others, b.camera.center, size);
        b.insert(Widget::new(wid, node, Rect::from_center_size(at, size), kind));
        if created {
            self.open(&path, true);
            self.dialog = Some(Dialog::Rename { name: stem(&path).to_owned(), path });
        } else {
            self.recent_boards.retain(|b| *b != path);
            self.recent_boards.insert(0, path.clone());
            self.notify(format!("Added to {}", stem(&path)));
        }
    }

    /// Natural size on screen, capped at half the canvas so a big photo doesn't cover everything.
    fn image_world_size(&self, (px_w, px_h): (u32, u32), zoom: f64) -> V2 {
        let longest = px_w.max(px_h).max(1) as f64;
        let canvas_side = self.canvas_rect.width().min(self.canvas_rect.height()) as f64;
        let cap = if canvas_side > 0.0 { (canvas_side * 0.5).min(640.0) } else { 480.0 };
        let fit = longest.min(cap) / zoom.max(1e-6) / longest;
        V2::new(px_w as f64 * fit, px_h as f64 * fit)
    }

    /// An image arrived (paste, drop, picker): save it to the attachments folder, then
    /// show it on the board, or embed it in the open note or task.
    pub fn import_image(&mut self, name: &str, bytes: &[u8], at: Option<V2>, ctx: &egui::Context) {
        let Some(size) = image_size(bytes) else {
            self.notify(format!("{name}: not an image this app can read"));
            return;
        };
        if self.image_target(ctx).is_none() {
            self.notify("Open a board, a note or a task to add images to it");
            return;
        }
        let path = match self.vault.add_attachment(name, bytes, &mut *self.storage) {
            Ok(p) => p,
            Err(e) => return self.notify(format!("Could not store {name}: {e}")),
        };
        self.place_image(path, size, at, ctx);
    }

    /// Where an image arriving now goes.
    fn image_target(&self, ctx: &egui::Context) -> Option<ImageTarget> {
        if self.current_board().is_some() {
            return Some(ImageTarget::Board);
        }
        self.note.as_ref()?;
        if let Some(p) = self.media_pos
            && let Some((_, i, part)) = self.result_zones.iter().find(|(r, ..)| r.contains(p))
        {
            return Some(ImageTarget::Result(*i, *part));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(log) = self.open_task_log()
            && (self.preview.is_some() || ctx.memory(|m| m.has_focus(crate::claude_ui::prompt_id(&log))))
        {
            return Some(ImageTarget::Prompt(log));
        }
        let _ = ctx;
        Some(ImageTarget::Note)
    }

    /// Show an image file of the vault on the board, or embed it in the open note or task.
    fn place_image(&mut self, path: String, size: (u32, u32), at: Option<V2>, ctx: &egui::Context) {
        let embed = format!("![[{}]]", self.vault.link_text(&path));
        match self.image_target(ctx) {
            Some(ImageTarget::Board) => {
                let at = at.unwrap_or_else(|| self.view_center());
                let r = Rect::from_center_size(at, self.image_world_size(size, self.zoom()));
                self.insert_widget(r, WidgetKind::Image { path });
            }
            Some(ImageTarget::Note) => {
                let pos = self.media_pos;
                if let Some(n) = self.note.as_mut() {
                    n.insert_at_cursor(ctx, &embed, pos);
                }
            }
            Some(ImageTarget::Result(i, part)) => self.add_to_result(i, part, &embed),
            #[cfg(not(target_arch = "wasm32"))]
            Some(ImageTarget::Prompt(log)) => {
                self.attach_image(ctx, &log, path);
            }
            None => self.notify("Open a board, a note or a task to add images to it"),
        }
    }

    /// Obsidian's name for pasted images.
    pub fn pasted_image_name() -> String {
        format!("Pasted image {}.png", chrono::Local::now().format("%Y%m%d%H%M%S"))
    }

    pub fn pick_image(&mut self, ctx: &egui::Context, at: Option<V2>) {
        const EXT: &[&str] = board_core::canvas_file::IMAGE_EXTENSIONS;
        self.media_pos = None;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = rfd::FileDialog::new().add_filter("Images", EXT).pick_file() {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.import_image(&name, &bytes, at, ctx);
                }
                Err(e) => self.notify(format!("Could not read {}: {e}", path.display())),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let queue = self.pending_imports.clone();
            let ctx = ctx.clone();
            let at = at.and_then(|w| self.world_to_screen(w));
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(file) = rfd::AsyncFileDialog::new().add_filter("Images", EXT).pick_file().await {
                    let bytes = file.read().await;
                    queue.lock().unwrap().push(PendingImport { name: file.file_name(), bytes, at, paste: false });
                    ctx.request_repaint();
                }
            });
        }
    }

    pub fn delete_widget(&mut self, id: WidgetId) {
        let Some(b) = self.current_board() else { return };
        if let Some(board) = self.vault.board(b, &*self.storage, &mut self.ids) {
            board.remove(id);
        }
        if self.selected == Some(id) {
            self.selected = None;
        }
        if self.editing.as_ref().is_some_and(|e| e.id == id) {
            self.editing = None;
        }
    }

    pub fn add_edge(&mut self, from: WidgetId, from_side: board_core::Side, to: WidgetId, to_side: board_core::Side) {
        let Some(b) = self.current_board() else { return };
        let id = self.ids.canvas_id();
        if let Some(board) = self.vault.board(b, &*self.storage, &mut self.ids) {
            board.add_edge(Edge {
                id: id.clone(),
                from,
                to,
                from_side: Some(from_side),
                to_side: Some(to_side),
                from_arrow: false,
                to_arrow: true,
                label: None,
                color: None,
                raw: Default::default(),
            });
            self.selected = None;
            self.selected_edge = Some(id);
        }
    }

    pub fn fit_view(&mut self) {
        let canvas = self.canvas_rect;
        let Some(id) = self.current_board() else { return };
        let Some(b) = self.vault.board(id, &*self.storage, &mut self.ids) else { return };
        let Some(bounds) = b.content_bounds() else {
            b.camera = Camera::default();
            return;
        };
        let (w, h) = if canvas.is_positive() { (canvas.width() as f64, canvas.height() as f64) } else { (1200.0, 800.0) };
        let zoom = (w / (bounds.width() * 1.12)).min(h / (bounds.height() * 1.12)).clamp(MIN_ZOOM, 2.0);
        b.camera = Camera { center: bounds.center(), zoom };
    }

    // ---------------------------------------------------------------- files

    fn new_note(&mut self, dir: &str) {
        let path = self.vault.unique_path(dir, "Untitled", "md", &*self.storage);
        match self.vault.create_file(&path, b"", &mut *self.storage) {
            Ok(()) => {
                self.open(&path, true);
                self.dialog = Some(Dialog::Rename { name: stem(&path).to_owned(), path });
            }
            Err(e) => self.notify(format!("Could not create {path}: {e}")),
        }
    }

    fn new_board(&mut self, dir: &str) {
        let path = self.vault.unique_path(dir, "Untitled board", "canvas", &*self.storage);
        let empty = board_core::canvas_file::serialize(&board_core::Board::new(BoardId(0), String::new()));
        match self.vault.create_file(&path, &empty, &mut *self.storage) {
            Ok(()) => {
                self.open(&path, true);
                self.dialog = Some(Dialog::Rename { name: stem(&path).to_owned(), path });
            }
            Err(e) => self.notify(format!("Could not create {path}: {e}")),
        }
    }

    pub fn rename(&mut self, path: &str, new_name: &str) {
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return self.notify("Names can't be empty or contain / \\ : * ? \" < > |");
        }
        let is_folder = self.vault.is_folder(path);
        let ext = if is_folder { String::new() } else { board_core::storage::extension(path) };
        let file = if ext.is_empty() || new_name.to_lowercase().ends_with(&format!(".{ext}")) {
            new_name.to_owned()
        } else {
            format!("{new_name}.{}", path.rsplit_once('.').map_or("", |(_, e)| e))
        };
        let new_path = join(parent(path), &file);
        if new_path == path {
            return;
        }
        self.flush();
        match self.vault.rename(path, &new_path, &mut *self.storage, &mut self.ids) {
            Ok(()) => {
                self.moved(path, &new_path);
                if crate::tasks::is_task(&new_path) {
                    self.edit_task(&new_path, |t| crate::tasks::set_title(t, stem(&new_path)));
                } else if let Some(n) = self.note.as_mut().filter(|n| n.path == new_path && n.text.trim().is_empty()) {
                    n.begin_insert(0, ""); // a new note, just named: write in it
                }
            }
            Err(e) => self.notify(format!("Rename failed: {e}")),
        }
    }

    /// A file or folder dragged in the tree: into another folder, or to a new spot in its own.
    pub fn move_item(&mut self, path: &str, dir: &str, before: Option<&str>) {
        self.flush();
        match self.vault.move_to(path, dir, before, &mut *self.storage, &mut self.ids) {
            Ok(new_path) if new_path != path => {
                self.moved(path, &new_path);
                if !dir.is_empty() {
                    self.vault.set_folder_open(dir, true);
                }
            }
            Ok(_) => {}
            Err(e) => self.notify(format!("Move failed: {e}")),
        }
    }

    /// After a rename or move: views, history and the open note follow the new path.
    pub fn moved(&mut self, old: &str, new: &str) {
        self.remap(old, new);
        #[cfg(not(target_arch = "wasm32"))]
        self.claude.rename(old, new);
        if let Some((p, _)) = &mut self.copied_image
            && p == old
        {
            *p = new.to_owned();
        }
        if let Some(n) = self.note.as_mut() {
            // Links in the open note may have been rewritten on disk.
            if let Some(t) = self.vault.read_text(&n.path, &*self.storage) {
                n.reload(t);
            }
            n.backlinks = self.vault.backlinks(&n.path.clone(), &*self.storage);
        }
    }

    /// Ctrl+C on the board. An image goes on the system clipboard as a full-size image,
    /// so it pastes into other apps, browsers and other boards; a card or text label as
    /// its text; a link as its URL.
    pub fn copy_widget(&mut self, id: WidgetId, ctx: &egui::Context) {
        let Some(kind) = self.current_board().and_then(|b| self.vault.loaded_board(b)).and_then(|b| b.widget(id)).map(|w| w.kind.clone())
        else {
            return;
        };
        match kind {
            WidgetKind::Image { path } => self.copy_image(path, ctx),
            WidgetKind::Card { text } | WidgetKind::Label { text, .. } => self.copy_text(&text, "Text copied", ctx),
            WidgetKind::Link { url } => self.copy_text(&url, "Link copied", ctx),
            _ => {}
        }
    }

    /// Put an image file of the vault on the system clipboard, full size.
    fn copy_image(&mut self, path: String, ctx: &egui::Context) {
        let Some(bytes) = self.storage.read(&path) else {
            return self.notify(format!("Could not read {path}"));
        };
        let Ok(img) = image::load_from_memory(&bytes) else {
            return self.notify(format!("{}: not an image this app can read", file_name(&path)));
        };
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let print = Fingerprint::of_rgba(size, rgba.as_raw());
        ctx.copy_image(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
        self.copied_image = Some((path, print));
        self.notify("Image copied");
    }

    /// Put text on the clipboard, and say so only if it got there.
    pub fn copy_text(&mut self, text: &str, done: &str, ctx: &egui::Context) {
        let _ = ctx;
        #[cfg(not(target_arch = "wasm32"))]
        let result = crate::shell::copy_text(text);
        #[cfg(target_arch = "wasm32")]
        let result: Result<(), String> = {
            ctx.copy_text(text.to_owned());
            Ok(())
        };
        match result {
            Ok(()) => self.notify(done),
            Err(e) => self.notify(format!("Couldn't copy, another program is using the clipboard: {e}")),
        }
    }

    /// The file of the image last copied here, if `print` is that image (pasted back).
    fn copied_image_path(&self, print: &Fingerprint) -> Option<String> {
        let (path, copied) = self.copied_image.as_ref()?;
        (copied.matches(print) && self.vault.contains(path)).then(|| path.clone())
    }

    pub fn trash(&mut self, path: &str) {
        self.flush();
        #[cfg(not(target_arch = "wasm32"))]
        self.forget_issue(path);
        match self.vault.trash(path, &mut *self.storage) {
            Ok(()) => {
                let gone = |v: &View| v.path().is_some_and(|p| p == path || p.starts_with(&format!("{path}/")));
                self.back.retain(|v| !gone(v));
                self.forward.retain(|v| !gone(v));
                if gone(&self.view) {
                    self.view = View::Empty;
                    self.note = None;
                    self.trail.clear();
                    self.go_back();
                }
                self.notify(format!("Moved {} to .trash", file_name(path)));
            }
            Err(e) => self.notify(format!("Could not delete {path}: {e}")),
        }
    }

    // ---------------------------------------------------------------- frame

    fn apply_actions(&mut self, ctx: &egui::Context) {
        for action in std::mem::take(&mut self.actions) {
            match action {
                Action::Open(p) => self.open(&p, true),
                Action::Enter(p) => self.enter_board(&p),
                Action::Back => self.go_back(),
                Action::Forward => self.go_forward(),
                Action::GoUp => self.go_up(),
                Action::FollowLink { target, from } => self.follow_link(&target, &from),
                Action::Add(kind, at) => self.add_widget(kind, at),
                Action::AddFile { path, at } => self.add_file(&path, at),
                Action::PickImage(at) => self.pick_image(ctx, at),
                Action::Delete(id) => self.delete_widget(id),
                Action::DeleteEdge(id) => {
                    if let Some(b) = self.current_board()
                        && let Some(board) = self.vault.board(b, &*self.storage, &mut self.ids)
                    {
                        board.remove_edge(&id);
                    }
                    self.selected_edge = None;
                }
                Action::Edit(id) => self.editing = Some(Editing { id, focus_pending: true }),
                Action::BringToFront(id) => {
                    if let Some(b) = self.current_board()
                        && let Some(board) = self.vault.board(b, &*self.storage, &mut self.ids)
                    {
                        board.bring_to_front(id);
                    }
                }
                Action::FitView => self.fit_view(),
                Action::ToggleSource => {
                    if let Some(n) = self.note.as_mut() {
                        n.settle(0);
                        n.source = !n.source;
                        n.focus_editor = n.source;
                    }
                    self.save_note(true);
                }
                Action::ToCanvas { item, board } => self.send_to_canvas(item, board),
                Action::CopyImage(p) => self.copy_image(p, ctx),
                Action::CopyText(t) => self.copy_text(&t, "Copied", ctx),
                Action::ShowTasks => self.go_to(View::Tasks, true),
                Action::ShowDocs => self.show_docs(),
                Action::MakeTask(seed) => self.make_task(&seed),
                Action::TaskFrom(id) => self.task_from_widget(id),
                Action::AddTask { title, priority, parent } => {
                    if let Some(p) = self.create_task(&TaskSeed { title, body: String::new() }) {
                        if priority.is_some() {
                            self.set_priority(&p, priority);
                        }
                        if parent.is_some() {
                            self.nest_task(&p, parent, Stage::Todo, None);
                        }
                    }
                }
                Action::SetPriority(path, p) => self.set_priority(&path, p),
                Action::Nest { path, parent, stage, order } => self.nest_task(&path, parent, stage, order),
                Action::MoveTask { path, stage, order } => self.move_task(&path, stage, order),
                Action::FitTaskName(p) => self.fit_task_name(&p),
                #[cfg(not(target_arch = "wasm32"))]
                Action::RunTask(p) => self.run_task(&p),
                #[cfg(not(target_arch = "wasm32"))]
                Action::Github(c) => self.github_command(c),
                Action::NewNote(dir) => self.new_note(&dir),
                Action::NewBoard(dir) => self.new_board(&dir),
                Action::Dialog(d) => self.dialog = Some(d),
                Action::QuickSwitcher => self.switcher = Some(Switcher { query: String::new(), selected: 0 }),
                Action::OpenVaultPicker => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(dir) = rfd::FileDialog::new().set_title("Open folder as vault").pick_folder() {
                        self.open_vault(&dir.display().to_string());
                    }
                }
                Action::OpenVault(_p) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    self.open_vault(&_p);
                }
                #[cfg(not(target_arch = "wasm32"))]
                Action::Claude { path, cmd } => self.claude_command(path, cmd),
                #[cfg(not(target_arch = "wasm32"))]
                Action::Update => {
                    self.flush();
                    crate::update::restart_after_close();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                #[cfg(not(target_arch = "wasm32"))]
                Action::CopyClaudeRef(target) => self.copy_claude_ref(target),
                #[cfg(not(target_arch = "wasm32"))]
                Action::AddClaudeRef { target, task } => self.add_claude_ref(target, &task),
                Action::Bookmark { path, on } => {
                    if on {
                        let folder = self.vault.is_folder(&path);
                        let now_ms = web_time::SystemTime::now()
                            .duration_since(web_time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis() as u64);
                        self.vault.bookmarks.add(&path, folder, now_ms);
                    } else {
                        self.vault.bookmarks.remove(&path);
                    }
                    if let Err(e) = self.vault.bookmarks.save(&mut *self.storage) {
                        self.notify(format!("Couldn't save bookmarks: {e}"));
                    }
                }
                Action::ShowFolder(dir) => {
                    let mut at = String::new();
                    for part in dir.split('/') {
                        at = if at.is_empty() { part.to_owned() } else { format!("{at}/{part}") };
                        self.vault.set_folder_open(&at, true);
                    }
                }
                Action::CopyWidget(id) => self.copy_widget(id, ctx),
                Action::MoveItem { path, dir, before } => self.move_item(&path, &dir, before.as_deref()),
                Action::ClearOrder(dir) => self.vault.clear_order(&dir),
                Action::Reveal(_p) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.flush(); // it may not be on disk yet
                        self.reveal_on_disk(self.full_path(&_p));
                    }
                }
                Action::CopyPath(_p) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let full = crate::shell::os_path(&self.full_path(&_p)).display().to_string();
                        self.copy_text(&full, &format!("Copied {full}"), ctx);
                    }
                }
            }
        }
    }

    /// Pasted and dropped content: images, copied image files, and text (which becomes a card).
    fn handle_media(&mut self, ctx: &egui::Context) {
        let (dropped, events, hover) = ctx.input(|i| (i.raw.dropped_files.clone(), i.events.clone(), i.pointer.hover_pos()));
        let pointer = hover.filter(|p| self.canvas_rect.contains(*p));
        let typing = ctx.egui_wants_keyboard_input();
        let on_board = self.current_board().is_some();

        // Drag-and-drop from the OS. No mouse moves arrive during a file drag, so ask the
        // OS (desktop) or the browser's drop event (web) where the files were released.
        let dropped_none = dropped.is_empty();
        if !dropped.is_empty() {
            #[cfg(not(target_arch = "wasm32"))]
            let drop_pos = crate::media::os_cursor_pos(ctx).or(pointer);
            #[cfg(target_arch = "wasm32")]
            let drop_pos = self.web_hooks.take_drop_pos().or(pointer);
            let drop_pos = drop_pos.filter(|p| self.canvas_rect.contains(*p));
            self.media_pos = drop_pos;

            for (i, file) in dropped.into_iter().enumerate() {
                let at = drop_pos.map(|p| p + egui::vec2(i as f32 * 24.0, i as f32 * 24.0));
                let name = file.path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                #[cfg(not(target_arch = "wasm32"))]
                match file.bytes() {
                    Ok(bytes) => {
                        let at = at.and_then(|p| self.screen_to_world(p));
                        self.import_image(&name, &bytes, at, ctx);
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
                                queue.lock().unwrap().push(PendingImport { name, bytes, at, paste: false });
                                ctx.request_repaint();
                            }
                            Err(e) => log::warn!("could not read {name}: {e}"),
                        }
                    });
                }
            }
        }

        // Ctrl+V. Images go in even while typing (a text field can't hold them);
        // text only becomes a card when no text field has focus.
        let paste_at = pointer.and_then(|p| self.screen_to_world(p));
        if dropped_none {
            self.media_pos = pointer;
        }
        #[cfg(windows)]
        let pasted = events.iter().any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_)));
        for event in events {
            match event {
                egui::Event::PasteImage(img) => {
                    // Our own copied image coming back: place the same file again.
                    let print = Fingerprint::of_color_image(&img);
                    if let Some(path) = self.copied_image_path(&print) {
                        let [w, h] = print.size;
                        self.place_image(path, (w as u32, h as u32), paste_at, ctx);
                        continue;
                    }
                    match crate::media::encode_png(&img) {
                        Some(png) => self.import_image(&Self::pasted_image_name(), &png, paste_at, ctx),
                        None => self.notify("Could not read the pasted image"),
                    }
                }
                egui::Event::Copy if !typing && on_board && self.editing.is_none() => {
                    if let Some(id) = self.selected {
                        self.copy_widget(id, ctx);
                    }
                }
                egui::Event::Copy if !typing && self.picked_image.is_some() => {
                    if let Some(p) = self.picked_image.clone() {
                        self.copy_image(p, ctx);
                    }
                }
                egui::Event::Paste(text) if !typing && (on_board || self.note.is_some()) => self.paste_text(&text, paste_at, ctx),
                _ => {}
            }
        }

        // Files copied in Explorer: egui reports no event for those.
        #[cfg(windows)]
        if self.paste_watch.pressed(ctx) && !pasted {
            for path in crate::media::clipboard_files() {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if !board_core::canvas_file::is_image_path(&name) {
                    self.notify(format!("{name} isn't an image"));
                    continue;
                }
                match std::fs::read(&path) {
                    Ok(bytes) => self.import_image(&name, &bytes, paste_at, ctx),
                    Err(e) => self.notify(format!("Could not read {name}: {e}")),
                }
            }
        }

        // Imports finished asynchronously (web file reads, web image paste, web file picker).
        let pending = std::mem::take(&mut *self.pending_imports.lock().unwrap());
        for p in pending {
            self.media_pos = p.at.or(if p.paste { pointer } else { None });
            let at = match p.at {
                Some(screen) => self.screen_to_world(screen),
                None if p.paste => paste_at,
                None => None,
            };
            if p.paste
                && self.copied_image.is_some()
                && let Some(print) = Fingerprint::of_bytes(&p.bytes)
                && let Some(path) = self.copied_image_path(&print)
            {
                let [w, h] = print.size;
                self.place_image(path, (w as u32, h as u32), at, ctx);
                continue;
            }
            let name = if p.paste { Self::pasted_image_name() } else { p.name };
            self.import_image(&name, &p.bytes, at, ctx);
        }
    }

    /// Pasted text: a path to an image file imports it; anything else becomes a card on a
    /// board, or a paragraph of its own in a note.
    fn paste_text(&mut self, text: &str, at: Option<V2>, ctx: &egui::Context) {
        let trimmed = text.trim().trim_matches('"');
        if trimmed.is_empty() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if board_core::canvas_file::is_image_path(trimmed) && !trimmed.contains('\n') {
            let path = std::path::Path::new(trimmed);
            if path.is_file() {
                match std::fs::read(path) {
                    Ok(bytes) => {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.import_image(&name, &bytes, at, ctx);
                    }
                    Err(e) => self.notify(format!("Could not read {trimmed}: {e}")),
                }
                return;
            }
        }
        let pos = self.media_pos;
        if let Some(n) = self.note.as_mut() {
            return n.insert_at_cursor(ctx, text.trim(), pos);
        }
        let at = at.unwrap_or_else(|| self.view_center());
        let size = card_size(text);
        self.insert_widget(Rect::from_center_size(at, size), WidgetKind::Card { text: text.trim().to_owned() });
    }

    pub fn screen_to_world(&self, p: egui::Pos2) -> Option<V2> {
        let b = self.vault.loaded_board(self.current_board()?)?;
        Some(crate::render::Xform::for_camera(&b.camera, self.canvas_rect).to_world(p))
    }

    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn world_to_screen(&self, w: V2) -> Option<egui::Pos2> {
        let b = self.vault.loaded_board(self.current_board()?)?;
        Some(crate::render::Xform::for_camera(&b.camera, self.canvas_rect).to_screen(w))
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let (tasks, open, edit, save, back, fwd) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::T)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::O))
                    || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::P)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::E)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S)),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::ALT, Key::ArrowLeft)) || i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::ALT, Key::ArrowRight)) || i.pointer.button_pressed(egui::PointerButton::Extra2),
            )
        });
        if open {
            self.actions.push(Action::QuickSwitcher);
        }
        if tasks {
            self.actions.push(if self.view.in_tasks() { Action::ShowDocs } else { Action::ShowTasks });
        }
        if edit && self.note.is_some() {
            self.actions.push(Action::ToggleSource);
        }
        if save {
            self.flush();
        }
        if back {
            self.actions.push(Action::Back);
        }
        if fwd {
            self.actions.push(Action::Forward);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.preview.is_some() {
            return;
        }
        // (With a menu open, keys are for the menu.)
        if ctx.egui_wants_keyboard_input() || self.dialog.is_some() || self.switcher.is_some() || egui::Popup::is_any_open(ctx) {
            return;
        }
        // egui has already taken the keyboard from a field Esc was pressed in.
        let esc = ctx.input(|i| i.key_pressed(Key::Escape)) && !self.was_typing;
        if let Some(n) = self.note.as_mut() {
            let (undo, redo) = ctx.input_mut(|i| {
                let redo = i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y))
                    || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z));
                (!redo && i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z)), redo)
            });
            if undo || redo {
                n.step_back(redo);
            }
            if esc && n.edit.is_none() {
                self.actions.push(Action::GoUp);
            }
            return;
        }
        let (del, enter, f, n, t, g) = ctx.input(|i| {
            (
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::F),
                i.key_pressed(Key::N),
                i.key_pressed(Key::T),
                i.key_pressed(Key::G),
            )
        });
        let at = ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|p| self.canvas_rect.contains(*p))
            .and_then(|p| self.screen_to_world(p));
        if del {
            if let Some(id) = self.selected {
                self.actions.push(Action::Delete(id));
            } else if let Some(e) = self.selected_edge.clone() {
                self.actions.push(Action::DeleteEdge(e));
            }
        }
        if esc {
            if self.selected.is_some() || self.selected_edge.is_some() {
                self.selected = None;
                self.selected_edge = None;
            } else {
                self.actions.push(Action::GoUp);
            }
        }
        if enter && let Some(id) = self.selected {
            self.actions.push(self.open_or_edit(id));
        }
        if self.current_board().is_some() {
            if f {
                self.actions.push(Action::FitView);
            }
            if n {
                self.actions.push(Action::Add(NewWidget::Card, at));
            }
            if t {
                self.actions.push(Action::Add(NewWidget::Text, at));
            }
            if g {
                self.actions.push(Action::Add(NewWidget::Group, at));
            }
        }
    }

    /// What double-click / Enter does on a widget.
    pub fn open_or_edit(&self, id: WidgetId) -> Action {
        let kind = self
            .current_board()
            .and_then(|b| self.vault.loaded_board(b))
            .and_then(|b| b.widget(id))
            .map(|w| w.kind.clone());
        match kind {
            Some(WidgetKind::Board { path }) => Action::Enter(path),
            Some(WidgetKind::File { path, subpath }) => match subpath {
                Some(s) => Action::FollowLink { target: format!("{path}{s}"), from: String::new() },
                None => Action::Open(path),
            },
            Some(WidgetKind::Image { path }) => Action::Open(path),
            Some(WidgetKind::Card { .. } | WidgetKind::Label { .. }) => Action::Edit(id),
            _ => Action::BringToFront(id),
        }
    }

    /// Notice edits made by other programs (git, editors, Obsidian, Unity).
    /// In the browser only this app writes the vault, so there's nothing to watch.
    #[cfg(target_arch = "wasm32")]
    fn watch_disk(&mut self, _ctx: &egui::Context) {}

    /// Notice edits made by other programs (git, editors, Obsidian, Unity): the OS
    /// file watcher reports them as they happen; without one, poll every 2 s.
    #[cfg(not(target_arch = "wasm32"))]
    fn watch_disk(&mut self, ctx: &egui::Context) {
        if let Some(w) = &self.watcher {
            let changes = w.take();
            if changes.lost {
                self.sync_from_disk(true, None);
            } else if !changes.paths.is_empty() {
                // Saving looks like renaming. Reading the whole vault's folders again takes a
                // while, so only when something really came or went.
                let moved = changes.structure && changes.paths.iter().any(|p| self.storage.exists(p) != self.vault.contains(p));
                self.sync_from_disk(moved, Some(&changes.paths));
            }
            return;
        }
        ctx.request_repaint_after(WATCH_EVERY);
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        if focused && self.last_watch.elapsed() >= WATCH_EVERY {
            self.last_watch = Instant::now();
            self.sync_from_disk(true, None);
        }
    }

    /// Bring the app in line with the disk. `changed`: the paths the watcher reported,
    /// or `None` to check everything (polling).
    #[cfg(not(target_arch = "wasm32"))]
    fn sync_from_disk(&mut self, structure: bool, changed: Option<&std::collections::BTreeSet<String>>) {
        if structure {
            self.vault.rescan(&*self.storage);
        }
        // Only stats the boards that are loaded; ones we saved ourselves match and are skipped.
        let reloaded = self.vault.reload_changed(&*self.storage);
        if let View::Board(p) = &self.view
            && reloaded.contains(p)
        {
            let p = p.clone();
            self.reset_selection();
            let id = self.vault.board_id(&p);
            self.vault.board(id, &*self.storage, &mut self.ids);
            self.notify(format!("{} changed on disk; reloaded", file_name(&p)));
        }
        match changed {
            Some(paths) => {
                for p in paths {
                    self.vault.links_changed(p);
                    self.notes.forget(p);
                    self.textures.forget(p);
                }
            }
            None => self.notes.refresh(&*self.storage),
        }
        // Obsidian (or git) may have changed the bookmarks.
        if changed.is_none_or(|c| c.contains(board_core::bookmarks::BOOKMARKS_FILE)) {
            self.vault.bookmarks.reload_if_changed(&*self.storage);
        }
        if let Some(n) = self.note.as_mut()
            && !n.dirty
            && changed.is_none_or(|c| c.contains(&n.path))
        {
            let m = self.storage.modified(&n.path);
            if m != n.disk_mtime {
                if let Some(t) = self.vault.read_text(&n.path, &*self.storage) {
                    n.reload(t);
                }
                n.disk_mtime = m;
            }
        }
    }

    fn housekeeping(&mut self, ctx: &egui::Context) {
        let frame = self.frame;
        let messages = std::mem::take(&mut *self.outbox.lock().unwrap_or_else(|e| e.into_inner()));
        for msg in messages {
            self.notify(msg);
        }
        self.save_note(false);
        #[cfg(not(target_arch = "wasm32"))]
        self.claude.keep_unsent(false);
        if self.note.as_ref().is_some_and(|n| n.dirty) {
            ctx.request_repaint_after(crate::notes::NOTE_SAVE_DELAY);
        }
        let mut keep: Vec<BoardId> = self.trail.iter().filter_map(|p| self.vault.known_board_id(p)).collect();
        keep.extend(self.current_board());
        if let Err(e) = self.vault.unload_idle(frame.saturating_sub(BOARD_IDLE_FRAMES), &keep, &mut *self.storage) {
            self.notify(format!("Save failed: {e}"));
        }
        if self.vault.is_dirty() {
            if self.last_save.elapsed() >= SAVE_EVERY {
                self.flush();
            } else {
                ctx.request_repaint_after(SAVE_EVERY);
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
    /// Also while the window is minimised: Claude may be at work, or need the user.
    #[cfg(not(target_arch = "wasm32"))]
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_claude(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.frame += 1;
        self.textures.begin_frame();
        self.videos.begin_frame();
        let ctx = ui.ctx().clone();

        self.keep_look(&ctx);
        self.watch_disk(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_github(&ctx);
        self.handle_media(&ctx);
        self.shortcuts(&ctx);

        egui::Panel::left("explorer")
            .resizable(true)
            .default_size(300.0)
            .frame(egui::Frame::new().fill(crate::theme::SIDE).inner_margin(egui::Margin::symmetric(10, 4)))
            .show(ui, |ui| self.explorer(ui));
        // The kanban needs the width, and has nothing to inspect.
        if self.view != View::Tasks {
            // A conversation needs more room than properties do.
            let chat = cfg!(not(target_arch = "wasm32")) && matches!(self.view, View::Task(_));
            egui::Panel::right(if chat { "conversation" } else { "inspector" })
                .resizable(true)
                .default_size(if chat { 460.0 } else { 270.0 })
                .frame(egui::Frame::new().fill(crate::theme::PANEL).inner_margin(if chat { egui::Margin::ZERO } else { egui::Margin::symmetric(8, 2) }))
                .show(ui, |ui| self.inspector(ui));
        }
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| match self.view.clone() {
            View::Board(_) => self.canvas(ui),
            View::Note(_) => self.note_view(ui),
            View::Tasks => self.tasks_view(ui),
            View::Task(_) => self.task_view(ui),
            View::Image(p) => self.image_view(ui, &p),
            View::File(p) => {
                self.canvas_rect = ui.max_rect();
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new(format!("{p}\n\nThis file type can't be shown here.")).weak());
                });
            }
            View::Empty => {
                self.canvas_rect = ui.max_rect();
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new("Open a note or board from the sidebar (Ctrl+O to search)").weak());
                });
            }
        });

        self.dialogs(&ctx);
        self.quick_switcher(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.show_alerts(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.show_preview(&ctx);
        self.apply_actions(&ctx);
        let on = self.view.path().unwrap_or_default().to_owned();
        if let Err(e) = self.videos.place(&ctx, frame, &on) {
            self.notify(e);
        }
        self.housekeeping(&ctx);
        self.was_typing = ctx.egui_wants_keyboard_input();
    }

    fn on_exit(&mut self) {
        self.videos.stop(); // while there's still a window
        self.flush();
    }
}

/// How big a card a piece of text needs: ~34 characters per line at the default width.
fn card_size(text: &str) -> V2 {
    if crate::videos::Video::of_text(text).is_some() {
        return V2::new(crate::videos::CARD[0], crate::videos::CARD[1]);
    }
    let lines: usize = text.trim().lines().map(|l| l.chars().count() / 34 + 1).sum::<usize>().max(1);
    V2::new(300.0, (40.0 + lines as f64 * 24.0).clamp(80.0, 900.0))
}

/// The closest place to `center` where something of `size` covers nothing in `others`.
fn free_spot(others: &[Rect], center: V2, size: V2) -> V2 {
    let (dx, dy) = (size.x / 2.0 + 20.0, size.y / 2.0 + 20.0);
    for ring in 0..60i32 {
        let mut best: Option<(f64, V2)> = None;
        for x in -ring..=ring {
            for y in -ring..=ring {
                if x.abs().max(y.abs()) != ring {
                    continue;
                }
                let d = V2::new(x as f64 * dx, y as f64 * dy);
                let room = Rect::from_center_size(center + d, size).expand(16.0);
                if best.is_none_or(|(b, _)| d.length() < b) && !others.iter().any(|o| o.intersects(&room)) {
                    best = Some((d.length(), center + d));
                }
            }
        }
        if let Some((_, at)) = best {
            return at;
        }
    }
    center
}
