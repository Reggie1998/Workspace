//! Sharding: a board is cut into a grid of square cells ("chunks").
//!
//! A widget belongs to exactly one chunk: the cell containing its centre.
//! Widgets can stick out of their cell, so every chunk also records the
//! bounds of what it actually contains (a "loose" grid). Queries check those
//! bounds, which keeps lookups exact without storing a widget in several cells.

use serde::{Deserialize, Serialize};

use crate::geom::{Rect, V2};
use crate::model::{Rgba, Widget};

/// How many rectangles of a chunk are kept for the zoomed-out preview.
pub const PREVIEW_RECTS: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "[i32; 2]", into = "[i32; 2]")]
pub struct ChunkCoord {
    pub x: i32,
    pub y: i32,
}

impl From<[i32; 2]> for ChunkCoord {
    fn from([x, y]: [i32; 2]) -> Self {
        Self { x, y }
    }
}

impl From<ChunkCoord> for [i32; 2] {
    fn from(c: ChunkCoord) -> Self {
        [c.x, c.y]
    }
}

impl ChunkCoord {
    pub fn of(p: V2, chunk_size: f64) -> Self {
        let clamp = |v: f64| (v / chunk_size).floor().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        Self {
            x: clamp(p.x),
            y: clamp(p.y),
        }
    }

    pub fn cell(&self, chunk_size: f64) -> Rect {
        let min = V2::new(self.x as f64 * chunk_size, self.y as f64 * chunk_size);
        Rect::from_min_size(min, V2::new(chunk_size, chunk_size))
    }
}

/// A flat coloured block used to draw a chunk without loading it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PreviewRect(pub Rect, pub Rgba);

/// What the board index knows about a chunk without loading it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChunkInfo {
    /// Union of the rects of all widgets in the chunk (may stick out of the cell).
    pub bounds: Rect,
    pub count: u32,
    /// The largest widgets, in paint order, for level-of-detail drawing.
    pub preview: Vec<PreviewRect>,
}

/// The persisted contents of one chunk.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChunkData {
    pub widgets: Vec<Widget>,
}

impl ChunkData {
    /// Recompute the index entry for this chunk. `None` when the chunk is empty.
    pub fn summarize(&self) -> Option<ChunkInfo> {
        let first = self.widgets.first()?;
        let bounds = self.widgets.iter().fold(first.rect, |acc, w| acc.union(&w.rect));

        let mut largest: Vec<&Widget> = self.widgets.iter().collect();
        if largest.len() > PREVIEW_RECTS {
            largest.select_nth_unstable_by(PREVIEW_RECTS, |a, b| area(b).total_cmp(&area(a)));
            largest.truncate(PREVIEW_RECTS);
        }
        largest.sort_by_key(|w| w.z);

        Some(ChunkInfo {
            bounds,
            count: self.widgets.len() as u32,
            preview: largest
                .iter()
                .map(|w| PreviewRect(w.rect, w.preview_color()))
                .collect(),
        })
    }
}

fn area(w: &Widget) -> f64 {
    w.rect.width() * w.rect.height()
}
