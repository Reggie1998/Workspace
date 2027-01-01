//! Frame-time benchmark for the board renderer, run headless (no window or GPU).
//!
//! ```powershell
//! $env:WORKSPACE_TEST_VAULT = "E:\path\to\vault"
//! $env:WORKSPACE_TEST_BOARD = "Architecture/Assembly Map.canvas"   # optional
//! cargo test --release -p workspace perf -- --nocapture
//! ```
//! It sweeps the zoom in and out like a mouse wheel would and reports where the time goes.

use std::time::{Duration, Instant};

use board_core::{Camera, IdGen, Storage, Vault};
use eframe::egui::{self, pos2, vec2};

use crate::images::TextureCache;
use crate::markdown::RunCache;
use crate::notes::NoteCache;
use crate::render::{self, DrawCtx, Xform};
use crate::storage::NativeStorage;
use crate::text_cache::TextCache;

#[derive(Default, Clone, Copy)]
struct Sample {
    prepare: Duration,
    draw: Duration,
    pass: Duration,
    tessellate: Duration,
    vertices: usize,
}

fn stats(name: &str, mut v: Vec<f64>) {
    v.sort_by(f64::total_cmp);
    let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
    let p95 = v[(v.len() * 95 / 100).min(v.len() - 1)];
    let max = v.last().copied().unwrap_or(0.0);
    println!("{name:>12}: mean {mean:7.2}  p95 {p95:7.2}  max {max:7.2}");
}

#[test]
fn zoom_sweep() {
    let Ok(dir) = std::env::var("WORKSPACE_TEST_VAULT") else {
        println!("set WORKSPACE_TEST_VAULT to run");
        return;
    };
    let board_path =
        std::env::var("WORKSPACE_TEST_BOARD").unwrap_or_else(|_| "Architecture/Assembly Map.canvas".into());
    let storage = NativeStorage::new(dir.into());

    let t = Instant::now();
    let mut vault = Vault::open(&storage);
    println!("vault open: {:.1} ms, {} files", t.elapsed().as_secs_f64() * 1e3, vault.file_count());

    let mut ids = IdGen::new(1);
    let id = vault.board_id(&board_path);
    let bounds = vault.board(id, &storage, &mut ids).expect("board loads").content_bounds().expect("not empty");

    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(1.5);
    let screen = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 1000.0));
    let fit = (screen.width() as f64 / bounds.width()).min(screen.height() as f64 / bounds.height());

    let mut notes = NoteCache::default();
    let mut runs = RunCache::default();
    let mut textures = TextureCache::default();
    let mut videos = crate::videos::Videos::default();
    let mut text = TextCache::default();
    let frames = 360;
    let mut samples = Vec::new();
    let mut pending_frames = 0;
    for f in 0..frames {
        // fit → 16× in → fit, in small multiplicative steps like a wheel.
        let t = f as f64 / frames as f64;
        let tri = 1.0 - (2.0 * t - 1.0).abs();
        // WORKSPACE_TEST_STEADY=1: hold one mid zoom, to separate per-frame cost from re-layout.
        let zoom = if std::env::var("WORKSPACE_TEST_STEADY").is_ok() { fit * 2.5 } else { fit * 16f64.powf(tri) };
        let cam = Camera { center: bounds.center(), zoom };
        let mut s = Sample::default();
        let t0 = Instant::now();
        let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            let painter = ui.painter_at(screen);
            let xf = Xform::for_camera(&cam, screen);
            textures.begin_frame();
            text.begin_frame(ui.ctx(), f as u64);
            let a = Instant::now();
            render::prepare(&mut vault, id, xf, screen, 0, &storage, &mut ids, &mut notes, f as u64);
            s.prepare = a.elapsed();
            let b = Instant::now();
            render::draw_background(&painter, screen, &xf, None);
            let mut dc = DrawCtx {
                ctx: ui.ctx(),
                painter: &painter,
                textures: &mut textures,
                videos: &mut videos,
                storage: &storage,
                overlays: None,
            notes: &notes,
                runs: &mut runs,
                text: &mut text,
                frame: f as u64,
                stats: Default::default(),
                selected: None,
                selected_edge: None,
                editing: None,
            };
            render::draw_board(&mut dc, &vault, id, xf, screen, 0);
            s.draw = b.elapsed();
        });
        s.pass = t0.elapsed();
        let c = Instant::now();
        let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        s.tessellate = c.elapsed();
        s.vertices = prims
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                _ => 0,
            })
            .sum();
        if text.pending {
            pending_frames += 1;
        }
        samples.push(s);
    }

    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    println!("board {board_path}, {frames} frames, zoom {:.3}..{:.3}  (milliseconds)", fit, fit * 16.0);
    stats("prepare", samples.iter().map(|s| ms(s.prepare)).collect());
    stats("draw", samples.iter().map(|s| ms(s.draw)).collect());
    stats("egui pass", samples.iter().map(|s| ms(s.pass)).collect());
    stats("tessellate", samples.iter().map(|s| ms(s.tessellate)).collect());
    stats("total", samples.iter().map(|s| ms(s.pass + s.tessellate)).collect());
    stats("kvertices", samples.iter().map(|s| s.vertices as f64 / 1e3).collect());
    println!("frames still sharpening text: {pending_frames}, cached layouts: {}", text.len());
    let fill = ctx.fonts(|f| f.font_atlas_fill_ratio());
    println!("font atlas fill at end: {:.0}%", fill * 100.0);

    // The periodic external-change check, which runs on the UI thread every 2 s.
    let t = Instant::now();
    vault.rescan(&storage);
    let rescan = t.elapsed();
    let t = Instant::now();
    let reloaded = vault.reload_changed(&storage);
    let reload = t.elapsed();
    let t = Instant::now();
    notes.refresh(&storage);
    let refresh = t.elapsed();
    println!(
        "disk check: rescan {:.1} ms, reload_changed {:.1} ms ({} boards), note refresh {:.1} ms",
        ms(rescan),
        ms(reload),
        reloaded.len(),
        ms(refresh)
    );
    let _ = storage.location();
}
