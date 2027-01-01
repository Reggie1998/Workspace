//! Images in the chat: small ones on a chip (attached to a message, or sent with it), and
//! a large view of one over the app.

use eframe::egui::{self, Color32, RichText, Sense, Stroke, vec2};
use std::path::PathBuf;

use crate::app::WorkspaceApp;
use crate::claude::Attached;
use crate::explorer::LOWER;
use crate::images::Tex;
use crate::theme;

/// Where an image comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Vault(String),
    /// Anywhere on disk, and what it's remembered as.
    Disk { file: PathBuf, key: String },
}

/// The image that's open large.
pub struct Preview {
    pub title: String,
    pub source: Source,
    /// As large as the window allows.
    pub big: bool,
    /// What to write in again afterwards.
    pub back_to: Option<egui::Id>,
}

/// A short name for an image, unlike those `taken`. Pasted ones are numbered, as what
/// they're called on disk is only the time.
pub fn image_name(path: &str, taken: &[String]) -> String {
    const PASTED: &str = "Pasted image";
    let stem: String = board_core::storage::stem(path).chars().filter(|c| !"[]|".contains(*c)).collect();
    if stem.starts_with(PASTED) {
        let last = taken.iter().filter_map(|t| t.strip_prefix(PASTED)?.trim().parse::<u32>().ok()).max();
        return format!("{PASTED} {}", last.unwrap_or(0) + 1);
    }
    let numbered = (2..).map(|n| format!("{stem} ({n})"));
    std::iter::once(stem.clone()).chain(numbered).find(|n| !taken.contains(n)).unwrap_or(stem)
}

/// An image in a message that was sent: what it links to, and the name it was given.
#[derive(Debug, PartialEq)]
pub struct Sent {
    pub target: String,
    pub name: Option<String>,
}

/// The text of a message, and the images that come after it.
pub fn split_images(text: &str) -> (&str, Vec<Sent>) {
    let (mut text, mut images) = (text.trim_end(), Vec::new());
    while let Some(inner) = text.strip_suffix("]]")
        && let Some(at) = inner.rfind("![[")
    {
        let (target, name) = inner[at + 3..].split_once('|').map_or((&inner[at + 3..], None), |(t, n)| (t, Some(n)));
        if target.contains("]]") || !board_core::canvas_file::is_image_path(target) {
            break;
        }
        let name = name.filter(|n| !n.starts_with(|c: char| c.is_ascii_digit())); // (a size: `|300`)
        images.insert(0, Sent { target: target.to_owned(), name: name.map(str::to_owned) });
        text = text[..at].trim_end();
    }
    (text, images)
}

/// Fill `rect` with an image; what doesn't fit is cut off evenly.
pub fn cover(ui: &egui::Ui, rect: egui::Rect, t: Tex, round: u8) {
    let (want, has) = (rect.aspect_ratio(), t.aspect());
    let part = if has > want { vec2(want / has, 1.0) } else { vec2(1.0, has / want) };
    let uv = egui::Rect::from_center_size(egui::pos2(0.5, 0.5), part);
    egui::Image::new((t.id, rect.size())).uv(uv).corner_radius(round).paint_at(ui, rect);
}

fn cross(p: &egui::Painter, c: egui::Pos2, s: f32, ink: Color32) {
    let line = Stroke::new(1.5, ink);
    p.line_segment([c + vec2(-s, -s), c + vec2(s, s)], line);
    p.line_segment([c + vec2(-s, s), c + vec2(s, -s)], line);
}

#[derive(Default)]
pub struct Clicked {
    pub open: bool,
    pub remove: bool,
}

/// A small picture with its name, to click; with a cross to take it away again.
pub fn chip(ui: &mut egui::Ui, tex: Option<Tex>, name: &str, removable: bool) -> Clicked {
    const H: f32 = 28.0;
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), egui::FontId::proportional(13.5), theme::text());
    job.wrap = egui::text::TextWrapping::truncate_at_width(180.0);
    let text = ui.painter().layout_job(job);
    let end = if removable { 26.0 } else { 10.0 };
    let (rect, all) = ui.allocate_exact_size(vec2(5.0 + 30.0 + 8.0 + text.size().x + end, H), Sense::hover());
    let (body, x) = rect.split_left_right_at_x(if removable { rect.right() - 24.0 } else { rect.right() });
    let r = ui.interact(body, all.id.with("open"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    let p = ui.painter();
    p.rect(rect, 6.0, Color32::from_gray(if r.hovered() { 66 } else { 52 }), Stroke::new(1.0, theme::FIELD), egui::StrokeKind::Inside);
    let small = egui::Rect::from_min_size(rect.min + vec2(5.0, 5.0), vec2(30.0, H - 10.0));
    p.rect_filled(small, 3.0, theme::WELL);
    if let Some(t) = tex {
        cover(ui, small, t, 3);
    }
    p.galley(egui::pos2(small.right() + 8.0, rect.center().y - text.size().y / 2.0 + LOWER), text, theme::text());
    let mut out = Clicked { open: r.clicked(), remove: false };
    if removable {
        let r = ui.interact(x, all.id.with("remove"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Remove {name}")));
        cross(ui.painter(), x.center() - vec2(1.0, 0.0), 3.5, if r.hovered() { Color32::WHITE } else { theme::muted() });
        out.remove = r.on_hover_text("Remove").clicked();
    }
    out
}

/// A button that's only a drawing.
fn icon(ui: &mut egui::Ui, name: &str, draw: impl FnOnce(&egui::Painter, egui::Pos2, Color32)) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if r.hovered() {
        ui.painter().rect_filled(rect, 5.0, Color32::from_gray(66));
    }
    draw(ui.painter(), rect.center(), if r.hovered() { Color32::WHITE } else { theme::text() });
    r.on_hover_text(name).clicked()
}

/// Write in `id`. (Asking again for what it has would let go of the arrow keys for a frame.)
pub fn focus(ctx: &egui::Context, id: egui::Id) {
    if !ctx.memory(|m| m.has_focus(id)) {
        ctx.memory_mut(|m| m.request_focus(id));
    }
}

impl WorkspaceApp {
    fn preview_texture(&mut self, ctx: &egui::Context, s: &Source) -> Option<Tex> {
        match s {
            Source::Vault(path) => self.textures.get(ctx, &*self.storage, path, self.frame),
            Source::Disk { file, key } => self.textures.get_with(ctx, key, self.frame, || std::fs::read(file).ok()),
        }
    }

    /// The images of a message, as chips. Says which was asked to be taken away.
    pub fn image_chips(&mut self, ui: &mut egui::Ui, images: &[Attached], removable: bool, back_to: Option<egui::Id>) -> Option<usize> {
        let mut gone = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for (i, Attached { path, name }) in images.iter().enumerate() {
                let source = Source::Vault(path.clone());
                let tex = self.preview_texture(ui.ctx(), &source);
                let c = ui.push_id(i, |ui| chip(ui, tex, name, removable)).inner;
                if c.open {
                    self.preview = Some(Preview { title: name.clone(), source, big: false, back_to });
                }
                if c.remove {
                    gone = Some(i);
                }
            }
        });
        gone
    }

    /// The large view, if an image is open in it. Escape, the cross and a click beside it close it.
    pub fn show_preview(&mut self, ctx: &egui::Context) {
        // (Right after, egui doesn't let anything under it have the keyboard yet.)
        if let Some((id, n)) = self.write_on.take() {
            focus(ctx, id);
            self.write_on = (n > 1).then_some((id, n - 1));
            ctx.request_repaint();
        }
        let Some(mut p) = self.preview.take() else { return };
        let tex = self.preview_texture(ctx, &p.source);
        const HEAD: f32 = 42.0;
        const EDGE: f32 = 12.0;
        let screen = ctx.content_rect().size();
        let most = if p.big { screen - vec2(32.0, 32.0) } else { screen * vec2(0.72, 0.8) };
        let room = (most - vec2(2.0 * EDGE, HEAD + EDGE)).max(vec2(80.0, 80.0));
        let size = tex.map(|t| {
            // Its own size, if there's room for it.
            let own = vec2(t.size[0].max(1) as f32, t.size[1].max(1) as f32) / ctx.pixels_per_point();
            own * (room.x / own.x).min(room.y / own.y).min(if p.big { 4.0 } else { 1.0 })
        });
        let mut close = false;
        let look = egui::Frame::new().fill(theme::BAR).stroke(Stroke::new(1.0, theme::FIELD)).corner_radius(10);
        let modal = egui::Modal::new(egui::Id::unique("image-preview")).frame(look).backdrop_color(Color32::from_black_alpha(170));
        let shown = modal.show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
            let wide = size.map_or(0.0, |s| s.x).max(300.0) + 2.0 * EDGE;
            ui.set_width(wide);
            ui.allocate_ui_with_layout(vec2(wide, HEAD), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                close = icon(ui, "Close", |p, c, ink| cross(p, c, 4.5, ink));
                let name = if p.big { "Smaller" } else { "As large as it fits" };
                if icon(ui, name, |p, c, ink| {
                    for s in [1.0, -1.0] {
                        let (tip, line) = (c + vec2(5.0 * s, -5.0 * s), Stroke::new(1.5, ink));
                        p.line_segment([c + vec2(1.5 * s, -1.5 * s), tip], line);
                        p.line_segment([tip, tip - vec2(4.5 * s, 0.0)], line);
                        p.line_segment([tip, tip + vec2(0.0, 4.5 * s)], line);
                    }
                }) {
                    p.big = !p.big;
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space(EDGE + 2.0);
                    ui.add(egui::Label::new(RichText::new(&p.title).size(15.0).family(theme::bold()).color(theme::text())).truncate().selectable(false));
                });
            });
            ui.vertical_centered(|ui| match (tex, size) {
                (Some(t), Some(size)) => {
                    let r = ui.add(egui::Image::new((t.id, size)).corner_radius(4).sense(Sense::click()));
                    r.context_menu(|ui| {
                        if ui.button("Show in Explorer").clicked() {
                            match &p.source {
                                Source::Vault(path) => self.reveal_on_disk(self.full_path(path)),
                                Source::Disk { file, .. } => self.reveal_on_disk(file.clone()),
                            }
                            ui.close();
                        }
                    });
                }
                _ => {
                    ui.label(RichText::new("This image isn't there any more, or can't be read.").color(theme::muted()));
                }
            });
            ui.add_space(EDGE);
        });
        if close || shown.should_close() {
            self.write_on = p.back_to.map(|id| (id, 2));
            ctx.request_repaint();
        } else {
            self.preview = Some(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_after_a_message() {
        let all = |t: &str| split_images(t).1.into_iter().map(|i| i.target + &i.name.map_or(String::new(), |n| format!("={n}"))).collect::<Vec<_>>().join(",");
        assert_eq!(split_images("Like this\n\n![[a b.png]] ![[x/c.JPG|300]]\n").0, "Like this");
        assert_eq!(all("Like this\n\n![[a b.png|Pasted image 1]] ![[x/c.JPG|300]]\n"), "a b.png=Pasted image 1,x/c.JPG");
        assert_eq!((split_images("![[a.png]]").0, all("![[a.png]]").as_str()), ("", "a.png"));
        assert_eq!(all("![[a.png]] is wrong"), "");
        assert_eq!(all("see ![[Note]]"), "");
        assert_eq!(all("see [[a.png]]"), "");
        assert_eq!(split_images("![[a.png]] and ![[b.png]]").0, "![[a.png]] and");
    }

    #[test]
    fn images_get_names_of_their_own() {
        let name = |p: &str, taken: &[&str]| image_name(p, &taken.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>());
        assert_eq!(name("_attachments/Pasted image 20270101175637.png", &[]), "Pasted image 1");
        assert_eq!(name("Pasted image 20270101175637.png", &["Pasted image 1", "Pasted image 4", "after"]), "Pasted image 5");
        assert_eq!(name("x/after.png", &[]), "after");
        assert_eq!(name("x/after.png", &["after", "after (2)"]), "after (3)");
        assert_eq!(name("x/a[1]|b.png", &[]), "a1b");
    }
}
