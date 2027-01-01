//! YouTube links shown as videos, on boards and in notes: a picture with a play button,
//! and on Windows a player in its place once that's pressed. Elsewhere it plays in the
//! browser.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, pos2, vec2};

use crate::images::{Tex, TextureCache};
use crate::theme;

/// A new card with just a video in it is this big, in board units.
pub const CARD: [f64; 2] = [480.0, 270.0];
/// The bar above a video that's playing.
pub const BAR: f32 = 30.0;
/// Too small to watch, or to press anything in.
const LEAST: egui::Vec2 = vec2(200.0, 112.0);

#[derive(Clone, Debug, PartialEq)]
pub struct Video {
    pub id: String,
    /// Where to start, in seconds.
    pub start: u32,
}

impl Video {
    /// The video a web address is of.
    pub fn of_link(url: &str) -> Option<Self> {
        let rest = url.strip_prefix("https://").or(url.strip_prefix("http://"))?;
        let (host, rest) = rest.split_once('/')?;
        let host = ["www.", "m.", "music."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(host);
        let rest = rest.split('#').next().unwrap_or("");
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let asked = |k: &str| query.split('&').find_map(|q| q.strip_prefix(k)?.strip_prefix('='));
        let id = match host {
            "youtu.be" => path,
            "youtube.com" | "youtube-nocookie.com" => match path.trim_end_matches('/') {
                "watch" => asked("v")?,
                p => ["shorts/", "embed/", "live/", "v/"].iter().find_map(|s| p.strip_prefix(s))?,
            },
            _ => return None,
        };
        let id = id.trim_end_matches('/');
        // (It goes into addresses and a file name.)
        let fine = id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        let start = asked("t").or(asked("start")).map_or(0, seconds);
        fine.then(|| Self { id: id.to_owned(), start })
    }

    /// The video a text is of, if its link is all there is in it.
    pub fn of_text(text: &str) -> Option<Self> {
        let t = text.trim();
        if t.len() > 300 || !t.contains("youtu") {
            return None;
        }
        let t = t.strip_prefix('<').and_then(|t| t.strip_suffix('>')).unwrap_or(t);
        let t = t.strip_prefix("![").and_then(|t| t.strip_suffix(')')).and_then(|t| t.split_once("](")).map_or(t, |(_, url)| url);
        (!t.contains(char::is_whitespace)).then(|| Self::of_link(t)).flatten()
    }

    pub fn of_widget(kind: &board_core::WidgetKind) -> Option<Self> {
        match kind {
            board_core::WidgetKind::Card { text } => Self::of_text(text),
            board_core::WidgetKind::Link { url } => Self::of_link(url.trim()),
            _ => None,
        }
    }

    pub fn url(&self) -> String {
        let at = if self.start > 0 { format!("&t={}s", self.start) } else { String::new() };
        format!("https://www.youtube.com/watch?v={}{at}", self.id)
    }
}

/// "90", "90s" and "1h2m3s".
fn seconds(t: &str) -> u32 {
    let (mut sum, mut n) = (0u32, 0u32);
    for c in t.chars() {
        let unit = match c {
            '0'..='9' => {
                n = n.saturating_mul(10).saturating_add(c as u32 - '0' as u32);
                continue;
            }
            'h' => 3600,
            'm' => 60,
            's' => 1,
            _ => return 0,
        };
        sum = sum.saturating_add(n.saturating_mul(unit));
        n = 0;
    }
    sum.saturating_add(n)
}

/// What's known of a video. Both are empty until they're there, or if they can't be had.
#[derive(Clone, Debug, Default)]
pub struct About {
    pub title: String,
    picture: Option<Vec<u8>>,
}

type Found = (String, About);

struct Playing {
    key: u64,
    #[cfg_attr(not(windows), allow(dead_code))]
    video: Video,
    /// The page or board it's on. Going elsewhere stops it.
    on: String,
    #[cfg(windows)]
    player: Option<player::Player>,
}

pub struct Videos {
    about: HashMap<String, About>,
    found: (Sender<Found>, Receiver<Found>),
    playing: Option<Playing>,
    /// Where it's shown in this frame, and the part of the window it may cover.
    spot: Option<(Rect, Rect)>,
}

impl Default for Videos {
    fn default() -> Self {
        Self { about: HashMap::new(), found: channel(), playing: None, spot: None }
    }
}

impl Videos {
    pub fn begin_frame(&mut self) {
        self.spot = None;
        while let Ok((id, a)) = self.found.1.try_recv() {
            self.about.insert(id, a);
        }
    }

    /// Its title and picture. The first time, they're fetched in the background.
    pub fn about(&mut self, ctx: &egui::Context, id: &str) -> &About {
        if !self.about.contains_key(id) {
            self.about.insert(id.to_owned(), About::default());
            #[cfg(not(target_arch = "wasm32"))]
            if !cfg!(test) || std::env::var_os("WORKSPACE_REAL_VIDEO").is_some() {
                let (id, tx, ctx) = (id.to_owned(), self.found.0.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let a = fetch::about(&id);
                    let _ = tx.send((id, a));
                    ctx.request_repaint();
                });
            }
            #[cfg(target_arch = "wasm32")]
            let _ = ctx;
        }
        &self.about[id]
    }

    #[cfg(test)]
    pub fn set_about(&mut self, id: &str, title: &str, picture: Vec<u8>) {
        self.about.insert(id.into(), About { title: title.into(), picture: Some(picture) });
    }

    pub fn picture(&mut self, ctx: &egui::Context, textures: &mut TextureCache, id: &str, frame: u64) -> Option<Tex> {
        let bytes = self.about(ctx, id).picture.as_ref()?;
        textures.get_with(ctx, &format!("video:{id}"), frame, || Some(bytes.clone()))
    }

    pub fn play(&mut self, ctx: &egui::Context, key: u64, video: Video, on: String) {
        if cfg!(windows) {
            self.stop();
            self.playing = Some(Playing {
                key,
                video,
                on,
                #[cfg(windows)]
                player: None,
            });
            ctx.request_repaint();
        } else {
            ctx.open_url(egui::OpenUrl::new_tab(video.url()));
        }
    }

    pub fn stop(&mut self) {
        self.playing = None;
    }

    pub fn is_playing(&self, key: u64) -> bool {
        self.playing.as_ref().is_some_and(|p| p.key == key)
    }

    /// The video that's playing is here in this frame, within `clip`.
    pub fn show_at(&mut self, rect: Rect, clip: Rect) {
        if rect.width() >= LEAST.x && rect.height() >= LEAST.y {
            self.spot = Some((rect, clip));
        }
    }

    /// Put the player where it was drawn. It's a window of its own on top of the app's, so
    /// it makes way for menus and the like. `on`: what's open now.
    pub fn place(&mut self, ctx: &egui::Context, frame: &eframe::Frame, on: &str) -> Result<(), String> {
        if self.playing.as_ref().is_some_and(|p| p.on != on) {
            self.stop();
        }
        let spot = self.spot.filter(|(r, clip)| {
            let seen = r.intersect(*clip);
            seen.is_positive() && !covered(ctx, seen)
        });
        #[cfg(windows)]
        if let Some(p) = &mut self.playing {
            if p.player.is_none() && spot.is_some() && !cfg!(test) | std::env::var_os("WORKSPACE_REAL_VIDEO").is_some() {
                match player::Player::new(frame, &p.video, ctx) {
                    Ok(player) => p.player = Some(player),
                    Err(e) => {
                        let url = p.video.url();
                        self.stop();
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                        return Err(format!("The video couldn't play here ({e}), so it's in your browser."));
                    }
                }
            }
            if let Some(player) = &mut p.player {
                player.place(spot, ctx.pixels_per_point());
                if ctx.input(|i| i.pointer.any_pressed()) {
                    player.give_back_keyboard();
                }
            }
        }
        #[cfg(not(windows))]
        let _ = (spot, frame);
        Ok(())
    }
}

/// Whether a menu, a window or the like is over some of `r`.
fn covered(ctx: &egui::Context, r: Rect) -> bool {
    const N: usize = 12;
    let r = r.shrink(2.0);
    (0..=N).any(|x| {
        (0..=N).any(|y| {
            let p = r.lerp_inside(vec2(x as f32 / N as f32, y as f32 / N as f32));
            ctx.layer_id_at(p).is_some_and(|l| l.order != egui::Order::Background)
        })
    })
}

// ------------------------------------------------------------------ drawing

/// How a video is laid out: the picture over all of it or, in something flat, at the left
/// with its title next to it.
pub struct Layout {
    pub picture: Rect,
    pub flat: bool,
}

pub fn layout(r: Rect) -> Layout {
    if r.height() * 2.6 >= r.width() {
        return Layout { picture: r, flat: false };
    }
    Layout { picture: Rect::from_min_size(r.min, vec2(r.height() * 16.0 / 9.0, r.height())), flat: true }
}

impl Layout {
    /// The button's middle and radius.
    pub fn button(&self) -> (Pos2, f32) {
        let r = self.picture;
        (r.center(), (r.width().min(r.height()) * 0.15).clamp(7.0, 34.0))
    }
}

/// The picture, filling `r` (what doesn't fit is cut off).
pub fn paint_picture(p: &egui::Painter, r: Rect, tex: Option<Tex>, round: CornerRadius) {
    p.rect_filled(r, round, Color32::from_gray(12));
    let Some(t) = tex else { return };
    let (have, want) = (t.aspect(), r.width() / r.height().max(1.0));
    let part = if have > want { vec2(want / have, 1.0) } else { vec2(1.0, have / want) };
    let uv = Rect::from_center_size(pos2(0.5, 0.5), part);
    p.add(egui::epaint::RectShape::filled(r, round, Color32::WHITE).with_texture(t.id, uv));
}

pub fn paint_button(p: &egui::Painter, (c, r): (Pos2, f32), hovered: bool) {
    p.circle(c, r, if hovered { theme::SEND } else { Color32::from_black_alpha(190) }, Stroke::new((r * 0.07).max(1.0), Color32::from_white_alpha(220)));
    let tip = [vec2(-0.3, -0.45), vec2(0.5, 0.0), vec2(-0.3, 0.45)].map(|v| c + v * r);
    p.add(egui::Shape::convex_polygon(tip.to_vec(), Color32::WHITE, Stroke::NONE));
}

/// What was pressed in the bar above a video that's playing.
pub enum Pressed {
    Stop,
    Browser,
}

/// That bar's two buttons, at its right.
pub fn bar_buttons(ui: &mut egui::Ui, bar: Rect, id: egui::Id) -> Option<Pressed> {
    let mut out = None;
    let side = bar.height();
    for (i, label) in ["Stop the video", "Open it in the browser"].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(bar.right() - side * (i + 1) as f32, bar.top()), vec2(side, side));
        let hit = ui.interact(r, id.with(label), egui::Sense::click());
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if hit.hovered() {
            ui.painter().rect_filled(r.shrink(3.0), 4.0, Color32::from_white_alpha(28));
        }
        let (c, s) = (r.center(), Stroke::new(1.6, Color32::from_gray(225)));
        let line = |a: (f32, f32), b: (f32, f32)| ui.painter().line_segment([c + vec2(a.0, a.1), c + vec2(b.0, b.1)], s);
        if i == 0 {
            line((-4.5, -4.5), (4.5, 4.5));
            line((-4.5, 4.5), (4.5, -4.5));
        } else {
            line((-4.5, 4.5), (4.5, -4.5));
            line((-1.5, -4.5), (4.5, -4.5));
            line((4.5, 1.5), (4.5, -4.5));
        }
        if hit.on_hover_text(label).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            out = Some(if i == 0 { Pressed::Stop } else { Pressed::Browser });
        }
    }
    out
}

pub fn key(of: impl std::hash::Hash) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}

// ------------------------------------------------------------------ titles and pictures

#[cfg(not(target_arch = "wasm32"))]
mod fetch {
    use super::About;

    /// From the folder they're kept in, else from YouTube (and then they're kept).
    pub fn about(id: &str) -> About {
        let dir = crate::storage::app_data_dir().join("videos");
        let (name, image) = (dir.join(format!("{id}.txt")), dir.join(format!("{id}.jpg")));
        let mut a = About { title: std::fs::read_to_string(&name).unwrap_or_default(), picture: std::fs::read(&image).ok() };
        let _ = std::fs::create_dir_all(&dir);
        if a.title.is_empty() {
            let url = format!("https://www.youtube.com/oembed?format=json&url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{id}");
            let v: Option<serde_json::Value> = get(&url).and_then(|b| serde_json::from_slice(&b).ok());
            if let Some(t) = v.as_ref().and_then(|v| v["title"].as_str()) {
                a.title = t.split_whitespace().collect::<Vec<_>>().join(" ");
                let _ = std::fs::write(&name, &a.title);
            }
        }
        if a.picture.is_none() {
            // (Not every video has the large one.)
            let sizes = ["maxresdefault", "sddefault", "hqdefault"];
            a.picture = sizes.iter().find_map(|s| get(&format!("https://i.ytimg.com/vi/{id}/{s}.jpg")).filter(|b| crate::images::image_size(b).is_some()));
            if let Some(b) = &a.picture {
                let _ = std::fs::write(&image, b);
            }
        }
        a
    }

    /// With curl, which Windows and macOS come with.
    fn get(url: &str) -> Option<Vec<u8>> {
        let mut c = crate::claude::quiet("curl");
        c.args(["--silent", "--fail", "--location", "--proto", "=https", "--max-time", "20", "--max-filesize", "4000000", url]);
        let out = c.stdin(std::process::Stdio::null()).output().map_err(|e| log::warn!("couldn't run curl: {e}")).ok()?;
        (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
    }
}

// ------------------------------------------------------------------ the player

#[cfg(windows)]
mod player {
    use std::borrow::Cow;

    use eframe::egui::Rect;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging as wm;
    use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};

    use super::Video;

    /// A bare window inside the app's, as big as the part of the video that shows, which
    /// cuts off the rest of it.
    struct Frame(HWND);

    impl Drop for Frame {
        fn drop(&mut self) {
            // SAFETY: made below, on this thread.
            unsafe { wm::DestroyWindow(self.0) };
        }
    }

    impl HasWindowHandle for Frame {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let h = std::num::NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
            // SAFETY: the window lives as long as `self`.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(h))) })
        }
    }

    /// Edge's web view (part of Windows), with YouTube's player for one video. (In the
    /// order they have to go.)
    pub struct Player {
        view: wry::WebView,
        _web: wry::WebContext,
        frame: Frame,
        app: HWND,
        /// Where it was put, in pixels: what shows, and the video within that.
        at: Option<([i32; 4], [i32; 4])>,
    }

    /// YouTube wants to know what page its player is on, so it needs a page with an address.
    fn page(v: &Video) -> String {
        let mute = if std::env::var_os("WORKSPACE_MUTE").is_some() { "&mute=1" } else { "" };
        format!(
            r#"<!doctype html><meta charset="utf-8"><meta name="referrer" content="strict-origin-when-cross-origin">
<style>html,body,iframe{{margin:0;border:0;width:100%;height:100%;background:#000;overflow:hidden;display:block}}</style>
<iframe src="https://www.youtube-nocookie.com/embed/{}?autoplay=1&playsinline=1&rel=0&fs=0&start={}{mute}" allow="autoplay; encrypted-media; picture-in-picture" referrerpolicy="strict-origin-when-cross-origin"></iframe>"#,
            v.id, v.start
        )
    }

    impl Player {
        pub fn new(window: &impl HasWindowHandle, video: &Video, ctx: &eframe::egui::Context) -> Result<Self, String> {
            let RawWindowHandle::Win32(h) = window.window_handle().map_err(|e| e.to_string())?.as_raw() else {
                return Err("no window".into());
            };
            let app = h.hwnd.get() as HWND;
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let style = wm::WS_CHILD | wm::WS_CLIPCHILDREN | wm::WS_CLIPSIBLINGS;
            // SAFETY: a plain child of the app's own window, on its thread.
            let made = unsafe { wm::CreateWindowExW(0, class.as_ptr(), std::ptr::null(), style, 0, 0, 16, 16, app, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) };
            if made.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let frame = Frame(made);
            let mut web = wry::WebContext::new(Some(crate::storage::app_data_dir().join("webview")));
            let (html, ctx) = (page(video), ctx.clone());
            let view = wry::WebViewBuilder::new_with_web_context(&mut web)
                .with_custom_protocol("workspace".into(), move |_, _| {
                    let r = wry::http::Response::builder().header("Content-Type", "text/html; charset=utf-8");
                    r.body(Cow::Owned(html.clone().into_bytes())).expect("a plain answer")
                })
                .with_url("workspace://video/")
                .with_autoplay(true)
                .with_background_color((0, 0, 0, 255))
                // It stays on its page; what it links to opens in the browser.
                .with_navigation_handler(|url| url.starts_with("http://workspace.video") || url.starts_with("workspace://"))
                .with_new_window_req_handler(move |url, _| {
                    if url.starts_with("https://") {
                        ctx.open_url(eframe::egui::OpenUrl::new_tab(url));
                        ctx.request_repaint();
                    }
                    wry::NewWindowResponse::Deny
                })
                .with_download_started_handler(|_, _| false)
                .build_as_child(&frame)
                .map_err(|e| e.to_string())?;
            Ok(Self { view, _web: web, frame, app, at: None })
        }

        /// `spot`: where the video is, and what it may cover, in points. `None` hides it; it
        /// plays on.
        pub fn place(&mut self, spot: Option<(Rect, Rect)>, scale: f32) {
            let px = |v: f32| (v * scale).round() as i32;
            let at = spot.map(|(r, clip)| {
                let seen = r.intersect(clip);
                let (x, y) = (px(seen.left()), px(seen.top()));
                let size = |r: Rect| (px(r.right()) - px(r.left()), px(r.bottom()) - px(r.top()));
                let ((w, h), (vw, vh)) = (size(seen), size(r));
                ([x, y, w, h], [px(r.left()) - x, px(r.top()) - y, vw, vh])
            });
            if at == self.at {
                return;
            }
            // SAFETY: both windows are ours and alive.
            unsafe {
                match at {
                    Some(([x, y, w, h], [vx, vy, vw, vh])) => {
                        if self.at.map(|a| a.1) != Some([vx, vy, vw, vh]) {
                            let bounds = wry::Rect {
                                position: wry::dpi::PhysicalPosition::new(vx, vy).into(),
                                size: wry::dpi::PhysicalSize::new(vw, vh).into(),
                            };
                            let _ = self.view.set_bounds(bounds);
                        }
                        wm::SetWindowPos(self.frame.0, wm::HWND_TOP, x, y, w, h, wm::SWP_NOACTIVATE | wm::SWP_SHOWWINDOW);
                    }
                    None => {
                        wm::ShowWindow(self.frame.0, wm::SW_HIDE);
                    }
                }
            }
            self.at = at;
        }

        /// After a click in the app itself: keys are for the app again.
        pub fn give_back_keyboard(&self) {
            // SAFETY: the app's own window, on its thread.
            unsafe { SetFocus(self.app) };
        }
    }
}

/// In a real window, which is off the screen and doesn't take the keyboard, without sound:
/// `$env:WORKSPACE_SHOTS = "<folder>"; cargo test -p workspace a_video_really_plays -- --ignored`
#[cfg(all(test, windows))]
mod real {
    use std::time::Instant;

    use board_core::Storage;
    use eframe::egui::{self, Event, Modifiers, PointerButton, pos2, vec2};
    use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use crate::app::{Action, AppConfig, WorkspaceApp};

    #[link(name = "user32")]
    unsafe extern "system" {
        fn PrintWindow(w: isize, dc: isize, flags: u32) -> i32;
    }

    fn photo(w: isize, name: &str) {
        use windows_sys::Win32::Graphics::Gdi::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
        // SAFETY: plain GDI calls on a window of this thread, with buffers of the right size.
        let (wide, high, mut px) = unsafe {
            let mut r = std::mem::zeroed();
            GetClientRect(w as _, &mut r);
            let (wide, high) = (r.right, r.bottom);
            let screen = GetDC(std::ptr::null_mut());
            let (dc, bmp) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, wide, high));
            SelectObject(dc, bmp as _);
            PrintWindow(w, dc as isize, 3); // the client area, as it's composed
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: wide, biHeight: -high, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
            let mut px = vec![0u8; (wide * high * 4) as usize];
            GetDIBits(dc, bmp, 0, high as u32, px.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
            DeleteDC(dc);
            DeleteObject(bmp as _);
            ReleaseDC(std::ptr::null_mut(), screen);
            (wide as u32, high as u32, px)
        };
        for p in px.chunks_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        let out = std::path::PathBuf::from(std::env::var("WORKSPACE_SHOTS").unwrap_or_else(|_| "target/shots".into()));
        image::RgbaImage::from_raw(wide, high, px).unwrap().save(out.join(format!("{name}.png"))).unwrap();
    }

    struct Driven {
        app: WorkspaceApp,
        start: Instant,
        step: usize,
        events: Vec<Event>,
    }

    impl Driven {
        fn click(&mut self, pos: egui::Pos2) {
            self.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                self.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
        }
    }

    impl eframe::App for Driven {
        fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
            // One a frame, as with a real mouse.
            if !self.events.is_empty() {
                raw.events.push(self.events.remove(0));
            }
        }

        fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
            self.app.ui(ui, frame);
            let ctx = ui.ctx().clone();
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            let RawWindowHandle::Win32(h) = frame.window_handle().unwrap().as_raw() else { panic!() };
            let h = h.hwnd.get();
            let times = [1.5, 4.0, 11.0, 11.5, 13.0, 13.5, 15.0, 15.5, 17.0, 17.5, 23.0, 24.0];
            if times.get(self.step).is_none_or(|t| self.start.elapsed().as_secs_f32() < *t) {
                return;
            }
            self.step += 1;
            let middle = self.app.canvas_rect.center();
            match self.step {
                1 => self.app.actions.push(Action::FitView),
                2 => {
                    photo(h, "video-1-before");
                    self.click(self.app.world_to_screen(board_core::V2::new(320.0, 195.0)).unwrap());
                }
                3 => photo(h, "video-2-playing"),
                // Half of it under the sidebar.
                4 => {
                    let cur = self.app.current_board().unwrap();
                    let b = self.app.vault.board(cur, &*self.app.storage, &mut self.app.ids).unwrap();
                    b.camera.center.x += 500.0;
                }
                5 => photo(h, "video-3-partly"),
                6 => self.app.actions.push(Action::Dialog(crate::app::Dialog::Rename { path: "V.canvas".into(), name: "V".into() })),
                7 => photo(h, "video-4-dialog"),
                8 => self.events.push(Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }),
                9 => self.app.actions.push(Action::Open("N.md".into())),
                10 => self.click(pos2(middle.x, self.app.canvas_rect.top() + 330.0)),
                11 => photo(h, "video-5-note"),
                _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }

        fn on_exit(&mut self) {
            self.app.on_exit();
        }
    }

    #[test]
    #[ignore = "needs a GPU and the internet"]
    fn a_video_really_plays() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let dir = std::env::temp_dir().join(format!("workspace-video-{}", std::process::id()));
        // SAFETY: set before anything else of this test runs.
        unsafe {
            std::env::set_var("WORKSPACE_REAL_VIDEO", "1");
            std::env::set_var("WORKSPACE_MUTE", "1");
            std::env::set_var("WORKSPACE_DATA", dir.join("data"));
        }
        let mut st = crate::storage::NativeStorage::new(dir.join("vault"));
        let link = "https://youtu.be/aqz-KE-bpKQ?t=60";
        st.write("V.canvas", format!(r#"{{"nodes":[{{"id":"v","type":"text","text":"{link}","x":0,"y":0,"width":640,"height":390}},{{"id":"w","type":"text","text":"{link}","x":0,"y":440,"width":300,"height":80}}],"edges":[]}}"#).as_bytes()).unwrap();
        st.write("N.md", format!("# A talk\n\n{link}\n\nWhat I took from it.\n").as_bytes()).unwrap();
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_position(pos2(-9000.0, 100.0)).with_inner_size(vec2(1400.0, 850.0)).with_active(false).with_taskbar(false),
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        };
        let ended = eframe::run_native(
            "Workspace video test",
            options,
            Box::new(|cc| {
                let mut app = WorkspaceApp::new(cc, Box::new(st), "Test".into(), AppConfig::default());
                cc.egui_ctx.set_fonts(crate::fonts::load("Lato", "Cascadia Code"));
                app.actions.push(Action::Open("V.canvas".into()));
                Ok(Box::new(Driven { app, start: Instant::now(), step: 0, events: Vec::new() }))
            }),
        );
        ended.unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2)); // the web view lets go of its files
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_to_videos() {
        let v = |id: &str, start| Some(Video { id: id.into(), start });
        for (url, want) in [
            ("https://youtu.be/dQw4w9WgXcQ", v("dQw4w9WgXcQ", 0)),
            ("https://youtu.be/dQw4w9WgXcQ?si=abc&t=1m5s", v("dQw4w9WgXcQ", 65)),
            ("https://www.youtube.com/watch?app=desktop&v=aqz-KE-bpKQ&t=90", v("aqz-KE-bpKQ", 90)),
            ("https://m.youtube.com/shorts/aqz-KE-bpKQ/", v("aqz-KE-bpKQ", 0)),
            ("https://www.youtube.com/embed/aqz-KE-bpKQ?start=7", v("aqz-KE-bpKQ", 7)),
            ("https://www.youtube.com/@someone", None),
            ("https://www.youtube.com/playlist?list=PL123", None),
            ("https://youtu.be/..%2F..%2Fx", None),
            ("https://notyoutube.com/watch?v=aqz-KE-bpKQ", None),
            ("https://youtube.com.evil.example/watch?v=aqz-KE-bpKQ", None),
        ] {
            assert_eq!(Video::of_link(url), want, "{url}");
        }
        let all = v("dQw4w9WgXcQ", 0);
        assert_eq!(Video::of_text(" https://youtu.be/dQw4w9WgXcQ\n"), all);
        assert_eq!(Video::of_text("![a talk](https://youtu.be/dQw4w9WgXcQ)"), all);
        assert_eq!(Video::of_text("see https://youtu.be/dQw4w9WgXcQ"), None, "a card with more in it stays text");
    }
}
