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

fn spawn_agent_run(app: &AppHandle, state: &AppState, p: Value) -> Value {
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
    let tool_plan = p.get("toolPlan").cloned().filter(|v| v.is_object());
    let resume = p.get("resume").and_then(|v| v.as_str()).map(|s| s.to_string());
    let cfg = config::get();
    let approvals = state.approvals.clone();
    let start_id = run_id.clone();
    let app_handle = app.clone();

    tauri::async_runtime::spawn(async move {
        let emit_app = app_handle.clone();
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
            tool_plan,
            resume,
            approve: Some(&approver),
        };

        engine::run(ctx, &cancel, &emit).await;

        let st = app_handle.state::<AppState>();
        st.approvals.clear_run(&start_id);
        st.runs.lock().unwrap().remove(&start_id);
    });

    json!({ "runId": run_id })
}

#[tauri::command]
pub fn agent_start(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    spawn_agent_run(&app, state.inner(), payload.unwrap_or_else(|| json!({})))
}

/// 中断后的续跑：resume=continue 从当前项继续，resume=replan 归档旧计划后重新规划
#[tauri::command]
pub fn agent_resume(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    let mut p = payload.unwrap_or_else(|| json!({}));
    if p.get("resume").and_then(|v| v.as_str()).is_none() {
        p["resume"] = json!("continue");
    }
    spawn_agent_run(&app, state.inner(), p)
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

const PREVIEW_TEXT_LIMIT: usize = 512 * 1024;
const PREVIEW_IMAGE_LIMIT: u64 = 8 * 1024 * 1024;
const PREVIEW_DIR_LIMIT: usize = 300;

fn preview_root() -> Option<std::path::PathBuf> {
    let ws = config::get().workspace_dir;
    let base = if ws.trim().is_empty() {
        std::env::current_dir().ok()?
    } else {
        std::path::PathBuf::from(ws.trim())
    };
    base.canonicalize().ok()
}

fn preview_kind(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "md" | "markdown" => "markdown",
        "html" | "htm" => "html",
        "diff" | "patch" => "diff",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => "image",
        _ => "text",
    }
}

fn preview_mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/jpeg",
    }
}

fn preview_entries(root: &std::path::Path, dir: &std::path::Path) -> Vec<Value> {
    let mut list: Vec<Value> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return list;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), ".git" | "node_modules" | "target" | ".cargo") {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        list.push(json!({
            "name": name,
            "dir": ft.is_dir(),
            "path": rel,
        }));
    }
    list.sort_by(|a, b| {
        let ad = a.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        let bd = b.get("dir").and_then(|v| v.as_bool()).unwrap_or(false);
        bd.cmp(&ad).then_with(|| {
            let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            an.to_lowercase().cmp(&bn.to_lowercase())
        })
    });
    list.truncate(PREVIEW_DIR_LIMIT);
    list
}

/// 把相对路径解析到工作区根，拒绝越界与不存在
fn resolve_preview(root: &std::path::Path, rel: &str) -> Result<std::path::PathBuf, String> {
    let rel = rel.trim();
    let target = if rel.is_empty() {
        root.to_path_buf()
    } else {
        let p = std::path::Path::new(rel);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            root.join(p)
        }
    };
    let canonical = target.canonicalize().map_err(|_| "路径不存在".to_string())?;
    if !canonical.starts_with(root) {
        return Err("只允许预览工作区内的路径".to_string());
    }
    Ok(canonical)
}

/// 工作区内的只读预览：目录列表 / 图片 / Markdown / HTML / diff / 文本
#[tauri::command]
pub fn app_preview(path: Option<String>) -> Value {
    use base64::Engine;

    let raw = path.unwrap_or_default();
    let Some(root) = preview_root() else {
        return json!({ "error": "没有可用的工作区目录" });
    };
    let canonical = match resolve_preview(&root, &raw) {
        Ok(p) => p,
        Err(e) => return json!({ "error": e }),
    };
    let show = canonical
        .strip_prefix(&root)
        .unwrap_or(&canonical)
        .to_string_lossy()
        .to_string();
    let show = if show.is_empty() { ".".to_string() } else { show };
    let name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| show.clone());

    let Ok(meta) = std::fs::metadata(&canonical) else {
        return json!({ "error": "无法读取路径" });
    };

    if meta.is_dir() {
        let entries = preview_entries(&root, &canonical);
        return json!({
            "kind": "dir",
            "path": show,
            "name": name,
            "entries": entries,
        });
    }

    let kind = preview_kind(&canonical);
    if kind == "image" {
        if meta.len() > PREVIEW_IMAGE_LIMIT {
            return json!({ "error": "图片超过 8MB，未加载" });
        }
        let Ok(buf) = std::fs::read(&canonical) else {
            return json!({ "error": "无法读取图片" });
        };
        let ext = canonical
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
        return json!({
            "kind": "image",
            "path": show,
            "name": name,
            "size": meta.len(),
            "dataUrl": format!("data:{};base64,{}", preview_mime(&ext), b64),
        });
    }

    let Ok(buf) = std::fs::read(&canonical) else {
        return json!({ "error": "无法读取文件" });
    };
    if buf.iter().take(8192).any(|b| *b == 0) {
        return json!({ "error": "二进制文件暂不支持预览" });
    }
    let total = buf.len();
    let cut = total.min(PREVIEW_TEXT_LIMIT);
    let text = match std::str::from_utf8(&buf[..cut]) {
        Ok(t) => t.to_string(),
        Err(e) => String::from_utf8_lossy(&buf[..e.valid_up_to()]).to_string(),
    };
    json!({
        "kind": kind,
        "path": show,
        "name": name,
        "size": total,
        "truncated": total > cut,
        "content": text,
    })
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

/* ---------------- 画布 ---------------- */

fn outcome_json(out: crate::agent::tools::Outcome) -> Value {
    json!({
        "ok": out.ok,
        "summary": out.summary,
        "content": out.content,
        "evidence": out.evidence,
    })
}

#[tauri::command]
pub fn canvas_list(session_id: Option<String>) -> Value {
    crate::hub::canvases().snapshot(session_id.as_deref().unwrap_or("task"))
}

#[tauri::command]
pub fn canvas_open(
    session_id: Option<String>,
    type_id: Option<String>,
    title: Option<String>,
    params: Option<Value>,
) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    let params = params.unwrap_or_else(|| json!({}));
    match crate::hub::canvases().open(
        &session,
        type_id.as_deref().unwrap_or(""),
        title.as_deref().unwrap_or(""),
        &params,
    ) {
        Ok(v) => json!({ "ok": true, "canvas": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_close(session_id: Option<String>, canvas_id: Option<String>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().close(&session, canvas_id.as_deref().unwrap_or("")) {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_layout(session_id: Option<String>, layout: Option<Value>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().set_layout(&session, &layout.unwrap_or_else(|| json!({}))) {
        Ok(v) => json!({ "ok": true, "layout": v["layout"] }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_set_state(
    session_id: Option<String>,
    canvas_id: Option<String>,
    state: Option<Value>,
) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().set_state(
        &session,
        canvas_id.as_deref().unwrap_or(""),
        state.unwrap_or_else(|| json!({})),
    ) {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_get_state(session_id: Option<String>, canvas_id: Option<String>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().instance(&session, canvas_id.as_deref().unwrap_or("")) {
        Some((_, c)) => json!({ "ok": true, "canvasId": c.id, "rev": c.rev, "state": c.state }),
        None => json!({ "ok": false, "error": "找不到画布" }),
    }
}

#[tauri::command]
pub async fn canvas_operate(
    session_id: Option<String>,
    canvas_id: Option<String>,
    op: Option<String>,
    args: Option<Value>,
) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    let cfg = config::get();
    let cancel = Cancel::new();
    let ctx = crate::canvas::OpCtx {
        workspace: &cfg.workspace_dir,
        web_search: true,
        results: cfg.search_results,
        pages: cfg.search_pages,
        cancel: &cancel,
    };
    match crate::hub::canvases()
        .operate(
            &session,
            canvas_id.as_deref().unwrap_or(""),
            op.as_deref().unwrap_or(""),
            &args.unwrap_or_else(|| json!({})),
            &ctx,
        )
        .await
    {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_op_result(req_id: Option<String>, result: Option<Value>) -> Value {
    let ok = crate::hub::canvases().settle(
        req_id.as_deref().unwrap_or(""),
        result.unwrap_or_else(|| json!({ "ok": false })),
    );
    json!({ "ok": ok })
}

#[tauri::command]
pub fn canvas_define(
    definition: Option<Value>,
    from_dir: Option<String>,
) -> Value {
    let cfg = config::get();
    match crate::hub::canvases().define(
        &definition.unwrap_or_else(|| json!({})),
        from_dir.as_deref().unwrap_or(""),
        &cfg.workspace_dir,
    ) {
        Ok(v) => json!({ "ok": true, "type": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_remove(type_id: Option<String>) -> Value {
    match crate::hub::canvases().remove_type(type_id.as_deref().unwrap_or("")) {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

#[tauri::command]
pub fn canvas_user_event(
    session_id: Option<String>,
    canvas_id: Option<String>,
    action: Option<String>,
    detail: Option<String>,
) -> Value {
    crate::hub::canvases().push_user_event(
        session_id.as_deref().unwrap_or("task"),
        canvas_id.as_deref().unwrap_or(""),
        action.as_deref().unwrap_or(""),
        detail.as_deref().unwrap_or(""),
    );
    json!({ "ok": true })
}

/* ---------------- 终端 ---------------- */

async fn terminal_call(silo: Option<String>, args: Value) -> Value {
    let cfg = config::get();
    let sid = silo.unwrap_or_else(|| "task".into());
    let envs = [
        ("SILO_SESSION_ID".to_string(), sid.clone()),
        (
            "SILO_LOG_DIR".to_string(),
            paths::logs_dir().to_string_lossy().to_string(),
        ),
    ];
    let out = crate::terminal::execute(
        &args,
        &cfg.workspace_dir,
        &sid,
        cfg.terminal_timeout,
        &Cancel::new(),
        &envs,
    )
    .await;
    outcome_json(out)
}

#[tauri::command]
pub async fn terminal_open(
    silo: Option<String>,
    name: Option<String>,
    cwd: Option<String>,
    shell: Option<String>,
) -> Value {
    terminal_call(
        silo,
        json!({
            "action": "open",
            "name": name.unwrap_or_else(|| "user".into()),
            "cwd": cwd.unwrap_or_default(),
            "shell": shell.unwrap_or_else(|| "cmd".into()),
        }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_list(silo: Option<String>) -> Value {
    let sid = silo.unwrap_or_else(|| "task".into());
    json!({ "sessions": crate::hub::terminals().list_for(&sid) })
}

#[tauri::command]
pub async fn terminal_exec(
    silo: Option<String>,
    session: Option<String>,
    command: Option<String>,
    timeout_sec: Option<f64>,
) -> Value {
    terminal_call(
        silo,
        json!({
            "action": "exec",
            "session": session.unwrap_or_default(),
            "command": command.unwrap_or_default(),
            "timeoutSec": timeout_sec.unwrap_or(120.0),
        }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_run(
    silo: Option<String>,
    session: Option<String>,
    command: Option<String>,
) -> Value {
    terminal_call(
        silo,
        json!({
            "action": "run",
            "session": session.unwrap_or_default(),
            "command": command.unwrap_or_default(),
        }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_read(
    silo: Option<String>,
    session: Option<String>,
    cursor: Option<f64>,
    limit: Option<f64>,
    max_chars: Option<f64>,
) -> Value {
    terminal_call(
        silo,
        json!({
            "action": "read",
            "session": session.unwrap_or_default(),
            "cursor": cursor,
            "limit": limit,
            "maxChars": max_chars,
        }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_write(
    silo: Option<String>,
    session: Option<String>,
    text: Option<String>,
) -> Value {
    terminal_call(
        silo,
        json!({
            "action": "write",
            "session": session.unwrap_or_default(),
            "text": text.unwrap_or_default(),
        }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_status(silo: Option<String>, session: Option<String>) -> Value {
    terminal_call(
        silo,
        json!({ "action": "status", "session": session.unwrap_or_default() }),
    )
    .await
}

#[tauri::command]
pub async fn terminal_kill(silo: Option<String>, session: Option<String>) -> Value {
    terminal_call(
        silo,
        json!({ "action": "kill", "session": session.unwrap_or_default() }),
    )
    .await
}

/// 空闲时由前端唤醒一轮续跑（例如用户提交了表单）
#[tauri::command]
pub fn agent_notify(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    let mut p = payload.unwrap_or_else(|| json!({}));
    p["resume"] = json!("continue");
    spawn_agent_run(&app, state.inner(), p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("silo-preview-{}-{}", tag, util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn preview_resolves_inside_root_only() {
        let root = tmp("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), "hi").unwrap();
        let outside = tmp("outside");
        std::fs::write(outside.join("b.txt"), "no").unwrap();

        assert!(resolve_preview(&root, "sub/a.txt").is_ok());
        assert!(resolve_preview(&root, "").is_ok());
        assert_eq!(resolve_preview(&root, "missing.txt").unwrap_err(), "路径不存在");
        let rel = format!(
            "../{}/b.txt",
            outside.file_name().unwrap().to_string_lossy()
        );
        assert_eq!(
            resolve_preview(&root, &rel).unwrap_err(),
            "只允许预览工作区内的路径"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn preview_classifies_by_extension() {
        use std::path::Path;
        assert_eq!(preview_kind(Path::new("a.md")), "markdown");
        assert_eq!(preview_kind(Path::new("a.HTML")), "html");
        assert_eq!(preview_kind(Path::new("a.diff")), "diff");
        assert_eq!(preview_kind(Path::new("a.png")), "image");
        assert_eq!(preview_kind(Path::new("a.rs")), "text");
    }
}
