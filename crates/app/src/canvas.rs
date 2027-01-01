//! The board in the middle: input handling, the two render passes, then the
//! in-place text editor. Also the plain image viewer.

use board_core::{BoardId, MIN_WIDGET_SIZE, Rect, Side, V2, WidgetId, WidgetKind, palette};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, PointerButton, Sense, Stroke};

use crate::app::{Action, Drag, MAX_ZOOM, MIN_ZOOM, NewWidget, WorkspaceApp};
use crate::render::{self, CARD_PAD, CARD_TEXT, DrawCtx, Handle, Xform};
use crate::snap::{self, Lines};

/// How close (in screen pixels) an edge must come to another to snap to it.
const SNAP_PX: f64 = 8.0;
/// Alignment guide lines (Obsidian uses a similar violet).
const GUIDE: Color32 = Color32::from_rgb(150, 110, 250);

/// How close (screen px) a click must be to an edge to select it.
const EDGE_HIT_PX: f32 = 6.0;

impl WorkspaceApp {
    pub fn canvas(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let Some(cur) = self.current_board() else {
            painter.rect_filled(rect, 0.0, render::CANVAS_BG);
            return;
        };
        if self.vault.board(cur, &*self.storage, &mut self.ids).is_none() {
            painter.rect_filled(rect, 0.0, render::CANVAS_BG);
            let path = self.view.path().unwrap_or_default().to_owned();
            let msg = match self.vault.board_error(&path) {
                Some(e) => format!("Can't read {path}:\n{e}\n\nThe file is left untouched."),
                None => format!("{path} is missing"),
            };
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(15.0),
                Color32::from_gray(150),
            );
            return;
        }

        self.canvas_input(ui, &response, rect, cur);

        let Some(camera) = self.vault.loaded_board(cur).map(|b| b.camera) else { return };
        let xf = Xform::for_camera(&camera, rect);
        self.text_cache.begin_frame(ui.ctx(), self.frame);
        let snap = self.config.snap;
        render::draw_background(&painter, rect, &xf, snap.grid.then_some(snap.grid_size));
        render::prepare(
            &mut self.vault,
            cur,
            xf,
            rect,
            0,
            &*self.storage,
            &mut self.ids,
            &mut self.notes,
            self.frame,
        );
        let mut dc = DrawCtx {
            ctx: ui.ctx(),
            painter: &painter,
            textures: &mut self.textures,
            videos: &mut self.videos,
            storage: &*self.storage,
            notes: &self.notes,
            #[cfg(not(target_arch = "wasm32"))]
            overlays: Some(&self.claude.overlays),
            #[cfg(target_arch = "wasm32")]
            overlays: None,
            runs: &mut self.runs,
            text: &mut self.text_cache,
            frame: self.frame,
            stats: Default::default(),
            selected: self.selected,
            selected_edge: self.selected_edge.clone(),
            editing: self.editing.as_ref().map(|e| e.id),
        };
        render::draw_board(&mut dc, &self.vault, cur, xf, rect, 0);
        self.stats = dc.stats;
        for g in &self.guides {
            painter.line_segment([xf.to_screen(g.a), xf.to_screen(g.b)], Stroke::new(1.5, GUIDE));
        }
        if self.text_cache.pending {
            ui.ctx().request_repaint(); // finish sharpening text over the next frames
        }

        // A new connection being drawn.
        if let Some(Drag::Connect { from, side, to }) = &self.drag
            && let Some(w) = self.vault.loaded_board(cur).and_then(|b| b.widget(*from))
        {
            let start = xf.to_screen(side.anchor(&w.rect));
            painter.line_segment([start, *to], Stroke::new(2.0, render::ACCENT));
            painter.circle_filled(*to, 4.0, render::ACCENT);
        }

        // A file dragged from the sidebar (the tree, or bookmarks). Folders don't go on boards.
        let tree_file = response.dnd_hover_payload::<crate::explorer::TreeDrag>().is_some_and(|d| !d.folder);
        if response.dnd_hover_payload::<String>().is_some() || tree_file {
            painter.rect_stroke(
                rect.shrink(4.0),
                6.0,
                Stroke::new(2.0, render::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        // (Taking a payload as the wrong type drops it, so ask for the type it is.)
        let dropped = if tree_file {
            response.dnd_release_payload::<crate::explorer::TreeDrag>().map(|d| d.path.clone())
        } else {
            response.dnd_release_payload::<String>().map(|p| (*p).clone())
        };
        if let Some(path) = dropped {
            let at = ui.input(|i| i.pointer.hover_pos()).map(|p| xf.to_world(p));
            self.actions.push(Action::AddFile { path, at });
        }

        // Files being dragged in from the OS.
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(40, 90, 160, 40));
            painter.rect_stroke(
                rect.shrink(6.0),
                8.0,
                Stroke::new(2.0, render::ACCENT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                format!("Drop images to add them here (saved in {})", self.vault.attachments_dir),
                FontId::proportional(18.0),
                Color32::WHITE,
            );
        }

        self.board_videos(ui, rect, cur, &xf);
        self.text_editor(ui, rect, cur, &xf);
    }

    fn canvas_input(&mut self, ui: &egui::Ui, response: &egui::Response, rect: egui::Rect, cur: BoardId) {
        let Some(board) = self.vault.board(cur, &*self.storage, &mut self.ids) else { return };
        let mut cam = board.camera;

        // Zoom around the pointer: wheel, ctrl+wheel or pinch.
        if let Some(hover) = response.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
            let factor = (scroll.y as f64 * 0.0015).exp() * pinch as f64;
            if (factor - 1.0).abs() > 1e-6 {
                let before = Xform::for_camera(&cam, rect).to_world(hover);
                cam.zoom = (cam.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
                let after = Xform::for_camera(&cam, rect).to_world(hover);
                cam.center = cam.center + (before - after);
            }
        }

        let xf = Xform::for_camera(&cam, rect);
        let ptr = response.interact_pointer_pos().or(response.hover_pos());
        let sel_rect = self.selected.and_then(|id| board.widget(id)).map(|w| xf.rect_to_screen(&w.rect));

        // What's under a screen point: a widget (groups last), else an edge.
        let pick = |board: &board_core::Board, p: egui::Pos2| -> (Option<WidgetId>, Option<String>) {
            let hit = board.hit_test(xf.to_world(p));
            let is_group = hit.and_then(|id| board.widget(id)).is_some_and(|w| w.is_group());
            if hit.is_none() || is_group {
                let edge = board
                    .edges()
                    .iter()
                    .filter_map(|e| {
                        let c = render::edge_curve(board, e, xf)?;
                        let d = render::distance_to_curve(&c, p);
                        (d <= EDGE_HIT_PX).then(|| (d, e.id.clone()))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                if let Some((_, id)) = edge {
                    return (None, Some(id));
                }
            }
            (hit, None)
        };

        if response.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).or(ptr).unwrap_or(rect.center());
            let wo = xf.to_world(origin);
            let primary = response.drag_started_by(PointerButton::Primary);
            let dot = sel_rect.and_then(|sr| {
                render::connect_dots(sr).into_iter().find(|(_, p)| p.distance(origin) <= 9.0).map(|(s, _)| s)
            });
            let handle = sel_rect.and_then(|sr| Handle::hit(sr, origin));
        // Other widgets on screen, to align with (gathered once per drag).
        let targets = |board: &board_core::Board, skip: &[WidgetId]| -> Vec<Rect> {
            let view = xf.rect_to_world(rect);
            board.widgets_in(&board.chunks_in(&view), &view).into_iter().filter(|w| !skip.contains(&w.id)).map(|w| w.rect).collect()
        };
            self.drag = Some(if !primary {
                Drag::Pan
            } else if let (Some(id), Some(side)) = (self.selected, dot) {
                Drag::Connect { from: id, side, to: origin }
            } else if let (Some(id), Some(handle)) = (self.selected, handle)
                && let Some(w) = board.widget(id)
            {
                Drag::Resize { id, handle, start_rect: w.rect, start: wo, targets: targets(board, &[id]) }
            } else if let Some(id) = board.hit_test(wo) {
                self.selected = Some(id);
                self.selected_edge = None;
                if self.editing.as_ref().is_some_and(|e| e.id != id) {
                    self.editing = None;
                }
                // No bring-to-front here: the file stores nodes in paint order, and
                // reordering on every click would make each move a big diff.
                let mut ids = vec![id];
                if let Some(w) = board.widget(id)
                    && w.is_group()
                {
                    let r = w.rect;
                    ids.extend(board.widgets_inside(&r, id));
                }
                let origins = ids.iter().filter_map(|&i| board.widget(i).map(|w| w.rect)).collect();
                let targets = targets(board, &ids);
                Drag::Move { ids, origins, start: wo, targets }
            } else {
                Drag::Pan
            });
        }

        if response.dragged()
            && let Some(p) = ptr
        {
            let free = ui.input(|i| i.modifiers.shift);
            // Ctrl places freely, without snapping.
            let snapping = !ui.input(|i| i.modifiers.command);
            let snap = self.config.snap;
            let tol = SNAP_PX / xf.scale;
            match &mut self.drag {
                Some(Drag::Pan) => {
                    let d = response.drag_delta();
                    cam.center = cam.center - V2::new(d.x as f64, d.y as f64) * (1.0 / cam.zoom);
                }
                Some(Drag::Move { ids, origins, start, targets }) => {
                    let raw = xf.to_world(p) - *start;
                    let lead = origins.first().map(|r| r.translate(raw));
                    let shift = match lead {
                        Some(l) if snapping => snap::shift(&l, Lines::ALL, Lines::ALL, targets, &snap, tol),
                        _ => V2::new(0.0, 0.0),
                    };
                    self.guides = match lead {
                        Some(l) if snapping && snap.guides => {
                            snap::guides(&l.translate(shift), Lines::ALL, Lines::ALL, targets)
                        }
                        _ => Vec::new(),
                    };
                    for (&id, origin) in ids.iter().zip(origins.iter()) {
                        if let Some(w) = board.widget_mut(id) {
                            w.rect = origin.translate(raw + shift);
                        }
                        board.update_geometry(id);
                    }
                }
                Some(Drag::Resize { id, handle, start_rect, start, targets }) => {
                    let mut delta = xf.to_world(p) - *start;
                    // Images keep their shape unless Shift is held.
                    let aspect = match board.widget(*id).map(|w| &w.kind) {
                        Some(WidgetKind::Image { path }) if !free => self
                            .textures
                            .known_size(path)
                            .map(|[w, h]| w as f64 / h.max(1) as f64)
                            .or(Some(start_rect.width() / start_rect.height().max(1.0))),
                        _ => None,
                    };
                    // Snap the edges being dragged; with a kept aspect the height follows the width.
                    let (lines_x, lines_y) = handle_lines(*handle, aspect.is_some());
                    if snapping {
                        let raw = resize(*start_rect, *handle, delta, aspect);
                        delta = delta + snap::shift(&raw, lines_x, lines_y, targets, &snap, tol);
                    }
                    let r = resize(*start_rect, *handle, delta, aspect);
                    self.guides =
                        if snapping && snap.guides { snap::guides(&r, lines_x, lines_y, targets) } else { Vec::new() };
                    if let Some(w) = board.widget_mut(*id) {
                        w.rect = r;
                    }
                    board.update_geometry(*id);
                }
                Some(Drag::Connect { to, .. }) => *to = p,
                None => {}
            }
        }

        let mut new_edge = None;
        if response.drag_stopped() {
            self.guides.clear();
            if let Some(Drag::Connect { from, side, to }) = self.drag.take() {
                let wp = xf.to_world(to);
                match board.hit_test(wp).filter(|t| *t != from) {
                    Some(target) => {
                        if let Some(t) = board.widget(target) {
                            let to_side = nearest_side(&t.rect, wp);
                            new_edge = Some((from, side, target, to_side));
                        }
                    }
                    None => {
                        // Released on empty space: a new card there, connected (like Obsidian).
                        let w = board_core::Widget::new(
                            self.ids.widget(),
                            self.ids.canvas_id(),
                            Rect::from_center_size(wp + side.normal() * 60.0, V2::new(260.0, 120.0)),
                            WidgetKind::Card { text: String::new() },
                        );
                        let to_side = match side {
                            Side::Top => Side::Bottom,
                            Side::Bottom => Side::Top,
                            Side::Left => Side::Right,
                            Side::Right => Side::Left,
                        };
                        let id = board.insert(w);
                        new_edge = Some((from, side, id, to_side));
                        self.editing = Some(crate::app::Editing { id, focus_pending: true });
                    }
                }
            }
            self.drag = None;
        }

        let (hit, edge_hit) = ptr.map_or((None, None), |p| pick(board, p));
        if response.clicked() {
            self.selected = hit;
            self.selected_edge = edge_hit.clone();
            if self.editing.as_ref().is_some_and(|e| Some(e.id) != hit) {
                self.editing = None;
            }
        }
        let mut actions = Vec::new();
        if response.double_clicked() && hit.is_none() && edge_hit.is_none() {
            actions.push(Action::Add(NewWidget::Card, ptr.map(|p| xf.to_world(p))));
        }
        if response.secondary_clicked() {
            self.context_at = ptr.map(|p| xf.to_world(p));
            self.context_target = hit;
            if hit.is_some() {
                self.selected = hit;
                self.selected_edge = None;
            } else if edge_hit.is_some() {
                self.selected_edge = edge_hit;
            }
        }

        // Cursor feedback.
        let hover = response.hover_pos();
        let cursor = match &self.drag {
            Some(Drag::Pan) => Some(CursorIcon::Grabbing),
            Some(Drag::Move { .. }) => Some(CursorIcon::Move),
            Some(Drag::Resize { handle, .. }) => Some(handle.cursor()),
            Some(Drag::Connect { .. }) => Some(CursorIcon::Crosshair),
            None => hover.and_then(|h| {
                let sr = sel_rect?;
                if render::connect_dots(sr).iter().any(|(_, p)| p.distance(h) <= 9.0) {
                    Some(CursorIcon::Crosshair)
                } else {
                    Handle::hit(sr, h).map(|h| h.cursor())
                }
            }),
        };
        if let Some(c) = cursor {
            ui.ctx().set_cursor_icon(c);
        }

        if board.camera != cam {
            board.camera = cam;
        }

        if response.double_clicked()
            && let Some(id) = hit
        {
            actions.push(self.open_or_edit(id));
        }
        if let Some((from, fs, to, ts)) = new_edge {
            self.add_edge(from, fs, to, ts);
        }

        let (at, target) = (self.context_at, self.context_target);
        let target_kind = target.and_then(|id| {
            self.vault.loaded_board(cur).and_then(|b| b.widget(id)).map(|w| (w.kind.clone(), w.color.clone()))
        });
        let open_action = target.map(|id| self.open_or_edit(id));
        let selected_edge = self.selected_edge.clone();
        #[cfg(not(target_arch = "wasm32"))]
        let open_tasks: Vec<(String, String)> = if egui::Popup::is_any_open(ui.ctx()) { self.open_tasks() } else { Vec::new() };
        let mut recolor: Option<(WidgetId, Option<String>)> = None;
        let mut open_action = open_action;
        response.context_menu(|ui| match (target, &target_kind) {
            (Some(id), Some((kind, current))) => {
                let open_label = match kind {
                    WidgetKind::Board { .. } => "Open board",
                    WidgetKind::File { .. } | WidgetKind::Image { .. } => "Open file",
                    WidgetKind::Card { .. } | WidgetKind::Label { .. } => "Edit",
                    _ => "",
                };
                if !open_label.is_empty() && ui.button(open_label).clicked() {
                    if let Some(a) = open_action.take() {
                        actions.push(a);
                    }
                    ui.close();
                }
                ui.horizontal(|ui| {
                    if color_swatches(ui, current.as_deref(), |c| recolor = Some((id, c))) {
                        ui.close();
                    }
                });
                let copy_label = match kind {
                    WidgetKind::Image { .. } => "Copy image",
                    WidgetKind::Card { .. } | WidgetKind::Label { .. } => "Copy text",
                    WidgetKind::Link { .. } => "Copy link",
                    _ => "",
                };
                if !copy_label.is_empty() && ui.button(copy_label).on_hover_text("Ctrl+C").clicked() {
                    actions.push(Action::CopyWidget(id));
                    ui.close();
                }
                if ui.button("Bring to front").clicked() {
                    actions.push(Action::BringToFront(id));
                    ui.close();
                }
                if ui.button("Remove from board").clicked() {
                    actions.push(Action::Delete(id));
                    ui.close();
                }
                if let WidgetKind::File { path, .. } | WidgetKind::Image { path } | WidgetKind::Board { path } = kind {
                    ui.separator();
                    crate::panels::place_buttons(ui, path, &mut actions);
                }
                ui.separator();
                if ui.button("Make a task about this").on_hover_text("A new task in the Tasks tab, with a link back to this").clicked() {
                    actions.push(Action::TaskFrom(id));
                    ui.close();
                }
                #[cfg(not(target_arch = "wasm32"))]
                ref_buttons(ui, Some(id), &open_tasks, &mut actions);
            }
            _ if selected_edge.is_some() && target.is_none() => {
                if ui.button("Delete connection").clicked() {
                    actions.push(Action::DeleteEdge(selected_edge.clone().unwrap_or_default()));
                    ui.close();
                }
            }
            _ => {
                for (label, kind) in [
                    ("Add card", NewWidget::Card),
                    ("Add text", NewWidget::Text),
                    ("Add note", NewWidget::Note),
                    ("Add board", NewWidget::Board),
                    ("Add group", NewWidget::Group),
                ] {
                    if ui.button(label).clicked() {
                        actions.push(Action::Add(kind, at));
                        ui.close();
                    }
                }
                if ui.button("Add image…").clicked() {
                    actions.push(Action::PickImage(at));
                    ui.close();
                }
                if ui.button("New task").clicked() {
                    actions.push(Action::MakeTask(crate::app::TaskSeed::default()));
                    ui.close();
                }
                #[cfg(not(target_arch = "wasm32"))]
                ref_buttons(ui, None, &open_tasks, &mut actions);
                ui.separator();
                if ui.button("Zoom to fit").clicked() {
                    actions.push(Action::FitView);
                    ui.close();
                }
            }
        });
        if let Some((id, c)) = recolor {
            self.set_color(id, c);
        }
        self.actions.extend(actions);
    }

    pub fn set_color(&mut self, id: WidgetId, c: Option<String>) {
        let Some(cur) = self.current_board() else { return };
        if let Some(b) = self.vault.board(cur, &*self.storage, &mut self.ids)
            && let Some(w) = b.widget_mut(id)
        {
            w.color = c;
            b.update_geometry(id); // refreshes the chunk preview colour
        }
    }

    /// The buttons of the videos on the board, and the one that's playing.
    fn board_videos(&mut self, ui: &mut egui::Ui, canvas: egui::Rect, cur: BoardId, xf: &Xform) {
        use crate::videos::{self, Pressed, Video};
        let Some(board) = self.vault.board(cur, &*self.storage, &mut self.ids) else { return };
        let view = xf.rect_to_world(canvas);
        let editing = self.editing.as_ref().map(|e| e.id);
        let found: Vec<(WidgetId, Rect, Video)> = board
            .widgets_in(&board.chunks_in(&view), &view)
            .into_iter()
            .filter(|w| editing != Some(w.id))
            .filter_map(|w| Some((w.id, w.rect, Video::of_widget(&w.kind)?)))
            .collect();
        ui.set_clip_rect(canvas);
        for (id, r, video) in found {
            let (sr, key, ui_id) = (xf.rect_to_screen(&r), videos::key(("widget", id.0)), egui::Id::unique(("video", id.0)));
            if self.videos.is_playing(key) {
                let (bar, body) = render::video_parts(sr);
                self.videos.show_at(body, canvas);
                match videos::bar_buttons(ui, bar, ui_id) {
                    Some(Pressed::Stop) => self.videos.stop(),
                    Some(Pressed::Browser) => {
                        self.videos.stop();
                        ui.ctx().open_url(egui::OpenUrl::new_tab(video.url()));
                    }
                    None => {}
                }
                continue;
            }
            let (c, size) = videos::layout(sr.shrink(1.0)).button();
            // (Not through something that's on top of it.)
            if sr.width() < 40.0 || board.hit_test(xf.to_world(c)) != Some(id) {
                continue;
            }
            let hit = ui.interact(egui::Rect::from_center_size(c, egui::Vec2::splat(size * 2.0)), ui_id, Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Play the video"));
            if hit.hovered() {
                videos::paint_button(&ui.painter_at(canvas), (c, size), true);
            }
            if hit.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                // Give it room first, if it has too little.
                let [w, h] = videos::CARD;
                let mut r = r;
                if (r.height() < r.width() * 0.45 || r.width() < w * 0.6)
                    && let Some(dst) = board.widget_mut(id)
                {
                    let w = r.width().max(w);
                    r = Rect::from_min_size(r.min, V2::new(w, w * h / videos::CARD[0]));
                    dst.rect = r;
                    board.update_geometry(id);
                }
                // And have all of it on screen, large enough to watch.
                let sr = xf.rect_to_screen(&r);
                if !canvas.contains_rect(sr) || sr.width() < 320.0 {
                    let fits = (canvas.width() as f64 / r.width()).min(canvas.height() as f64 / r.height()) * 0.92;
                    board.camera.zoom = board.camera.zoom.max(480.0 / r.width()).min(fits).clamp(MIN_ZOOM, MAX_ZOOM);
                    board.camera.center = r.center();
                }
                self.selected = Some(id);
                let on = self.view.path().unwrap_or_default().to_owned();
                self.videos.play(ui.ctx(), key, video, on);
            }
        }
    }

    /// Edit text in place, on top of the widget.
    fn text_editor(&mut self, ui: &mut egui::Ui, canvas: egui::Rect, cur: BoardId, xf: &Xform) {
        let Some((id, focus_pending)) = self.editing.as_ref().map(|e| (e.id, e.focus_pending)) else {
            return;
        };
        let Some(board) = self.vault.board(cur, &*self.storage, &mut self.ids) else { return };
        let Some(w) = board.widget(id).cloned() else {
            self.editing = None;
            return;
        };
        let sr = xf.rect_to_screen(&w.rect);
        let (mut text, px, color, pad) = match &w.kind {
            WidgetKind::Card { text } => {
                (text.clone(), CARD_TEXT * xf.scale, Color32::from_rgb(218, 218, 222), CARD_PAD * xf.scale)
            }
            WidgetKind::Label { text, font_size } => (
                text.clone(),
                *font_size as f64 * xf.scale,
                w.color_rgba().map_or(render::color(palette::CHALK), render::color),
                0.0,
            ),
            _ => {
                self.editing = None;
                return;
            }
        };
        let px = (px as f32).round().clamp(6.0, 160.0);
        let inner = sr.shrink(pad as f32);
        if !inner.intersects(canvas) {
            return;
        }

        let mut child = ui.new_child(
            egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(inner.intersect(canvas));
        // Focus *before* building the editor, so keys typed in its very first
        // frame land in it (focusing afterwards would only apply next frame).
        let edit_id = egui::Id::unique(("widget-edit", id.0));
        if focus_pending {
            child.memory_mut(|m| m.request_focus(edit_id));
        }
        let resp = child.add(
            egui::TextEdit::multiline(&mut text)
                .id(edit_id)
                .font(FontId::proportional(px))
                .text_color(color)
                .frame(egui::Frame::NONE)
                .background_color(Color32::TRANSPARENT)
                .desired_width(inner.width())
                .desired_rows(1)
                .hint_text("Type here…"),
        );

        if focus_pending {
            if let Some(e) = &mut self.editing {
                e.focus_pending = false;
            }
        } else if resp.lost_focus() {
            self.editing = None;
        }
        if resp.changed()
            && let Some(dst) = board.widget_mut(id)
        {
            // A link to a video gets room for it.
            let mut grown = false;
            if let WidgetKind::Card { text: was } = &dst.kind
                && crate::videos::Video::of_text(&text).is_some()
                && crate::videos::Video::of_text(was).is_none()
            {
                let [w, h] = crate::videos::CARD;
                dst.rect = Rect::from_min_size(dst.rect.min, V2::new(dst.rect.width().max(w), dst.rect.height().max(h)));
                grown = true;
            }
            match &mut dst.kind {
                WidgetKind::Card { text: t } | WidgetKind::Label { text: t, .. } => *t = text,
                _ => {}
            }
            if grown {
                board.update_geometry(id);
            }
        }
    }

    /// An image file opened on its own.
    pub fn image_view(&mut self, ui: &mut egui::Ui, path: &str) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        ui.painter().rect_filled(rect, 0.0, render::CANVAS_BG);
        let area = rect.shrink(24.0);
        match self.textures.get(ui.ctx(), &*self.storage, path, self.frame) {
            Some(tex) => {
                let natural = egui::vec2(tex.size[0] as f32, tex.size[1] as f32);
                let scale = (area.width() / natural.x).min(area.height() / natural.y).min(1.0);
                let r = egui::Rect::from_center_size(area.center(), natural * scale);
                ui.painter().image(
                    tex.id,
                    r,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                ui.painter().text(
                    rect.center_bottom() - egui::vec2(0.0, 6.0),
                    Align2::CENTER_BOTTOM,
                    format!("{path} · {}×{}", tex.size[0], tex.size[1]),
                    FontId::proportional(12.0),
                    Color32::from_gray(130),
                );
            }
            None => {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    format!("Can't show {path}"),
                    FontId::proportional(15.0),
                    Color32::from_gray(140),
                );
            }
        }
    }
}

/// The six Obsidian colours plus "none". Calls `pick` and returns true when one is clicked.
pub fn color_swatches(ui: &mut egui::Ui, current: Option<&str>, mut pick: impl FnMut(Option<String>)) -> bool {
    let mut clicked = false;
    ui.spacing_mut().item_spacing.x = 4.0;
    for i in 0..=palette::PRESETS.len() {
        let (fill, value) = if i == 0 {
            (Color32::from_gray(70), None)
        } else {
            (render::color(palette::PRESETS[i - 1]), Some(i.to_string()))
        };
        let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
        let active = current == value.as_deref();
        ui.painter().circle_filled(r.center(), 7.0, fill);
        if i == 0 {
            ui.painter().line_segment(
                [r.center() + egui::vec2(-4.0, 4.0), r.center() + egui::vec2(4.0, -4.0)],
                Stroke::new(1.5, Color32::from_gray(200)),
            );
        }
        if active || resp.hovered() {
            ui.painter().circle_stroke(r.center(), 8.5, Stroke::new(1.5, Color32::WHITE));
        }
        let resp = resp.on_hover_text(if i == 0 { "No colour" } else { "Colour" });
        if resp.clicked() {
            pick(value);
            clicked = true;
        }
    }
    clicked
}

/// The side of `r` closest to `p`.
fn nearest_side(r: &Rect, p: V2) -> Side {
    Side::ALL
        .into_iter()
        .min_by(|a, b| (a.anchor(r) - p).length().total_cmp(&(b.anchor(r) - p).length()))
        .unwrap_or(Side::Left)
}

/// Which lines of a rect a resize handle moves: an edge on each axis it drags.
/// With a kept aspect ratio, a corner's vertical edge follows the width, so only x snaps.
fn handle_lines(h: Handle, keep_aspect: bool) -> (Lines, Lines) {
    use Handle::*;
    let x = match h {
        W | NW | SW => Lines::START,
        E | NE | SE => Lines::END,
        _ => Lines::NONE,
    };
    let y = match h {
        _ if keep_aspect && h.is_corner() => Lines::NONE,
        N | NW | NE => Lines::START,
        S | SW | SE => Lines::END,
        _ => Lines::NONE,
    };
    (x, y)
}

/// Apply a handle drag of `d` (world units) to `r`, honouring the minimum size
/// and, for corner drags with `aspect`, the aspect ratio.
fn resize(r: Rect, h: Handle, d: V2, aspect: Option<f64>) -> Rect {
    use Handle::*;
    let (mut x0, mut y0, mut x1, mut y1) = (r.min.x, r.min.y, r.max.x, r.max.y);
    let left = matches!(h, W | NW | SW);
    let right = matches!(h, E | NE | SE);
    let top = matches!(h, N | NW | NE);
    let bottom = matches!(h, S | SW | SE);
    if left {
        x0 = (x0 + d.x).min(x1 - MIN_WIDGET_SIZE);
    }
    if right {
        x1 = (x1 + d.x).max(x0 + MIN_WIDGET_SIZE);
    }
    if top {
        y0 = (y0 + d.y).min(y1 - MIN_WIDGET_SIZE);
    }
    if bottom {
        y1 = (y1 + d.y).max(y0 + MIN_WIDGET_SIZE);
    }
    if let Some(a) = aspect
        && h.is_corner()
    {
        let height = (x1 - x0) / a;
        if top {
            y0 = y1 - height;
        } else {
            y1 = y0 + height;
        }
    }
    Rect::from_min_max(V2::new(x0, y0), V2::new(x1, y1))
}

/// "Copy reference" and "Add to task ▸", for an item or (`None`) what's on screen.
#[cfg(not(target_arch = "wasm32"))]
fn ref_buttons(ui: &mut egui::Ui, target: Option<WidgetId>, tasks: &[(String, String)], actions: &mut Vec<Action>) {
    let (copy, hint) = match target {
        Some(_) => ("Copy reference", "Paste it into a task or a note: it links back to this item, and Claude gets it in full"),
        None => ("Copy reference to this view", "Paste it into a task: it links back here, and Claude gets everything on screen"),
    };
    if ui.button(copy).on_hover_text(hint).clicked() {
        actions.push(Action::CopyClaudeRef(target));
        ui.close();
    }
    if !tasks.is_empty() {
        ui.menu_button("Add to task", |ui| {
            for (path, name) in tasks {
                if ui.button(name).clicked() {
                    actions.push(Action::AddClaudeRef { target, task: path.clone() });
                    ui.close();
                }
            }
        });
    }
}
