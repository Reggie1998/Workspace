//! How text looks, and the menu to adjust it.
//!
//! The defaults follow what's known to be comfortable on a dark screen: text that is
//! light but not white (strong contrast glows, more so with astigmatism), lines far
//! enough apart that they don't read as stripes, and letters with soft edges. They come
//! out close to Obsidian's own: #dadada on #1c1c1c, line height 1.5.

use std::cell::Cell;

use eframe::egui::{self, Color32, RichText};

use crate::app::WorkspaceApp;

/// Adjustable, and saved with the app's settings.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Look {
    /// What's read: notes, tasks and conversations (points).
    pub size: f32,
    /// From one line to the next, in text sizes.
    pub lines: f32,
    /// Extra room between letters, in hundredths of the text size.
    pub letters: f32,
    /// How light text is (a grey).
    pub ink: u8,
    /// Letters as the font draws them, not fitted to pixels and thickened.
    pub soft: bool,
    /// The whole app's size.
    pub zoom: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self { size: 17.0, lines: 1.5, letters: 0.0, ink: 218, soft: true, zoom: 1.0 }
    }
}

const SIZES: std::ops::RangeInclusive<f32> = 13.0..=26.0;
const LINES: std::ops::RangeInclusive<f32> = 1.2..=2.0;
const LETTERS: std::ops::RangeInclusive<f32> = 0.0..=8.0;
const INKS: std::ops::RangeInclusive<u8> = 185..=245;
const ZOOMS: std::ops::RangeInclusive<f32> = 0.7..=2.0;

impl Look {
    /// Settings files can be edited by hand.
    fn sane(self) -> Self {
        let keep = |v: f32, r: std::ops::RangeInclusive<f32>, or: f32| if v.is_finite() { v.clamp(*r.start(), *r.end()) } else { or };
        let d = Self::default();
        Self {
            size: keep(self.size, SIZES, d.size),
            lines: keep(self.lines, LINES, d.lines),
            letters: keep(self.letters, LETTERS, d.letters),
            ink: self.ink.clamp(*INKS.start(), *INKS.end()),
            soft: self.soft,
            zoom: keep(self.zoom, ZOOMS, d.zoom),
        }
    }
}

thread_local! {
    // All drawing happens on one thread, and everything that draws text needs this.
    static LOOK: Cell<Look> = Cell::new(Look::default());
}

pub fn look() -> Look {
    LOOK.get()
}

/// Use `look` from here on (except its zoom, which egui also changes by itself).
pub fn apply(ctx: &egui::Context, look: Look) {
    LOOK.set(look.sane());
    crate::theme::ink(ctx);
}

/// The size of what's read.
pub fn body() -> f32 {
    look().size
}

/// From one line to the next, for text of this size. Headings need less, and so do
/// tables, where the grid keeps rows apart.
pub fn row(size: f32) -> f32 {
    let Look { size: body, lines, .. } = look();
    let lines = if size > body * 1.15 {
        lines.min(1.25)
    } else if size < body {
        lines.min(1.35)
    } else {
        lines
    };
    (size * lines).round()
}

/// Extra room after each letter, for text of this size.
pub fn letters(size: f32) -> f32 {
    size * look().letters / 100.0
}

/// Text to read, of this size.
pub fn prose(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).line_height(Some(row(size))).extra_letter_spacing(letters(size))
}

/// The same, for text put together in a layout job.
pub fn format(font: egui::FontId, size: f32, color: Color32) -> egui::TextFormat {
    egui::TextFormat { font_id: font, color, line_height: Some(row(size)), extra_letter_spacing: letters(size), ..Default::default() }
}

impl WorkspaceApp {
    /// "Aa": everything about how text looks. Changes show at once.
    pub fn look_menu(&mut self, ui: &mut egui::Ui) {
        let mut l = look();
        l.zoom = ui.ctx().zoom_factor();
        let was = l;
        ui.set_width(330.0);
        ui.spacing_mut().slider_width = 130.0;
        egui::Grid::new("look").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
            ui.label("Text size").on_hover_text("Notes, tasks and conversations");
            ui.add(egui::Slider::new(&mut l.size, SIZES).step_by(0.5));
            ui.end_row();
            ui.label("Line spacing");
            ui.add(egui::Slider::new(&mut l.lines, LINES).step_by(0.05).fixed_decimals(2));
            ui.end_row();
            ui.label("Letter spacing");
            ui.add(egui::Slider::new(&mut l.letters, LETTERS).step_by(0.5).fixed_decimals(1).suffix("%"));
            ui.end_row();
            ui.label("Text brightness").on_hover_text("Less is easier on the eyes, more stands out better");
            ui.add(egui::Slider::new(&mut l.ink, INKS).custom_formatter(|v, _| format!("{:.0}%", v / 255.0 * 100.0)));
            ui.end_row();
            ui.label("Letter edges");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut l.soft, true, "Soft");
                ui.selectable_value(&mut l.soft, false, "Sharp");
            });
            ui.end_row();
            ui.label("Whole app").on_hover_text("Ctrl and +, − or 0");
            ui.horizontal(|ui| {
                // (Not a slider: it would move from under the pointer.)
                if ui.button("Smaller").clicked() {
                    l.zoom = (l.zoom - 0.1).max(*ZOOMS.start());
                }
                ui.label(format!("{:.0}%", l.zoom * 100.0));
                if ui.button("Larger").clicked() {
                    l.zoom = (l.zoom + 0.1).min(*ZOOMS.end());
                }
            });
            ui.end_row();
        });
        #[cfg(not(target_arch = "wasm32"))]
        self.font_choice(ui);
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add_enabled(l != Look::default(), egui::Button::new("Back to normal")).clicked() {
                l = Look::default();
            }
        });
        if l != was {
            if l.zoom != was.zoom {
                ui.ctx().set_zoom_factor(l.zoom);
            }
            self.set_look(ui.ctx(), l);
        }
    }

    pub fn set_look(&mut self, ctx: &egui::Context, l: Look) {
        apply(ctx, l);
        self.text_cache = Default::default(); // it's laid out, and its letters drawn, the old way
        self.config.look = look();
        self.look_saved = false;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn font_choice(&mut self, ui: &mut egui::Ui) {
        let choices = crate::fonts::choices();
        if choices.is_empty() {
            return;
        }
        ui.separator();
        ui.label(RichText::new("Font").color(crate::theme::muted()));
        ui.horizontal_wrapped(|ui| {
            for name in choices {
                let on = self.config.text_font == *name;
                if ui.selectable_label(on, *name).clicked() && !on {
                    self.config.text_font = (*name).to_owned();
                    self.look_saved = false;
                    self.load_fonts(ui.ctx());
                }
            }
        });
    }

    /// Read the chosen fonts, in the background: it takes a moment.
    #[cfg(not(target_arch = "wasm32"))]
    fn load_fonts(&self, ctx: &egui::Context) {
        let (text, code) = (self.config.text_font.clone(), self.config.code_font.clone());
        let (ctx, to) = (ctx.clone(), self.new_fonts.clone());
        std::thread::spawn(move || {
            let defs = crate::fonts::load(&text, &code);
            *to.lock().unwrap_or_else(|e| e.into_inner()) = Some((text, defs));
            ctx.request_repaint();
        });
    }

    /// Once a frame: fonts that were read, the app's size (the keyboard changes it too),
    /// and saving it all once nothing is being dragged.
    pub fn keep_look(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let new = self.new_fonts.lock().unwrap_or_else(|e| e.into_inner()).take();
            // (One clicked past while it loaded isn't wanted any more.)
            if let Some((_, defs)) = new.filter(|(name, _)| *name == self.config.text_font) {
                ctx.set_fonts(defs);
                self.text_cache = Default::default();
            }
        }
        let zoom = ctx.zoom_factor();
        if zoom != self.config.look.zoom {
            self.config.look.zoom = zoom;
            self.look_saved = false;
        }
        if !self.look_saved && !ctx.input(|i| i.pointer.any_down()) {
            self.look_saved = true;
            crate::save_config(&self.config);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_a_file_are_kept_within_reason() {
        let l: Look = serde_json::from_str(r#"{"size": 900, "lines": 0.1, "ink": 3}"#).unwrap();
        let l = l.sane();
        assert_eq!((l.size, l.lines, l.ink, l.zoom), (26.0, 1.2, 185, 1.0));
        assert_eq!(Look::default().sane(), Look::default());
    }

    #[test]
    fn lines_are_apart_by_what_they_are() {
        assert_eq!(row(17.0), 26.0); // what's read
        assert!(row(27.0) / 27.0 < 1.3); // headings
        assert!(row(16.0) / 16.0 < 1.4); // tables
    }
}
