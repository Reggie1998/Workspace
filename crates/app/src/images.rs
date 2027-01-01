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

/// A coarse sample of an image's pixels. Used to recognise an image this app copied
/// when it comes back as a paste, so the same file is placed instead of a duplicate.
#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub size: [usize; 2],
    samples: Vec<[u8; 4]>,
}

impl Fingerprint {
    const GRID: usize = 9;

    fn sample(size: [usize; 2], px: impl Fn(usize) -> [u8; 4]) -> Self {
        let [w, h] = size;
        let mut samples = Vec::new();
        if w > 0 && h > 0 {
            for gy in 0..Self::GRID {
                for gx in 0..Self::GRID {
                    let x = (gx * 2 + 1) * w / (Self::GRID * 2);
                    let y = (gy * 2 + 1) * h / (Self::GRID * 2);
                    samples.push(px(y * w + x));
                }
            }
        }
        Self { size, samples }
    }

    /// From unmultiplied RGBA bytes.
    pub fn of_rgba(size: [usize; 2], rgba: &[u8]) -> Self {
        Self::sample(size, |i| rgba[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]))
    }

    pub fn of_color_image(img: &ColorImage) -> Self {
        let px = img.pixels();
        Self::sample(img.resolution(), |i| px[i].to_srgba_unmultiplied())
    }

    /// From encoded image bytes (decodes the whole image).
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn of_bytes(bytes: &[u8]) -> Option<Self> {
        let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
        Some(Self::of_rgba([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
    }

    /// Same image, allowing for the small colour changes a trip through the clipboard
    /// can make (premultiplied alpha, colour profiles).
    pub fn matches(&self, other: &Self) -> bool {
        self.size == other.size
            && !self.samples.is_empty()
            && self.samples.iter().zip(&other.samples).all(|(a, b)| {
                let near = |i: usize| a[i].abs_diff(b[i]) <= 6;
                // Faint pixels lose colour precision; only compare their alpha.
                near(3) && (a[3] < 64 || (near(0) && near(1) && near(2)))
            })
    }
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
        self.get_with(ctx, path, frame, || storage.read(path))
    }

    /// The same for what `read` gives, remembered as `path`.
    pub fn get_with(&mut self, ctx: &egui::Context, path: &str, frame: u64, read: impl FnOnce() -> Option<Vec<u8>>) -> Option<Tex> {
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

        let entry = match read().and_then(|b| decode(&b)) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A gradient with some see-through pixels.
    fn sample_rgba(w: usize, h: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                let a = if x < w / 4 { 40 } else if x < w / 2 { 160 } else { 255 };
                v.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, 90, a]);
            }
        }
        v
    }

    #[test]
    fn fingerprint_survives_egui_premultiplied_round_trip() {
        let (w, h) = (300, 200);
        let rgba = sample_rgba(w, h);
        let print = Fingerprint::of_rgba([w, h], &rgba);
        let img = ColorImage::from_rgba_unmultiplied([w, h], &rgba);
        assert!(print.matches(&Fingerprint::of_color_image(&img)));
        // Through PNG, as a web paste arrives.
        let png = crate::media::encode_png(&img).unwrap();
        assert!(print.matches(&Fingerprint::of_bytes(&png).unwrap()));
    }

    #[test]
    fn fingerprint_tells_images_apart() {
        let rgba = sample_rgba(300, 200);
        let print = Fingerprint::of_rgba([300, 200], &rgba);
        let mut other = rgba.clone();
        for px in other.chunks_mut(4) {
            px[2] = 200;
        }
        assert!(!print.matches(&Fingerprint::of_rgba([300, 200], &other)));
        assert!(!print.matches(&Fingerprint::of_rgba([200, 300], &rgba)));
    }

    /// Copies an image through the real system clipboard the way egui does on Ctrl+C,
    /// reads it back the way egui does on Ctrl+V, and checks it's recognised. Restores
    /// any text that was on the clipboard. Run with `cargo test -- --ignored`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "uses the system clipboard"]
    fn system_clipboard_round_trip() {
        let (w, h) = (300, 200);
        let rgba = sample_rgba(w, h);
        let print = Fingerprint::of_rgba([w, h], &rgba);
        let img = ColorImage::from_rgba_unmultiplied([w, h], &rgba);

        let mut cb = arboard::Clipboard::new().unwrap();
        let saved = cb.get_text().ok();
        let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_srgba_unmultiplied()).collect();
        cb.set_image(arboard::ImageData { width: w, height: h, bytes: bytes.into() }).unwrap();
        let back = cb.get_image().unwrap();
        // Other apps see a plain image: no text alongside it.
        let has_text = cb.get_text().is_ok();
        if let Some(t) = saved {
            let _ = cb.set_text(t);
        }
        assert!(!has_text);
        let pasted = ColorImage::from_rgba_unmultiplied([back.width, back.height], &back.bytes);
        assert!(print.matches(&Fingerprint::of_color_image(&pasted)));
    }
}
