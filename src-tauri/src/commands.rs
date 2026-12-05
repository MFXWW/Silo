use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::agent::engine::{self, RunContext};
use crate::approval::{Approvals, Approver};
use crate::cancel::Cancel;
use crate::{config, paths, store, util, window};

#[derive(Default)]
pub struct AppState {
    pub runs: Mutex<HashMap<String, Cancel>>,
    pub approvals: Approvals,
}

/* ---------------- 配置 / 会话 / 图片 ---------------- */

#[tauri::command]
pub fn config_get() -> Value {
    // 渲染层首次调用说明 window.silo 适配层已接通，记一笔便于排查启动问题
    static ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| crate::logger::log("[bridge] 渲染层已连接"));
    let mut v = config::public_config();
    if let Value::Object(ref mut m) = v {
        m.insert("mock".into(), json!(util::is_mock()));
    }
    v
}

#[tauri::command]
pub fn config_set(patch: Option<Value>) -> Value {
    match config::save(patch.as_ref().and_then(|v| v.as_object())) {
        Ok(cfg) => json!({ "ok": true, "config": cfg }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn sessions_list() -> Value {
    json!({ "sessions": store::read_sessions() })
}

#[tauri::command]
pub fn sessions_save(sessions: Option<Value>) -> Value {
    let list = match sessions.as_ref().and_then(|v| v.as_array()) {
        Some(a) => a,
        None => return json!({ "error": "参数错误" }),
    };
    match store::write_sessions(list) {
        Ok(saved) => json!({ "sessions": saved }),
        Err(e) => json!({ "error": format!("保存失败：{}", e) }),
    }
}

#[tauri::command]
pub fn images_upload(data_url: Option<String>) -> Value {
    let id = store::save_image_data_url(data_url.as_deref().unwrap_or(""));
    if id.is_empty() {
        json!({ "error": "图片格式无效或体积过大" })
    } else {
        json!({ "id": id })
    }
}

#[tauri::command]
pub fn images_data(id: Option<String>) -> Value {
    let id = id.unwrap_or_default();
    if !store::is_image_id(&id) {
        return json!({ "error": "图片不存在" });
    }
    let data_url = store::read_image_data_url(&id);
    if data_url.is_empty() {
        json!({ "error": "图片不存在" })
    } else {
        json!({ "dataUrl": data_url })
    }
}

/* ---------------- Agent ---------------- */

#[tauri::command]
pub fn agent_start(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    let p = payload.unwrap_or_else(|| json!({}));
    let run_id = util::hex_id(8);
    let cancel = Cancel::new();
    state.runs.lock().unwrap().insert(run_id.clone(), cancel.clone());

    let history = p.get("messages").cloned().unwrap_or_else(|| json!([]));
    let web_search = p.get("webSearch").and_then(|v| v.as_bool()).unwrap_or(false);
    let session_id = p.get("sessionId").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let plan: Vec<Value> = p
        .get("plan")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let progress = match p.get("progress") {
        Some(v) if v.is_object() => v.clone(),
        _ => store::normalize_progress(None),
    };
    let mode = p.get("mode").and_then(|v| v.as_str()).map(|s| s.to_string());
    let cfg = config::get();
    let approvals = state.approvals.clone();
    let start_id = run_id.clone();

    tauri::async_runtime::spawn(async move {
        let emit_app = app.clone();
        let emit_run = start_id.clone();
        let emit = move |event: Value| {
            let _ = emit_app.emit(
                "agent-event",
                json!({ "runId": emit_run.clone(), "event": event }),
            );
        };

        let approver = Approver {
            run_id: start_id.clone(),
            approvals: approvals.clone(),
            cancel: cancel.clone(),
        };
        let ctx = RunContext {
            cfg,
            history,
            web_search,
            session_id,
            plan,
            progress,
            mode,
            approve: Some(&approver),
        };

        engine::run(ctx, &cancel, &emit).await;

        let st = app.state::<AppState>();
        st.approvals.clear_run(&start_id);
        st.runs.lock().unwrap().remove(&start_id);
    });

    json!({ "runId": run_id })
}

#[tauri::command]
pub fn agent_cancel(state: State<'_, AppState>, run_id: Option<String>) -> Value {
    let id = run_id.unwrap_or_default();
    let found = state.runs.lock().unwrap().get(&id).cloned();
    match found {
        Some(c) => {
            c.cancel();
            json!({ "ok": true })
        }
        None => json!({ "ok": false }),
    }
}

#[tauri::command]
pub fn agent_approve(
    state: State<'_, AppState>,
    run_id: Option<String>,
    step_id: Option<String>,
    approved: Option<bool>,
) -> Value {
    let ok = state.approvals.settle(
        run_id.as_deref().unwrap_or(""),
        step_id.as_deref().unwrap_or(""),
        approved.unwrap_or(false),
    );
    if ok {
        json!({ "ok": true })
    } else {
        json!({ "ok": false, "reason": "没有等待中的审批请求" })
    }
}

#[tauri::command]
pub async fn title_generate(messages: Option<Value>) -> Value {
    let cancel = Cancel::new();
    let title = engine::generate_title(&messages.unwrap_or_else(|| json!([])), &cancel).await;
    json!(title)
}

#[tauri::command]
pub async fn search_test(query: Option<String>) -> Value {
    let cancel = Cancel::new();
    engine::test_search(query.as_deref().unwrap_or(""), &cancel).await
}

/* ---------------- 应用 ---------------- */

#[tauri::command]
pub fn app_info() -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "dataDir": paths::data_dir().to_string_lossy(),
        "platform": "win32",
        "mock": util::is_mock(),
    })
}

#[tauri::command]
pub fn app_open_data_dir() -> Value {
    util::shell_open(&paths::data_dir().to_string_lossy());
    json!({ "ok": true })
}

#[tauri::command]
pub fn open_external(url: Option<String>) -> Value {
    util::open_external(url.as_deref().unwrap_or(""));
    json!({ "ok": true })
}

#[tauri::command]
pub fn theme_set(window: WebviewWindow, theme: Option<String>, source: Option<String>) -> Value {
    let t = if theme.as_deref() == Some("light") { "light" } else { "dark" };
    window::apply_theme(&window, t);
    let _ = source;
    json!({ "ok": true })
}

/* ---------------- 窗口 ---------------- */

#[tauri::command]
pub fn window_minimize(window: WebviewWindow) -> Value {
    let _ = window.minimize();
    json!({ "ok": true })
}

#[tauri::command]
pub fn window_toggle_maximize(window: WebviewWindow) -> Value {
    if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
    } else {
        let _ = window.maximize();
    }
    json!({ "ok": true })
}

#[tauri::command]
pub fn window_close(window: WebviewWindow) -> Value {
    let _ = window.close();
    json!({ "ok": true })
}

#[tauri::command]
pub fn window_is_maximized(window: WebviewWindow) -> Value {
    json!({ "maximized": window.is_maximized().unwrap_or(false) })
}
