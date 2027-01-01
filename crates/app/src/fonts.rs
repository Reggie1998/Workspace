//! The app's text and code fonts, chosen by name in `config.json` and loaded from
//! the fonts installed on the computer.
//!
//! The chosen font goes first in its family; egui's built-in fonts stay behind it
//! as fallbacks, and the system font provider still finds anything neither has
//! (emoji, CJK, symbols).

use std::sync::Arc;

use eframe::egui::{FontData, FontDefinitions, FontFamily};
use crate::theme::add_bold;
use fontique::{Collection, CollectionOptions, FontStyle, FontWeight, FontWidth};

/// Fonts made for reading that computers tend to have, for the menu.
const READABLE: [&str; 12] = [
    "Lato", "Segoe UI", "Inter", "Atkinson Hyperlegible", "Verdana", "Calibri", "Tahoma", "Trebuchet MS", "Open Sans", "Roboto", "Georgia",
    "Sitka Text",
];

static CHOICES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();

/// The ones that are installed, once fonts have been loaded.
pub fn choices() -> &'static [&'static str] {
    CHOICES.get().map_or(&[], Vec::as_slice)
}

/// Font definitions with `text` and `code` (installed font family names) in front.
/// An empty or unknown name keeps egui's built-in font for that family.
///
/// Enumerating the system fonts takes a moment, so call this on a background
/// thread while the window starts up.
pub fn load(text: &str, code: &str) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let wanted = [(text, FontFamily::Proportional), (code, FontFamily::Monospace)];
    if wanted.iter().all(|(name, _)| name.trim().is_empty()) {
        add_bold(&mut defs, None);
        return defs;
    }
    let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    CHOICES.get_or_init(|| READABLE.into_iter().filter(|n| collection.family_by_name(n).is_some()).collect());
    let mut bold = None;
    for (name, family) in wanted {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let Some(info) = collection.family_by_name(name) else {
            log::warn!("font {name:?} is not installed; keeping the built-in {family:?} font");
            continue;
        };
        // The regular upright face, not the first one the family happens to list.
        let Some(face) = info.match_font(FontWidth::NORMAL, FontStyle::Normal, FontWeight::NORMAL, false) else {
            continue;
        };
        let Some(blob) = face.load(None) else {
            log::warn!("could not read the font file for {name:?}");
            continue;
        };
        log::info!("{family:?} font: {name}");
        if family == FontFamily::Proportional
            && let Some(face) = info.match_font(FontWidth::NORMAL, FontStyle::Normal, FontWeight::BOLD, false)
            && let Some(blob) = face.load(None)
        {
            let name = format!("{name} bold");
            defs.font_data.insert(name.clone(), Arc::new(FontData::from_blob(Arc::new(blob), face.index())));
            bold = Some(name);
        }
        defs.font_data.insert(name.to_owned(), Arc::new(FontData::from_blob(Arc::new(blob), face.index())));
        defs.families.entry(family).or_default().insert(0, name.to_owned());
    }
    add_bold(&mut defs, bold);
    defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_empty_names_keep_the_built_in_fonts() {
        let built_in = FontDefinitions::default();
        let defs = load("No Such Font 4821", "");
        assert_eq!(defs.families[&FontFamily::Proportional], built_in.families[&FontFamily::Proportional]);
        assert_eq!(defs.families[&FontFamily::Monospace], built_in.families[&FontFamily::Monospace]);
    }
}
