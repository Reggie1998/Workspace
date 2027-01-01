// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(target_arch = "wasm32"))]
mod alerts;
mod app;
mod canvas;
#[cfg(not(target_arch = "wasm32"))]
mod chat;
#[cfg(not(target_arch = "wasm32"))]
mod previews;
#[cfg(not(target_arch = "wasm32"))]
mod chat_bar;
#[cfg(not(target_arch = "wasm32"))]
mod claude;
#[cfg(not(target_arch = "wasm32"))]
mod claude_info;
#[cfg(not(target_arch = "wasm32"))]
mod claude_ui;
mod editor;
mod explorer;
#[cfg(not(target_arch = "wasm32"))]
mod fonts;
#[cfg(not(target_arch = "wasm32"))]
mod github;
#[cfg(not(target_arch = "wasm32"))]
mod github_ui;
#[cfg(not(target_arch = "wasm32"))]
mod host;
mod images;
mod markdown;
mod media;
mod notes;
mod panels;
#[cfg(test)]
mod perf;
mod reading;
mod render;
mod results;
mod results_ui;
#[cfg(not(target_arch = "wasm32"))]
mod shell;
mod snap;
mod storage;
mod tasks;
mod tasks_ui;
mod text_cache;
mod videos;
// (Some colours are only for the Claude chat, which the browser version has none of.)
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
mod theme;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod ui_tests;
#[cfg(not(target_arch = "wasm32"))]
mod update;
#[cfg(not(target_arch = "wasm32"))]
mod watch;
mod welcome;

use app::AppConfig;

/// Where app settings (not vault data) live.
#[cfg(not(target_arch = "wasm32"))]
fn config_path() -> std::path::PathBuf {
    storage::app_data_dir().join("config.json")
}

#[cfg(not(target_arch = "wasm32"))]
fn load_config() -> AppConfig {
    std::fs::read(config_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_config(config: &AppConfig) {
    if cfg!(test) {
        return; // tests have no business with the user's settings
    }
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(config)
        && let Err(e) = std::fs::write(&path, json)
    {
        log::warn!("could not save {}: {e}", path.display());
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == host::FLAG) {
        if let Some(dir) = args.next() {
            host::run(std::path::Path::new(&dir));
        }
        return Ok(());
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu=warn,naga=warn"))
        .init();

    update::step_aside();

    // Which folder to open: WORKSPACE_VAULT, else the last one, else a starter vault.
    let mut config = load_config();
    let vault = std::env::var("WORKSPACE_VAULT")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| config.last.clone().filter(|p| std::path::Path::new(p).is_dir()))
        .unwrap_or_else(|| storage::app_data_dir().join("Welcome").display().to_string());
    let _ = std::fs::create_dir_all(&vault);
    log::info!("vault: {vault}");
    config.vaults.retain(|v| *v != vault);
    config.vaults.insert(0, vault.clone());
    config.last = Some(vault.clone());
    save_config(&config);

    let name = std::path::Path::new(&vault)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| vault.clone());
    let storage = storage::NativeStorage::new(std::path::PathBuf::from(&vault));
    // Find the fonts while the window and GPU start up.
    let (text_font, code_font) = (config.text_font.clone(), config.code_font.clone());
    let fonts = std::thread::spawn(move || fonts::load(&text_font, &code_font));

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Workspace")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([720.0, 420.0])
            .with_maximized(true)
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    let ended = eframe::run_native(
        "Workspace",
        options,
        Box::new(|cc| {
            let mut app = app::WorkspaceApp::new(cc, Box::new(storage), name, config);
            if let Ok(defs) = fonts.join() {
                cc.egui_ctx.set_fonts(defs);
            }
            let ctx = cc.egui_ctx.clone();
            app.update_ready = update::watch(move || ctx.request_repaint());
            Ok(Box::new(app))
        }),
    );
    update::restart_if_asked();
    ended
}

#[cfg(target_arch = "wasm32")]
pub fn save_config(_config: &AppConfig) {}

#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    eframe::WebLogger::init(log::LevelFilter::Info).ok();

    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window().expect("no window").document().expect("no document");
        let canvas = document
            .get_element_by_id("the_canvas_id")
            .expect("missing #the_canvas_id")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#the_canvas_id is not a canvas");

        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| {
                    Ok(Box::new(app::WorkspaceApp::new(
                        cc,
                        Box::new(storage::WebStorage::new("default")),
                        "Workspace".into(),
                        AppConfig::default(),
                    )))
                }),
            )
            .await;

        if let Some(loading) = document.get_element_by_id("loading") {
            match result {
                Ok(()) => loading.remove(),
                Err(e) => {
                    loading.set_inner_html("<p>The app crashed while starting. See the developer console.</p>");
                    log::error!("failed to start: {e:?}");
                }
            }
        }
    });
}
