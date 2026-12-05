#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod approval;
mod cancel;
mod cli;
mod commands;
mod config;
mod logger;
mod paths;
mod provider;
mod search;
mod secret;
mod store;
mod util;
mod window;

use std::borrow::Cow;

use tauri::Manager;

use commands::AppState;

fn respond(status: u16, body: Vec<u8>, ctype: &'static str) -> tauri::http::Response<Cow<'static, [u8]>> {
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", ctype)
        .header("Cache-Control", "public, max-age=31536000, immutable")
        .body(Cow::Owned(body))
        .unwrap_or_else(|_| tauri::http::Response::new(Cow::Owned(Vec::new())))
}

/// silo-img://images/<id> 在 Windows 上落地为 http://silo-img.localhost/images/<id>
fn serve_image(request: tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Cow<'static, [u8]>> {
    let path = request.uri().path().to_string();
    let last = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    if last.is_empty() {
        return respond(400, b"Bad Request".to_vec(), "text/plain; charset=utf-8");
    }
    let id = percent_encoding::percent_decode_str(last).decode_utf8_lossy().to_string();
    let file = match store::image_path(&id) {
        Some(f) => f,
        None => return respond(404, b"Not Found".to_vec(), "text/plain; charset=utf-8"),
    };
    match std::fs::read(&file) {
        Ok(buf) => respond(200, buf, store::image_mime(&id)),
        Err(_) => respond(404, b"Not Found".to_vec(), "text/plain; charset=utf-8"),
    }
}

fn main() {
    // `Silo.exe --config ...` 只读写配置，不启动窗口
    if let Some(code) = cli::maybe_run() {
        std::process::exit(code);
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .register_uri_scheme_protocol("silo-img", |_app, request| serve_image(request))
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::config_get,
            commands::config_set,
            commands::sessions_list,
            commands::sessions_save,
            commands::images_upload,
            commands::images_data,
            commands::agent_start,
            commands::agent_cancel,
            commands::agent_approve,
            commands::title_generate,
            commands::search_test,
            commands::app_info,
            commands::app_open_data_dir,
            commands::open_external,
            commands::theme_set,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_close,
            commands::window_is_maximized,
        ])
        .setup(|app| {
            logger::log(&format!(
                "[Silo] 启动，数据目录：{}",
                paths::data_dir().to_string_lossy()
            ));

            // 窗口配置留在 tauri.conf.json（create:false），这里创建以便挂上首帧回调
            let conf = app.config().app.windows.first().cloned();
            if let Some(conf) = conf {
                let win = tauri::WebviewWindowBuilder::from_config(&*app, &conf)?
                    .on_page_load(|webview, payload| {
                        if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                            let _ = webview.show();
                            let _ = webview.set_focus();
                        }
                    })
                    .build()?;

                window::restore(&win);
                let theme = match win.theme() {
                    Ok(tauri::Theme::Light) => "light",
                    _ => "dark",
                };
                window::apply_theme(&win, theme);

                let saved = win.clone();
                win.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                        window::save(&saved);
                    }
                });

                // 兜底：页面加载回调异常时也要把窗口显示出来
                let fallback = win.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let _ = fallback.show();
                });
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
