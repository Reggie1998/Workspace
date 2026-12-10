//! Image assets: decoding, GPU textures and a small cache with eviction.

use std::collections::HashMap;
use std::io::Cursor;

use board_core::{AssetId, ProjectId, Storage, storage::keys};
use eframe::egui::{self, ColorImage, TextureFilter, TextureHandle, TextureId, TextureOptions};

/// Larger images are downscaled before upload; the original bytes stay untouched in storage.
const MAX_TEXTURE_SIDE: u32 = 2048;
/// Decoding is the slow part, so spread it over frames.
const DECODES_PER_FRAME: u32 = 2;

/// An image picked, dropped or pasted, waiting to be placed on the board
/// (the web reads files asynchronously, so imports are queued).
pub struct PendingImport {
    pub name: String,
    pub bytes: Vec<u8>,
    /// Where to put it, in screen points. `None`: at the pointer, else the view centre.
    pub at: Option<eframe::egui::Pos2>,
    /// Came from Ctrl+V (placed at the pointer rather than a drop point).
    pub paste: bool,
}

pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut img = image::load_from_memory(bytes).ok()?;
    if img.width().max(img.height()) > MAX_TEXTURE_SIDE {
        img = img.resize(
            MAX_TEXTURE_SIDE,
            MAX_TEXTURE_SIDE,
            image::imageops::FilterType::Triangle,
        );
    }
    let rgba = img.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

enum Entry {
    Ready { tex: TextureHandle, last_used: u64 },
    Failed,
}

#[derive(Default)]
pub struct TextureCache {
    map: HashMap<(ProjectId, AssetId), Entry>,
    decoded_this_frame: u32,
}

impl TextureCache {
    pub fn begin_frame(&mut self) {
        self.decoded_this_frame = 0;
    }

    /// The texture for an asset, decoding it if the per-frame budget allows.
    /// `None` means "not ready yet" (or broken): draw a placeholder.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        storage: &dyn Storage,
        project: ProjectId,
        asset: AssetId,
        frame: u64,
    ) -> Option<TextureId> {
        match self.map.get_mut(&(project, asset)) {
            Some(Entry::Ready { tex, last_used }) => {
                *last_used = frame;
                return Some(tex.id());
            }
            Some(Entry::Failed) => return None,
            None => {}
        }
        if self.decoded_this_frame >= DECODES_PER_FRAME {
            ctx.request_repaint();
            return None;
        }
        self.decoded_this_frame += 1;

        let entry = match storage
            .read(&keys::asset(project, asset))
            .and_then(|b| decode(&b))
        {
            Some(img) => {
                let options = TextureOptions {
                    mipmap_mode: Some(TextureFilter::Linear),
                    ..TextureOptions::LINEAR
                };
                let tex = ctx.load_texture(format!("asset-{asset}"), img, options);
                Entry::Ready {
                    tex,
                    last_used: frame,
                }
            }
            None => {
                log::warn!("could not decode image asset {asset}");
                Entry::Failed
            }
        };
        let id = match &entry {
            Entry::Ready { tex, .. } => Some(tex.id()),
            Entry::Failed => None,
        };
        self.map.insert((project, asset), entry);
        id
    }

    /// Drop textures not drawn for `idle` frames (frees GPU memory).
    pub fn evict(&mut self, frame: u64, idle: u64) {
        self.map.retain(|_, e| match e {
            Entry::Ready { last_used, .. } => *last_used + idle >= frame,
            Entry::Failed => true,
        });
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
}
