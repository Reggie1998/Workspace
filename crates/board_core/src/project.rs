//! A project is a tree of boards.
//!
//! How the layers know about each other:
//! * A board only knows its **direct** children: a child shows up on it as a
//!   `WidgetKind::Board` widget, which is just a reference to the child's id.
//! * Every board knows its parent through a [`BoardLink`] (parent board + the
//!   widget that holds it).
//! * The project [`Manifest`] is the one place that sees the whole tree. It holds
//!   metadata only (names and links, never widgets), so it stays small even with
//!   thousands of boards. The sidebar, breadcrumbs, ancestor checks and cascading
//!   deletes all read the manifest; none of them load board contents.
//!
//! Nesting is therefore unlimited: going one level deeper costs one manifest entry,
//! and drawing nested boards is limited by how big they are on screen, not by depth.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::board::Board;
use crate::geom::Rect;
use crate::ids::{AssetId, BoardId, IdGen, ProjectId, WidgetId};
use crate::model::{Widget, WidgetKind};
use crate::storage::{Storage, keys, read_json, write_json};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoardLink {
    pub board: BoardId,
    pub widget: WidgetId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardMeta {
    pub name: String,
    pub parent: Option<BoardLink>,
    #[serde(default)]
    pub children: Vec<BoardId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: ProjectId,
    pub name: String,
    pub root: BoardId,
    pub boards: BTreeMap<BoardId, BoardMeta>,
    #[serde(default)]
    pub last_board: Option<BoardId>,
}

pub struct Project {
    pub manifest: Manifest,
    boards: HashMap<BoardId, Board>,
    manifest_dirty: bool,
}

impl Project {
    pub fn create(name: &str, ids: &mut IdGen) -> Self {
        let id = ids.project();
        let root = ids.board();
        let mut boards = BTreeMap::new();
        boards.insert(
            root,
            BoardMeta {
                name: name.to_owned(),
                parent: None,
                children: Vec::new(),
            },
        );
        let mut loaded = HashMap::new();
        loaded.insert(root, Board::new(id, root));
        Self {
            manifest: Manifest {
                id,
                name: name.to_owned(),
                root,
                boards,
                last_board: Some(root),
            },
            boards: loaded,
            manifest_dirty: true,
        }
    }

    pub fn load(id: ProjectId, storage: &dyn Storage) -> Option<Self> {
        let manifest: Manifest = read_json(storage, &keys::manifest(id))?;
        Some(Self {
            manifest,
            boards: HashMap::new(),
            manifest_dirty: false,
        })
    }

    pub fn id(&self) -> ProjectId {
        self.manifest.id
    }
    pub fn root(&self) -> BoardId {
        self.manifest.root
    }
    pub fn meta(&self, b: BoardId) -> Option<&BoardMeta> {
        self.manifest.boards.get(&b)
    }
    pub fn board_name(&self, b: BoardId) -> &str {
        self.meta(b).map_or("(missing board)", |m| m.name.as_str())
    }
    pub fn board_count(&self) -> usize {
        self.manifest.boards.len()
    }

    /// The board, loading its index on first use. `None` if it isn't part of this project.
    pub fn board(&mut self, b: BoardId, storage: &dyn Storage) -> Option<&mut Board> {
        if !self.manifest.boards.contains_key(&b) {
            return None;
        }
        let pid = self.id();
        Some(
            self.boards
                .entry(b)
                .or_insert_with(|| Board::load(pid, b, storage)),
        )
    }

    /// The board if it is already in memory (for drawing, which never loads).
    pub fn loaded_board(&self, b: BoardId) -> Option<&Board> {
        self.boards.get(&b)
    }

    pub fn loaded_boards(&self) -> impl Iterator<Item = &Board> {
        self.boards.values()
    }

    /// Boards from the root down to `b` (inclusive), via the manifest only.
    pub fn path(&self, b: BoardId) -> Vec<BoardId> {
        let mut out = vec![b];
        let mut cur = b;
        while let Some(link) = self.meta(cur).and_then(|m| m.parent) {
            out.push(link.board);
            cur = link.board;
            if out.len() > self.manifest.boards.len() {
                break; // corrupt manifest with a cycle; don't spin forever
            }
        }
        out.reverse();
        out
    }

    /// Is `ancestor` the same as `b` or above it in the tree?
    /// Needed before ever embedding/moving an existing board somewhere, to rule out cycles.
    pub fn is_ancestor_or_self(&self, ancestor: BoardId, b: BoardId) -> bool {
        self.path(b).contains(&ancestor)
    }

    /// Create a new child board shown on `parent` as a board widget at `rect`.
    pub fn add_board_widget(
        &mut self,
        parent: BoardId,
        rect: Rect,
        name: &str,
        ids: &mut IdGen,
        storage: &dyn Storage,
    ) -> Option<(WidgetId, BoardId)> {
        if !self.manifest.boards.contains_key(&parent) {
            return None;
        }
        let (child, wid) = (ids.board(), ids.widget());
        self.manifest.boards.insert(
            child,
            BoardMeta {
                name: name.to_owned(),
                parent: Some(BoardLink {
                    board: parent,
                    widget: wid,
                }),
                children: Vec::new(),
            },
        );
        self.manifest.boards.get_mut(&parent)?.children.push(child);
        self.boards.insert(child, Board::new(self.id(), child));
        self.manifest_dirty = true;

        let widget = Widget::new(wid, rect, WidgetKind::Board { board: child });
        self.board(parent, storage)?.insert(widget, storage);
        Some((wid, child))
    }

    /// Remove a widget. Removing a board widget deletes that whole sub-tree.
    pub fn delete_widget(
        &mut self,
        board: BoardId,
        wid: WidgetId,
        storage: &mut dyn Storage,
    ) -> Option<Widget> {
        let b = self.board(board, storage)?;
        b.find(wid, storage);
        let w = b.remove(wid)?;
        if let WidgetKind::Board { board: child } = w.kind {
            self.delete_tree(child, storage);
        }
        Some(w)
    }

    /// Delete a board picked from the tree (by removing its widget from the parent).
    /// The root board cannot be deleted.
    pub fn delete_board(&mut self, b: BoardId, storage: &mut dyn Storage) -> bool {
        let Some(link) = self.meta(b).and_then(|m| m.parent) else {
            return false;
        };
        if self.delete_widget(link.board, link.widget, storage).is_none() {
            // The widget was already gone (e.g. a damaged chunk): drop the orphaned tree.
            self.delete_tree(b, storage);
        }
        true
    }

    fn delete_tree(&mut self, b: BoardId, storage: &mut dyn Storage) {
        if let Some(parent) = self.meta(b).and_then(|m| m.parent)
            && let Some(pm) = self.manifest.boards.get_mut(&parent.board)
        {
            pm.children.retain(|c| *c != b);
        }
        let pid = self.id();
        let mut stack = vec![b];
        while let Some(x) = stack.pop() {
            if let Some(meta) = self.manifest.boards.remove(&x) {
                stack.extend(meta.children);
            }
            self.boards.remove(&x);
            storage.delete_prefix(&keys::board_prefix(pid, x));
            if self.manifest.last_board == Some(x) {
                self.manifest.last_board = None;
            }
        }
        self.manifest_dirty = true;
    }

    pub fn rename_board(&mut self, b: BoardId, name: &str) {
        if let Some(m) = self.manifest.boards.get_mut(&b) {
            m.name = name.to_owned();
            if b == self.manifest.root {
                self.manifest.name = name.to_owned();
            }
            self.manifest_dirty = true;
        }
    }

    pub fn set_last_board(&mut self, b: BoardId) {
        if self.manifest.last_board != Some(b) {
            self.manifest.last_board = Some(b);
            self.manifest_dirty = true;
        }
    }

    pub fn put_asset(
        &mut self,
        bytes: &[u8],
        ids: &mut IdGen,
        storage: &mut dyn Storage,
    ) -> Result<AssetId, String> {
        let a = ids.asset();
        storage.write(&keys::asset(self.id(), a), bytes)?;
        Ok(a)
    }

    pub fn read_asset(&self, a: AssetId, storage: &dyn Storage) -> Option<Vec<u8>> {
        storage.read(&keys::asset(self.id(), a))
    }

    pub fn is_dirty(&self) -> bool {
        self.manifest_dirty || self.boards.values().any(Board::is_dirty)
    }

    pub fn save(&mut self, storage: &mut dyn Storage) -> Result<(), String> {
        for b in self.boards.values_mut() {
            b.save(storage)?;
        }
        if self.manifest_dirty {
            write_json(storage, &keys::manifest(self.id()), &self.manifest)?;
            self.manifest_dirty = false;
        }
        Ok(())
    }

    /// Free memory: unload chunks idle for `chunk_idle` frames and whole boards
    /// idle for `board_idle` frames (except `keep`, the board being viewed).
    pub fn evict(
        &mut self,
        frame: u64,
        chunk_idle: u64,
        board_idle: u64,
        keep: BoardId,
        storage: &mut dyn Storage,
    ) -> Result<(), String> {
        for b in self.boards.values_mut() {
            b.evict(frame.saturating_sub(chunk_idle), storage)?;
        }
        let idle: Vec<BoardId> = self
            .boards
            .values()
            .filter(|b| b.id != keep && b.last_used + board_idle < frame)
            .map(|b| b.id)
            .collect();
        for id in idle {
            if let Some(mut b) = self.boards.remove(&id) {
                b.save(storage)?;
            }
        }
        Ok(())
    }

    pub fn delete_storage(id: ProjectId, storage: &mut dyn Storage) {
        storage.delete_prefix(&keys::project_prefix(id));
    }
}
