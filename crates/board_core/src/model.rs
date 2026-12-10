//! What can sit on a board. Every widget is one node of a JSON Canvas (`.canvas`) file,
//! so boards open unchanged in Obsidian and diff cleanly in git.

use serde_json::{Map, Value};

use crate::geom::Rect;
use crate::ids::WidgetId;

/// Smallest width/height a widget can be resized to, in world units.
pub const MIN_WIDGET_SIZE: f64 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self([self.0[0], self.0[1], self.0[2], a])
    }

    /// `#rrggbb` (as written in `.canvas` files).
    pub fn from_hex(s: &str) -> Option<Self> {
        let h = s.strip_prefix('#')?;
        if h.len() != 6 {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        Some(Self::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }
}

pub mod palette {
    use super::Rgba;
    /// Plain text on the blackboard.
    pub const CHALK: Rgba = Rgba::rgb(236, 236, 230);
    pub const CARD: Rgba = Rgba::rgb(38, 40, 46);
    pub const CARD_BORDER: Rgba = Rgba::rgb(70, 74, 84);
    pub const IMAGE_PREVIEW: Rgba = Rgba::rgb(110, 120, 140);
    pub const BOARD_PREVIEW: Rgba = Rgba::rgb(70, 76, 92);
    /// The six preset colours of JSON Canvas ("1".."6"), as Obsidian shows them.
    pub const PRESETS: [Rgba; 6] = [
        Rgba::rgb(251, 70, 76),   // 1 red
        Rgba::rgb(233, 151, 63),  // 2 orange
        Rgba::rgb(224, 222, 113), // 3 yellow
        Rgba::rgb(68, 207, 110),  // 4 green
        Rgba::rgb(83, 223, 221),  // 5 cyan
        Rgba::rgb(168, 130, 255), // 6 purple
    ];
}

/// Resolve a `.canvas` colour (`"1"`..`"6"` or `"#rrggbb"`).
pub fn canvas_color(c: &str) -> Option<Rgba> {
    match c.parse::<usize>() {
        Ok(n @ 1..=6) => Some(palette::PRESETS[n - 1]),
        _ => Rgba::from_hex(c),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum WidgetKind {
    /// A text card (JSON Canvas `text` node); the text is markdown.
    Card { text: String },
    /// Free-standing text written straight onto the board. Stored as a `text` node
    /// with `"wsStyle": "label"` (Obsidian shows it as a normal card).
    Label { text: String, font_size: f32 },
    /// An image file in the vault (a `file` node pointing at an image).
    Image { path: String },
    /// Any other file in the vault, usually a markdown note (a `file` node).
    File { path: String, subpath: Option<String> },
    /// Another board, shown live inside this one (a `file` node pointing at a `.canvas`).
    Board { path: String },
    /// A web link (a `link` node).
    Link { url: String },
    /// A labelled frame; moving it moves what's inside (a `group` node).
    Group { label: String },
    /// A node type this app doesn't know; kept as-is.
    Other { kind: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub id: WidgetId,
    pub rect: Rect,
    /// Paint order inside its board; higher is on top. Saved as the node order.
    pub z: u64,
    pub kind: WidgetKind,
    /// `"1"`..`"6"` or `"#rrggbb"`, as in the file.
    pub color: Option<String>,
    /// The node's id in the `.canvas` file (edges refer to it).
    pub node_id: String,
    /// The node exactly as read, so fields this app doesn't know survive a save
    /// and keys keep their order (clean git diffs). Empty for new widgets.
    pub raw: Map<String, Value>,
}

impl Widget {
    pub fn new(id: WidgetId, node_id: String, rect: Rect, kind: WidgetKind) -> Self {
        Self {
            id,
            rect,
            z: 0,
            kind,
            color: None,
            node_id,
            raw: Map::new(),
        }
    }

    pub fn color_rgba(&self) -> Option<Rgba> {
        self.color.as_deref().and_then(canvas_color)
    }

    /// Colour used when the widget is drawn as a flat block in zoomed-out previews.
    pub fn preview_color(&self) -> Rgba {
        let c = self.color_rgba();
        match &self.kind {
            WidgetKind::Card { .. } | WidgetKind::File { .. } | WidgetKind::Link { .. } => {
                c.unwrap_or(palette::CARD_BORDER)
            }
            WidgetKind::Label { .. } => palette::CHALK.with_alpha(110),
            WidgetKind::Image { .. } => palette::IMAGE_PREVIEW,
            WidgetKind::Board { .. } => palette::BOARD_PREVIEW,
            WidgetKind::Group { .. } => c.unwrap_or(palette::CARD_BORDER).with_alpha(40),
            WidgetKind::Other { .. } => palette::CARD_BORDER,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            WidgetKind::Card { .. } => "Card",
            WidgetKind::Label { .. } => "Text",
            WidgetKind::Image { .. } => "Image",
            WidgetKind::File { .. } => "Note",
            WidgetKind::Board { .. } => "Board",
            WidgetKind::Link { .. } => "Link",
            WidgetKind::Group { .. } => "Group",
            WidgetKind::Other { .. } => "Node",
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self.kind, WidgetKind::Group { .. })
    }

    /// The vault file this widget shows, if any.
    pub fn file_path(&self) -> Option<&str> {
        match &self.kind {
            WidgetKind::Image { path } | WidgetKind::File { path, .. } | WidgetKind::Board { path } => {
                Some(path)
            }
            _ => None,
        }
    }
}

/// Which side of a node an edge attaches to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Right,
    Bottom,
    Left,
}

impl Side {
    pub const ALL: [Side; 4] = [Side::Top, Side::Right, Side::Bottom, Side::Left];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "top" => Side::Top,
            "right" => Side::Right,
            "bottom" => Side::Bottom,
            "left" => Side::Left,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Side::Top => "top",
            Side::Right => "right",
            Side::Bottom => "bottom",
            Side::Left => "left",
        }
    }

    /// Midpoint of this side of `r`.
    pub fn anchor(self, r: &Rect) -> crate::V2 {
        let c = r.center();
        match self {
            Side::Top => crate::V2::new(c.x, r.min.y),
            Side::Bottom => crate::V2::new(c.x, r.max.y),
            Side::Left => crate::V2::new(r.min.x, c.y),
            Side::Right => crate::V2::new(r.max.x, c.y),
        }
    }

    /// Outward direction.
    pub fn normal(self) -> crate::V2 {
        match self {
            Side::Top => crate::V2::new(0.0, -1.0),
            Side::Bottom => crate::V2::new(0.0, 1.0),
            Side::Left => crate::V2::new(-1.0, 0.0),
            Side::Right => crate::V2::new(1.0, 0.0),
        }
    }

    /// The side of `r` facing `p`.
    pub fn facing(r: &Rect, p: crate::V2) -> Side {
        let c = r.center();
        let (dx, dy) = ((p.x - c.x) / r.width().max(1.0), (p.y - c.y) / r.height().max(1.0));
        if dx.abs() > dy.abs() {
            if dx > 0.0 { Side::Right } else { Side::Left }
        } else if dy > 0.0 {
            Side::Bottom
        } else {
            Side::Top
        }
    }
}

/// A connection between two widgets (a JSON Canvas edge).
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub id: String,
    pub from: WidgetId,
    pub to: WidgetId,
    pub from_side: Option<Side>,
    pub to_side: Option<Side>,
    pub from_arrow: bool,
    pub to_arrow: bool,
    pub label: Option<String>,
    pub color: Option<String>,
    pub raw: Map<String, Value>,
}

impl Edge {
    pub fn color_rgba(&self) -> Option<Rgba> {
        self.color.as_deref().and_then(canvas_color)
    }
}
