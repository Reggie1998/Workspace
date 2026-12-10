//! The blackboard in the middle: input handling, then the two render passes,
//! then the in-place text editor.

use board_core::{BoardId, MIN_WIDGET_SIZE, Rect, V2, WidgetKind};
use eframe::egui::{self, Align2, Color32, CursorIcon, FontId, PointerButton, Sense};

use crate::app::{Action, Drag, MAX_ZOOM, MIN_ZOOM, NewWidget, WorkspaceApp};
use crate::render::{self, DrawCtx, Handle, Xform};

impl WorkspaceApp {
    pub fn canvas(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        self.canvas_rect = rect;
        let response = ui.allocate_rect(rect, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let Some(cur) = self.current.filter(|_| self.project.is_some()) else {
            painter.rect_filled(rect, 0.0, Color32::from_rgb(14, 15, 17));
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Create or open a project from the sidebar",
                FontId::proportional(16.0),
                Color32::from_gray(120),
            );
            return;
        };

        self.canvas_input(ui, &response, rect, cur);

        let Self {
            project,
            storage,
            textures,
            selected,
            editing,
            frame,
            ..
        } = self;
        let Some(project) = project.as_mut() else { return };
        let Some(camera) = project.board(cur, &**storage).map(|b| b.camera) else {
            return;
        };
        let xf = Xform::for_camera(&camera, rect);

        render::draw_background(&painter, rect, &xf);
        render::prepare(project, cur, xf, rect, 0, &**storage, *frame);
        let mut dc = DrawCtx {
            ctx: ui.ctx(),
            painter: &painter,
            textures,
            storage: &**storage,
            project: project.id(),
            frame: *frame,
            stats: Default::default(),
            selected: *selected,
            editing: editing.as_ref().map(|e| e.id),
        };
        render::draw_board(&mut dc, project, cur, xf, rect, 0);
        let stats = dc.stats;
        self.stats = stats;

        // Files being dragged over the window: show where they'll go.
        if ui.input(|i| !i.raw.hovered_files.is_empty()) {
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(40, 90, 160, 40));
            painter.rect_stroke(
                rect.shrink(6.0),
                8.0,
                egui::Stroke::new(2.0, render::ACCENT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Drop images to add them here",
                FontId::proportional(18.0),
                Color32::WHITE,
            );
        }

        self.text_editor(ui, rect, cur, &xf);
    }

    fn canvas_input(&mut self, ui: &egui::Ui, response: &egui::Response, rect: egui::Rect, cur: BoardId) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let st = &*self.storage;
        let Some(board) = project.board(cur, st) else {
            return;
        };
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
        let sel_rect = self
            .selected
            .and_then(|id| board.widget(id))
            .map(|w| xf.rect_to_screen(&w.rect));

        if response.drag_started() {
            let origin = ui
                .input(|i| i.pointer.press_origin())
                .or(ptr)
                .unwrap_or(rect.center());
            let wo = xf.to_world(origin);
            let handle = sel_rect.and_then(|sr| Handle::hit(sr, origin));
            self.drag = Some(if !response.drag_started_by(PointerButton::Primary) {
                Drag::Pan
            } else if let (Some(id), Some(handle)) = (self.selected, handle)
                && let Some(w) = board.widget(id)
            {
                Drag::Resize {
                    id,
                    handle,
                    start_rect: w.rect,
                    start: wo,
                }
            } else if let Some(id) = board.hit_test(wo) {
                self.selected = Some(id);
                board.bring_to_front(id);
                if self.editing.as_ref().is_some_and(|e| e.id != id) {
                    self.editing = None;
                }
                Drag::Move { id, last: wo }
            } else {
                Drag::Pan
            });
        }

        if response.dragged()
            && let Some(p) = ptr
        {
            let free = ui.input(|i| i.modifiers.shift);
            match &mut self.drag {
                Some(Drag::Pan) => {
                    let d = response.drag_delta();
                    cam.center = cam.center - V2::new(d.x as f64, d.y as f64) * (1.0 / cam.zoom);
                }
                Some(Drag::Move { id, last }) => {
                    let now = xf.to_world(p);
                    let delta = now - *last;
                    *last = now;
                    if let Some(w) = board.widget_mut(*id) {
                        w.rect = w.rect.translate(delta);
                    }
                    board.update_geometry(*id, st);
                }
                Some(Drag::Resize {
                    id,
                    handle,
                    start_rect,
                    start,
                }) => {
                    let delta = xf.to_world(p) - *start;
                    let aspect = board.widget(*id).and_then(|w| w.aspect_ratio()).filter(|_| !free);
                    if let Some(w) = board.widget_mut(*id) {
                        w.rect = resize(*start_rect, *handle, delta, aspect);
                    }
                    board.update_geometry(*id, st);
                }
                None => {}
            }
        }
        if response.drag_stopped() {
            self.drag = None;
        }

        let hit = ptr.and_then(|p| board.hit_test(xf.to_world(p)));
        if response.clicked() {
            self.selected = hit;
            if let Some(id) = hit {
                board.bring_to_front(id);
            }
            if self.editing.as_ref().is_some_and(|e| Some(e.id) != hit) {
                self.editing = None;
            }
        }
        if response.double_clicked() {
            let at = ptr.map(|p| xf.to_world(p));
            let action = match hit.and_then(|id| board.widget(id).map(|w| (id, w.kind.clone()))) {
                Some((_, WidgetKind::Board { board })) => Action::OpenBoard(board),
                Some((id, WidgetKind::Note { .. } | WidgetKind::Text { .. })) => Action::Edit(id),
                Some((id, WidgetKind::Image { .. })) => Action::BringToFront(id),
                None => Action::Add(NewWidget::Note, at),
            };
            self.actions.push(action);
        }
        if response.secondary_clicked() {
            self.context_at = ptr.map(|p| xf.to_world(p));
            self.context_target = hit;
            if hit.is_some() {
                self.selected = hit;
            }
        }

        // Cursor feedback.
        let cursor = match &self.drag {
            Some(Drag::Pan) => Some(CursorIcon::Grabbing),
            Some(Drag::Move { .. }) => Some(CursorIcon::Move),
            Some(Drag::Resize { handle, .. }) => Some(handle.cursor()),
            None => response
                .hover_pos()
                .and_then(|h| sel_rect.and_then(|sr| Handle::hit(sr, h)))
                .map(|h| h.cursor()),
        };
        if let Some(c) = cursor {
            ui.ctx().set_cursor_icon(c);
        }

        board.camera = cam;

        let (at, target) = (self.context_at, self.context_target);
        let mut actions = Vec::new();
        response.context_menu(|ui| match target {
            Some(id) => {
                if ui.button("Open / edit").clicked() {
                    actions.push(Action::Edit(id));
                }
                if ui.button("Bring to front").clicked() {
                    actions.push(Action::BringToFront(id));
                }
                if ui.button("Delete").clicked() {
                    actions.push(Action::Delete(id));
                }
            }
            None => {
                if ui.button("New note").clicked() {
                    actions.push(Action::Add(NewWidget::Note, at));
                }
                if ui.button("New text").clicked() {
                    actions.push(Action::Add(NewWidget::Text, at));
                }
                if ui.button("Image…").clicked() {
                    actions.push(Action::PickImage(at));
                }
                if ui.button("New board").clicked() {
                    actions.push(Action::Add(NewWidget::Board, at));
                }
                ui.separator();
                if ui.button("Fit to content").clicked() {
                    actions.push(Action::FitView);
                }
            }
        });
        // "Open / edit" on a board widget means "open".
        for a in actions {
            let a = match a {
                Action::Edit(id) => self.open_or_edit(id),
                other => other,
            };
            self.actions.push(a);
        }
    }

    /// Edit text in place, on top of the widget.
    fn text_editor(&mut self, ui: &mut egui::Ui, canvas: egui::Rect, cur: BoardId, xf: &Xform) {
        let Some((id, focus_pending)) = self.editing.as_ref().map(|e| (e.id, e.focus_pending)) else {
            return;
        };
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let st = &*self.storage;
        let Some(board) = project.board(cur, st) else {
            return;
        };
        let Some(w) = board.widget(id).cloned() else {
            self.editing = None;
            return;
        };
        let sr = xf.rect_to_screen(&w.rect);
        let (mut text, px, color, pad) = match &w.kind {
            WidgetKind::Note { text, .. } => (
                text.clone(),
                16.0 * xf.scale,
                Color32::from_rgb(30, 30, 30),
                16.0 * xf.scale,
            ),
            WidgetKind::Text {
                text,
                font_size,
                color,
            } => (
                text.clone(),
                *font_size as f64 * xf.scale,
                render::color(*color),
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
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(egui::Align::Min)),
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
            match &mut dst.kind {
                WidgetKind::Note { text: t, .. } | WidgetKind::Text { text: t, .. } => *t = text,
                _ => {}
            }
        }
    }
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
