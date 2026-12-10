//! Drawing boards, recursively.
//!
//! A frame is drawn in two passes over the same board tree:
//! 1. [`prepare`] (mutable): loads the chunks that are on screen, for the
//!    current board and for every nested board big enough to show content.
//! 2. [`draw_board`] (read-only): paints them in z order, recursing into board
//!    widgets with their own transform and clip rect.
//!
//! Both passes use the same rules ([`nested_view`], [`is_lod`]) so they always
//! agree on what's visible. Recursion stops when a nested board gets too small on
//! screen, which keeps unlimited nesting cheap.

use board_core::{
    AssetId, Board, BoardId, Camera, PreviewRect, Project, ProjectId, Rect, Rgba, Storage, V2, Widget,
    WidgetId, WidgetKind,
};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Shape, Stroke, StrokeKind, pos2, vec2,
};

use crate::images::TextureCache;

/// A nested board's content is drawn only while its body is at least this big on screen.
pub const NESTED_MIN_PX: f32 = 48.0;
/// Hard stop for recursion, on top of the size rule.
pub const MAX_NEST_DEPTH: u32 = 16;
/// When a whole chunk is smaller than this on screen, draw its preview from the index
/// instead of loading and drawing its widgets.
pub const LOD_CHUNK_PX: f64 = 160.0;
/// Board widget header height in world units.
pub const BOARD_HEADER: f64 = 28.0;
/// Text is never rasterised larger than this (keeps the glyph atlas small).
const MAX_FONT_PX: f32 = 160.0;
const MIN_FONT_PX: f32 = 5.0;

pub const ACCENT: Color32 = Color32::from_rgb(90, 160, 255);
pub const BOARD_BG: Color32 = Color32::from_rgb(18, 20, 23);

/// Maps world coordinates of one board to screen pixels.
#[derive(Clone, Copy, Debug)]
pub struct Xform {
    pub world_origin: V2,
    pub screen_origin: Pos2,
    pub scale: f64,
}

impl Xform {
    pub fn for_camera(cam: &Camera, canvas: egui::Rect) -> Self {
        Self {
            world_origin: cam.center,
            screen_origin: canvas.center(),
            scale: cam.zoom,
        }
    }

    /// Fit `content` (world) into `screen`, centred.
    pub fn fit(content: Rect, screen: egui::Rect) -> Self {
        let sx = screen.width() as f64 / content.width().max(1.0);
        let sy = screen.height() as f64 / content.height().max(1.0);
        Self {
            world_origin: content.center(),
            screen_origin: screen.center(),
            scale: sx.min(sy),
        }
    }

    pub fn to_screen(self, p: V2) -> Pos2 {
        pos2(
            self.screen_origin.x + ((p.x - self.world_origin.x) * self.scale) as f32,
            self.screen_origin.y + ((p.y - self.world_origin.y) * self.scale) as f32,
        )
    }

    pub fn rect_to_screen(self, r: &Rect) -> egui::Rect {
        egui::Rect::from_min_max(self.to_screen(r.min), self.to_screen(r.max))
    }

    pub fn to_world(self, p: Pos2) -> V2 {
        V2::new(
            self.world_origin.x + (p.x - self.screen_origin.x) as f64 / self.scale,
            self.world_origin.y + (p.y - self.screen_origin.y) as f64 / self.scale,
        )
    }

    pub fn rect_to_world(self, r: egui::Rect) -> Rect {
        Rect::from_min_max(self.to_world(r.min), self.to_world(r.max))
    }
}

pub fn color(c: Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn is_lod(board: &Board, xf: &Xform) -> bool {
    board.chunk_size() * xf.scale < LOD_CHUNK_PX
}

/// Screen rect of a board widget's body (below the header).
pub fn board_body(screen: egui::Rect, scale: f64) -> egui::Rect {
    let header = (BOARD_HEADER * scale) as f32;
    egui::Rect::from_min_max(pos2(screen.min.x, screen.min.y + header), screen.max)
}

/// How a child board is shown inside a board widget: its content, fitted to the body.
/// `None` when the body is too small or the child is empty.
pub fn nested_view(child: &Board, body: egui::Rect) -> Option<Xform> {
    if body.width().min(body.height()) < NESTED_MIN_PX {
        return None;
    }
    let bounds = child.content_bounds()?;
    // Pad, and never zoom in past "a screenful" so one small note doesn't fill the whole preview.
    let min = V2::new(1200.0, 800.0);
    let size = V2::new(bounds.width().max(min.x), bounds.height().max(min.y)) * 1.08;
    Some(Xform::fit(
        Rect::from_center_size(bounds.center(), size),
        body.shrink(4.0),
    ))
}

/// Pass 1: load everything [`draw_board`] will need.
pub fn prepare(
    project: &mut Project,
    board_id: BoardId,
    xf: Xform,
    clip: egui::Rect,
    depth: u32,
    storage: &dyn Storage,
    frame: u64,
) {
    let Some(board) = project.board(board_id, storage) else {
        return;
    };
    board.last_used = frame;
    if is_lod(board, &xf) {
        return; // previews come from the board index, nothing to load
    }
    let view = xf.rect_to_world(clip);
    let coords = board.chunks_in(&view);
    board.load_chunks(&coords, storage, frame);
    if depth >= MAX_NEST_DEPTH {
        return;
    }
    let nested: Vec<(egui::Rect, BoardId)> = board
        .widgets_in(&coords, &view)
        .iter()
        .filter_map(|w| match w.kind {
            WidgetKind::Board { board } => Some((board_body(xf.rect_to_screen(&w.rect), xf.scale), board)),
            _ => None,
        })
        .filter(|(body, _)| body.width().min(body.height()) >= NESTED_MIN_PX)
        .collect();

    for (body, child) in nested {
        let inner_clip = body.intersect(clip);
        if !inner_clip.is_positive() {
            continue;
        }
        let Some(child_xf) = project.board(child, storage).and_then(|b| nested_view(b, body)) else {
            continue;
        };
        prepare(project, child, child_xf, inner_clip, depth + 1, storage, frame);
    }
}

#[derive(Default, Clone, Copy)]
pub struct DrawStats {
    pub widgets: usize,
    pub lod_chunks: usize,
    pub nested: usize,
}

pub struct DrawCtx<'a> {
    pub ctx: &'a egui::Context,
    pub painter: &'a Painter,
    pub textures: &'a mut TextureCache,
    pub storage: &'a dyn Storage,
    pub project: ProjectId,
    pub frame: u64,
    pub stats: DrawStats,
    /// Selection/editing only apply to the board being viewed (depth 0).
    pub selected: Option<WidgetId>,
    pub editing: Option<WidgetId>,
}

/// Pass 2: paint `board_id` with transform `xf`, clipped to `clip`.
pub fn draw_board(
    dc: &mut DrawCtx<'_>,
    project: &Project,
    board_id: BoardId,
    xf: Xform,
    clip: egui::Rect,
    depth: u32,
) {
    let Some(board) = project.loaded_board(board_id) else {
        return;
    };
    let painter = dc.painter.with_clip_rect(clip);
    let view = xf.rect_to_world(clip);
    let coords = board.chunks_in(&view);

    if is_lod(board, &xf) {
        for c in coords {
            let Some(info) = board.chunk_info(c) else { continue };
            dc.stats.lod_chunks += 1;
            for PreviewRect(r, col) in &info.preview {
                let sr = xf.rect_to_screen(r);
                if sr.width() >= 0.5 || sr.height() >= 0.5 {
                    painter.rect_filled(sr, 0.0, color(*col));
                }
            }
        }
        return;
    }

    for w in board.widgets_in(&coords, &view) {
        dc.stats.widgets += 1;
        let sr = xf.rect_to_screen(&w.rect);
        let top = depth == 0;
        draw_widget(dc, &painter, w, sr, xf.scale, top && dc.editing == Some(w.id));

        if let WidgetKind::Board { board: child } = w.kind {
            draw_board_widget(dc, project, &painter, child, sr, xf.scale, clip, depth);
        }
        if top && dc.selected == Some(w.id) {
            draw_selection(&painter, sr);
        }
    }
}

fn font_px(px: f64) -> Option<f32> {
    let px = (px as f32).round();
    (px >= MIN_FONT_PX).then_some(px.min(MAX_FONT_PX))
}

/// Grey bars standing in for text too small to read.
fn greek(painter: &Painter, r: egui::Rect, line_h: f32, color: Color32) {
    let line_h = line_h.max(1.0);
    let mut y = r.min.y + line_h * 0.4;
    let mut i = 0;
    while y + line_h * 0.5 < r.max.y && i < 4 {
        let w = r.width() * [0.9, 0.75, 0.85, 0.5][i];
        painter.rect_filled(
            egui::Rect::from_min_size(pos2(r.min.x, y), vec2(w, (line_h * 0.45).max(0.5))),
            0.0,
            color,
        );
        y += line_h * 1.4;
        i += 1;
    }
}

fn draw_widget(
    dc: &mut DrawCtx<'_>,
    painter: &Painter,
    w: &Widget,
    sr: egui::Rect,
    scale: f64,
    editing: bool,
) {
    let painter = painter.with_clip_rect(painter.clip_rect().intersect(sr.expand(6.0)));
    match &w.kind {
        WidgetKind::Note { text, color: c } => {
            let radius = CornerRadius::same((6.0 * scale).clamp(0.0, 10.0) as u8);
            if sr.width() > 24.0 {
                painter.rect_filled(
                    sr.translate(vec2(2.0, 4.0)),
                    radius,
                    Color32::from_black_alpha(90),
                );
            }
            painter.rect_filled(sr, radius, color(*c));
            if editing {
                return;
            }
            let pad = (16.0 * scale) as f32;
            let inner = sr.shrink(pad);
            let ink = Color32::from_rgb(30, 30, 30);
            let (title, body) = text.split_once('\n').unwrap_or((text.as_str(), ""));
            match (font_px(22.0 * scale), font_px(16.0 * scale)) {
                (Some(tpx), body_px) => {
                    let tp = painter.with_clip_rect(painter.clip_rect().intersect(inner));
                    let g = tp.layout(title.to_owned(), FontId::proportional(tpx), ink, inner.width());
                    let title_h = g.size().y;
                    tp.galley(inner.min, g, ink);
                    if let (Some(bpx), false) = (body_px, body.is_empty()) {
                        let g = tp.layout(body.to_owned(), FontId::proportional(bpx), ink, inner.width());
                        tp.galley(inner.min + vec2(0.0, title_h + bpx * 0.4), g, ink);
                    }
                }
                _ if sr.width() > 6.0 => greek(
                    &painter,
                    inner,
                    (18.0 * scale) as f32,
                    Color32::from_black_alpha(70),
                ),
                _ => {}
            }
        }
        WidgetKind::Text {
            text,
            font_size,
            color: c,
        } => {
            if editing {
                return;
            }
            let col = color(*c);
            match font_px(*font_size as f64 * scale) {
                Some(px) => {
                    let shown = if text.is_empty() { "Text" } else { text.as_str() };
                    let col = if text.is_empty() {
                        col.gamma_multiply(0.35)
                    } else {
                        col
                    };
                    let g = painter.layout(shown.to_owned(), FontId::proportional(px), col, sr.width());
                    painter
                        .with_clip_rect(painter.clip_rect().intersect(sr))
                        .galley(sr.min, g, col);
                }
                None => greek(
                    &painter,
                    sr,
                    (*font_size as f64 * scale) as f32,
                    col.gamma_multiply(0.5),
                ),
            }
        }
        WidgetKind::Image { asset, .. } => draw_image(dc, &painter, *asset, sr),
        WidgetKind::Board { .. } => {} // drawn by draw_board_widget, which needs the project
    }
}

fn draw_image(dc: &mut DrawCtx<'_>, painter: &Painter, asset: AssetId, sr: egui::Rect) {
    // Don't decode images that would be a few pixels big.
    let tex = if sr.width().max(sr.height()) >= 12.0 {
        dc.textures.get(dc.ctx, dc.storage, dc.project, asset, dc.frame)
    } else {
        None
    };
    match tex {
        Some(id) => {
            painter.image(
                id,
                sr,
                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            painter.rect_filled(sr, 2.0, Color32::from_rgb(40, 44, 52));
        }
    }
}

#[expect(clippy::too_many_arguments)]
fn draw_board_widget(
    dc: &mut DrawCtx<'_>,
    project: &Project,
    painter: &Painter,
    child: BoardId,
    sr: egui::Rect,
    scale: f64,
    clip: egui::Rect,
    depth: u32,
) {
    let radius = CornerRadius::same((8.0 * scale).clamp(0.0, 10.0) as u8);
    painter.rect_filled(sr, radius, BOARD_BG);
    let header_h = (BOARD_HEADER * scale) as f32;
    let name = project.board_name(child);

    if header_h >= 3.0 {
        let header = egui::Rect::from_min_size(sr.min, vec2(sr.width(), header_h));
        painter.rect_filled(
            header,
            CornerRadius {
                nw: radius.nw,
                ne: radius.ne,
                sw: 0,
                se: 0,
            },
            Color32::from_rgb(34, 37, 44),
        );
        if let Some(px) = font_px(14.0 * scale) {
            let hp = painter.with_clip_rect(painter.clip_rect().intersect(header));
            // Small "board" glyph drawn as shapes (no icon font needed).
            let icon = egui::Rect::from_center_size(
                header.left_center() + vec2(px * 0.9, 0.0),
                vec2(px * 0.7, px * 0.7),
            );
            hp.rect_stroke(
                icon,
                1.0,
                Stroke::new(1.0, Color32::from_gray(150)),
                StrokeKind::Inside,
            );
            hp.rect_filled(icon.shrink(px * 0.18), 0.0, Color32::from_gray(150));
            hp.text(
                header.left_center() + vec2(px * 1.7, 0.0),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(px),
                Color32::from_gray(200),
            );
        }
    }
    painter.rect_stroke(
        sr,
        radius,
        Stroke::new(1.0, Color32::from_rgb(60, 64, 74)),
        StrokeKind::Inside,
    );

    let body = board_body(sr, scale);
    let inner_clip = body.intersect(clip);
    let child_board = project.loaded_board(child);
    match child_board.and_then(|b| nested_view(b, body)) {
        Some(child_xf) if depth < MAX_NEST_DEPTH && inner_clip.is_positive() => {
            dc.stats.nested += 1;
            let (sel, ed) = (dc.selected.take(), dc.editing.take());
            draw_board(dc, project, child, child_xf, inner_clip, depth + 1);
            (dc.selected, dc.editing) = (sel, ed);
        }
        _ => {
            // Empty, unloaded, or too small: a label is enough.
            let empty = child_board.is_some_and(|b| b.widget_count() == 0);
            if let Some(px) = font_px(13.0 * scale) {
                let msg = if empty {
                    "Empty board · double-click to open"
                } else {
                    ""
                };
                painter.with_clip_rect(painter.clip_rect().intersect(body)).text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    msg,
                    FontId::proportional(px),
                    Color32::from_gray(110),
                );
            }
        }
    }
}

/// Which part of the selection frame the pointer grabbed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl Handle {
    pub const ALL: [Handle; 8] = [
        Handle::NW,
        Handle::N,
        Handle::NE,
        Handle::E,
        Handle::SE,
        Handle::S,
        Handle::SW,
        Handle::W,
    ];

    pub fn pos(self, r: egui::Rect) -> Pos2 {
        let (x, y) = match self {
            Handle::NW => (r.min.x, r.min.y),
            Handle::N => (r.center().x, r.min.y),
            Handle::NE => (r.max.x, r.min.y),
            Handle::E => (r.max.x, r.center().y),
            Handle::SE => (r.max.x, r.max.y),
            Handle::S => (r.center().x, r.max.y),
            Handle::SW => (r.min.x, r.max.y),
            Handle::W => (r.min.x, r.center().y),
        };
        pos2(x, y)
    }

    pub fn is_corner(self) -> bool {
        matches!(self, Handle::NE | Handle::NW | Handle::SE | Handle::SW)
    }

    pub fn cursor(self) -> egui::CursorIcon {
        use egui::CursorIcon as C;
        match self {
            Handle::N | Handle::S => C::ResizeVertical,
            Handle::E | Handle::W => C::ResizeHorizontal,
            Handle::NW | Handle::SE => C::ResizeNwSe,
            Handle::NE | Handle::SW => C::ResizeNeSw,
        }
    }

    pub fn hit(r: egui::Rect, p: Pos2) -> Option<Handle> {
        // Small widgets only get corner handles, so edges don't swallow every grab.
        let small = r.width().min(r.height()) < 40.0;
        Handle::ALL
            .into_iter()
            .filter(|h| !small || h.is_corner())
            .find(|h| h.pos(r).distance(p) <= 8.0)
    }
}

fn draw_selection(painter: &Painter, sr: egui::Rect) {
    painter.rect_stroke(sr, 2.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
    let small = sr.width().min(sr.height()) < 40.0;
    for h in Handle::ALL.into_iter().filter(|h| !small || h.is_corner()) {
        let r = egui::Rect::from_center_size(h.pos(sr), vec2(8.0, 8.0));
        painter.rect_filled(r, 1.5, Color32::WHITE);
        painter.rect_stroke(r, 1.5, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    }
}

/// The blackboard itself: dark fill plus a grid that stays readable at any zoom.
pub fn draw_background(painter: &Painter, rect: egui::Rect, xf: &Xform) {
    painter.rect_filled(rect, 0.0, Color32::from_rgb(14, 15, 17));

    // Pick a power-of-5 grid step that is 24..120 px on screen.
    let mut step = 40.0_f64;
    while step * xf.scale < 24.0 {
        step *= 5.0;
    }
    while step * xf.scale > 120.0 {
        step /= 5.0;
    }
    let px = (step * xf.scale) as f32;
    let fade = ((px - 24.0) / 40.0).clamp(0.0, 1.0);
    let minor = Color32::from_white_alpha((9.0 * fade) as u8 + 4);
    let major = Color32::from_white_alpha(20);

    let world = xf.rect_to_world(rect);
    let mut shapes = Vec::new();
    let mut i = (world.min.x / step).floor() as i64;
    while (i as f64) * step <= world.max.x {
        let x = xf.to_screen(V2::new(i as f64 * step, 0.0)).x;
        let c = if i % 5 == 0 { major } else { minor };
        shapes.push(Shape::line_segment(
            [pos2(x, rect.min.y), pos2(x, rect.max.y)],
            Stroke::new(1.0, c),
        ));
        i += 1;
    }
    let mut j = (world.min.y / step).floor() as i64;
    while (j as f64) * step <= world.max.y {
        let y = xf.to_screen(V2::new(0.0, j as f64 * step)).y;
        let c = if j % 5 == 0 { major } else { minor };
        shapes.push(Shape::line_segment(
            [pos2(rect.min.x, y), pos2(rect.max.x, y)],
            Stroke::new(1.0, c),
        ));
        j += 1;
    }
    painter.extend(shapes);
}
