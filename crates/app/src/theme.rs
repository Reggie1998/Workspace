//! The app's colours and how its widgets look: plain greys, with text light enough to read
//! on all of them, but not so light that it glares.

use eframe::egui::{self, Color32, FontDefinitions, FontFamily, TextStyle, epaint::FontColorTransferFunction};

use crate::reading::look;

/// The sidebar, and the boxes on it.
pub const SIDE: Color32 = Color32::from_gray(17);
pub const BOX: Color32 = Color32::from_gray(27);
pub const BOX_HEAD: Color32 = Color32::from_gray(43);
pub const BOX_EDGE: Color32 = Color32::from_gray(76);
pub const BOX_EDGE_OPEN: Color32 = Color32::from_gray(143);
/// Notes and tasks, as pages.
pub const PAGE: Color32 = Color32::from_gray(28);
/// Panels; bars on them; and what's written in.
pub const PANEL: Color32 = Color32::from_gray(28);
pub const BAR: Color32 = Color32::from_gray(39);
pub const WELL: Color32 = Color32::from_gray(19);
/// Lines between things, around things, and around what's written in.
pub const LINE: Color32 = Color32::from_rgb(58, 59, 63);
pub const EDGE: Color32 = Color32::from_rgb(90, 92, 98);
pub const FIELD: Color32 = Color32::from_rgb(108, 110, 117);

/// Text, as light as the user likes it; what's beside the point; and code.
pub fn text() -> Color32 {
    Color32::from_gray(look().ink)
}
pub fn muted() -> Color32 {
    Color32::from_gray((f32::from(look().ink) * 0.85) as u8)
}
pub fn code() -> Color32 {
    Color32::from_gray((f32::from(look().ink) * 0.96) as u8)
}
/// Bold text and titles: a touch lighter.
pub fn strong() -> Color32 {
    Color32::from_gray(look().ink.saturating_add(14))
}

/// What's selected, what you said, and the button that sends it.
pub const SELECTED: Color32 = Color32::from_rgb(47, 98, 181);
pub const YOU: Color32 = Color32::from_rgb(43, 74, 125);
pub const SEND: Color32 = Color32::from_rgb(63, 116, 196);

/// Something is at work: a ring of dots that goes round in steps. (egui's own spinner has
/// the whole window drawn 60 times a second, which typing then has to wait for when the
/// graphics card is busy with something else.)
pub fn busy(ui: &mut egui::Ui, size: f32, color: Color32) {
    const DOTS: u32 = 8;
    let (rect, r) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    r.widget_info(|| egui::WidgetInfo::new(egui::Role::ProgressIndicator));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let (time, watched) = ui.input(|i| (i.time, i.focused));
    let per_second = if watched { f64::from(DOTS) } else { 2.0 };
    let step = (time * per_second).floor();
    for i in 0..DOTS {
        let turn = (step as u64 % u64::from(DOTS)) as u32;
        let age = (turn + DOTS - i) % DOTS;
        let angle = i as f32 / DOTS as f32 * std::f32::consts::TAU;
        let fade = 1.0 - age as f32 / DOTS as f32 * 0.85;
        ui.painter().circle_filled(rect.center() + egui::Vec2::angled(angle) * (size * 0.5 - 1.5), size * 0.11, color.gamma_multiply(fade));
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(((step + 1.0) / per_second - time).max(0.02)));
}

const BOLD: &str = "bold";

/// The text font's bold face. (`strong()` only makes text whiter.)
pub fn bold() -> FontFamily {
    FontFamily::Name(BOLD.into())
}

/// Give `bold()` a meaning: this font, then what normal text uses.
pub fn add_bold(defs: &mut FontDefinitions, face: Option<String>) {
    let normal = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    defs.families.insert(bold(), face.into_iter().chain(normal).collect());
}

pub fn setup(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    add_bold(&mut defs, None);
    ctx.set_fonts(defs); // until the chosen ones are set
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        v.panel_fill = PANEL;
        v.window_fill = BAR;
        v.extreme_bg_color = WELL;
        v.selection.bg_fill = SELECTED;
        v.selection.stroke.color = Color32::WHITE;
        v.widgets.noninteractive.bg_stroke.color = LINE;
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        for (which, size) in [(TextStyle::Small, 12.0), (TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Monospace, 13.5)] {
            if let Some(f) = style.text_styles.get_mut(&which) {
                f.size = size;
            }
        }
    });
    ink(ctx);
}

/// How light text is, and how its letters are drawn.
pub fn ink(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        v.weak_text_color = Some(muted());
        v.widgets.noninteractive.fg_stroke.color = text();
        v.widgets.inactive.fg_stroke.color = text();
        v.widgets.hovered.fg_stroke.color = strong();
        v.widgets.active.fg_stroke.color = strong();
        v.widgets.open.fg_stroke.color = text();
        // egui fits letters to pixels and thickens them, which makes them crisp: too
        // crisp to look at for long.
        v.text_options.font_hinting = !look().soft;
        v.text_options.color_transfer_function =
            if look().soft { FontColorTransferFunction::Gamma(SOFT) } else { FontColorTransferFunction::DARK_MODE_DEFAULT };
    });
}

/// How much of a letter's edge shows: 1 is as the font has it, which comes out thin.
const SOFT: f32 = 0.75;

/// Give what's written in an edge of its own, from here on in `ui`.
pub fn edged_fields(ui: &mut egui::Ui) {
    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, FIELD);
    ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::new(1.0, muted());
    let round = egui::CornerRadius::same(8);
    ui.visuals_mut().widgets.inactive.corner_radius = round;
    ui.visuals_mut().widgets.hovered.corner_radius = round;
    ui.visuals_mut().widgets.active.corner_radius = round;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let l = |c: Color32| {
            let [r, g, b, _] = egui::Rgba::from(c).to_array();
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        l(a).max(l(b)) / l(a).min(l(b))
    }

    /// 4.5 is what small text needs to be readable; this keeps well clear of it. But more
    /// isn't better: near-white on near-black (17 and up) is tiring to read.
    #[test]
    fn text_is_readable_on_everything() {
        for back in [SIDE, BOX, BOX_HEAD, PAGE, PANEL, BAR, WELL] {
            for ink in [text(), muted(), code(), crate::markdown::GOOD, crate::markdown::BAD] {
                assert!(contrast(ink, back) >= 7.0, "{ink:?} on {back:?}: {}", contrast(ink, back));
            }
        }
        for page in [PAGE, PANEL, YOU] {
            assert!(contrast(text(), page) <= 13.0, "{page:?} glares: {}", contrast(text(), page));
        }
        assert!(contrast(text(), YOU) >= 6.0 && contrast(Color32::WHITE, SELECTED) >= 4.5 && contrast(Color32::WHITE, SEND) >= 4.5);
    }
}
