//! World-space geometry.
//!
//! World coordinates are `f64` so a board can stretch millions of units in any
//! direction without objects starting to jitter. Conversion to `f32` only happens
//! at the very end, relative to the camera, when producing screen coordinates.

use serde::{Deserialize, Serialize};
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f64; 2]", into = "[f64; 2]")]
pub struct V2 {
    pub x: f64,
    pub y: f64,
}

impl V2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }
}

impl From<[f64; 2]> for V2 {
    fn from([x, y]: [f64; 2]) -> Self {
        Self { x, y }
    }
}

impl From<V2> for [f64; 2] {
    fn from(v: V2) -> Self {
        [v.x, v.y]
    }
}

impl Add for V2 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for V2 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}

impl Mul<f64> for V2 {
    type Output = Self;
    fn mul(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s)
    }
}

/// Axis-aligned rectangle in world space. Serialized compactly as `[x0, y0, x1, y1]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "[f64; 4]", into = "[f64; 4]")]
pub struct Rect {
    pub min: V2,
    pub max: V2,
}

impl From<[f64; 4]> for Rect {
    fn from([x0, y0, x1, y1]: [f64; 4]) -> Self {
        Self {
            min: V2::new(x0, y0),
            max: V2::new(x1, y1),
        }
    }
}

impl From<Rect> for [f64; 4] {
    fn from(r: Rect) -> Self {
        [r.min.x, r.min.y, r.max.x, r.max.y]
    }
}

impl Rect {
    pub fn from_min_max(min: V2, max: V2) -> Self {
        Self { min, max }
    }

    pub fn from_min_size(min: V2, size: V2) -> Self {
        Self { min, max: min + size }
    }

    pub fn from_center_size(center: V2, size: V2) -> Self {
        let half = size * 0.5;
        Self {
            min: center - half,
            max: center + half,
        }
    }

    pub fn width(&self) -> f64 {
        self.max.x - self.min.x
    }

    pub fn height(&self) -> f64 {
        self.max.y - self.min.y
    }

    pub fn size(&self) -> V2 {
        self.max - self.min
    }

    pub fn center(&self) -> V2 {
        (self.min + self.max) * 0.5
    }

    pub fn contains(&self, p: V2) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.min.x <= o.max.x && o.min.x <= self.max.x && self.min.y <= o.max.y && o.min.y <= self.max.y
    }

    pub fn union(&self, o: &Rect) -> Rect {
        Rect {
            min: V2::new(self.min.x.min(o.min.x), self.min.y.min(o.min.y)),
            max: V2::new(self.max.x.max(o.max.x), self.max.y.max(o.max.y)),
        }
    }

    pub fn expand(&self, m: f64) -> Rect {
        Rect {
            min: self.min - V2::new(m, m),
            max: self.max + V2::new(m, m),
        }
    }

    pub fn translate(&self, d: V2) -> Rect {
        Rect {
            min: self.min + d,
            max: self.max + d,
        }
    }

    /// Larger of width and height.
    pub fn extent(&self) -> f64 {
        self.width().max(self.height())
    }

    /// Fix inverted corners (e.g. after dragging a resize handle past the opposite edge).
    pub fn normalized(&self) -> Rect {
        Rect {
            min: V2::new(self.min.x.min(self.max.x), self.min.y.min(self.max.y)),
            max: V2::new(self.min.x.max(self.max.x), self.min.y.max(self.max.y)),
        }
    }
}
