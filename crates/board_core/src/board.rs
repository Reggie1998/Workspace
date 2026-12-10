//! One blackboard: an unbounded plane of widgets, stored as a grid of chunks.
//!
//! Only chunks that are on screen get loaded; the rest stay on disk and are
//! represented by their [`ChunkInfo`] in the board index (bounds, count and a
//! few preview rects). Far zoomed out, the canvas draws those previews instead
//! of loading anything, so the cost of a frame depends on what is visible, not
//! on how big the board is.

use std::borrow::Cow;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::chunk::{ChunkCoord, ChunkData, ChunkInfo};
use crate::geom::{Rect, V2};
use crate::ids::{BoardId, ProjectId, WidgetId};
use crate::model::Widget;
use crate::storage::{Storage, keys, read_json, write_json};

/// Side of one chunk cell in world units.
pub const DEFAULT_CHUNK_SIZE: f64 = 2048.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    /// World point shown at the centre of the canvas.
    pub center: V2,
    /// Screen pixels per world unit.
    pub zoom: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            center: V2::ZERO,
            zoom: 1.0,
        }
    }
}

/// The persisted board index (`p/<project>/b/<board>/index.json`).
#[derive(Serialize, Deserialize)]
struct IndexFile {
    chunk_size: f64,
    next_z: u64,
    max_extent: f64,
    camera: Camera,
    chunks: Vec<(ChunkCoord, ChunkInfo)>,
}

struct LoadedChunk {
    data: ChunkData,
    dirty: bool,
    last_used: u64,
}

pub struct Board {
    pub project: ProjectId,
    pub id: BoardId,
    pub camera: Camera,
    /// Frame on which this board was last drawn or edited (drives eviction).
    pub last_used: u64,
    chunk_size: f64,
    next_z: u64,
    /// Largest widget width/height ever placed here. Bounds how far a widget can
    /// stick out of its home cell, which bounds the cells a query has to visit.
    max_extent: f64,
    index: HashMap<ChunkCoord, ChunkInfo>,
    loaded: HashMap<ChunkCoord, LoadedChunk>,
    locate: HashMap<WidgetId, ChunkCoord>,
    index_dirty: bool,
    saved_camera: Camera,
}

impl Board {
    pub fn new(project: ProjectId, id: BoardId) -> Self {
        Self {
            project,
            id,
            camera: Camera::default(),
            last_used: 0,
            chunk_size: DEFAULT_CHUNK_SIZE,
            next_z: 0,
            max_extent: 0.0,
            index: HashMap::new(),
            loaded: HashMap::new(),
            locate: HashMap::new(),
            index_dirty: true,
            saved_camera: Camera::default(),
        }
    }

    /// Load the board index (not the chunks). A missing index means an empty board.
    pub fn load(project: ProjectId, id: BoardId, storage: &dyn Storage) -> Self {
        let Some(file) = read_json::<IndexFile>(storage, &keys::board_index(project, id)) else {
            return Self::new(project, id);
        };
        Self {
            camera: file.camera,
            saved_camera: file.camera,
            chunk_size: file.chunk_size,
            next_z: file.next_z,
            max_extent: file.max_extent,
            index: file.chunks.into_iter().collect(),
            index_dirty: false,
            ..Self::new(project, id)
        }
    }

    pub fn chunk_size(&self) -> f64 {
        self.chunk_size
    }
    pub fn indexed_chunks(&self) -> usize {
        self.index.len()
    }
    pub fn loaded_chunks(&self) -> usize {
        self.loaded.len()
    }
    pub fn widget_count(&self) -> u64 {
        self.index.values().map(|c| c.count as u64).sum()
    }

    /// Bounds of everything on the board, without loading any chunk.
    pub fn content_bounds(&self) -> Option<Rect> {
        self.index.values().map(|c| c.bounds).reduce(|a, b| a.union(&b))
    }

    pub fn is_dirty(&self) -> bool {
        self.index_dirty || self.camera != self.saved_camera || self.loaded.values().any(|l| l.dirty)
    }

    /// Chunks whose content intersects `view`, loaded or not.
    pub fn chunks_in(&self, view: &Rect) -> Vec<ChunkCoord> {
        if self.index.is_empty() {
            return Vec::new();
        }
        let reach = view.expand(self.max_extent * 0.5);
        let a = ChunkCoord::of(reach.min, self.chunk_size);
        let b = ChunkCoord::of(reach.max, self.chunk_size);
        let cells = (b.x as i64 - a.x as i64 + 1) * (b.y as i64 - a.y as i64 + 1);

        let mut out = Vec::new();
        if cells <= self.index.len() as i64 {
            // Zoomed in: walk the handful of cells under the view.
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let c = ChunkCoord { x, y };
                    if self.index.get(&c).is_some_and(|i| i.bounds.intersects(view)) {
                        out.push(c);
                    }
                }
            }
        } else {
            // Zoomed out: fewer chunks exist than cells are visible, walk the index.
            out.extend(
                self.index
                    .iter()
                    .filter(|(_, i)| i.bounds.intersects(view))
                    .map(|(c, _)| *c),
            );
        }
        out
    }

    /// Up-to-date summary of a chunk: live for edited chunks, from the index otherwise.
    pub fn chunk_info(&self, c: ChunkCoord) -> Option<Cow<'_, ChunkInfo>> {
        match self.loaded.get(&c) {
            Some(l) if l.dirty => l.data.summarize().map(Cow::Owned),
            _ => self.index.get(&c).map(Cow::Borrowed),
        }
    }

    /// Load the given chunks (if needed) and mark them as used on `frame`.
    pub fn load_chunks(&mut self, coords: &[ChunkCoord], storage: &dyn Storage, frame: u64) {
        self.last_used = frame;
        for &c in coords {
            self.ensure_loaded(c, storage).last_used = frame;
        }
    }

    fn ensure_loaded(&mut self, c: ChunkCoord, storage: &dyn Storage) -> &mut LoadedChunk {
        if !self.loaded.contains_key(&c) {
            let mut dirty = false;
            let data = if self.index.contains_key(&c) {
                read_json(storage, &keys::chunk(self.project, self.id, c)).unwrap_or_else(|| {
                    // Index says the chunk exists but the file is gone: heal on next save.
                    dirty = true;
                    ChunkData::default()
                })
            } else {
                ChunkData::default()
            };
            for w in &data.widgets {
                self.locate.insert(w.id, c);
            }
            let last_used = self.last_used;
            self.loaded.insert(
                c,
                LoadedChunk {
                    data,
                    dirty,
                    last_used,
                },
            );
        }
        self.loaded.get_mut(&c).expect("just inserted")
    }

    /// Loaded widgets of `coords` that intersect `view`, in paint order (bottom first).
    pub fn widgets_in(&self, coords: &[ChunkCoord], view: &Rect) -> Vec<&Widget> {
        let mut out: Vec<&Widget> = coords
            .iter()
            .filter_map(|c| self.loaded.get(c))
            .flat_map(|l| l.data.widgets.iter())
            .filter(|w| w.rect.intersects(view))
            .collect();
        out.sort_unstable_by_key(|w| w.z);
        out
    }

    /// Topmost loaded widget under `p`.
    pub fn hit_test(&self, p: V2) -> Option<WidgetId> {
        let probe = Rect::from_min_max(p, p);
        let coords = self.chunks_in(&probe);
        self.widgets_in(&coords, &probe).last().map(|w| w.id)
    }

    pub fn widget(&self, id: WidgetId) -> Option<&Widget> {
        let c = self.locate.get(&id)?;
        self.loaded.get(c)?.data.widgets.iter().find(|w| w.id == id)
    }

    /// Mutable access marks the widget's chunk as dirty. After changing `rect`,
    /// call [`Board::update_geometry`] so the chunk grid stays correct.
    pub fn widget_mut(&mut self, id: WidgetId) -> Option<&mut Widget> {
        let c = *self.locate.get(&id)?;
        let l = self.loaded.get_mut(&c)?;
        l.dirty = true;
        l.data.widgets.iter_mut().find(|w| w.id == id)
    }

    /// Add a widget on top of everything else.
    pub fn insert(&mut self, mut w: Widget, storage: &dyn Storage) -> WidgetId {
        self.next_z += 1;
        w.z = self.next_z;
        let (id, rect) = (w.id, w.rect);
        let c = ChunkCoord::of(rect.center(), self.chunk_size);
        let l = self.ensure_loaded(c, storage);
        l.data.widgets.push(w);
        l.dirty = true;
        self.locate.insert(id, c);
        self.note_added(c, rect);
        id
    }

    fn note_added(&mut self, c: ChunkCoord, rect: Rect) {
        self.max_extent = self.max_extent.max(rect.extent());
        self.index
            .entry(c)
            .and_modify(|i| {
                i.bounds = i.bounds.union(&rect);
                i.count += 1;
            })
            .or_insert(ChunkInfo {
                bounds: rect,
                count: 1,
                preview: Vec::new(),
            });
        self.index_dirty = true;
    }

    /// Re-home a widget after its rect changed: if its centre crossed into
    /// another cell it moves to that chunk, otherwise the chunk bounds grow.
    pub fn update_geometry(&mut self, id: WidgetId, storage: &dyn Storage) {
        let Some(&old) = self.locate.get(&id) else { return };
        let Some(rect) = self.widget(id).map(|w| w.rect) else {
            return;
        };
        let new = ChunkCoord::of(rect.center(), self.chunk_size);

        if new == old {
            self.max_extent = self.max_extent.max(rect.extent());
            if let Some(i) = self.index.get_mut(&old) {
                i.bounds = i.bounds.union(&rect);
            }
            self.index_dirty = true;
            return;
        }

        let l = self
            .loaded
            .get_mut(&old)
            .expect("located widget's chunk is loaded");
        let pos = l
            .data
            .widgets
            .iter()
            .position(|w| w.id == id)
            .expect("located widget exists");
        let w = l.data.widgets.swap_remove(pos);
        l.dirty = true;
        if let Some(i) = self.index.get_mut(&old) {
            i.count = i.count.saturating_sub(1);
        }

        let nl = self.ensure_loaded(new, storage);
        nl.data.widgets.push(w);
        nl.dirty = true;
        self.locate.insert(id, new);
        self.note_added(new, rect);
    }

    pub fn remove(&mut self, id: WidgetId) -> Option<Widget> {
        let c = self.locate.remove(&id)?;
        let l = self.loaded.get_mut(&c)?;
        let pos = l.data.widgets.iter().position(|w| w.id == id)?;
        let w = l.data.widgets.swap_remove(pos);
        l.dirty = true;
        if let Some(i) = self.index.get_mut(&c) {
            i.count = i.count.saturating_sub(1);
        }
        self.index_dirty = true;
        Some(w)
    }

    pub fn bring_to_front(&mut self, id: WidgetId) {
        if self.widget(id).is_none_or(|w| w.z == self.next_z) {
            return;
        }
        self.next_z += 1;
        let z = self.next_z;
        if let Some(w) = self.widget_mut(id) {
            w.z = z;
        }
        self.index_dirty = true;
    }

    /// Make sure a widget is loaded even if its chunk is off screen, scanning the
    /// board if needed. Only for rare operations (e.g. deleting from the sidebar).
    pub fn find(&mut self, id: WidgetId, storage: &dyn Storage) -> bool {
        if self.locate.contains_key(&id) {
            return true;
        }
        let unloaded: Vec<ChunkCoord> = self
            .index
            .keys()
            .copied()
            .filter(|c| !self.loaded.contains_key(c))
            .collect();
        for c in unloaded {
            self.ensure_loaded(c, storage);
            if self.locate.contains_key(&id) {
                return true;
            }
        }
        false
    }

    /// Write dirty chunks (refreshing their index entries) and the index itself.
    pub fn save(&mut self, storage: &mut dyn Storage) -> Result<(), String> {
        for (c, l) in self.loaded.iter_mut() {
            if !l.dirty {
                continue;
            }
            let key = keys::chunk(self.project, self.id, *c);
            match l.data.summarize() {
                Some(info) => {
                    write_json(storage, &key, &l.data)?;
                    self.index.insert(*c, info);
                }
                None => {
                    storage.delete(&key);
                    self.index.remove(c);
                }
            }
            l.dirty = false;
            self.index_dirty = true;
        }
        self.loaded.retain(|_, l| !l.data.widgets.is_empty());

        if self.index_dirty || self.camera != self.saved_camera {
            let file = IndexFile {
                chunk_size: self.chunk_size,
                next_z: self.next_z,
                max_extent: self.max_extent,
                camera: self.camera,
                chunks: self.index.iter().map(|(c, i)| (*c, i.clone())).collect(),
            };
            write_json(storage, &keys::board_index(self.project, self.id), &file)?;
            self.index_dirty = false;
            self.saved_camera = self.camera;
        }
        Ok(())
    }

    /// Unload chunks not used since frame `before` (saving them first if edited).
    pub fn evict(&mut self, before: u64, storage: &mut dyn Storage) -> Result<(), String> {
        let stale: Vec<ChunkCoord> = self
            .loaded
            .iter()
            .filter(|(_, l)| l.last_used < before)
            .map(|(c, _)| *c)
            .collect();
        if stale.is_empty() {
            return Ok(());
        }
        if stale.iter().any(|c| self.loaded[c].dirty) {
            self.save(storage)?;
        }
        for c in stale {
            if let Some(l) = self.loaded.remove(&c) {
                for w in l.data.widgets {
                    self.locate.remove(&w.id);
                }
            }
        }
        Ok(())
    }
}
