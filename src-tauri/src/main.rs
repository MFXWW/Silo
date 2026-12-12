#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod approval;
mod cancel;
mod canvas;
mod cli;
mod commands;
mod config;
mod hub;
mod logger;
mod paths;
mod provider;
mod search;
mod secret;
mod store;
mod terminal;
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

const CANVAS_CSP: &str = "default-src 'none'; script-src 'self' http://silo-canvas.localhost; style-src 'self' 'unsafe-inline' http://silo-canvas.localhost; img-src 'self' data: http://silo-canvas.localhost; font-src 'self' http://silo-canvas.localhost; connect-src 'none'; frame-src 'none'; base-uri 'none'; form-action 'none'";

/// 自定义画布的只读 SDK（iframe 内脚本，经 postMessage 与宿主通信）
const CANVAS_SDK: &str = r#"(function () {
  var ops = {};
  var state = {};
  function post(msg) { parent.postMessage(msg, '*'); }
  window.Canvas = {
    ready: function (initial) {
      state = Object.assign({}, state, initial || {});
      post({ type: 'canvas:ready', state: state });
    },
    on: function (name, fn) { ops[name] = fn; },
    getState: function () { return state; },
    setState: function (patch) {
      state = Object.assign({}, state, patch || {});
      post({ type: 'canvas:state', state: state });
    },
    emit: function (event) { post({ type: 'canvas:emit', event: event }); },
    callHost: function (cap, args) { post({ type: 'canvas:host', cap: cap, args: args || {} }); }
  };
  window.addEventListener('message', function (e) {
    var d = e.data || {};
    if (d.type === 'canvas:init') { state = d.state || {}; }
    if (d.type !== 'canvas:op') { return; }
    var fn = ops[d.op];
    if (!fn) { post({ type: 'canvas:result', reqId: d.reqId, ok: false, error: 'unknown op' }); return; }
    var ctx = {
      setState: function (patch) {
        state = Object.assign({}, state, patch || {});
        post({ type: 'canvas:state', state: state });
      },
      callHost: function (cap, args) { post({ type: 'canvas:host', cap: cap, args: args || {} }); }
    };
    Promise.resolve()
      .then(function () { return fn(d.args || {}, ctx); })
      .then(function (data) { post({ type: 'canvas:result', reqId: d.reqId, ok: true, data: data || null, state: state }); })
      .catch(function (err) { post({ type: 'canvas:result', reqId: d.reqId, ok: false, error: String(err) }); });
  });
})();
"#;

fn canvas_mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        _ => "text/plain; charset=utf-8",
    }
}

fn safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// silo-canvas://<typeId>/<file> 只服务 <data>/canvas-types/<typeId>/ 下的白名单文件
fn serve_canvas(request: tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Cow<'static, [u8]>> {
    let raw = request.uri().path().to_string();
    let parts: Vec<String> = raw
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().to_string())
        .collect();
    if parts.len() == 1 && parts[0] == "sdk.js" {
        let mut resp = respond(200, CANVAS_SDK.as_bytes().to_vec(), "text/javascript; charset=utf-8");
        resp.headers_mut().insert("Content-Security-Policy", CANVAS_CSP.parse().unwrap());
        resp.headers_mut().insert("Cache-Control", "no-store".parse().unwrap());
        return resp;
    }
    if parts.len() != 2 || !safe_segment(&parts[0]) || !safe_segment(&parts[1]) {
        return respond(404, b"Not Found".to_vec(), "text/plain; charset=utf-8");
    }
    let file = paths::data_dir().join("canvas-types").join(&parts[0]).join(&parts[1]);
    match std::fs::read(&file) {
        Ok(buf) => {
            let mut resp = respond(200, buf, canvas_mime(&parts[1]));
            resp.headers_mut().insert("Cache-Control", "no-store".parse().unwrap());
            if parts[1].ends_with(".html") || parts[1].ends_with(".htm") {
                resp.headers_mut().insert("Content-Security-Policy", CANVAS_CSP.parse().unwrap());
            }
            resp
        }
        Err(_) => respond(404, b"Not Found".to_vec(), "text/plain; charset=utf-8"),
    }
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

    // 启动耗时日志：页面开始加载/完成时各记一笔，缓慢时能一眼看出卡在哪
    let started = std::time::Instant::now();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .register_uri_scheme_protocol("silo-img", |_app, request| serve_image(request))
        .register_uri_scheme_protocol("silo-canvas", |_app, request| serve_canvas(request))
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            commands::config_get,
            commands::config_set,
            commands::sessions_list,
            commands::sessions_save,
            commands::images_upload,
            commands::images_data,
            commands::agent_start,
            commands::agent_resume,
            commands::agent_cancel,
            commands::agent_approve,
            commands::agent_notify,
            commands::title_generate,
            commands::search_test,
            commands::app_info,
            commands::app_open_data_dir,
            commands::app_preview,
            commands::open_external,
            commands::theme_set,
            commands::canvas_list,
            commands::canvas_open,
            commands::canvas_close,
            commands::canvas_layout,
            commands::canvas_set_state,
            commands::canvas_get_state,
            commands::canvas_operate,
            commands::canvas_op_result,
            commands::canvas_define,
            commands::canvas_remove,
            commands::canvas_user_event,
            commands::terminal_open,
            commands::terminal_list,
            commands::terminal_exec,
            commands::terminal_run,
            commands::terminal_read,
            commands::terminal_write,
            commands::terminal_status,
            commands::terminal_kill,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_close,
            commands::window_is_maximized,
        ])
        .setup(move |app| {
            logger::log(&format!(
                "[Silo] 启动，数据目录：{}",
                paths::data_dir().to_string_lossy()
            ));
            hub::set_app(app.handle().clone());

            // 窗口配置留在 tauri.conf.json（create:false），这里创建以便挂上首帧回调
            let conf = app.config().app.windows.first().cloned();
            if let Some(conf) = conf {
                // 先套上记忆的位置/大小，再让窗口直接可见：
                // WebView2 初始化要几百毫秒，先出窗（底色已铺好）比干等快得多，也不会“居中再跳位”。
                let mut builder = tauri::WebviewWindowBuilder::from_config(&*app, &conf)?;
                // 上次的主题决定窗口底色；页面里的 boot.js 会在首帧前套同一套颜色
                let saved_theme = window::read_theme();
                if let Some(t) = saved_theme.as_deref() {
                    let (r, g, b) = if t == "light" { (246u8, 246u8, 248u8) } else { (20u8, 20u8, 22u8) };
                    builder = builder.background_color(tauri::window::Color(r, g, b, 255));
                }
                if let Some(b) = window::initial_bounds() {
                    if let (Some(x), Some(y)) = (b.x, b.y) {
                        builder = builder.position(x, y);
                    }
                    if let (Some(w), Some(h)) = (b.width, b.height) {
                        builder = builder.inner_size(w, h);
                    }
                    if b.maximized {
                        builder = builder.maximized(true);
                    }
                }

                let win = builder
                    .visible(true)
                    .on_page_load(move |webview, payload| {
                        // 导航一开始就把窗口亮出来（底色已由 backgroundColor 铺好），
                        // 不再等全部资源加载完，体感上少等约半秒。
                        let ms = started.elapsed().as_millis();
                        match payload.event() {
                            tauri::webview::PageLoadEvent::Started => {
                                logger::log(&format!("[Silo] 页面开始加载（{} ms），显示窗口", ms));
                                let _ = webview.show();
                                let _ = webview.set_focus();
                            }
                            tauri::webview::PageLoadEvent::Finished => {
                                logger::log(&format!("[Silo] 页面加载完成（{} ms）", ms));
                                let _ = webview.show();
                                let _ = webview.set_focus();
                            }
                        }
                    })
                    .build()?;

                let theme = saved_theme.unwrap_or_else(|| match win.theme() {
                    Ok(tauri::Theme::Light) => "light".to_string(),
                    _ => "dark".to_string(),
                });
                window::apply_theme(&win, &theme);

                let saved = win.clone();
                win.on_window_event(move |event| {
                    if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                        window::save(&saved);
                    }
                });

                // 兜底：页面加载回调异常时也要把窗口显示出来
                let fallback = win.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    let _ = fallback.show();
                });
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
