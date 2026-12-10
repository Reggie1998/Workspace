//! Image files: decoding, GPU textures and a small cache with eviction.

use std::collections::HashMap;
use std::io::Cursor;

use board_core::Storage;
use eframe::egui::{self, ColorImage, TextureFilter, TextureHandle, TextureId, TextureOptions};

/// Larger images are downscaled before upload; the file itself is never changed.
const MAX_TEXTURE_SIDE: u32 = 2048;
/// Decoding is the slow part, so spread it over frames.
const DECODES_PER_FRAME: u32 = 2;

/// An image picked, dropped or pasted, waiting to be stored and placed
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

fn decode(bytes: &[u8]) -> Option<(ColorImage, [u32; 2])> {
    let mut img = image::load_from_memory(bytes).ok()?;
    let original = [img.width(), img.height()];
    if img.width().max(img.height()) > MAX_TEXTURE_SIDE {
        img = img.resize(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let ci = ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw());
    Some((ci, original))
}

enum Entry {
    Ready {
        tex: TextureHandle,
        size: [u32; 2],
        last_used: u64,
    },
    Failed,
}

/// A texture ready to draw, with the image's original pixel size.
#[derive(Clone, Copy)]
pub struct Tex {
    pub id: TextureId,
    pub size: [u32; 2],
}

impl Tex {
    pub fn aspect(&self) -> f32 {
        self.size[0].max(1) as f32 / self.size[1].max(1) as f32
    }
}

#[derive(Default)]
pub struct TextureCache {
    map: HashMap<String, Entry>,
    decoded_this_frame: u32,
}

impl TextureCache {
    pub fn begin_frame(&mut self) {
        self.decoded_this_frame = 0;
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Forget one image (its file changed); it's decoded again on next use.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn forget(&mut self, path: &str) {
        self.map.remove(path);
    }

    /// The texture for an image file, decoding it if the per-frame budget allows.
    /// `None` means "not ready yet" (or unreadable): draw a placeholder.
    pub fn get(&mut self, ctx: &egui::Context, storage: &dyn Storage, path: &str, frame: u64) -> Option<Tex> {
        match self.map.get_mut(path) {
            Some(Entry::Ready { tex, size, last_used }) => {
                *last_used = frame;
                return Some(Tex { id: tex.id(), size: *size });
            }
            Some(Entry::Failed) => return None,
            None => {}
        }
        if self.decoded_this_frame >= DECODES_PER_FRAME {
            ctx.request_repaint();
            return None;
        }
        self.decoded_this_frame += 1;

        let entry = match storage.read(path).and_then(|b| decode(&b)) {
            Some((img, size)) => {
                let options = TextureOptions {
                    mipmap_mode: Some(TextureFilter::Linear),
                    ..TextureOptions::LINEAR
                };
                let tex = ctx.load_texture(format!("img:{path}"), img, options);
                Entry::Ready {
                    tex,
                    size,
                    last_used: frame,
                }
            }
            None => {
                log::warn!("could not decode {path}");
                Entry::Failed
            }
        };
        let out = match &entry {
            Entry::Ready { tex, size, .. } => Some(Tex { id: tex.id(), size: *size }),
            Entry::Failed => None,
        };
        self.map.insert(path.to_owned(), entry);
        out
    }

    /// Size of an image already decoded (no decoding).
    pub fn known_size(&self, path: &str) -> Option<[u32; 2]> {
        match self.map.get(path)? {
            Entry::Ready { size, .. } => Some(*size),
            Entry::Failed => None,
        }
    }

    /// Drop textures not drawn for `idle` frames (frees GPU memory).
    pub fn evict(&mut self, frame: u64, idle: u64) {
        self.map.retain(|_, e| match e {
            Entry::Ready { last_used, .. } => *last_used + idle >= frame,
            Entry::Failed => true,
        });
    }
}
