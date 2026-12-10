use serde::{Deserialize, Serialize};

use crate::geom::Rect;
use crate::ids::{AssetId, BoardId, WidgetId};

/// Smallest width/height a widget can be resized to, in world units.
pub const MIN_WIDGET_SIZE: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }
}

pub mod palette {
    use super::Rgba;
    pub const CHALK: Rgba = Rgba::rgb(236, 236, 230);
    pub const NOTE_YELLOW: Rgba = Rgba::rgb(245, 215, 110);
    pub const NOTE_PINK: Rgba = Rgba::rgb(240, 160, 180);
    pub const NOTE_BLUE: Rgba = Rgba::rgb(140, 190, 240);
    pub const NOTE_GREEN: Rgba = Rgba::rgb(160, 220, 150);
    pub const NOTE_PURPLE: Rgba = Rgba::rgb(190, 160, 235);
    pub const NOTE_ORANGE: Rgba = Rgba::rgb(245, 170, 110);
    pub const NOTE_COLORS: [Rgba; 6] = [
        NOTE_YELLOW,
        NOTE_PINK,
        NOTE_BLUE,
        NOTE_GREEN,
        NOTE_PURPLE,
        NOTE_ORANGE,
    ];
    pub const IMAGE_PREVIEW: Rgba = Rgba::rgb(110, 120, 140);
    pub const BOARD_PREVIEW: Rgba = Rgba::rgb(70, 76, 92);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WidgetKind {
    /// Free-standing text written straight onto the board.
    Text {
        text: String,
        font_size: f32,
        color: Rgba,
    },
    /// A sticky note: coloured card, first line rendered as the title.
    Note { text: String, color: Rgba },
    /// An image; pixels live in project assets, `px_w`/`px_h` keep the aspect ratio.
    Image { asset: AssetId, px_w: u32, px_h: u32 },
    /// A window onto a child board. The child is a full board of its own.
    Board { board: BoardId },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Widget {
    pub id: WidgetId,
    pub rect: Rect,
    /// Paint order inside its board; higher is on top.
    pub z: u64,
    pub kind: WidgetKind,
}

impl Widget {
    pub fn new(id: WidgetId, rect: Rect, kind: WidgetKind) -> Self {
        Self { id, rect, z: 0, kind }
    }

    /// Colour used when the widget is drawn as a flat block in zoomed-out previews.
    pub fn preview_color(&self) -> Rgba {
        match &self.kind {
            WidgetKind::Text { color, .. } => Rgba([color.0[0], color.0[1], color.0[2], 110]),
            WidgetKind::Note { color, .. } => *color,
            WidgetKind::Image { .. } => palette::IMAGE_PREVIEW,
            WidgetKind::Board { .. } => palette::BOARD_PREVIEW,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            WidgetKind::Text { .. } => "Text",
            WidgetKind::Note { .. } => "Note",
            WidgetKind::Image { .. } => "Image",
            WidgetKind::Board { .. } => "Board",
        }
    }

    /// Images keep their aspect ratio when resized from a corner.
    pub fn aspect_ratio(&self) -> Option<f64> {
        match self.kind {
            WidgetKind::Image { px_w, px_h, .. } if px_w > 0 && px_h > 0 => Some(px_w as f64 / px_h as f64),
            _ => None,
        }
    }
}
