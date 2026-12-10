//! Zoom-independent text for the board.
//!
//! Laying out text is by far the most expensive thing the board does. If text were
//! laid out at its exact on-screen size, every wheel step would change that size,
//! miss every cache, re-lay out every visible card, and rasterise a fresh set of
//! glyphs into the font atlas (until egui wipes the atlas and starts over).
//!
//! Instead, text is laid out at a few fixed **levels** (font sizes about 1.25× apart)
//! and the laid-out mesh is drawn scaled to the exact size. Wrapping is computed in
//! board units, so a level's line breaks are the same at every zoom. While zooming,
//! no text is laid out at all; crossing into a new level lays each card out once.
//!
//! New layouts get a time budget per frame. A card without a layout at the wanted
//! level is drawn from the nearest level it has, and is sharpened on a later frame,
//! so a level change never stalls a frame.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui::{self, Color32, Galley, Mesh, Painter, Pos2, Rect, Shape, epaint::Vertex, text::LayoutJob};
use web_time::{Duration, Instant};

/// The smallest level (points).
const BASE_PX: f32 = 4.0;
/// Each level is this much bigger than the previous one.
const STEP: f32 = 1.25;
/// The largest level. Bigger text is drawn scaled up from it (slightly soft, rarely seen).
const MAX_LEVEL: i32 = 15; // 4 × 1.25^15 ≈ 114 pt
/// Layout time allowed per frame.
const BUDGET: Duration = Duration::from_millis(5);
/// Layouts unused for this many frames are dropped.
const IDLE_FRAMES: u64 = 600;

pub fn level_px(level: i32) -> f32 {
    BASE_PX * STEP.powi(level)
}

/// The smallest level at least as big as `px`, so text is scaled down (crisp), not up.
pub fn level_for(px: f32) -> i32 {
    ((px / BASE_PX).ln() / STEP.ln()).ceil().clamp(0.0, MAX_LEVEL as f32) as i32
}

/// A stable key for a piece of content, from anything hashable.
pub fn key(parts: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

struct Slot {
    galley: Arc<Galley>,
    last_used: u64,
}

/// A laid-out text and the factor to draw it at.
pub struct Scaled {
    pub galley: Arc<Galley>,
    pub scale: f32,
}

impl Scaled {
    /// Size on screen.
    pub fn size(&self) -> egui::Vec2 {
        self.galley.size() * self.scale
    }

    /// Draw with the top-left corner at `origin`, clipped to `clip`. Only rows
    /// inside the clip rect are copied, so a long note costs what's visible.
    pub fn paint(&self, painter: &Painter, origin: Pos2, clip: Rect, fallback: Color32) {
        let clip = clip.intersect(painter.clip_rect());
        if !clip.is_positive() {
            return;
        }
        let uv = painter.ctx().fonts(|f| f.font_image_resolution());
        let uv = egui::vec2(1.0 / uv[0] as f32, 1.0 / uv[1] as f32);
        let s = self.scale;
        let mut mesh = Mesh::default(); // the font atlas is the default texture
        for row in &self.galley.rows {
            let vis = &row.visuals;
            if vis.mesh.is_empty() {
                continue;
            }
            let at = origin + row.pos.to_vec2() * s;
            let bounds = Rect::from_min_max(at + vis.mesh_bounds.min.to_vec2() * s, at + vis.mesh_bounds.max.to_vec2() * s);
            if bounds.min.y > clip.max.y {
                break; // rows go downwards
            }
            if !bounds.intersects(clip) {
                continue;
            }
            let base = mesh.vertices.len() as u32;
            mesh.indices.extend(vis.mesh.indices.iter().map(|i| i + base));
            mesh.vertices.extend(vis.mesh.vertices.iter().map(|v| Vertex {
                pos: at + v.pos.to_vec2() * s,
                uv: (v.uv.to_vec2() * uv).to_pos2(),
                color: if v.color == Color32::PLACEHOLDER { fallback } else { v.color },
            }));
        }
        if !mesh.is_empty() {
            painter.with_clip_rect(clip).add(Shape::mesh(mesh));
        }
    }
}

#[derive(Default)]
pub struct TextCache {
    slots: HashMap<(u64, i32), Slot>,
    frame: u64,
    deadline: Option<Instant>,
    atlas_fill: f32,
    pixels_per_point: f32,
    /// Something was drawn from a fallback level, or not at all: repaint to finish it.
    pub pending: bool,
}

impl TextCache {
    pub fn begin_frame(&mut self, ctx: &egui::Context, frame: u64) {
        self.frame = frame;
        self.deadline = Some(Instant::now() + BUDGET);
        self.pending = false;
        // Cached meshes point at glyphs in egui's font atlas. When egui wipes the atlas
        // (it does when it gets full, or when the display scale changes), they're stale.
        // The fill ratio only goes down when that happens (or when the atlas grows, which
        // is harmless to treat the same way).
        let fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
        let ppp = ctx.pixels_per_point();
        if fill + 0.02 < self.atlas_fill || ppp != self.pixels_per_point {
            self.slots.clear();
        }
        self.atlas_fill = fill;
        self.pixels_per_point = ppp;
        if frame.is_multiple_of(120) {
            let cutoff = frame.saturating_sub(IDLE_FRAMES);
            self.slots.retain(|_, s| s.last_used >= cutoff);
        }
    }

    /// Text for `key` to show at `want_px`, laid out by `job(level_px)` if needed.
    ///
    /// `job` must lay the text out at the given font size and wrap it in units that
    /// scale with that size (board width × level_px / text size), so every level
    /// breaks lines the same way. `None` means nothing is ready yet (draw a placeholder).
    pub fn get(
        &mut self,
        painter: &Painter,
        key: u64,
        want_px: f32,
        job: impl FnOnce(f32) -> LayoutJob,
    ) -> Option<Scaled> {
        let level = level_for(want_px);
        let frame = self.frame;
        if let Some(slot) = self.slots.get_mut(&(key, level)) {
            slot.last_used = frame;
            return Some(Scaled { galley: slot.galley.clone(), scale: want_px / level_px(level) });
        }
        if self.deadline.is_none_or(|d| Instant::now() < d) {
            let galley = painter.layout_job(job(level_px(level)));
            self.slots.insert((key, level), Slot { galley: galley.clone(), last_used: frame });
            return Some(Scaled { galley, scale: want_px / level_px(level) });
        }
        // Over budget: borrow the nearest level this text already has.
        self.pending = true;
        (1..=MAX_LEVEL).find_map(|d| {
            [level - d, level + d].into_iter().find_map(|l| {
                let slot = self.slots.get_mut(&(key, l))?;
                slot.last_used = frame;
                Some(Scaled { galley: slot.galley.clone(), scale: want_px / level_px(l) })
            })
        })
    }

    /// A single line of plain text (captions, labels), no wrapping.
    pub fn line(&mut self, painter: &Painter, text: &str, want_px: f32, color: Color32) -> Option<Scaled> {
        self.get(painter, key(("line", text, color)), want_px, |px| {
            LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(px), color)
        })
    }

    /// Plain text wrapped to `width_units` at text size `size_units` (both in board units).
    pub fn wrapped(
        &mut self,
        painter: &Painter,
        text: &str,
        size_units: f32,
        width_units: f32,
        want_px: f32,
        color: Color32,
    ) -> Option<Scaled> {
        let k = key(("wrap", text, color, size_units.to_bits(), width_units.round() as i64));
        self.get(painter, k, want_px, |px| {
            LayoutJob::simple(text.to_owned(), egui::FontId::proportional(px), color, width_units * px / size_units)
        })
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.slots.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_cover_sizes_from_below() {
        for px in [4.0, 5.0, 7.3, 16.0, 40.0, 100.0] {
            let l = level_for(px);
            assert!(level_px(l) >= px - 1e-3, "{px}");
            assert!(level_px(l) / px < STEP + 1e-3, "{px}");
        }
        assert_eq!(level_for(1000.0), MAX_LEVEL);
    }
}
