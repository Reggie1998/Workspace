//! Getting images (and text) onto the board the way Obsidian does: paste and drag-and-drop.
//!
//! egui covers part of this: Ctrl+V gives `Event::Paste` (text) or `Event::PasteImage`
//! (on desktop), and dropped files arrive in `raw.dropped_files`. This module fills the gaps:
//! * Desktop: files copied in Explorer (Ctrl+V yields no egui event for those).
//! * Desktop and web: the cursor position at drop time. The OS sends no mouse moves while
//!   dragging a file, so egui's pointer position is stale by then.
//! * Web: pasting images (egui's web paste handler only reads text).

use std::io::Cursor;

use eframe::egui::ColorImage;
#[cfg(not(target_arch = "wasm32"))]
use eframe::egui::{self, Pos2};

/// Encode a clipboard image as PNG, so pasted images are stored like any other image file.
pub fn encode_png(img: &ColorImage) -> Option<Vec<u8>> {
    let [w, h] = img.resolution();
    let mut rgba = Vec::with_capacity(w * h * 4);
    for px in img.pixels() {
        rgba.extend_from_slice(&px.to_srgba_unmultiplied());
    }
    let buf = image::RgbaImage::from_raw(w as u32, h as u32, rgba)?;
    let mut out = Cursor::new(Vec::new());
    buf.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

#[cfg(not(target_arch = "wasm32"))]
pub fn is_image_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

// ------------------------------------------------------------------ desktop

/// Files currently on the clipboard (e.g. after "Copy" in Explorer).
#[cfg(not(target_arch = "wasm32"))]
pub fn clipboard_files() -> Vec<std::path::PathBuf> {
    arboard::Clipboard::new()
        .and_then(|mut c| c.get().file_list())
        .unwrap_or_default()
}

/// Cursor position inside the window in egui points, asked from the OS.
#[cfg(windows)]
pub fn os_cursor_pos(ctx: &egui::Context) -> Option<Pos2> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos only writes into the POINT we pass.
    if unsafe { GetCursorPos(&mut p) } == 0 {
        return None;
    }
    let inner = ctx.input(|i| i.viewport().inner_rect)?;
    let ppp = ctx.pixels_per_point();
    let screen = egui::pos2(p.x as f32 / ppp, p.y as f32 / ppp);
    Some(egui::pos2(screen.x - inner.min.x, screen.y - inner.min.y))
}

#[cfg(all(not(windows), not(target_arch = "wasm32")))]
pub fn os_cursor_pos(_ctx: &egui::Context) -> Option<Pos2> {
    None
}

/// Spots a Ctrl+V keypress on Windows. egui swallows Ctrl+V and only reports it when
/// the clipboard holds text or an image, so a copied *file* would otherwise go unnoticed.
#[cfg(windows)]
#[derive(Default)]
pub struct PasteKeyWatch {
    was_down: bool,
}

#[cfg(windows)]
impl PasteKeyWatch {
    /// True on the first frame Ctrl+V is held while the window has focus.
    pub fn pressed(&mut self, ctx: &egui::Context) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        let (focused, command) = ctx.input(|i| (i.focused, i.modifiers.command));
        // SAFETY: plain query of the keyboard state.
        let v_down = unsafe { GetAsyncKeyState(b'V' as i32) } as u16 & 0x8000 != 0;
        let down = focused && command && v_down;
        let edge = down && !self.was_down;
        self.was_down = down;
        edge
    }
}

// ------------------------------------------------------------------ web

#[cfg(target_arch = "wasm32")]
pub use web::WebHooks;

#[cfg(target_arch = "wasm32")]
mod web {
    use std::sync::{Arc, Mutex};

    use eframe::egui::{self, Pos2};
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::Closure;

    use crate::images::PendingImport;

    /// Browser listeners egui doesn't provide: image paste, and where a drop happened.
    pub struct WebHooks {
        last_drop: Arc<Mutex<Option<Pos2>>>,
    }

    impl WebHooks {
        pub fn install(queue: Arc<Mutex<Vec<PendingImport>>>, ctx: egui::Context) -> Self {
            let last_drop = Arc::new(Mutex::new(None));
            let Some(window) = web_sys::window() else {
                return Self { last_drop };
            };

            // Capture phase on window: runs before egui's own (text-only) paste handler,
            // and we don't stop the event, so egui still gets any text.
            let paste_ctx = ctx.clone();
            let on_paste =
                Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
                    let Some(items) = e.clipboard_data().map(|d| d.items()) else {
                        return;
                    };
                    for i in 0..items.length() {
                        let Some(item) = items.get(i) else { continue };
                        if item.kind() == "file"
                            && item.type_().starts_with("image/")
                            && let Ok(Some(file)) = item.get_as_file()
                        {
                            read_file(file, queue.clone(), paste_ctx.clone(), None, true);
                        }
                    }
                });
            let _ = window.add_event_listener_with_callback_and_bool(
                "paste",
                on_paste.as_ref().unchecked_ref(),
                true,
            );
            on_paste.forget(); // lives as long as the page

            let drop_pos = last_drop.clone();
            let drop_ctx = ctx;
            let on_drop = Closure::<dyn FnMut(web_sys::DragEvent)>::new(move |e: web_sys::DragEvent| {
                let zoom = drop_ctx.zoom_factor();
                *drop_pos.lock().unwrap() =
                    Some(egui::pos2(e.client_x() as f32 / zoom, e.client_y() as f32 / zoom));
            });
            let _ = window.add_event_listener_with_callback_and_bool(
                "drop",
                on_drop.as_ref().unchecked_ref(),
                true,
            );
            on_drop.forget();

            Self { last_drop }
        }

        /// Where the last drop happened (canvas fills the page, so client coords = egui points).
        pub fn take_drop_pos(&self) -> Option<Pos2> {
            self.last_drop.lock().unwrap().take()
        }
    }

    pub fn read_file(
        file: web_sys::File,
        queue: Arc<Mutex<Vec<PendingImport>>>,
        ctx: egui::Context,
        at: Option<Pos2>,
        paste: bool,
    ) {
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await {
                Ok(buf) => {
                    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                    queue.lock().unwrap().push(PendingImport {
                        name: file.name(),
                        bytes,
                        at,
                        paste,
                    });
                    ctx.request_repaint();
                }
                Err(e) => log::warn!("could not read pasted file: {e:?}"),
            }
        });
    }
}
