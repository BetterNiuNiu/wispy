// Wispy settings window.
// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(windows, windows_subsystem = "windows")]

mod engine;

use tauri::Manager;

const REPO_URL: &str = "https://github.com/BetterNiuNiu/wispy";

/// Opens the project page in the default browser. The URL is fixed here, so the
/// web side never needs a general "open URL" permission.
#[tauri::command]
fn open_repo(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(REPO_URL, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Shows the window once the page has painted, so it never flashes blank.
#[tauri::command]
fn ready(window: tauri::WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

fn create_window(app: &tauri::App) -> tauri::Result<()> {
    use tauri::{
        utils::config::WindowEffectsConfig, window::Effect, WebviewUrl, WebviewWindowBuilder,
    };
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Wispy")
        .inner_size(980.0, 640.0)
        .min_inner_size(760.0, 520.0)
        .center()
        .visible(false)
        .transparent(true)
        .effects(WindowEffectsConfig {
            effects: vec![Effect::Mica],
            ..Default::default()
        });
    // Optional override for screenshots and testing; normally follows the system.
    match std::env::var("WISPY_THEME").as_deref() {
        Ok("light") => builder = builder.theme(Some(tauri::Theme::Light)),
        Ok("dark") => builder = builder.theme(Some(tauri::Theme::Dark)),
        _ => {}
    }
    // Test runs point WISPY_HOME at a scratch folder; keep browser data there too.
    if let Some(home) = std::env::var_os("WISPY_HOME").filter(|h| !h.is_empty()) {
        builder = builder.data_directory(std::path::PathBuf::from(home).join("settings-webview"));
    }
    let window = builder.build()?;
    // Fallback in case the page never reports ready (for example a script error).
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        if !window.is_visible().unwrap_or(true) {
            let _ = window.show();
        }
    });
    Ok(())
}

fn main() {
    tauri::Builder::default()
        // Must be first: a second launch focuses the existing window and exits.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            engine::engine,
            engine::environment,
            engine::thumbnail,
            open_repo,
            ready
        ])
        .setup(|app| {
            create_window(app)?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to start the Wispy settings window");
}
