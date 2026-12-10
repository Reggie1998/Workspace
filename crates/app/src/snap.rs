//! Snapping while moving or resizing widgets: alignment with other widgets
//! (shown as guide lines, like Obsidian) and, optionally, a grid.
//!
//! Pure geometry in board units, so it's easy to test: the canvas works out the
//! raw position from the pointer, asks for a shift, and applies it.

use board_core::{Rect, V2};

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SnapSettings {
    /// Align with nearby widgets' edges and centres, and show guide lines.
    pub guides: bool,
    /// Snap to a grid of `grid_size` board units.
    pub grid: bool,
    pub grid_size: f64,
}

impl Default for SnapSettings {
    fn default() -> Self {
        Self { guides: true, grid: false, grid_size: 20.0 }
    }
}

pub const GRID_PRESETS: [f64; 5] = [10.0, 20.0, 40.0, 50.0, 100.0];
pub const MIN_GRID: f64 = 2.0;
pub const MAX_GRID: f64 = 500.0;

/// Which of a rect's lines may snap on one axis: its start edge, centre, end edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lines {
    pub start: bool,
    pub mid: bool,
    pub end: bool,
}

impl Lines {
    pub const ALL: Lines = Lines { start: true, mid: true, end: true };
    pub const NONE: Lines = Lines { start: false, mid: false, end: false };
    pub const START: Lines = Lines { start: true, mid: false, end: false };
    pub const END: Lines = Lines { start: false, mid: false, end: true };

    fn pick(self, v: [f64; 3]) -> impl Iterator<Item = f64> {
        [(self.start, v[0]), (self.mid, v[1]), (self.end, v[2])].into_iter().filter(|(on, _)| *on).map(|(_, v)| v)
    }

    fn any(self) -> bool {
        self.start || self.mid || self.end
    }
}

fn xs(r: &Rect) -> [f64; 3] {
    [r.min.x, (r.min.x + r.max.x) * 0.5, r.max.x]
}

fn ys(r: &Rect) -> [f64; 3] {
    [r.min.y, (r.min.y + r.max.y) * 0.5, r.max.y]
}

/// The smallest shift (within `tol`) that lines one of `mine` up with one of the targets.
fn align(mine: &[f64], targets: impl Iterator<Item = [f64; 3]>, tol: f64) -> Option<f64> {
    let mut best: Option<f64> = None;
    for t in targets {
        for &tv in &t {
            for &m in mine {
                let d = tv - m;
                if d.abs() <= tol && best.is_none_or(|b| d.abs() < b.abs()) {
                    best = Some(d);
                }
            }
        }
    }
    best
}

/// The shift that puts the first snapping line on the grid.
fn to_grid(mine: &[f64], size: f64) -> Option<f64> {
    let v = *mine.first()?;
    Some((v / size).round() * size - v)
}

/// How far to shift `r` (the raw, unsnapped rect) so it snaps. `lines_x` / `lines_y` say
/// which of its lines are moving (all three when moving, one edge when resizing).
/// Alignment with another widget wins over the grid, since it's the more specific intent.
/// `tol` is the reach in board units (a few screen pixels at the current zoom).
pub fn shift(r: &Rect, lines_x: Lines, lines_y: Lines, others: &[Rect], s: &SnapSettings, tol: f64) -> V2 {
    let axis = |lines: Lines, mine: [f64; 3], of: fn(&Rect) -> [f64; 3]| -> f64 {
        if !lines.any() {
            return 0.0;
        }
        let mine: Vec<f64> = lines.pick(mine).collect();
        let aligned = if s.guides { align(&mine, others.iter().map(of), tol) } else { None };
        let grid = if s.grid && s.grid_size >= MIN_GRID { to_grid(&mine, s.grid_size) } else { None };
        aligned.or(grid).unwrap_or(0.0)
    };
    V2::new(axis(lines_x, xs(r), xs), axis(lines_y, ys(r), ys))
}

/// A guide line in board units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub a: V2,
    pub b: V2,
}

/// Guide lines for every line of `r` (among the moving ones) that sits exactly on a
/// line of another widget, each spanning both widgets, the way Obsidian draws them.
pub fn guides(r: &Rect, lines_x: Lines, lines_y: Lines, others: &[Rect]) -> Vec<Guide> {
    const EPS: f64 = 1e-6;
    let mut out = Vec::new();
    for x in lines_x.pick(xs(r)) {
        let hits = others.iter().filter(|o| xs(o).iter().any(|v| (v - x).abs() < EPS));
        let span = hits.fold(None, |acc: Option<(f64, f64)>, o| {
            let (lo, hi) = acc.unwrap_or((r.min.y, r.max.y));
            Some((lo.min(o.min.y), hi.max(o.max.y)))
        });
        if let Some((lo, hi)) = span {
            out.push(Guide { a: V2::new(x, lo), b: V2::new(x, hi) });
        }
    }
    for y in lines_y.pick(ys(r)) {
        let hits = others.iter().filter(|o| ys(o).iter().any(|v| (v - y).abs() < EPS));
        let span = hits.fold(None, |acc: Option<(f64, f64)>, o| {
            let (lo, hi) = acc.unwrap_or((r.min.x, r.max.x));
            Some((lo.min(o.min.x), hi.max(o.max.x)))
        });
        if let Some((lo, hi)) = span {
            out.push(Guide { a: V2::new(lo, y), b: V2::new(hi, y) });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::from_min_size(V2::new(x, y), V2::new(w, h))
    }

    const GUIDES: SnapSettings = SnapSettings { guides: true, grid: false, grid_size: 20.0 };

    #[test]
    fn tops_snap_together_and_show_one_guide() {
        let other = rect(300.0, 100.0, 200.0, 80.0);
        let moving = rect(0.0, 104.0, 150.0, 60.0); // 4 units below the other's top
        let d = shift(&moving, Lines::ALL, Lines::ALL, &[other], &GUIDES, 6.0);
        assert_eq!(d.y, -4.0);
        let snapped = moving.translate(d);
        let g = guides(&snapped, Lines::ALL, Lines::ALL, &[other]);
        assert_eq!(g, vec![Guide { a: V2::new(0.0, 100.0), b: V2::new(500.0, 100.0) }]);
    }

    #[test]
    fn nothing_snaps_out_of_reach_or_when_off() {
        let other = rect(300.0, 100.0, 200.0, 80.0);
        let moving = rect(0.0, 300.0, 150.0, 25.0); // far from every line of `other`
        assert_eq!(shift(&moving, Lines::ALL, Lines::ALL, &[other], &GUIDES, 6.0), V2::new(0.0, 0.0));
        let off = SnapSettings { guides: false, grid: false, grid_size: 20.0 };
        let near = rect(0.0, 103.0, 150.0, 60.0);
        assert_eq!(shift(&near, Lines::ALL, Lines::ALL, &[other], &off, 6.0), V2::new(0.0, 0.0));
    }

    #[test]
    fn grid_snaps_the_top_left_corner_when_nothing_is_aligned() {
        let s = SnapSettings { guides: true, grid: true, grid_size: 20.0 };
        let d = shift(&rect(33.0, 47.0, 100.0, 100.0), Lines::ALL, Lines::ALL, &[], &s, 6.0);
        assert_eq!(d, V2::new(7.0, -7.0));
    }

    #[test]
    fn alignment_beats_the_grid() {
        let s = SnapSettings { guides: true, grid: true, grid_size: 20.0 };
        let other = rect(500.0, 103.0, 100.0, 100.0); // top at 103, off the grid
        let d = shift(&rect(0.0, 101.0, 100.0, 50.0), Lines::ALL, Lines::ALL, &[other], &s, 6.0);
        assert_eq!(d.y, 2.0);
    }

    #[test]
    fn resizing_snaps_only_the_dragged_edge() {
        let other = rect(300.0, 0.0, 100.0, 100.0);
        // Dragging the right edge to 297: snaps to the other's left edge at 300.
        let r = rect(0.0, 0.0, 297.0, 50.0);
        let d = shift(&r, Lines::END, Lines::NONE, &[other], &GUIDES, 6.0);
        assert_eq!(d, V2::new(3.0, 0.0));
    }
}
