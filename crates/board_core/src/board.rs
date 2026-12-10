//! One board: an unbounded plane of widgets, held in memory as a grid of chunks.
//!
//! The grid is what keeps big boards fast: drawing, hit-testing and culling only
//! visit the chunks under the view, and far zoomed out a chunk is drawn from a
//! small summary (a few coloured blocks) instead of widget by widget. So the cost
//! of a frame depends on what is visible, not on how big the board is.
//!
//! On disk a board is a single `.canvas` file (see [`crate::canvas_file`]).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::chunk::{ChunkCoord, ChunkData, ChunkInfo};
use crate::geom::{Rect, V2};
use crate::ids::{BoardId, WidgetId};
use crate::model::{Edge, Widget};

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

struct Chunk {
    data: ChunkData,
    /// Cached summary; `None` when the chunk changed since it was computed.
    info: Option<ChunkInfo>,
}

/// Parts of the `.canvas` file the board doesn't model, kept for an exact round trip.
#[derive(Clone, Debug, Default)]
pub struct CanvasDoc {
    /// Top-level object as read (its `nodes`/`edges` are rewritten on save).
    pub raw: serde_json::Map<String, serde_json::Value>,
    pub trailing_newline: bool,
    /// Fully pretty-printed (`"nodes": [` with one field per line) rather than
    /// Obsidian's own style (one node per line).
    pub pretty: bool,
    /// Edges whose nodes don't exist; written back untouched.
    pub orphan_edges: Vec<serde_json::Map<String, serde_json::Value>>,
}

pub struct Board {
    pub id: BoardId,
    /// Vault-relative path of the `.canvas` file.
    pub path: String,
    pub camera: Camera,
    /// Frame on which this board was last drawn or edited (drives unloading).
    pub last_used: u64,
    pub doc: CanvasDoc,
    /// File modification time when loaded/saved, to notice edits made outside the app.
    pub disk_mtime: Option<u64>,
    chunk_size: f64,
    next_z: u64,
    /// Largest widget width/height on the board. Bounds how far a widget can
    /// stick out of its home cell, which bounds the cells a query has to visit.
    max_extent: f64,
    chunks: HashMap<ChunkCoord, Chunk>,
    locate: HashMap<WidgetId, ChunkCoord>,
    by_node: HashMap<String, WidgetId>,
    edges: Vec<Edge>,
    dirty: bool,
}

impl Board {
    pub fn new(id: BoardId, path: String) -> Self {
        Self {
            id,
            path,
            camera: Camera::default(),
            last_used: 0,
            doc: CanvasDoc::default(),
            disk_mtime: None,
            chunk_size: DEFAULT_CHUNK_SIZE,
            next_z: 0,
            max_extent: 0.0,
            chunks: HashMap::new(),
            locate: HashMap::new(),
            by_node: HashMap::new(),
            edges: Vec::new(),
            dirty: false,
        }
    }

    /// Build a board from parsed widgets (in file order) and edges.
    pub fn from_parts(id: BoardId, path: String, widgets: Vec<Widget>, edges: Vec<Edge>, doc: CanvasDoc) -> Self {
        let mut b = Self::new(id, path);
        b.doc = doc;
        for w in widgets {
            b.insert(w);
        }
        b.edges = edges;
        b.dirty = false;
        b
    }

    pub fn name(&self) -> &str {
        let file = self.path.rsplit('/').next().unwrap_or(&self.path);
        file.strip_suffix(".canvas").unwrap_or(file)
    }

    pub fn chunk_size(&self) -> f64 {
        self.chunk_size
    }
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }
    pub fn widget_count(&self) -> usize {
        self.locate.len()
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }
    pub fn mark_saved(&mut self) {
        self.dirty = false;
    }

    /// Recompute chunk summaries that went stale. Call before drawing.
    pub fn refresh_summaries(&mut self) {
        for c in self.chunks.values_mut() {
            if c.info.is_none() {
                c.info = c.data.summarize();
            }
        }
    }

    /// Bounds of everything on the board.
    pub fn content_bounds(&self) -> Option<Rect> {
        self.chunks
            .values()
            .flat_map(|c| c.data.widgets.iter().map(|w| w.rect))
            .reduce(|a, b| a.union(&b))
    }

    /// Chunks whose content may intersect `view`.
    pub fn chunks_in(&self, view: &Rect) -> Vec<ChunkCoord> {
        if self.chunks.is_empty() {
            return Vec::new();
        }
        let reach = view.expand(self.max_extent * 0.5);
        let a = ChunkCoord::of(reach.min, self.chunk_size);
        let b = ChunkCoord::of(reach.max, self.chunk_size);
        let cells = (b.x as i64 - a.x as i64 + 1) * (b.y as i64 - a.y as i64 + 1);
        let hit = |c: &Chunk| c.info.as_ref().is_none_or(|i| i.bounds.intersects(view));

        if cells <= self.chunks.len() as i64 {
            // Zoomed in: walk the handful of cells under the view.
            let mut out = Vec::new();
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let c = ChunkCoord { x, y };
                    if self.chunks.get(&c).is_some_and(hit) {
                        out.push(c);
                    }
                }
            }
            out
        } else {
            // Zoomed out: fewer chunks exist than cells are visible, walk the chunks.
            self.chunks.iter().filter(|(_, c)| hit(c)).map(|(k, _)| *k).collect()
        }
    }

    /// Summary of a chunk (after [`Board::refresh_summaries`]).
    pub fn chunk_info(&self, c: ChunkCoord) -> Option<&ChunkInfo> {
        self.chunks.get(&c)?.info.as_ref()
    }

    /// Widgets of `coords` that intersect `view`, in paint order: groups first, then by z.
    pub fn widgets_in(&self, coords: &[ChunkCoord], view: &Rect) -> Vec<&Widget> {
        let mut out: Vec<&Widget> = coords
            .iter()
            .filter_map(|c| self.chunks.get(c))
            .flat_map(|c| c.data.widgets.iter())
            .filter(|w| w.rect.intersects(view))
            .collect();
        out.sort_unstable_by_key(|w| (!w.is_group(), w.z));
        out
    }

    /// Topmost widget under `p`. Groups only count where nothing else is.
    pub fn hit_test(&self, p: V2) -> Option<WidgetId> {
        let probe = Rect::from_min_max(p, p);
        let coords = self.chunks_in(&probe);
        self.widgets_in(&coords, &probe).last().map(|w| w.id)
    }

    pub fn widget(&self, id: WidgetId) -> Option<&Widget> {
        let c = self.locate.get(&id)?;
        self.chunks.get(c)?.data.widgets.iter().find(|w| w.id == id)
    }

    pub fn widget_by_node(&self, node_id: &str) -> Option<WidgetId> {
        self.by_node.get(node_id).copied()
    }

    /// Mutable access marks the board dirty. After changing `rect`, call
    /// [`Board::update_geometry`] so the chunk grid stays correct.
    pub fn widget_mut(&mut self, id: WidgetId) -> Option<&mut Widget> {
        let c = *self.locate.get(&id)?;
        let chunk = self.chunks.get_mut(&c)?;
        chunk.info = None;
        self.dirty = true;
        chunk.data.widgets.iter_mut().find(|w| w.id == id)
    }

    /// Every widget, in paint (= file) order.
    pub fn all_widgets(&self) -> Vec<&Widget> {
        let mut out: Vec<&Widget> = self.chunks.values().flat_map(|c| c.data.widgets.iter()).collect();
        out.sort_unstable_by_key(|w| w.z);
        out
    }

    /// Widgets lying completely inside `r` (what a group carries along).
    pub fn widgets_inside(&self, r: &Rect, except: WidgetId) -> Vec<WidgetId> {
        let coords = self.chunks_in(r);
        self.widgets_in(&coords, r)
            .into_iter()
            .filter(|w| w.id != except)
            .filter(|w| w.rect.min.x >= r.min.x && w.rect.min.y >= r.min.y && w.rect.max.x <= r.max.x && w.rect.max.y <= r.max.y)
            .map(|w| w.id)
            .collect()
    }

    /// Add a widget on top of everything else.
    pub fn insert(&mut self, mut w: Widget) -> WidgetId {
        self.next_z += 1;
        w.z = self.next_z;
        let (id, rect) = (w.id, w.rect);
        self.by_node.insert(w.node_id.clone(), id);
        let c = ChunkCoord::of(rect.center(), self.chunk_size);
        let chunk = self.chunks.entry(c).or_insert_with(|| Chunk {
            data: ChunkData::default(),
            info: None,
        });
        chunk.data.widgets.push(w);
        chunk.info = None;
        self.locate.insert(id, c);
        self.max_extent = self.max_extent.max(rect.extent());
        self.dirty = true;
        id
    }

    /// Re-home a widget after its rect changed (its centre may now be in another cell).
    pub fn update_geometry(&mut self, id: WidgetId) {
        let Some(&old) = self.locate.get(&id) else { return };
        let Some(rect) = self.widget(id).map(|w| w.rect) else {
            return;
        };
        self.max_extent = self.max_extent.max(rect.extent());
        self.dirty = true;
        let new = ChunkCoord::of(rect.center(), self.chunk_size);
        if let Some(c) = self.chunks.get_mut(&old) {
            c.info = None;
        }
        if new == old {
            return;
        }
        let w = self.take(old, id).expect("located widget exists");
        let chunk = self.chunks.entry(new).or_insert_with(|| Chunk {
            data: ChunkData::default(),
            info: None,
        });
        chunk.data.widgets.push(w);
        chunk.info = None;
        self.locate.insert(id, new);
    }

    fn take(&mut self, c: ChunkCoord, id: WidgetId) -> Option<Widget> {
        let chunk = self.chunks.get_mut(&c)?;
        let pos = chunk.data.widgets.iter().position(|w| w.id == id)?;
        let w = chunk.data.widgets.swap_remove(pos);
        chunk.info = None;
        if chunk.data.widgets.is_empty() {
            self.chunks.remove(&c);
        }
        Some(w)
    }

    /// Remove a widget and the edges attached to it.
    pub fn remove(&mut self, id: WidgetId) -> Option<Widget> {
        let c = self.locate.remove(&id)?;
        let w = self.take(c, id)?;
        self.by_node.remove(&w.node_id);
        self.edges.retain(|e| e.from != id && e.to != id);
        self.dirty = true;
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
    }

    // ------------------------------------------------------------ edges

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn edge(&self, id: &str) -> Option<&Edge> {
        self.edges.iter().find(|e| e.id == id)
    }

    pub fn edge_mut(&mut self, id: &str) -> Option<&mut Edge> {
        self.dirty = true;
        self.edges.iter_mut().find(|e| e.id == id)
    }

    pub fn add_edge(&mut self, e: Edge) {
        self.edges.push(e);
        self.dirty = true;
    }

    pub fn remove_edge(&mut self, id: &str) -> Option<Edge> {
        let pos = self.edges.iter().position(|e| e.id == id)?;
        self.dirty = true;
        Some(self.edges.remove(pos))
    }
}
