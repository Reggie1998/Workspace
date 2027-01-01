//! A vault is a folder of plain files, the same layout Obsidian uses:
//!
//! * notes are `.md` files, linked with `[[wikilinks]]`;
//! * boards are `.canvas` files (JSON Canvas). A board nested in a board is just a
//!   file node pointing at another `.canvas`, so nesting is unlimited and each board
//!   only knows the boards it shows directly;
//! * images are ordinary files, by default in the attachments folder;
//! * app-only state (camera per board, last open file) lives in `.workspace/`.
//!
//! The vault keeps an index of every file (for the tree, link resolution and the
//! quick switcher) and loads boards lazily. It never touches `.obsidian/`, and it
//! moves Unity `.meta` sidecars along when files are renamed or deleted.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::board::{Board, Camera};
use crate::canvas_file;
use crate::ids::{BoardId, IdGen};
use crate::links::{apply_edits, find_wikilinks};
use crate::model::WidgetKind;
use crate::storage::{Storage, extension, file_name, join, parent, stem};

pub const STATE_DIR: &str = ".workspace";
const STATE_FILE: &str = ".workspace/state.json";
pub const TRASH_DIR: &str = ".trash";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Note,
    Canvas,
    Image,
    Other,
}

impl FileKind {
    pub fn of(path: &str) -> Self {
        match extension(path).as_str() {
            "md" => FileKind::Note,
            "canvas" => FileKind::Canvas,
            _ if canvas_file::is_image_path(path) => FileKind::Image,
            _ => FileKind::Other,
        }
    }
}

/// Per-vault app state, in `.workspace/state.json` (not meant for git).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VaultState {
    #[serde(default)]
    pub cameras: BTreeMap<String, Camera>,
    #[serde(default)]
    pub last_open: Option<String>,
    #[serde(default)]
    pub open_folders: BTreeSet<String>,
    /// Folder (`""`: the root) → its entries' names in the order set by dragging them
    /// in the sidebar. Entries not listed (new files) follow, by name. Folders stay
    /// above files, as in Obsidian.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub order: BTreeMap<String, Vec<String>>,
    /// Tasks are kept in step with the project's GitHub issues.
    #[serde(default)]
    pub github_issues: bool,
    /// Every new task gets an issue of its own.
    #[serde(default)]
    pub github_new: bool,
    /// Issues whose task was deleted: they don't come back.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub github_ignored: BTreeSet<u64>,
}

/// Sort a folder's entries: by the custom order if it has one, else by name.
fn sort_entries(entries: &mut [String], order: Option<&Vec<String>>) {
    let name = |p: &String| file_name(p).to_lowercase();
    match order {
        None => entries.sort_by_key(name),
        Some(o) => entries.sort_by_cached_key(|p| {
            (o.iter().position(|n| n == file_name(p)).unwrap_or(usize::MAX), name(p))
        }),
    }
}

#[derive(Default)]
struct Folder {
    dirs: Vec<String>,
    files: Vec<String>,
}

pub struct Vault {
    files: BTreeMap<String, FileKind>,
    folders: HashMap<String, Folder>,
    /// Lower-cased file name (and, for notes, the name without `.md`) → paths.
    names: HashMap<String, Vec<String>>,
    pub attachments_dir: String,
    pub state: VaultState,
    state_dirty: bool,
    boards: HashMap<BoardId, Board>,
    board_by_path: HashMap<String, BoardId>,
    /// Boards that failed to load, with the reason. They are never written.
    broken: HashMap<String, String>,
    next_board: u64,
    /// Outgoing links of every note (resolved paths), built on first use.
    links: Option<HashMap<String, Vec<String>>>,
    /// Notes that changed on disk since `links` was made.
    stale_links: BTreeSet<String>,
    /// Shared with Obsidian (`.obsidian/bookmarks.json`).
    pub bookmarks: crate::bookmarks::Bookmarks,
}

impl Vault {
    pub fn open(storage: &dyn Storage) -> Self {
        let attachments_dir = storage
            .read(".obsidian/app.json")
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|v| v.get("attachmentFolderPath")?.as_str().map(str::to_owned))
            .map(|s| s.trim_start_matches("./").trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty() && s != "/")
            .unwrap_or_else(|| "_attachments".to_owned());
        let state = storage
            .read(STATE_FILE)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut v = Self {
            files: BTreeMap::new(),
            folders: HashMap::new(),
            names: HashMap::new(),
            attachments_dir,
            state,
            state_dirty: false,
            boards: HashMap::new(),
            board_by_path: HashMap::new(),
            broken: HashMap::new(),
            next_board: 1,
            links: None,
            stale_links: BTreeSet::new(),
            bookmarks: crate::bookmarks::Bookmarks::load(storage),
        };
        v.rescan(storage);
        v
    }

    /// Re-read the folder tree (after changes made here or by other programs).
    pub fn rescan(&mut self, storage: &dyn Storage) {
        self.files.clear();
        self.folders.clear();
        self.names.clear();
        self.folders.insert(String::new(), Folder::default());
        let mut entries = storage.list();
        entries.retain(|e| e.is_dir || !e.path.ends_with(".meta"));
        for e in &entries {
            if e.is_dir {
                self.folders.entry(e.path.clone()).or_default();
            }
        }
        for e in entries {
            let dir = parent(&e.path).to_owned();
            let folder = self.folders.entry(dir).or_default();
            if e.is_dir {
                folder.dirs.push(e.path);
            } else {
                folder.files.push(e.path.clone());
                let kind = FileKind::of(&e.path);
                let name = file_name(&e.path).to_lowercase();
                if kind == FileKind::Note {
                    self.names.entry(stem(&e.path).to_lowercase()).or_default().push(e.path.clone());
                }
                self.names.entry(name).or_default().push(e.path.clone());
                self.files.insert(e.path, kind);
            }
        }
        for (dir, f) in self.folders.iter_mut() {
            let order = self.state.order.get(dir);
            sort_entries(&mut f.dirs, order);
            sort_entries(&mut f.files, order);
        }
        // Boards whose file disappeared are dropped (unless they have unsaved edits).
        let gone: Vec<BoardId> = self
            .boards
            .values()
            .filter(|b| !self.files.contains_key(&b.path) && !b.is_dirty())
            .map(|b| b.id)
            .collect();
        for id in gone {
            if let Some(b) = self.boards.remove(&id) {
                self.board_by_path.remove(&b.path);
            }
        }
        self.links = None;
        self.stale_links.clear();
    }

    // ------------------------------------------------------------ index

    pub fn kind(&self, path: &str) -> Option<FileKind> {
        self.files.get(path).copied()
    }
    pub fn contains(&self, path: &str) -> bool {
        self.files.contains_key(path) || self.folders.contains_key(path)
    }
    pub fn is_folder(&self, path: &str) -> bool {
        self.folders.contains_key(path)
    }
    pub fn files(&self) -> impl Iterator<Item = (&str, FileKind)> {
        self.files.iter().map(|(p, k)| (p.as_str(), *k))
    }
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
    /// Sub-folders and files of a folder (`""` is the vault root), sorted by name.
    pub fn children(&self, dir: &str) -> (&[String], &[String]) {
        match self.folders.get(dir) {
            Some(f) => (&f.dirs, &f.files),
            None => (&[], &[]),
        }
    }

    /// Resolve a wikilink target (`Note`, `Folder/Note`, `image.png`) the way
    /// Obsidian does: exact path first, then by name, preferring the linking
    /// file's own folder, then the shortest path.
    pub fn resolve(&self, target: &str, from: &str) -> Option<String> {
        let target = target.trim().trim_start_matches('/');
        if target.is_empty() {
            return None;
        }
        let from_dir = parent(from);
        for cand in [target.to_owned(), format!("{target}.md")] {
            if self.files.contains_key(&cand) {
                return Some(cand);
            }
            let rel = join(from_dir, &cand);
            if self.files.contains_key(&rel) {
                return Some(rel);
            }
        }
        let name = file_name(target).to_lowercase();
        let mut cands: Vec<&String> = self.names.get(&name)?.iter().collect();
        if target.contains('/') {
            let want = target.to_lowercase();
            cands.retain(|p| {
                let p = p.to_lowercase();
                p.ends_with(&want) || p.ends_with(&format!("{want}.md"))
            });
        }
        cands.sort_by_key(|p| (parent(p) != from_dir, p.len()));
        cands.first().map(|s| (*s).clone())
    }

    /// The shortest link text that resolves to `path` (as Obsidian writes it).
    pub fn link_text(&self, path: &str) -> String {
        let short = if FileKind::of(path) == FileKind::Note { stem(path) } else { file_name(path) };
        let unique = self.names.get(&short.to_lowercase()).is_none_or(|v| v.len() <= 1);
        if unique {
            short.to_owned()
        } else {
            path.strip_suffix(".md").unwrap_or(path).to_owned()
        }
    }

    // ------------------------------------------------------------ boards

    /// The id a board file is known by this session (assigned on first use).
    pub fn board_id(&mut self, path: &str) -> BoardId {
        if let Some(id) = self.board_by_path.get(path) {
            return *id;
        }
        let id = BoardId(self.next_board);
        self.next_board += 1;
        self.board_by_path.insert(path.to_owned(), id);
        id
    }

    /// The id of a board file if one was assigned already (no mutation; for drawing).
    pub fn known_board_id(&self, path: &str) -> Option<BoardId> {
        self.board_by_path.get(path).copied()
    }

    pub fn board_path(&self, id: BoardId) -> Option<&str> {
        self.board_by_path.iter().find(|(_, b)| **b == id).map(|(p, _)| p.as_str())
    }

    /// The board, loading its file on first use. `None` if missing or unreadable
    /// (see [`Vault::board_error`]).
    pub fn board(&mut self, id: BoardId, storage: &dyn Storage, ids: &mut IdGen) -> Option<&mut Board> {
        if !self.boards.contains_key(&id) {
            let path = self.board_path(id)?.to_owned();
            if self.broken.contains_key(&path) || !self.files.contains_key(&path) {
                return None;
            }
            let bytes = storage.read(&path)?;
            match canvas_file::parse(&bytes, id, path.clone(), ids) {
                Ok(mut b) => {
                    b.disk_mtime = storage.modified(&path);
                    if let Some(cam) = self.state.cameras.get(&path) {
                        b.camera = *cam;
                    }
                    self.boards.insert(id, b);
                }
                Err(e) => {
                    log::warn!("cannot read {path}: {e}");
                    self.broken.insert(path, e);
                    return None;
                }
            }
        }
        self.boards.get_mut(&id)
    }

    pub fn board_error(&self, path: &str) -> Option<&str> {
        self.broken.get(path).map(String::as_str)
    }

    /// The board if it is already in memory (for drawing, which never loads).
    pub fn loaded_board(&self, id: BoardId) -> Option<&Board> {
        self.boards.get(&id)
    }

    pub fn loaded_boards(&self) -> impl Iterator<Item = &Board> {
        self.boards.values()
    }

    /// Reload boards changed on disk by another program (unless edited here too).
    pub fn reload_changed(&mut self, storage: &dyn Storage) -> Vec<String> {
        let stale: Vec<BoardId> = self
            .boards
            .values()
            .filter(|b| !b.is_dirty() && storage.modified(&b.path) != b.disk_mtime)
            .map(|b| b.id)
            .collect();
        let mut out = Vec::new();
        for id in stale {
            if let Some(b) = self.boards.remove(&id) {
                self.broken.remove(&b.path);
                out.push(b.path);
            }
        }
        out
    }

    pub fn is_dirty(&self) -> bool {
        self.state_dirty || self.boards.values().any(Board::is_dirty)
    }

    /// Write edited boards, and the app state if it changed.
    pub fn save(&mut self, storage: &mut dyn Storage) -> Result<(), String> {
        for b in self.boards.values_mut() {
            if self.state.cameras.get(&b.path) != Some(&b.camera) {
                self.state.cameras.insert(b.path.clone(), b.camera);
                self.state_dirty = true;
            }
            if !b.is_dirty() {
                continue;
            }
            storage.write(&b.path, &canvas_file::serialize(b))?;
            b.mark_saved();
            b.disk_mtime = storage.modified(&b.path);
        }
        if self.state_dirty {
            let json = serde_json::to_vec_pretty(&self.state).map_err(|e| e.to_string())?;
            storage.write(STATE_FILE, &json)?;
            // Keep app state out of git without touching the repo's own .gitignore.
            if !storage.exists(".workspace/.gitignore") {
                storage.write(".workspace/.gitignore", b"*\n")?;
            }
            self.state_dirty = false;
        }
        Ok(())
    }

    pub fn set_last_open(&mut self, path: &str) {
        if self.state.last_open.as_deref() != Some(path) {
            self.state.last_open = Some(path.to_owned());
            self.state_dirty = true;
        }
    }

    /// Change the app state; it's saved with the next [`Vault::save`].
    pub fn edit_state(&mut self, f: impl FnOnce(&mut VaultState)) {
        f(&mut self.state);
        self.state_dirty = true;
    }

    pub fn set_folder_open(&mut self, dir: &str, open: bool) {
        let changed = if open {
            self.state.open_folders.insert(dir.to_owned())
        } else {
            self.state.open_folders.remove(dir)
        };
        self.state_dirty |= changed;
    }

    /// Unload boards idle since `before` (saving them first), except `keep`.
    pub fn unload_idle(&mut self, before: u64, keep: &[BoardId], storage: &mut dyn Storage) -> Result<(), String> {
        let idle: Vec<BoardId> = self
            .boards
            .values()
            .filter(|b| b.last_used < before && !keep.contains(&b.id))
            .map(|b| b.id)
            .collect();
        if idle.is_empty() {
            return Ok(());
        }
        self.save(storage)?;
        for id in idle {
            self.boards.remove(&id);
        }
        Ok(())
    }

    // ------------------------------------------------------------ files

    /// `dir/name.ext`, or `dir/name 1.ext`, `dir/name 2.ext`… if taken.
    pub fn unique_path(&self, dir: &str, name: &str, ext: &str, storage: &dyn Storage) -> String {
        let dot = if ext.is_empty() { String::new() } else { format!(".{ext}") };
        let mut path = join(dir, &format!("{name}{dot}"));
        let mut n = 1;
        while self.contains(&path) || storage.exists(&path) {
            path = join(dir, &format!("{name} {n}{dot}"));
            n += 1;
        }
        path
    }

    pub fn read_text(&self, path: &str, storage: &dyn Storage) -> Option<String> {
        storage.read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    pub fn write_text(&mut self, path: &str, text: &str, storage: &mut dyn Storage) -> Result<(), String> {
        storage.write(path, text.as_bytes())?;
        if !self.files.contains_key(path) {
            self.rescan(storage);
        } else if let Some(links) = &mut self.links {
            let out = outgoing(|p| self.files.contains_key(p), &self.names, path, text);
            links.insert(path.to_owned(), out);
        }
        Ok(())
    }

    /// Create a file with `contents` and add it to the index.
    pub fn create_file(&mut self, path: &str, contents: &[u8], storage: &mut dyn Storage) -> Result<(), String> {
        storage.write(path, contents)?;
        self.rescan(storage);
        Ok(())
    }

    pub fn create_folder(&mut self, path: &str, storage: &mut dyn Storage) -> Result<(), String> {
        storage.create_dir(path)?;
        self.rescan(storage);
        Ok(())
    }

    /// Store an image (pasted or dropped) in the attachments folder; returns its path.
    pub fn add_attachment(&mut self, name: &str, bytes: &[u8], storage: &mut dyn Storage) -> Result<String, String> {
        let (base, ext) = match name.rsplit_once('.') {
            Some((b, e)) => (b, e.to_ascii_lowercase()),
            None => (name, "png".to_owned()),
        };
        let path = self.unique_path(&self.attachments_dir.clone(), base, &ext, storage);
        self.create_file(&path, bytes, storage)?;
        Ok(path)
    }

    /// Move to `.trash/` (Obsidian's "move to vault trash"), `.meta` included.
    pub fn trash(&mut self, path: &str, storage: &mut dyn Storage) -> Result<(), String> {
        let mut dest = join(TRASH_DIR, path);
        let mut n = 1;
        while storage.exists(&dest) {
            dest = join(TRASH_DIR, &format!("{path} {n}"));
            n += 1;
        }
        storage.rename(path, &dest)?;
        let meta = format!("{path}.meta");
        if storage.exists(&meta) {
            let _ = storage.rename(&meta, &format!("{dest}.meta"));
        }
        if let Some(id) = self.board_by_path.remove(path)
            && let Some(b) = self.boards.remove(&id)
        {
            drop(b);
        }
        // Bookmarks of it, or of anything inside it, would point nowhere.
        let inside = format!("{path}/");
        let gone: Vec<String> = self
            .bookmarks
            .list()
            .into_iter()
            .map(|b| b.path)
            .filter(|p| p == path || p.starts_with(&inside))
            .collect();
        if !gone.is_empty() {
            for p in &gone {
                self.bookmarks.remove(p);
            }
            self.bookmarks.save(storage)?;
        }
        self.rescan(storage);
        Ok(())
    }

    /// Rename or move a file or folder, keeping everything pointing at it working:
    /// the Unity `.meta` sidecar moves along, `[[links]]` in notes are rewritten
    /// (only the target part), and boards showing the file get the new path.
    pub fn rename(&mut self, from: &str, to: &str, storage: &mut dyn Storage, ids: &mut IdGen) -> Result<(), String> {
        if from == to {
            return Ok(());
        }
        if self.contains(to) || storage.exists(to) {
            return Err(format!("{to} already exists"));
        }
        // Old path → new path of every file that moves.
        let moved: HashMap<String, String> = if self.folders.contains_key(from) {
            let prefix = format!("{from}/");
            self.files
                .keys()
                .filter(|p| p.starts_with(&prefix))
                .map(|p| (p.clone(), format!("{to}/{}", &p[prefix.len()..])))
                .collect()
        } else {
            [(from.to_owned(), to.to_owned())].into()
        };

        // Rewrite links while the index still knows the old names.
        let mut note_edits: Vec<(String, String)> = Vec::new();
        let notes: Vec<String> = self.files.iter().filter(|(_, k)| **k == FileKind::Note).map(|(p, _)| p.clone()).collect();
        for note in &notes {
            let Some(text) = self.read_text(note, storage) else { continue };
            let mut edits = Vec::new();
            for l in find_wikilinks(&text) {
                let Some(target) = self.resolve(&l.target, note) else { continue };
                let Some(new_path) = moved.get(&target) else { continue };
                let renamed = file_name(&target) != file_name(new_path);
                if !renamed && !l.target.contains('/') {
                    continue; // linked by name and only the folder changed: still resolves
                }
                let keep_ext = l.target.to_lowercase().ends_with(".md");
                let new_target = if l.target.contains('/') {
                    if keep_ext { new_path.clone() } else { new_path.strip_suffix(".md").unwrap_or(new_path).to_owned() }
                } else if FileKind::of(new_path) == FileKind::Note && !keep_ext {
                    stem(new_path).to_owned()
                } else {
                    file_name(new_path).to_owned()
                };
                edits.push((l.target_range, new_target));
            }
            if !edits.is_empty() {
                let dest = moved.get(note).cloned().unwrap_or_else(|| note.clone());
                note_edits.push((dest, apply_edits(&text, edits)));
            }
        }
        let canvases: Vec<String> = self.files.iter().filter(|(_, k)| **k == FileKind::Canvas).map(|(p, _)| p.clone()).collect();

        storage.rename(from, to)?;
        let meta = format!("{from}.meta");
        if storage.exists(&meta) {
            let _ = storage.rename(&meta, &format!("{to}.meta"));
        }
        for (old, new) in &moved {
            if let Some(id) = self.board_by_path.remove(old) {
                self.board_by_path.insert(new.clone(), id);
                if let Some(b) = self.boards.get_mut(&id) {
                    b.path = new.clone();
                }
            }
            if let Some(cam) = self.state.cameras.remove(old) {
                self.state.cameras.insert(new.clone(), cam);
                self.state_dirty = true;
            }
            if self.state.last_open.as_deref() == Some(old.as_str()) {
                self.state.last_open = Some(new.clone());
                self.state_dirty = true;
            }
        }
        self.carry_tree_state(from, to);
        self.rescan(storage);
        for (path, text) in note_edits {
            storage.write(&path, text.as_bytes())?;
        }

        // Boards that show a moved file.
        for canvas in canvases {
            let path = moved.get(&canvas).cloned().unwrap_or(canvas);
            let Some(text) = self.read_text(&path, storage) else { continue };
            if !moved.keys().any(|old| text.contains(&json_escaped(old))) {
                continue;
            }
            let id = self.board_id(&path);
            let Some(board) = self.board(id, storage, ids) else { continue };
            let hits: Vec<(crate::WidgetId, String)> = board
                .all_widgets()
                .iter()
                .filter_map(|w| Some((w.id, moved.get(w.file_path()?)?.clone())))
                .collect();
            for (wid, new) in hits {
                if let Some(w) = board.widget_mut(wid) {
                    match &mut w.kind {
                        WidgetKind::Image { path } | WidgetKind::File { path, .. } | WidgetKind::Board { path } => *path = new,
                        _ => {}
                    }
                }
            }
        }
        if self.bookmarks.rename(from, to) {
            self.bookmarks.save(storage)?;
        }
        self.save(storage)
    }

    /// Sidebar state follows a renamed or moved entry: which folders are unfolded,
    /// custom orders inside a moved folder, and the entry's place in its folder.
    fn carry_tree_state(&mut self, from: &str, to: &str) {
        let prefix = format!("{from}/");
        let remap = |p: &str| -> Option<String> {
            if p == from { Some(to.to_owned()) } else { p.strip_prefix(&prefix).map(|rest| format!("{to}/{rest}")) }
        };
        let open: Vec<String> = self.state.open_folders.iter().filter(|p| remap(p).is_some()).cloned().collect();
        for p in open {
            self.state.open_folders.remove(&p);
            self.state.open_folders.extend(remap(&p));
            self.state_dirty = true;
        }
        let ordered: Vec<String> = self.state.order.keys().filter(|p| remap(p).is_some()).cloned().collect();
        for p in ordered {
            if let (Some(list), Some(new)) = (self.state.order.remove(&p), remap(&p)) {
                self.state.order.insert(new, list);
            }
            self.state_dirty = true;
        }
        if let Some(list) = self.state.order.get_mut(parent(from))
            && let Some(i) = list.iter().position(|n| n == file_name(from))
        {
            if parent(from) == parent(to) {
                list[i] = file_name(to).to_owned(); // renamed in place: keeps its spot
            } else {
                list.remove(i);
            }
            self.state_dirty = true;
        }
    }

    /// Move a file or folder into `dir` (`""`: the vault root) and show it just before
    /// the entry `before` of that folder (`None`: last). Links and boards follow the
    /// move as with [`Vault::rename`]. Returns the new path.
    pub fn move_to(
        &mut self,
        path: &str,
        dir: &str,
        before: Option<&str>,
        storage: &mut dyn Storage,
        ids: &mut IdGen,
    ) -> Result<String, String> {
        if !self.contains(path) {
            return Err(format!("{path} not found"));
        }
        if !self.is_folder(dir) {
            return Err(format!("{dir} is not a folder"));
        }
        if self.is_folder(path) && (dir == path || dir.starts_with(&format!("{path}/"))) {
            return Err("A folder can't go inside itself".into());
        }
        let name = file_name(path).to_owned();
        let new_path = join(dir, &name);
        if new_path != path {
            self.rename(path, &new_path, storage, ids)?;
        }
        // The folder's entries as now shown, with the moved one put back in its new spot.
        let (dirs, files) = self.children(dir);
        let mut names: Vec<String> = dirs.iter().chain(files).map(|p| file_name(p).to_owned()).filter(|n| *n != name).collect();
        let at = before
            .filter(|b| parent(b) == dir)
            .and_then(|b| names.iter().position(|n| n == file_name(b)))
            .unwrap_or(names.len());
        names.insert(at, name);
        if self.state.order.get(dir) != Some(&names) {
            self.state.order.insert(dir.to_owned(), names);
            self.state_dirty = true;
            if let Some(f) = self.folders.get_mut(dir) {
                let order = self.state.order.get(dir);
                sort_entries(&mut f.dirs, order);
                sort_entries(&mut f.files, order);
            }
        }
        Ok(new_path)
    }

    /// Go back to sorting a folder's entries by name.
    pub fn clear_order(&mut self, dir: &str) {
        if self.state.order.remove(dir).is_some() {
            self.state_dirty = true;
            if let Some(f) = self.folders.get_mut(dir) {
                sort_entries(&mut f.dirs, None);
                sort_entries(&mut f.files, None);
            }
        }
    }

    pub fn has_custom_order(&self, dir: &str) -> bool {
        self.state.order.contains_key(dir)
    }

    // ------------------------------------------------------------ backlinks

    fn ensure_links(&mut self, storage: &dyn Storage) {
        if self.links.is_some() {
            for path in std::mem::take(&mut self.stale_links) {
                let text = self.read_text(&path, storage);
                let out = text.map(|t| outgoing(|p| self.files.contains_key(p), &self.names, &path, &t));
                if let Some(links) = &mut self.links {
                    match out {
                        Some(out) => links.insert(path, out),
                        None => links.remove(&path),
                    };
                }
            }
            return;
        }
        let mut map = HashMap::new();
        for (path, kind) in &self.files {
            if *kind != FileKind::Note {
                continue;
            }
            if let Some(text) = self.read_text(path, storage) {
                map.insert(path.clone(), outgoing(|p| self.files.contains_key(p), &self.names, path, &text));
            }
        }
        self.links = Some(map);
    }

    /// A file was changed by another program: look at its links again when they're needed.
    pub fn links_changed(&mut self, path: &str) {
        if self.links.is_some() && self.files.get(path) == Some(&FileKind::Note) {
            self.stale_links.insert(path.to_owned());
        }
    }

    /// Notes linking to `path`, with how many links each has.
    pub fn backlinks(&mut self, path: &str, storage: &dyn Storage) -> Vec<(String, usize)> {
        self.ensure_links(storage);
        let mut out: Vec<(String, usize)> = self
            .links
            .as_ref()
            .into_iter()
            .flatten()
            .filter(|(from, _)| from.as_str() != path)
            .filter_map(|(from, targets)| {
                let n = targets.iter().filter(|t| t.as_str() == path).count();
                (n > 0).then(|| (from.clone(), n))
            })
            .collect();
        out.sort();
        out
    }
}

/// Resolved targets of the links in one note (standalone so it can run while
/// `self.links` is borrowed).
fn outgoing(
    exists: impl Fn(&str) -> bool,
    names: &HashMap<String, Vec<String>>,
    from: &str,
    text: &str,
) -> Vec<String> {
    let from_dir = parent(from);
    find_wikilinks(text)
        .into_iter()
        .filter_map(|l| {
            let t = l.target.trim();
            if t.is_empty() {
                return None;
            }
            for cand in [t.to_owned(), format!("{t}.md")] {
                if exists(&cand) {
                    return Some(cand);
                }
            }
            let mut c: Vec<&String> = names.get(&file_name(t).to_lowercase())?.iter().collect();
            c.sort_by_key(|p| (parent(p) != from_dir, p.len()));
            c.first().map(|s| (*s).clone())
        })
        .collect()
}

fn json_escaped(s: &str) -> String {
    let q = serde_json::to_string(s).unwrap_or_default();
    q[1..q.len() - 1].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::MemoryStorage;

    fn vault() -> (MemoryStorage, Vault) {
        let mut st = MemoryStorage::default();
        st.write("Home.md", b"Start at [[Mage Class]] and [[Design/Mage Class#Spells|spells]].\n![[Pasted image 1.png]]").unwrap();
        st.write("Design/Mage Class.md", b"# Mage\nSee [[Home]].").unwrap();
        st.write("Design/Mage Class.md.meta", b"guid: 1").unwrap();
        st.write("_attachments/Pasted image 1.png", b"png").unwrap();
        st.write("Maps/Mage.canvas", br#"{"nodes":[{"id":"f1","type":"file","file":"Design/Mage Class.md","x":0,"y":0,"width":400,"height":400}],"edges":[]}"#).unwrap();
        st.write(".obsidian/app.json", br#"{"attachmentFolderPath": "_attachments"}"#).unwrap();
        let v = Vault::open(&st);
        (st, v)
    }

    #[test]
    fn indexes_files_but_not_meta_or_hidden() {
        let (_, v) = vault();
        assert_eq!(v.file_count(), 4);
        assert_eq!(v.kind("Maps/Mage.canvas"), Some(FileKind::Canvas));
        assert!(v.kind("Design/Mage Class.md.meta").is_none());
        assert_eq!(v.attachments_dir, "_attachments");
    }

    #[test]
    fn resolves_like_obsidian() {
        let (_, v) = vault();
        assert_eq!(v.resolve("Mage Class", "Home.md").as_deref(), Some("Design/Mage Class.md"));
        assert_eq!(v.resolve("Design/Mage Class", "Home.md").as_deref(), Some("Design/Mage Class.md"));
        assert_eq!(v.resolve("Pasted image 1.png", "Home.md").as_deref(), Some("_attachments/Pasted image 1.png"));
        assert_eq!(v.resolve("Nope", "Home.md"), None);
    }

    #[test]
    fn backlinks_count_links() {
        let (st, mut v) = vault();
        assert_eq!(v.backlinks("Design/Mage Class.md", &st), vec![("Home.md".to_owned(), 2)]);
    }

    #[test]
    fn rename_rewrites_links_meta_and_boards() {
        let (mut st, mut v) = vault();
        let mut ids = IdGen::new(3);
        v.rename("Design/Mage Class.md", "Design/Wizard.md", &mut st, &mut ids).unwrap();
        let home = String::from_utf8(st.read("Home.md").unwrap()).unwrap();
        assert_eq!(home, "Start at [[Wizard]] and [[Design/Wizard#Spells|spells]].\n![[Pasted image 1.png]]");
        assert!(st.exists("Design/Wizard.md.meta") && !st.exists("Design/Mage Class.md.meta"));
        let canvas = String::from_utf8(st.read("Maps/Mage.canvas").unwrap()).unwrap();
        assert!(canvas.contains("\"file\":\"Design/Wizard.md\""), "{canvas}");
    }

    #[test]
    fn moving_a_folder_keeps_name_links() {
        let (mut st, mut v) = vault();
        let mut ids = IdGen::new(3);
        v.rename("Design", "Classes", &mut st, &mut ids).unwrap();
        let home = String::from_utf8(st.read("Home.md").unwrap()).unwrap();
        assert!(home.starts_with("Start at [[Mage Class]] and [[Classes/Mage Class#Spells|spells]]"), "{home}");
        assert_eq!(v.kind("Classes/Mage Class.md"), Some(FileKind::Note));
    }

    fn names(v: &Vault, dir: &str) -> Vec<String> {
        let (d, f) = v.children(dir);
        d.iter().chain(f).map(|p| file_name(p).to_owned()).collect()
    }

    #[test]
    fn move_to_reorders_within_a_folder() {
        let (mut st, mut v) = vault();
        let mut ids = IdGen::new(3);
        st.write("Alpha.md", b"").unwrap();
        st.write("Zed.md", b"").unwrap();
        v.rescan(&st);
        assert_eq!(names(&v, ""), ["_attachments", "Design", "Maps", "Alpha.md", "Home.md", "Zed.md"]);
        v.move_to("Zed.md", "", Some("Alpha.md"), &mut st, &mut ids).unwrap();
        v.move_to("Maps", "", Some("_attachments"), &mut st, &mut ids).unwrap();
        assert_eq!(names(&v, ""), ["Maps", "_attachments", "Design", "Zed.md", "Alpha.md", "Home.md"]);
        // The order is kept across a rescan and a reopen, and new files come last.
        st.write("Beta.md", b"").unwrap();
        v.save(&mut st).unwrap();
        let v = Vault::open(&st);
        assert_eq!(names(&v, ""), ["Maps", "_attachments", "Design", "Zed.md", "Alpha.md", "Home.md", "Beta.md"]);
    }

    #[test]
    fn move_to_another_folder_rewrites_links_and_keeps_state() {
        let (mut st, mut v) = vault();
        let mut ids = IdGen::new(3);
        v.set_folder_open("Design", true);
        v.move_to("Home.md", "Design", Some("Design/Mage Class.md"), &mut st, &mut ids).unwrap();
        assert_eq!(names(&v, "Design"), ["Home.md", "Mage Class.md"]);
        // Moving a folder carries its unfolded state and custom order along.
        v.move_to("Design", "Maps", None, &mut st, &mut ids).unwrap();
        assert!(v.state.open_folders.contains("Maps/Design"));
        assert_eq!(names(&v, "Maps/Design"), ["Home.md", "Mage Class.md"]);
        let canvas = String::from_utf8(st.read("Maps/Mage.canvas").unwrap()).unwrap();
        assert!(canvas.contains("\"file\":\"Maps/Design/Mage Class.md\""), "{canvas}");
        assert!(v.move_to("Maps", "Maps/Design", None, &mut st, &mut ids).is_err());
        v.clear_order("Maps/Design");
        assert!(!v.has_custom_order("Maps/Design"));
    }

    #[test]
    fn trash_moves_file_and_meta() {
        let (mut st, mut v) = vault();
        v.trash("Design/Mage Class.md", &mut st).unwrap();
        assert!(st.exists(".trash/Design/Mage Class.md") && st.exists(".trash/Design/Mage Class.md.meta"));
        assert!(v.kind("Design/Mage Class.md").is_none());
    }

    #[test]
    fn attachments_get_unique_names() {
        let (mut st, mut v) = vault();
        let p = v.add_attachment("Pasted image 1.png", b"x", &mut st).unwrap();
        assert_eq!(p, "_attachments/Pasted image 1 1.png");
    }
}
