//! Drawing boards, recursively.
//!
//! A frame is drawn in two passes over the same board tree:
//! 1. [`prepare`] (mutable): loads the board files that are on screen (the current
//!    board and every nested board big enough to show content) and the notes shown
//!    on note cards.
//! 2. [`draw_board`] (read-only): paints widgets in order, recursing into board
//!    widgets with their own transform and clip rect, then the edges.
//!
//! Both passes use the same rules ([`nested_view`], [`is_lod`]) so they always
//! agree on what's visible. Recursion stops when a nested board gets too small on
//! screen, which keeps unlimited nesting cheap.

use board_core::{
    Board, BoardId, Camera, Edge, IdGen, PreviewRect, Rect, Rgba, Side, Storage, V2, Vault, Widget, WidgetId,
    WidgetKind, palette,
};
use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Shape, Stroke, StrokeKind, epaint::CubicBezierShape,
    pos2, vec2,
};

use crate::images::TextureCache;
use crate::markdown::{RunCache, card_job};
use crate::notes::NoteCache;
use crate::text_cache::{TextCache, key};

/// A nested board's content is drawn only while its body is at least this big on screen.
pub const NESTED_MIN_PX: f32 = 48.0;
/// Hard stop for recursion, on top of the size rule (also ends board-in-itself loops).
pub const MAX_NEST_DEPTH: u32 = 16;
/// When a whole chunk is smaller than this on screen, draw it from its summary
/// (a few coloured blocks) instead of widget by widget.
pub const LOD_CHUNK_PX: f64 = 160.0;
/// Board widget header height in world units.
pub const BOARD_HEADER: f64 = 28.0;
const MIN_FONT_PX: f32 = 5.0;
/// Card text size in world units.
pub const CARD_TEXT: f64 = 16.0;
pub const CARD_PAD: f64 = 14.0;

pub const ACCENT: Color32 = Color32::from_rgb(90, 160, 255);
pub const BOARD_BG: Color32 = Color32::from_rgb(18, 20, 23);
pub const CANVAS_BG: Color32 = Color32::from_rgb(14, 15, 17);
const INK: Color32 = Color32::from_rgb(218, 218, 222);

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

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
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
    // Pad, and never zoom in past "a screenful" so one small card doesn't fill the whole preview.
    let min = V2::new(1200.0, 800.0);
    let size = V2::new(bounds.width().max(min.x), bounds.height().max(min.y)) * 1.08;
    Some(Xform::fit(Rect::from_center_size(bounds.center(), size), body.shrink(4.0)))
}

/// Pass 1: load everything [`draw_board`] will need.
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    vault: &mut Vault,
    board_id: BoardId,
    xf: Xform,
    clip: egui::Rect,
    depth: u32,
    storage: &dyn Storage,
    ids: &mut IdGen,
    notes: &mut NoteCache,
    frame: u64,
) {
    let Some(board) = vault.board(board_id, storage, ids) else {
        return;
    };
    board.last_used = frame;
    board.refresh_summaries();
    if is_lod(board, &xf) {
        return; // drawn from chunk summaries, nothing else needed
    }
    let view = xf.rect_to_world(clip);
    let coords = board.chunks_in(&view);
    let mut nested = Vec::new();
    for w in board.widgets_in(&coords, &view) {
        let sr = xf.rect_to_screen(&w.rect);
        match &w.kind {
            WidgetKind::Board { path } => {
                let body = board_body(sr, xf.scale);
                if body.width().min(body.height()) >= NESTED_MIN_PX {
                    nested.push((body, path.clone()));
                }
            }
            WidgetKind::File { path, .. } if path.ends_with(".md") && sr.width() > 30.0 => notes.ensure(path, storage),
            _ => {}
        }
    }
    if depth >= MAX_NEST_DEPTH {
        return;
    }
    for (body, path) in nested {
        let inner_clip = body.intersect(clip);
        if !inner_clip.is_positive() {
            continue;
        }
        let child = vault.board_id(&path);
        let Some(child_xf) = vault.board(child, storage, ids).and_then(|b| {
            b.refresh_summaries();
            nested_view(b, body)
        }) else {
            continue;
        };
        prepare(vault, child, child_xf, inner_clip, depth + 1, storage, ids, notes, frame);
    }
}

#[derive(Default, Clone, Copy)]
pub struct DrawStats {
    pub widgets: usize,
    pub lod_chunks: usize,
    pub nested: usize,
    pub edges: usize,
}

pub struct DrawCtx<'a> {
    pub ctx: &'a egui::Context,
    pub painter: &'a Painter,
    pub textures: &'a mut TextureCache,
    pub videos: &'a mut crate::videos::Videos,
    pub storage: &'a dyn Storage,
    pub notes: &'a NoteCache,
    /// Text shown in place of some notes: live Claude task cards.
    pub overlays: Option<&'a std::collections::HashMap<String, crate::notes::NoteText>>,
    pub runs: &'a mut RunCache,
    pub text: &'a mut TextCache,
    pub frame: u64,
    pub stats: DrawStats,
    /// Selection/editing only apply to the board being viewed (depth 0).
    pub selected: Option<WidgetId>,
    pub selected_edge: Option<String>,
    pub editing: Option<WidgetId>,
}

/// Pass 2: paint `board_id` with transform `xf`, clipped to `clip`.
pub fn draw_board(dc: &mut DrawCtx<'_>, vault: &Vault, board_id: BoardId, xf: Xform, clip: egui::Rect, depth: u32) {
    let Some(board) = vault.loaded_board(board_id) else {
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

    let top = depth == 0;
    for w in board.widgets_in(&coords, &view) {
        dc.stats.widgets += 1;
        let sr = xf.rect_to_screen(&w.rect);
        draw_widget(dc, &painter, w, sr, xf.scale, top && dc.editing == Some(w.id));
        if let WidgetKind::Board { path } = &w.kind {
            draw_board_widget(dc, vault, &painter, path, sr, xf.scale, clip, depth);
        }
    }
    for e in board.edges() {
        draw_edge(dc, &painter, board, e, xf, &view, top);
    }
    if top && let Some(w) = dc.selected.and_then(|id| board.widget(id)) {
        draw_selection(&painter, xf.rect_to_screen(&w.rect));
    }
}

/// The exact on-screen text size, or `None` when it's too small to read (draw bars instead).
/// Not rounded: the text cache draws any size without laying text out again.
fn font_px(px: f64) -> Option<f32> {
    let px = px as f32;
    (px >= MIN_FONT_PX).then_some(px)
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

fn radius(scale: f64) -> CornerRadius {
    CornerRadius::same((6.0 * scale).clamp(0.0, 10.0) as u8)
}

/// A card's frame: dark fill, tinted and outlined in the node colour if it has one.
fn card_frame(painter: &Painter, w: &Widget, sr: egui::Rect, scale: f64) {
    let accent = w.color_rgba().map(color);
    let fill = accent.map_or(color(palette::CARD), |c| mix(color(palette::CARD), c, 0.16));
    let border = accent.unwrap_or(color(palette::CARD_BORDER));
    let r = radius(scale);
    painter.rect_filled(sr, r, fill);
    painter.rect_stroke(
        sr,
        r,
        Stroke::new(if accent.is_some() { 2.0 } else { 1.0 }, border),
        StrokeKind::Inside,
    );
}

/// Markdown painted inside a card. `content` identifies the text (see [`key`]), so the
/// text itself is only read when it has to be laid out.
fn card_text(dc: &mut DrawCtx<'_>, painter: &Painter, content: u64, text: &str, w: &Widget, sr: egui::Rect, scale: f64) {
    let inner = sr.shrink((CARD_PAD * scale) as f32);
    if !inner.is_positive() || text.is_empty() {
        return;
    }
    let Some(px) = font_px(CARD_TEXT * scale) else {
        if sr.width() > 6.0 {
            greek(painter, inner, (CARD_TEXT * 1.2 * scale) as f32, Color32::from_white_alpha(40));
        }
        return;
    };
    // Wrap width in board units, so line breaks don't depend on the zoom.
    let width_units = (w.rect.width() - 2.0 * CARD_PAD).max(1.0) as f32;
    let runs = &mut *dc.runs;
    let laid_out = dc.text.get(painter, key((content, width_units.round() as i64)), px, |level_px| {
        let r = runs.get(content, text);
        card_job(&r, level_px, INK, width_units * level_px / CARD_TEXT as f32)
    });
    match laid_out {
        Some(t) => t.paint(painter, inner.min, inner, INK),
        None => greek(painter, inner, px * 1.2, Color32::from_white_alpha(40)),
    }
}

/// A small caption above a node (Obsidian shows file names and group labels this way).
fn caption(text_cache: &mut TextCache, painter: &Painter, sr: egui::Rect, text: &str, scale: f64, col: Color32) {
    if sr.width() < 30.0 {
        return;
    }
    if let Some(px) = font_px((14.0 * scale).clamp(11.0, 28.0))
        && let Some(t) = text_cache.line(painter, text, px, col)
    {
        let h = t.size().y;
        let clip = egui::Rect::from_min_max(pos2(sr.min.x, sr.min.y - h - 6.0), pos2(sr.min.x + sr.width().max(60.0), sr.min.y));
        t.paint(painter, pos2(sr.min.x, sr.min.y - h - 4.0), clip, col);
    }
}

fn draw_widget(dc: &mut DrawCtx<'_>, painter: &Painter, w: &Widget, sr: egui::Rect, scale: f64, editing: bool) {
    let painter = painter.with_clip_rect(painter.clip_rect().intersect(sr.expand(40.0)));
    if !editing && let Some(v) = crate::videos::Video::of_widget(&w.kind) {
        return draw_video(dc, &painter, w, &v, sr, scale);
    }
    match &w.kind {
        WidgetKind::Card { text } => {
            card_frame(&painter, w, sr, scale);
            if !editing {
                card_text(dc, &painter, key(("card", text)), text, w, sr, scale);
            }
        }
        WidgetKind::Label { text, font_size } => {
            if editing {
                return;
            }
            let col = w.color_rgba().map_or(color(palette::CHALK), color);
            let (shown, col) = if text.is_empty() { ("Text", col.gamma_multiply(0.35)) } else { (text.as_str(), col) };
            let laid_out = font_px(*font_size as f64 * scale).and_then(|px| {
                dc.text.wrapped(&painter, shown, *font_size, w.rect.width() as f32, px, col)
            });
            match laid_out {
                Some(t) => t.paint(&painter, sr.min, sr, col),
                None => greek(&painter, sr, (*font_size as f64 * scale) as f32, col.gamma_multiply(0.5)),
            }
        }
        WidgetKind::Image { path } => draw_image(dc, &painter, path, sr),
        WidgetKind::File { path, subpath } => {
            card_frame(&painter, w, sr, scale);
            let name = board_core::storage::stem(path);
            let title = match subpath {
                Some(s) => format!("{name} {s}"),
                None => name.to_owned(),
            };
            caption(dc.text, &painter, sr, &title, scale, Color32::from_gray(150));
            let notes = dc.notes; // a shared reference, so the note text isn't borrowed from `dc`
            let overlay = dc.overlays.and_then(|o| o.get(path));
            match overlay.or_else(|| notes.get(path)) {
                Some(note) => card_text(dc, &painter, note.key, &note.text, w, sr, scale),
                None if path.ends_with(".md") && notes.is_missing(path) => {
                    let msg = format!("Missing note: {path}");
                    centered(dc.text, &painter, sr, &msg, scale, Color32::from_rgb(240, 140, 120))
                }
                None if !path.ends_with(".md") => {
                    let name = board_core::storage::file_name(path);
                    centered(dc.text, &painter, sr, name, scale, Color32::from_gray(170))
                }
                None => {}
            }
        }
        WidgetKind::Link { url } => {
            card_frame(&painter, w, sr, scale);
            caption(dc.text, &painter, sr, "Link", scale, Color32::from_gray(150));
            centered(dc.text, &painter, sr, url, scale, crate::render::ACCENT);
        }
        WidgetKind::Group { label } => {
            let accent = w.color_rgba().map(color).unwrap_or(Color32::from_gray(120));
            let r = CornerRadius::same((10.0 * scale).clamp(0.0, 14.0) as u8);
            painter.rect_filled(sr, r, accent.gamma_multiply(0.07));
            painter.rect_stroke(sr, r, Stroke::new(1.5, accent.gamma_multiply(0.6)), StrokeKind::Inside);
            if !label.is_empty() && !editing {
                caption(dc.text, &painter, sr, label, scale * 1.3, accent);
            }
        }
        WidgetKind::Board { .. } => {} // drawn by draw_board_widget, which needs the vault
        WidgetKind::Other { kind } => {
            card_frame(&painter, w, sr, scale);
            let msg = format!("{kind} node");
            centered(dc.text, &painter, sr, &msg, scale, Color32::from_gray(140));
        }
    }
}

fn centered(text_cache: &mut TextCache, painter: &Painter, sr: egui::Rect, text: &str, scale: f64, col: Color32) {
    let width_units = (sr.width() as f64 / scale - 2.0 * CARD_PAD).max(1.0) as f32;
    if let Some(px) = font_px(15.0 * scale)
        && let Some(t) = text_cache.wrapped(painter, text, 15.0, width_units, px, col)
    {
        let inner = sr.shrink((CARD_PAD * scale) as f32);
        t.paint(painter, inner.center() - t.size() * 0.5, sr, col);
    }
}

fn draw_image(dc: &mut DrawCtx<'_>, painter: &Painter, path: &str, sr: egui::Rect) {
    // Don't decode images that would be a few pixels big.
    let tex = if sr.width().max(sr.height()) >= 12.0 {
        dc.textures.get(dc.ctx, dc.storage, path, dc.frame)
    } else {
        None
    };
    match tex {
        Some(t) => {
            // Fit inside the node, keeping the image's aspect (like Obsidian).
            let a = t.aspect();
            let (w, h) = if sr.width() / sr.height().max(1.0) > a {
                (sr.height() * a, sr.height())
            } else {
                (sr.width(), sr.width() / a)
            };
            let r = egui::Rect::from_center_size(sr.center(), vec2(w, h));
            painter.image(t.id, r, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        None => {
            painter.rect_filled(sr, 2.0, Color32::from_rgb(40, 44, 52));
        }
    }
}

/// A link to a video: its picture, title and a button to play it (pressed in
/// `WorkspaceApp::board_videos`), or while it plays a bar with room for it below.
fn draw_video(dc: &mut DrawCtx<'_>, painter: &Painter, w: &Widget, v: &crate::videos::Video, sr: egui::Rect, scale: f64) {
    use crate::videos;
    card_frame(painter, w, sr, scale);
    let title = dc.videos.about(dc.ctx, &v.id).title.clone();
    let title = if title.is_empty() { "YouTube video" } else { &title };
    let tex = if sr.width() >= 24.0 { dc.videos.picture(dc.ctx, dc.textures, &v.id, dc.frame) } else { None };
    let ink = Color32::from_gray(232);
    if dc.videos.is_playing(videos::key(("widget", w.id.0))) {
        let (bar, body) = video_parts(sr);
        videos::paint_picture(painter, body, tex, CornerRadius::ZERO);
        if let Some(t) = dc.text.line(painter, title, 14.0, ink) {
            let room = egui::Rect::from_min_max(bar.min, pos2(bar.max.x - 2.0 * bar.height(), bar.max.y));
            t.paint(painter, pos2(bar.min.x + 10.0, bar.center().y - t.size().y * 0.5), room, ink);
        }
        return;
    }
    let l = videos::layout(sr.shrink(1.0));
    let r = radius(scale);
    let round = if l.flat { CornerRadius { ne: 0, se: 0, ..r } } else { r };
    videos::paint_picture(painter, l.picture, tex, round);
    let pad = (10.0 * scale) as f32;
    if let Some(px) = font_px(CARD_TEXT * scale) {
        if l.flat {
            let room = egui::Rect::from_min_max(pos2(l.picture.max.x + pad, sr.min.y + 1.0), sr.max - vec2(pad, 1.0));
            let wide = (f64::from(room.width()) / scale) as f32;
            if wide > 30.0 && let Some(t) = dc.text.wrapped(painter, title, CARD_TEXT as f32, wide, px, ink) {
                let y = (sr.center().y - t.size().y * 0.5).max(room.min.y + pad * 0.5);
                t.paint(painter, pos2(room.min.x, y), room, ink);
            }
        } else if let Some(t) = dc.text.line(painter, title, px, ink) {
            let strip = egui::Rect::from_min_size(l.picture.min, vec2(l.picture.width(), t.size().y + pad));
            painter.rect_filled(strip, CornerRadius { sw: 0, se: 0, ..r }, Color32::from_black_alpha(185));
            let room = strip.shrink2(vec2(pad, 0.0));
            t.paint(painter, pos2(room.min.x, strip.center().y - t.size().y * 0.5), room, ink);
        }
    }
    if sr.width() >= 40.0 {
        videos::paint_button(painter, l.button(), false);
    }
}

/// A playing video's widget: the bar on top, to move it by, and where the video goes. (A
/// bit of the edge is left to resize it by.)
pub fn video_parts(sr: egui::Rect) -> (egui::Rect, egui::Rect) {
    let y = (sr.min.y + crate::videos::BAR).min(sr.max.y);
    let bar = egui::Rect::from_min_max(sr.min, pos2(sr.max.x, y));
    (bar, egui::Rect::from_min_max(pos2(sr.min.x + 6.0, y), (sr.max - vec2(6.0, 6.0)).max(pos2(sr.min.x + 6.0, y))))
}

#[allow(clippy::too_many_arguments)]
fn draw_board_widget(
    dc: &mut DrawCtx<'_>,
    vault: &Vault,
    painter: &Painter,
    path: &str,
    sr: egui::Rect,
    scale: f64,
    clip: egui::Rect,
    depth: u32,
) {
    let r = CornerRadius::same((8.0 * scale).clamp(0.0, 10.0) as u8);
    painter.rect_filled(sr, r, BOARD_BG);
    let header_h = (BOARD_HEADER * scale) as f32;
    let name = board_core::storage::stem(path);

    if header_h >= 3.0 {
        let header = egui::Rect::from_min_size(sr.min, vec2(sr.width(), header_h));
        painter.rect_filled(header, CornerRadius { nw: r.nw, ne: r.ne, sw: 0, se: 0 }, Color32::from_rgb(34, 37, 44));
        if let Some(px) = font_px(14.0 * scale) {
            let hp = painter.with_clip_rect(painter.clip_rect().intersect(header));
            // Small "board" glyph drawn as shapes (no icon font needed).
            let icon = egui::Rect::from_center_size(header.left_center() + vec2(px * 0.9, 0.0), vec2(px * 0.7, px * 0.7));
            hp.rect_stroke(icon, 1.0, Stroke::new(1.0, Color32::from_gray(150)), StrokeKind::Inside);
            hp.rect_filled(icon.shrink(px * 0.18), 0.0, Color32::from_gray(150));
            if let Some(t) = dc.text.line(&hp, name, px, Color32::from_gray(200)) {
                let at = header.left_center() + vec2(px * 1.7, -t.size().y * 0.5);
                t.paint(&hp, at, header, Color32::from_gray(200));
            }
        }
    }
    painter.rect_stroke(sr, r, Stroke::new(1.0, Color32::from_rgb(60, 64, 74)), StrokeKind::Inside);

    let body = board_body(sr, scale);
    let inner_clip = body.intersect(clip);
    let child = vault.known_board_id(path);
    let child_board = child.and_then(|c| vault.loaded_board(c));
    match child_board.and_then(|b| nested_view(b, body)) {
        Some(child_xf) if depth < MAX_NEST_DEPTH && inner_clip.is_positive() => {
            dc.stats.nested += 1;
            let (sel, edge, ed) = (dc.selected.take(), dc.selected_edge.take(), dc.editing.take());
            draw_board(dc, vault, child.expect("loaded"), child_xf, inner_clip, depth + 1);
            (dc.selected, dc.selected_edge, dc.editing) = (sel, edge, ed);
        }
        _ => {
            let msg = if vault.kind(path).is_none() {
                "Missing board file"
            } else if child_board.is_some_and(|b| b.widget_count() == 0) {
                "Empty board · double-click to open"
            } else {
                ""
            };
            if !msg.is_empty()
                && let Some(px) = font_px(13.0 * scale)
                && let Some(t) = dc.text.line(painter, msg, px, Color32::from_gray(110))
            {
                t.paint(painter, body.center() - t.size() * 0.5, body, Color32::from_gray(110));
            }
        }
    }
}

// ------------------------------------------------------------------ edges

/// Screen-space Bézier control points of an edge (`None` if an end is missing).
pub fn edge_curve(board: &Board, e: &Edge, xf: Xform) -> Option<[Pos2; 4]> {
    let a = board.widget(e.from)?.rect;
    let b = board.widget(e.to)?.rect;
    let fs = e.from_side.unwrap_or_else(|| Side::facing(&a, b.center()));
    let ts = e.to_side.unwrap_or_else(|| Side::facing(&b, a.center()));
    let (p0, p3) = (fs.anchor(&a), ts.anchor(&b));
    let d = ((p3 - p0).length() * 0.4).clamp(40.0, 260.0);
    let c1 = p0 + fs.normal() * d;
    let c2 = p3 + ts.normal() * d;
    Some([xf.to_screen(p0), xf.to_screen(c1), xf.to_screen(c2), xf.to_screen(p3)])
}

pub fn bezier_point(p: &[Pos2; 4], t: f32) -> Pos2 {
    let u = 1.0 - t;
    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
    pos2(
        w[0] * p[0].x + w[1] * p[1].x + w[2] * p[2].x + w[3] * p[3].x,
        w[0] * p[0].y + w[1] * p[1].y + w[2] * p[2].y + w[3] * p[3].y,
    )
}

/// Distance from `p` to the curve, in screen pixels (sampled).
pub fn distance_to_curve(c: &[Pos2; 4], p: Pos2) -> f32 {
    let mut best = f32::MAX;
    let mut prev = c[0];
    for i in 1..=24 {
        let next = bezier_point(c, i as f32 / 24.0);
        let seg = next - prev;
        let t = ((p - prev).dot(seg) / seg.length_sq().max(1e-6)).clamp(0.0, 1.0);
        best = best.min((prev + seg * t).distance(p));
        prev = next;
    }
    best
}

fn arrow(painter: &Painter, tip: Pos2, from: Pos2, size: f32, col: Color32) {
    let dir = (tip - from).normalized();
    let side = vec2(-dir.y, dir.x);
    let base = tip - dir * size;
    painter.add(Shape::convex_polygon(
        vec![tip, base + side * size * 0.5, base - side * size * 0.5],
        col,
        Stroke::NONE,
    ));
}

fn draw_edge(dc: &mut DrawCtx<'_>, painter: &Painter, board: &Board, e: &Edge, xf: Xform, view: &Rect, top: bool) {
    let Some(c) = edge_curve(board, e, xf) else { return };
    let bounds = egui::Rect::from_points(&c);
    if !xf.rect_to_world(bounds).intersects(view) {
        return;
    }
    dc.stats.edges += 1;
    let selected = top && dc.selected_edge.as_deref() == Some(e.id.as_str());
    let col = if selected { ACCENT } else { e.color_rgba().map_or(Color32::from_gray(150), color) };
    let width = ((2.0 * xf.scale) as f32).clamp(1.0, 4.0) + if selected { 1.0 } else { 0.0 };
    let size = ((12.0 * xf.scale) as f32).clamp(5.0, 18.0);
    // Stop the line at the arrow's base so the tip stays sharp.
    painter.add(CubicBezierShape::from_points_stroke(c, false, Color32::TRANSPARENT, Stroke::new(width, col)));
    if e.to_arrow {
        arrow(painter, c[3], bezier_point(&c, 0.95), size, col);
    }
    if e.from_arrow {
        arrow(painter, c[0], bezier_point(&c, 0.05), size, col);
    }
    if let Some(label) = e.label.as_deref().filter(|l| !l.is_empty())
        && let Some(px) = font_px(14.0 * xf.scale)
        && let Some(t) = dc.text.line(painter, label, px, Color32::from_gray(210))
    {
        let mid = bezier_point(&c, 0.5);
        let r = egui::Rect::from_center_size(mid, t.size() + vec2(8.0, 4.0));
        painter.rect_filled(r, 3.0, CANVAS_BG);
        t.paint(painter, r.min + vec2(4.0, 2.0), r, Color32::from_gray(210));
    }
}

/// The dots you drag from to connect a widget to another, just outside each side.
pub fn connect_dots(sr: egui::Rect) -> [(Side, Pos2); 4] {
    let c = sr.center();
    [
        (Side::Top, pos2(c.x, sr.min.y - 14.0)),
        (Side::Right, pos2(sr.max.x + 14.0, c.y)),
        (Side::Bottom, pos2(c.x, sr.max.y + 14.0)),
        (Side::Left, pos2(sr.min.x - 14.0, c.y)),
    ]
}

// ------------------------------------------------------------------ selection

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
    for (_, p) in connect_dots(sr) {
        painter.circle(p, 4.5, CANVAS_BG, Stroke::new(1.5, ACCENT));
    }
}

/// The blackboard itself: dark fill plus a grid that stays readable at any zoom.
/// With grid snapping on (`snap_grid`), the lines fall on the snap grid: every snap
/// point when they're far enough apart on screen, else every fifth, 25th...
pub fn draw_background(painter: &Painter, rect: egui::Rect, xf: &Xform, snap_grid: Option<f64>) {
    painter.rect_filled(rect, 0.0, CANVAS_BG);

    let (mut step, min_px) = match snap_grid {
        Some(size) if size > 0.0 => (size, 10.0),
        _ => (40.0, 24.0), // a power-of-5 step that is 24..120 px on screen
    };
    while step * xf.scale < min_px {
        step *= 5.0;
    }
    while snap_grid.is_none() && step * xf.scale > 120.0 {
        step /= 5.0;
    }
    let px = (step * xf.scale) as f32;
    let fade = ((px - min_px as f32) / 40.0).clamp(0.0, 1.0);
    let minor = Color32::from_white_alpha((9.0 * fade) as u8 + 4);
    let major = Color32::from_white_alpha(20);

    let world = xf.rect_to_world(rect);
    let mut shapes = Vec::new();
    let mut i = (world.min.x / step).floor() as i64;
    while (i as f64) * step <= world.max.x {
        let x = xf.to_screen(V2::new(i as f64 * step, 0.0)).x;
        let c = if i % 5 == 0 { major } else { minor };
        shapes.push(Shape::line_segment([pos2(x, rect.min.y), pos2(x, rect.max.y)], Stroke::new(1.0, c)));
        i += 1;
    }
    let mut j = (world.min.y / step).floor() as i64;
    while (j as f64) * step <= world.max.y {
        let y = xf.to_screen(V2::new(0.0, j as f64 * step)).y;
        let c = if j % 5 == 0 { major } else { minor };
        shapes.push(Shape::line_segment([pos2(rect.min.x, y), pos2(rect.max.x, y)], Stroke::new(1.0, c)));
        j += 1;
    }
    painter.extend(shapes);
}
