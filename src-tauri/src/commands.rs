//! Tauri IPC 命令清单：前端 `window.silo` 适配层（`src/renderer/tauri-bridge.js`）
//! 可调用的后端入口。
//!
//! 按功能分组：配置 / 会话 / 图片、Agent 运行、应用信息与工作区预览、窗口、画布、终端。
//! 约定：参数一律收 `Option<T>`，前端漏传或类型不符时退化为默认值而不是 panic；失败不抛异常，
//! 而是返回 `{ "ok": false, "error": ... }` 或 `{ "error": ... }` 供前端判断。
//! 安全边界：工作区类读写先 canonicalize 再 `starts_with` 校验根目录（见 `canvas::ops`）；
//! 其余命令依赖本地单用户前提与 Agent 审批闸门（`approval`），不做额外鉴权。

use std::collections::HashMap;
use std::sync::Mutex;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::agent::engine::{self, RunContext};
use crate::approval::{Approvals, Approver, SettleOutcome};
use crate::canvas::ops as fsops;
use crate::cancel::Cancel;
use crate::{config, paths, store, util, window};

/// 进程级共享状态，由 `main.rs` 以 managed state 注册，所有命令通过 `State` 读取。
#[derive(Default)]
pub struct AppState {
    /// 运行中的 Agent 任务：runId → 取消句柄，供 `agent_cancel` 查找
    pub runs: Mutex<HashMap<String, Cancel>>,
    /// 等待前端回复的工具审批请求（按 runId + stepId 索引，带超时）
    pub approvals: Approvals,
}

/* ---------------- 配置 / 会话 / 图片 ---------------- */

/// 读取配置并附上 mock 标记。前端 `silo.config.get()` 启动时首先调用。
///
/// 返回 `config::public_config()`（已剔除密钥等敏感字段）并插入 `mock: bool`。
/// 副作用：首次调用时写一条 `[bridge] 渲染层已连接` 日志（`OnceLock` 保证只写一次），
/// 用来区分「页面没加载」和「页面加载了但 IPC 没通」。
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

/// 应用配置补丁（按键浅合并）。前端 `silo.config.set(patch)`。
///
/// `patch` 为对象时逐键覆盖，`None` / 非对象视为空补丁。
/// 返回 `{ ok: true, config }` 或 `{ ok: false, error }`。副作用：写 `data/config.json`。
#[tauri::command]
pub fn config_set(patch: Option<Value>) -> Value {
    match config::save(patch.as_ref().and_then(|v| v.as_object())) {
        Ok(cfg) => json!({ "ok": true, "config": cfg }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// 测试模型连接（不写盘）。前端 `silo.config.test(patch)`。
///
/// `patch` 可带 `apiKey` / `baseUrl` / `model`，用于测试尚未保存的表单内容；
/// 未提供的字段沿用已保存配置（Key 已存在时可不重复填写）。
/// 返回 `{ ok: true, model }` 或 `{ ok: false, error, code }`，`code` 供界面给出修正建议。
#[tauri::command]
pub async fn config_test(patch: Option<Value>) -> Value {
    let mut cfg = config::get();
    if let Some(m) = patch.as_ref().and_then(|v| v.as_object()) {
        if let Some(k) = m.get("apiKey").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.api_key = k.to_string();
        }
        if let Some(u) = m.get("baseUrl").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.base_url = u.to_string();
        }
        if let Some(md) = m.get("model").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            cfg.model = md.to_string();
        }
    }
    if cfg.api_key.trim().is_empty() {
        return json!({ "ok": false, "error": "尚未填写 API Key", "code": "auth" });
    }
    if util::is_mock() {
        return json!({ "ok": true, "model": cfg.model, "mock": true });
    }
    let payload = json!({
        "model": cfg.model,
        "messages": [{ "role": "user", "content": "ping" }],
        "max_tokens": 32,
        "temperature": 0,
        "stream": false,
    });
    let cancel = Cancel::new();
    match crate::provider::request_json(&cfg, &payload, &cancel, 15_000).await {
        Ok(v) => {
            let model = v
                .get("model")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(cfg.model.as_str());
            json!({ "ok": true, "model": model })
        }
        Err(e) => {
            let code = match &e {
                crate::provider::PErr::Api(a) if a.status == 401 || a.status == 403 => "auth",
                crate::provider::PErr::Api(a) if a.status == 402 => "quota",
                crate::provider::PErr::Api(a) if a.status == 429 => "rate",
                crate::provider::PErr::Api(a) if (400..500).contains(&a.status) => "model",
                crate::provider::PErr::Api(_) => "server",
                crate::provider::PErr::Timeout => "timeout",
                crate::provider::PErr::Net(_) => "network",
                crate::provider::PErr::Cancelled => "cancelled",
            };
            json!({ "ok": false, "error": e.friendly(), "code": code })
        }
    }
}

/// 读取会话列表（含消息历史）。前端 `silo.sessions.list()`，返回 `{ sessions: [...] }`。
#[tauri::command]
pub fn sessions_list() -> Value {
    json!({ "sessions": store::read_sessions() })
}

/// 覆盖保存会话列表。前端 `silo.sessions.save(list)`。
///
/// `sessions` 必须是数组，否则返回 `{ error: "参数错误" }`；成功回写归一化后的列表
/// `{ sessions }`，失败为 `{ error: "保存失败：…" }`。副作用：写 `data/sessions.json`。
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

/// 保存前端粘贴 / 上传的图片（data URL），成功返回 `{ id }`；
/// 格式/体积无效返回 `{ error: "图片格式无效或体积过大" }`，写盘失败返回另一条文案。
///
/// 副作用：图片落盘到 `data/images/`；会话历史里只存 id，避免把 base64 写进 JSONL。
#[tauri::command]
pub fn images_upload(data_url: Option<String>) -> Value {
    let raw = data_url.as_deref().unwrap_or("");
    // 先按与 store 相同的口径校验，用来区分「格式/体积无效」与「写盘失败」
    if !valid_image_data_url(raw) {
        return json!({ "error": "图片格式无效或体积过大" });
    }
    let id = store::save_image_data_url(raw);
    if id.is_empty() {
        json!({ "error": "图片保存失败，请检查磁盘空间后重试" })
    } else {
        json!({ "id": id })
    }
}

/// 粗略校验图片 data URL（与 `store::parse_data_url` 同口径）：
/// 只接受 `data:image/<png|jpg|jpeg|webp|gif>;base64,`，解码结果非空且 ≤ 8MB。
fn valid_image_data_url(data_url: &str) -> bool {
    use base64::Engine;
    let rest = match data_url.trim().strip_prefix("data:image/") {
        Some(r) => r,
        None => return false,
    };
    let (sub, b64) = match rest.split_once(";base64,") {
        Some(v) => v,
        None => return false,
    };
    if !matches!(sub.to_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return false;
    }
    let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
        // 单张上限与 store 保持一致（8MB）
        Ok(buf) => !buf.is_empty() && buf.len() <= 8 * 1024 * 1024,
        Err(_) => false,
    }
}

/// 按 id 取回图片 data URL。前端 `silo.images.dataUrl(id)`，返回 `{ dataUrl }`。
///
/// 先用 `store::is_image_id` 校验 id 格式，避免拼出越界路径；不存在时返回 `{ error }`。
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

/// 运行清理 guard：无论 `engine::run` 正常返回还是 panic 展开，Drop 时都会
/// 清掉该 runId 的审批等待项与取消句柄，避免异常路径泄漏。
struct RunCleanup {
    app: AppHandle,
    run_id: String,
}

impl Drop for RunCleanup {
    fn drop(&mut self) {
        let st = self.app.state::<AppState>();
        st.approvals.clear_run(&self.run_id);
        st.runs.lock().unwrap().remove(&self.run_id);
    }
}

/// 启动一次 Agent 运行，是 `agent_start` / `agent_resume` / `agent_notify` 的共同实现。
///
/// 从 `p` 取 `messages`、`webSearch`、`sessionId`、`plan`、`progress`、`toolPlan`、`resume`，
/// 生成 runId 并登记取消句柄，再在异步任务里跑 `engine::run`。
/// 过程中把每一步事件以 `agent-event`（`{ runId, event }`）推给前端；
/// 结束后由 [`RunCleanup`] 清理审批与 runId（panic 路径也会执行）。
/// 返回 `{ runId }`，前端据此对齐事件流或发起取消。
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
        // emit 闭包要跨线程：克隆 AppHandle 与 runId 带入异步块，原变量留给命令返回值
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

        // 清理交给 Drop guard：即使引擎 panic 也会执行
        let _cleanup = RunCleanup { app: app_handle.clone(), run_id: start_id.clone() };

        engine::run(ctx, &cancel, &emit).await;
    });

    json!({ "runId": run_id })
}

/// 开始一轮新的 Agent 运行。前端 `silo.agent.start(messages, options)`。
///
/// `payload` 结构见 `spawn_agent_run`，缺省按空对象处理；返回 `{ runId }`。
/// 副作用：后台任务持续 emit `agent-event`，并按需发起工具审批、写日志。
#[tauri::command]
pub fn agent_start(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    spawn_agent_run(&app, state.inner(), payload.unwrap_or_else(|| json!({})))
}

/// 中断后的续跑：`resume=continue` 从当前项继续，`resume=replan` 归档旧计划后重新规划。
///
/// 前端 `silo.agent.resume(messages, { resume })`；`resume` 缺省补成 `"continue"`。
/// 其余参数与返回同 `agent_start`。
#[tauri::command]
pub fn agent_resume(app: AppHandle, state: State<'_, AppState>, payload: Option<Value>) -> Value {
    let mut p = payload.unwrap_or_else(|| json!({}));
    if p.get("resume").and_then(|v| v.as_str()).is_none() {
        p["resume"] = json!("continue");
    }
    spawn_agent_run(&app, state.inner(), p)
}

/// 请求取消一次运行。前端 `silo.agent.cancel(runId)`。
///
/// 找到对应取消句柄并置位，Agent 在下一个检查点退出；找不到返回 `{ ok: false }`
/// （运行已结束或 runId 不对）。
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

/// 回复一次工具审批请求。前端 `silo.agent.approve(runId, stepId, approved)`。
///
/// 唤醒正在 `Approver` 上等待的 Agent；区分「没有匹配的等待项」与
/// 「已超时/取消导致发送失败」，给前端不同提示。
#[tauri::command]
pub fn agent_approve(
    state: State<'_, AppState>,
    run_id: Option<String>,
    step_id: Option<String>,
    approved: Option<bool>,
) -> Value {
    match state.approvals.settle(
        run_id.as_deref().unwrap_or(""),
        step_id.as_deref().unwrap_or(""),
        approved.unwrap_or(false),
    ) {
        SettleOutcome::Sent => json!({ "ok": true }),
        SettleOutcome::NotFound => {
            json!({ "ok": false, "reason": "没有等待中的审批请求" })
        }
        SettleOutcome::Expired => {
            json!({ "ok": false, "reason": "审批请求已过期（超时或已取消）" })
        }
    }
}

/// 用模型为会话生成简短标题。前端 `silo.title.generate(messages)`。
///
/// 返回 JSON 字符串（不是对象）；未配置 API Key 或请求失败时返回空串，不会 Err。
#[tauri::command]
pub async fn title_generate(messages: Option<Value>) -> Value {
    let cancel = Cancel::new();
    let title = engine::generate_title(&messages.unwrap_or_else(|| json!([])), &cancel).await;
    json!(title)
}

/// 设置面板的「测试搜索」：真实跑一次网页搜索，返回结果或 `{ error }`。
#[tauri::command]
pub async fn search_test(query: Option<String>) -> Value {
    let cancel = Cancel::new();
    engine::test_search(query.as_deref().unwrap_or(""), &cancel).await
}

/* ---------------- 应用 ---------------- */

/// 应用元信息：`{ version, dataDir, platform, mock, workspaceDir }`，供「关于」页与调试使用。
///
/// `workspaceDir` 是解析后的实际工作文件夹：配置为空时回落到进程启动目录。
#[tauri::command]
pub fn app_info() -> Value {
    let ws = config::get().workspace_dir;
    let workspace_dir = if ws.trim().is_empty() {
        std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
    } else {
        ws.trim().to_string()
    };
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "dataDir": paths::data_dir().to_string_lossy(),
        "platform": "win32",
        "mock": util::is_mock(),
        "workspaceDir": workspace_dir,
    })
}

/// 用系统资源管理器打开数据目录（配置、会话、日志所在处），返回 `{ ok: true }`。
#[tauri::command]
pub fn app_open_data_dir() -> Value {
    util::shell_open(&paths::data_dir().to_string_lossy());
    json!({ "ok": true })
}

/// 用系统资源管理器打开工作区里的目录或文件所在文件夹。
/// 前端 `silo.app.openPath(path)`，返回 `{ ok: true }` 或 `{ ok: false, error }`。
///
/// 只打开已存在的本地路径；传入文件时打开其所在目录。
#[tauri::command]
pub fn app_open_path(path: Option<String>) -> Value {
    let raw = path.unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return json!({ "ok": false, "error": "路径为空" });
    }
    let Ok(canonical) = std::path::PathBuf::from(trimmed).canonicalize() else {
        return json!({ "ok": false, "error": "文件夹不存在" });
    };
    let dir = if canonical.is_dir() {
        canonical
    } else {
        match canonical.parent() {
            Some(p) => p.to_path_buf(),
            None => return json!({ "ok": false, "error": "找不到所在文件夹" }),
        }
    };
    util::shell_open(&dir.to_string_lossy());
    json!({ "ok": true, "path": dir.to_string_lossy() })
}

/// 预览文本上限，直接复用 canvas 的 `ops` 阈值
const PREVIEW_TEXT_LIMIT: usize = fsops::TEXT_LIMIT;
/// 预览图片上限，与 canvas 行为保持一致
const PREVIEW_IMAGE_LIMIT: u64 = fsops::IMAGE_LIMIT;
/// 预览目录项上限
const PREVIEW_DIR_LIMIT: usize = fsops::LIST_LIMIT;

/// 预览用的工作区根：取配置里的 `workspaceDir`，为空时用进程当前目录，并 canonicalize。
/// 目录不可用时返回 `None`（前端看到「没有可用的工作区目录」）。
fn preview_root() -> Option<std::path::PathBuf> {
    let ws = config::get().workspace_dir;
    let base = if ws.trim().is_empty() {
        std::env::current_dir().ok()?
    } else {
        std::path::PathBuf::from(ws.trim())
    };
    base.canonicalize().ok()
}

/// 预览越界时的错误文案，比默认文案更贴合「只读预览」语境
const PREVIEW_OUTSIDE: &str = "只允许预览工作区内的路径";

/// 工作区内的只读预览：目录列表 / 图片 / Markdown / HTML / diff / 文本。
///
/// `path` 相对工作区根（也接受工作区内的绝对路径），空串表示根目录。
/// 安全：`resolve_with` 做 canonicalize + `starts_with(root)` 校验，越界返回
/// `{ error: "只允许预览工作区内的路径" }`，因此读不到工作区外的文件。
/// 返回 `{ kind, path, name, ... }`：目录带 `entries`，图片带 `dataUrl`，文本带
/// `content/truncated`；失败一律返回 `{ error }`。只读，不写盘、不 emit 事件。
#[tauri::command]
pub fn app_preview(path: Option<String>) -> Value {
    use base64::Engine;

    let raw = path.unwrap_or_default();
    let Some(root) = preview_root() else {
        return json!({ "error": "没有可用的工作区目录" });
    };
    let canonical = match fsops::resolve_with(&root, &raw, PREVIEW_OUTSIDE) {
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
        let entries = fsops::entries(&root, &canonical, PREVIEW_DIR_LIMIT);
        return json!({
            "kind": "dir",
            "path": show,
            "name": name,
            "entries": entries,
        });
    }

    let kind = fsops::kind_of(&canonical);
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
            "dataUrl": format!("data:{};base64,{}", fsops::mime_of(&ext), b64),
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

/// 用系统默认浏览器打开链接（点击正文里的外链、关于页链接都走这里）。
///
/// 只放行 http/https（防 `file://` 等滥用）；无效链接返回 `{ ok: false, error }`，
/// 成功返回 `{ ok: true }`，前端可据此提示。
#[tauri::command]
pub fn open_external(url: Option<String>) -> Value {
    let u = url.as_deref().unwrap_or("").trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return json!({ "ok": false, "error": "只支持 http/https 链接" });
    }
    util::open_external(u);
    json!({ "ok": true })
}

/// 切换明暗主题。前端 `silo.theme.set(theme)`。
///
/// 只认 `"light"`，其余一律按 dark。
/// 副作用：`window::apply_theme` 写 `data/theme` 并同步窗口底色与标题栏配色，
/// 否则下次启动时窗口会先闪一帧错误底色。
#[tauri::command]
pub fn theme_set(window: WebviewWindow, theme: Option<String>) -> Value {
    let t = if theme.as_deref() == Some("light") { "light" } else { "dark" };
    window::apply_theme(&window, t);
    json!({ "ok": true })
}

/* ---------------- 窗口 ---------------- */

/// 最小化当前窗口（自绘标题栏的 ─ 按钮）。
#[tauri::command]
pub fn window_minimize(window: WebviewWindow) -> Value {
    let _ = window.minimize();
    json!({ "ok": true })
}

/// 最大化 / 还原当前窗口（自绘标题栏的 □ 按钮），返回 `{ ok: true }`。
#[tauri::command]
pub fn window_toggle_maximize(window: WebviewWindow) -> Value {
    if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
    } else {
        let _ = window.maximize();
    }
    json!({ "ok": true })
}

/// 关闭当前窗口（自绘标题栏的 × 按钮）。
#[tauri::command]
pub fn window_close(window: WebviewWindow) -> Value {
    let _ = window.close();
    json!({ "ok": true })
}

/// 查询窗口是否最大化，返回 `{ maximized: bool }`，前端据此切换 □ / ❐ 图标。
#[tauri::command]
pub fn window_is_maximized(window: WebviewWindow) -> Value {
    json!({ "maximized": window.is_maximized().unwrap_or(false) })
}

/* ---------------- 画布 ---------------- */

/// 把工具执行结果 `Outcome` 转成统一 JSON：`{ ok, summary, content, evidence }`。
///
/// 终端命令与 Agent 工具共用这个形状，前端与模型都按这层结构读结果。
fn outcome_json(out: crate::agent::tools::Outcome) -> Value {
    json!({
        "ok": out.ok,
        "summary": out.summary,
        "content": out.content,
        "evidence": out.evidence,
    })
}

/// 某会话的全部画布快照（layout + instances + 可用类型），前端据此渲染画布坞。
///
/// `sessionId` 缺省为 `"task"`；返回结构由 `CanvasManager::snapshot` 决定。
#[tauri::command]
pub fn canvas_list(session_id: Option<String>) -> Value {
    crate::hub::canvases().snapshot(session_id.as_deref().unwrap_or("task"))
}

/// 打开一个画布实例并写入该会话的布局。前端 `silo.canvas.open(...)`。
///
/// `typeId` 为空或不存在时由 manager 报错；成功返回 `{ ok: true, canvas }`，
/// 失败 `{ ok: false, error }`。副作用：写 `<data>/canvases/<session>.json` 并 emit 事件。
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

/// 关闭画布实例。返回 `{ ok: true, result }`；副作用同上（持久化 + emit `canvas-event`）。
#[tauri::command]
pub fn canvas_close(session_id: Option<String>, canvas_id: Option<String>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().close(&session, canvas_id.as_deref().unwrap_or("")) {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// 更新布局补丁（宽高、顺序、active 等），返回 `{ ok: true, layout }`。
#[tauri::command]
pub fn canvas_layout(session_id: Option<String>, layout: Option<Value>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().set_layout(&session, &layout.unwrap_or_else(|| json!({}))) {
        Ok(v) => json!({ "ok": true, "layout": v["layout"] }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// 覆盖画布状态（前端视图回写），`state` 为任意 JSON；返回 `{ ok, result }`。
/// 注意：manager 不对比旧值，每次调用都会 `rev+1` 并写盘，前端应自行避免无变化的回写。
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

/// 读取画布当前状态：`{ ok, canvasId, rev, state }`；找不到返回 `{ ok: false, error }`。
/// `rev` 随状态变更递增，前端可用它判断是否需要重绘。
#[tauri::command]
pub fn canvas_get_state(session_id: Option<String>, canvas_id: Option<String>) -> Value {
    let session = session_id.unwrap_or_else(|| "task".into());
    match crate::hub::canvases().instance(&session, canvas_id.as_deref().unwrap_or("")) {
        Some((_, c)) => json!({ "ok": true, "canvasId": c.id, "rev": c.rev, "state": c.state }),
        None => json!({ "ok": false, "error": "找不到画布" }),
    }
}

/// 执行一次画布操作：数据类由 Rust 直接执行，视图类转给前端。
///
/// `op` 为操作名，`args` 为参数对象。Rust 侧构造 `OpCtx`（工作区、搜索配置、取消句柄）
/// 后交给 `CanvasManager::operate`；返回 `{ ok, result }`，副作用可能包含写盘与 emit 事件。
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

/// 视图类操作的回执：前端完成 `canvas-op` 后调用，唤醒 Rust 侧等待的 oneshot。
/// 返回 `{ ok }` 表示是否匹配到等待项（已超时则为 false）。
#[tauri::command]
pub fn canvas_op_result(req_id: Option<String>, result: Option<Value>) -> Value {
    let ok = crate::hub::canvases().settle(
        req_id.as_deref().unwrap_or(""),
        result.unwrap_or_else(|| json!({ "ok": false })),
    );
    json!({ "ok": ok })
}

/// 定义（或更新）自定义画布类型。`definition` 为 manifest，`fromDir` 指自定义画布源码目录。
///
/// 返回 `{ ok: true, type }`；失败 `{ ok: false, error }`。
/// 安全：`fromDir` 经 `ops::resolve` 限制在工作区内，`typeId` / 文件名 / op 名都有格式校验，
/// 且不允许覆盖内置类型。副作用：文件写入 `<data>/canvas-types/<typeId>/` 并 emit 类型变更事件。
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

/// 删除自定义画布类型及其文件，返回 `{ ok, result }`。
#[tauri::command]
pub fn canvas_remove(type_id: Option<String>) -> Value {
    match crate::hub::canvases().remove_type(type_id.as_deref().unwrap_or("")) {
        Ok(v) => json!({ "ok": true, "result": v }),
        Err(e) => json!({ "ok": false, "error": e }),
    }
}

/// 前端把用户操作（点击、提交表单等）回灌给 Agent。
///
/// 不阻塞：事件进入该会话的队列，任务循环下一轮 `drain_events` 时注入【画布事件】。
/// 恒返回 `{ ok: true }`（画布不存在也只是丢弃，不报错）。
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

/// 终端命令的公共入口：给子进程注入 `SILO_SESSION_ID` / `SILO_LOG_DIR` 后调用
/// `terminal::execute`，结果统一经 `outcome_json` 序列化。
///
/// `silo` 是所属会话 id（缺省 `"task"`），`args` 里的 `action` 决定具体操作。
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

/// 新建一个终端会话（只建会话不启动进程）。前端 `silo.terminal.open(...)`；
/// `cwd` 必须落在工作区内，`shell` 只认 `powershell`，其余（含缺省）都按 `cmd`。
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

/// 列出某会话下的终端会话，返回 `{ sessions: [...] }`。
#[tauri::command]
pub async fn terminal_list(silo: Option<String>) -> Value {
    let sid = silo.unwrap_or_else(|| "task".into());
    json!({ "sessions": crate::hub::terminals().list_for(&sid) })
}

/// 启动进程并等待结束，返回 `{ ok, summary, content, evidence }`；`timeoutSec` 缺省 120 秒。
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

/// 后台启动长驻进程（不等待），之后用 `terminal_read` 按游标拉输出。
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

/// 按游标读取终端输出增量：不传 `cursor` 时接着该会话上次的位置继续读；
/// `limit`（行数）/ `maxChars`（字符数）由 terminal 层夹到合法区间。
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

/// 向 `terminal_run` 启动中的进程写 stdin（支持 `\n`、`\u0003` 等转义，换行需自己带上）；
/// 进程未运行时返回失败。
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

/// 查询终端会话状态（是否运行中、退出码、当前游标等）。
#[tauri::command]
pub async fn terminal_status(silo: Option<String>, session: Option<String>) -> Value {
    terminal_call(
        silo,
        json!({ "action": "status", "session": session.unwrap_or_default() }),
    )
    .await
}

/// 终止终端会话里的进程。
#[tauri::command]
pub async fn terminal_kill(silo: Option<String>, session: Option<String>) -> Value {
    terminal_call(
        silo,
        json!({ "action": "kill", "session": session.unwrap_or_default() }),
    )
    .await
}

/// 空闲时由前端唤醒一轮续跑（例如用户提交了表单或画布事件）。
///
/// 强制把 `payload.resume` 置为 `"continue"` 后走 `spawn_agent_run`，返回 `{ runId }`。
/// 与 `agent_resume` 的区别在于不接受 replan，只做「接着干」。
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

    /// 建一个基于系统临时目录的测试工作区并 canonicalize；清理由调用方负责。
    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("silo-preview-{}-{}", tag, util::hex_id(4)));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// 回归：预览只解析工作区内路径——区内文件 / 根目录可用，不存在报「路径不存在」，
    /// `../` 越界必须报预览专用文案。
    #[test]
    fn preview_resolves_inside_root_only() {
        let root = tmp("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), "hi").unwrap();
        let outside = tmp("outside");
        std::fs::write(outside.join("b.txt"), "no").unwrap();

        assert!(fsops::resolve_with(&root, "sub/a.txt", PREVIEW_OUTSIDE).is_ok());
        assert!(fsops::resolve_with(&root, "", PREVIEW_OUTSIDE).is_ok());
        assert_eq!(
            fsops::resolve_with(&root, "missing.txt", PREVIEW_OUTSIDE).unwrap_err(),
            "路径不存在"
        );
        let rel = format!(
            "../{}/b.txt",
            outside.file_name().unwrap().to_string_lossy()
        );
        assert_eq!(
            fsops::resolve_with(&root, &rel, PREVIEW_OUTSIDE).unwrap_err(),
            "只允许预览工作区内的路径"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// 回归：扩展名 → kind 映射覆盖 markdown / html（大小写不敏感）/ diff / image / text
    #[test]
    fn preview_classifies_by_extension() {
        use std::path::Path;
        assert_eq!(fsops::kind_of(Path::new("a.md")), "markdown");
        assert_eq!(fsops::kind_of(Path::new("a.HTML")), "html");
        assert_eq!(fsops::kind_of(Path::new("a.diff")), "diff");
        assert_eq!(fsops::kind_of(Path::new("a.png")), "image");
        assert_eq!(fsops::kind_of(Path::new("a.rs")), "text");
    }
}
