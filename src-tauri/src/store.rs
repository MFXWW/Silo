//! 会话持久化：`<data>/sessions.json` 与 `<data>/images/`。
//!
//! `sessions.json` 顶层是数组，每个元素（与前端 `app.js` 的 session 对象同形）：
//!
//! ```text
//! {
//!   id: String,                               // 缺失时生成 16 位 hex
//!   title, autoTitle, createdAt, updatedAt,   // 前端会话列表用，原样保留
//!   messages: [{ role, content, images?, reasoning? }],  // 只保留 user/assistant
//!   plan: [{ id, title, state, criteria, detail, retries, skipped }],
//!   progress: { originalTask, criteria, status, hypotheses,
//!               assumptions, clarify, evidence[] },
//!   toolPlan: { tools, todo, reason, at } | null
//! }
//! ```
//!
//! 读与写都经过 `normalize_*`：白名单字段 + 限长 + 旧数据迁移
//! （data URL 图片落盘为文件、旧工具名 `web_search/fetch_page/log_read` → `canvas`）。
//! 写入先写 `<file>.tmp` 再 rename 原子替换，成功后才清理未被引用的图片。
//! 字段形状必须与前端 `app.js` 的 `normalizeSession/normalizePlan` 保持一致。

use std::collections::HashSet;
use std::path::PathBuf;

use base64::Engine;
use serde_json::{json, Map, Value};

use crate::paths;
use crate::util::hex_id;

/// 最多保留的会话数，超出部分（数组尾部）直接丢弃
const MAX_SESSIONS: usize = 500;
/// 每个会话最多保留的消息条数
const MAX_MESSAGES: usize = 3000;
/// 单条用户消息最多保留的图片附件数
const MAX_IMAGES_PER_MESSAGE: usize = 6;
/// 单张图片上限 8MB（data URL 解码后）
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// 计划项允许的状态；其它值统一回退 `pending`
const TODO_STATES: [&str; 4] = ["pending", "in_progress", "blocked", "done"];

/// 取字符串字段并按字符数截断；缺失/非字符串按空串处理。
/// `trunc` 按字符而非字节截断，不会切断中文的 UTF-8 序列。
fn clamp_text(v: Option<&Value>, max: usize) -> String {
    crate::util::trunc(v.and_then(|v| v.as_str()).unwrap_or(""), max)
}

/// 计划与状态文档：只保留已知字段并限长，防止旧数据或手工编辑撑大文件。
///
/// 输入：`session.plan`（可为 `Null`/缺失）；输出：数组，最多 200 项。
/// `title` 去掉首尾空白后为空的项丢弃；`id` 缺失/为空时生成；
/// `state` 不在 [`TODO_STATES`] 内回退 `pending`。
pub fn normalize_plan(raw: Option<&Value>) -> Value {
    let arr = match raw {
        Some(Value::Array(a)) => a,
        _ => return json!([]),
    };
    let mut out = Vec::new();
    for t in arr.iter().take(200) {
        let obj = match t {
            Value::Object(o) => o,
            _ => continue,
        };
        let title = clamp_text(obj.get("title"), 300).trim().to_string();
        if title.is_empty() {
            continue;
        }
        let id = {
            let id = clamp_text(obj.get("id"), 64);
            if id.is_empty() {
                hex_id(6)
            } else {
                id
            }
        };
        let state = obj
            .get("state")
            .and_then(|v| v.as_str())
            .filter(|s| TODO_STATES.contains(s))
            .unwrap_or("pending");
        out.push(json!({
            "id": id,           // 前端 TODO 面板按 id 定位、勾选计划项
            "title": title,     // 计划项主文案（前端显示与拖拽用）
            "state": state,     // 控制勾选/进行中/阻塞样式
            "criteria": clamp_text(obj.get("criteria"), 500),  // 验收标准
            "detail": clamp_text(obj.get("detail"), 2000),     // 阻塞/进展补充说明
            "retries": obj.get("retries").and_then(|v| v.as_u64()).unwrap_or(0),
            "skipped": obj.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false),
        }));
    }
    Value::Array(out)
}

/// 归一化状态文档 `progress`：只保留七个已知字段并限长。
///
/// `evidence` 是字符串数组，最多 40 条、每条 500 字符（越界丢弃）。
/// 前端 `canvas/types.js` 的「状态」画布直接展示这些字段；
/// `originalTask` 同时用于会话标题与续跑上下文。
pub fn normalize_progress(raw: Option<&Value>) -> Value {
    let obj = match raw {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    let f = |k: &str, max: usize| clamp_text(obj.get(k), max);
    json!({
        "originalTask": f("originalTask", 8000),  // 开工时的原始任务，用于标题/续跑
        "criteria": f("criteria", 2000),          // 验收标准
        "status": f("status", 2000),              // 当前进展
        "hypotheses": f("hypotheses", 2000),      // 待验证假设
        "assumptions": f("assumptions", 4000),    // 澄清阶段的假设
        "clarify": f("clarify", 4000),            // 澄清问答记录
        // 证据条目：命令 + 退出码 + 摘要 / 路径 等，前端状态画布取最近 12 条
        "evidence": obj
            .get("evidence")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .take(40)
                    .map(|s| s.chars().take(500).collect::<String>())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    })
}

/// 每个会话的开工前工具规划；旧工具名映射到 canvas/terminal。
///
/// 输入缺失/非对象时返回 `Null`（表示未规划，下次开工重算）。
/// 映射：`canvas`/`terminal` 原样保留；`web_search`/`fetch_page`/`log_read`
/// 是旧版三工具，统一归入 `canvas`（旧会话兼容，与 `agent/prompt.rs` 同一套映射）。
/// 输出：`tools`（去重）、`todo`、`reason`（≤200 字符）、`at`（毫秒时间戳）。
pub fn normalize_tool_plan(raw: Option<&Value>) -> Value {
    let map = |s: &str| match s {
        "canvas" => Some("canvas"),
        "terminal" => Some("terminal"),
        "web_search" | "fetch_page" | "log_read" => Some("canvas"),
        _ => None,
    };
    let obj = match raw {
        Some(Value::Object(o)) => o,
        _ => return Value::Null,
    };
    let mut tools: Vec<String> = Vec::new();
    if let Some(arr) = obj.get("tools").and_then(|v| v.as_array()) {
        for t in arr {
            if let Some(s) = t.as_str() {
                if let Some(mapped) = map(s) {
                    if !tools.iter().any(|x| x == mapped) {
                        tools.push(mapped.to_string());
                    }
                }
            }
        }
    }
    json!({
        "tools": tools,  // 本次任务开放的工具名，前端用来显示「可用工具」徽标
        "todo": obj.get("todo").and_then(|v| v.as_bool()).unwrap_or(false),  // 是否附带 TODO
        "reason": clamp_text(obj.get("reason"), 200),  // 规划理由（调试/展示用）
        "at": obj.get("at").and_then(|v| v.as_u64()).unwrap_or(0),  // 规划时间戳
    })
}

/// 由文件名后缀推断图片 MIME；未知后缀回退 `application/octet-stream`。
/// 只用于把本地图片转回 data URL，不参与安全判断（安全由 [`is_image_id`] 把关）。
fn ext_mime(id: &str) -> &'static str {
    let lower = id.to_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "application/octet-stream"
    }
}

/// 图片 id 形如十六进制主体 + 扩展名，用于挡住路径穿越。
///
/// 主体允许 16..=64 位十六进制（`hex_id(12)` 生成 24 位），大小写不敏感；
/// 扩展名白名单 png/jpg/jpeg/webp/gif。`..`、路径分隔符等自然不合法。
pub fn is_image_id(value: &str) -> bool {
    let lower = value.to_lowercase();
    let (stem, ext) = match lower.rsplit_once('.') {
        Some(v) => v,
        None => return false,
    };
    if !["png", "jpg", "jpeg", "webp", "gif"].contains(&ext) {
        return false;
    }
    (16..=64).contains(&stem.len()) && stem.chars().all(|c| c.is_ascii_hexdigit())
}

/// 把图片 id 变成 `<data>/images/<id>`；id 非法时返回 `None`，
/// 调用方不得跳过 [`is_image_id`] 直接拼路径。
pub fn image_path(id: &str) -> Option<PathBuf> {
    if !is_image_id(id) {
        return None;
    }
    Some(paths::images_dir().join(id))
}

/// 与 [`image_path`] 配套的 MIME，保证 data URL 的 `data:<mime>` 正确。
pub fn image_mime(id: &str) -> &'static str {
    ext_mime(id)
}

/// 确保 `images/` 存在；错误忽略（后续写入失败会记应用日志）。
fn ensure_dirs() {
    let _ = std::fs::create_dir_all(paths::images_dir());
}

/// 原子写文本：先写同目录带 pid/时间戳的临时文件，再 rename 覆盖目标。
///
/// 同一磁盘卷内 rename 是原子的，崩溃时最多留下 `.tmp`，不会出现半个 JSON。
/// 临时名带上进程 id 与纳秒时间戳：多实例同时写时不会互相覆盖同一个 `.tmp`。
fn atomic_write(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sessions.json");
    let tmp = file.with_file_name(format!("{}.{}.{}.tmp", name, std::process::id(), stamp));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, file)
}

/* ---------------- 图片 ---------------- */

/// 解析 `data:image/<sub>;base64,<data>`，返回 (扩展名, 解码后字节)。
///
/// 只支持 png/jpg/jpeg/webp/gif；base64 中的空白（换行）先去掉；
/// 空数据或超过 [`MAX_IMAGE_BYTES`] 返回 `None`。
fn parse_data_url(data_url: &str) -> Option<(String, Vec<u8>)> {
    let s = data_url.trim();
    let rest = s.strip_prefix("data:image/")?;
    let (sub, b64) = rest.split_once(";base64,")?;
    let ext = match sub.to_lowercase().as_str() {
        "png" => ".png",
        "jpg" | "jpeg" => ".jpg",
        "webp" => ".webp",
        "gif" => ".gif",
        _ => return None,
    };
    let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let buf = base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()).ok()?;
    if buf.is_empty() || buf.len() > MAX_IMAGE_BYTES {
        return None;
    }
    Some((ext.to_string(), buf))
}

/// 把 data URL 写成文件，返回文件名（`<24 位 hex><扩展名>`）。
///
/// 解析失败或写盘失败返回空串；写盘失败会记一条应用日志。
/// 副作用：创建 `images/` 并落盘；调用方负责把返回的文件名存进消息。
pub fn save_image_data_url(data_url: &str) -> String {
    let (ext, buf) = match parse_data_url(data_url) {
        Some(v) => v,
        None => return String::new(),
    };
    ensure_dirs();
    let id = format!("{}{}", hex_id(12), ext);
    match std::fs::write(paths::images_dir().join(&id), buf) {
        Ok(_) => id,
        Err(e) => {
            crate::logger::log(&format!("[store] 图片写入失败: {}", e));
            String::new()
        }
    }
}

/// 读磁盘图片并转回 data URL（给视觉模型、导出备份用）。
/// id 非法或文件不存在返回空串（上层据此跳过该图片）。
pub fn read_image_data_url(id: &str) -> String {
    let path = match image_path(id) {
        Some(p) => p,
        None => return String::new(),
    };
    match std::fs::read(path) {
        Ok(buf) => format!(
            "data:{};base64,{}",
            image_mime(id),
            base64::engine::general_purpose::STANDARD.encode(buf)
        ),
        Err(_) => String::new(),
    }
}

/* ---------------- 任务 ---------------- */

/// 读取并解析 `sessions.json`；文件缺失、JSON 损坏返回空列表。
///
/// 兼容两种顶层结构：数组，或旧版 `{ "sessions": [...] }`；
/// 会自动去掉 UTF-8 BOM（Windows 记事本保存会带，否则 serde 解析失败）。
/// 注意这里不做归一化，调用方需要时再走 [`normalize_sessions`]。
pub fn read_sessions() -> Vec<Value> {
    let raw = match std::fs::read_to_string(paths::sessions_path()) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let raw = raw.trim_start_matches('\u{feff}');
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(Value::Object(o)) => match o.get("sessions") {
            Some(Value::Array(a)) => a.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// 图片引用：已有文件名直接用；旧数据里的 data URL 落盘后返回文件名；
/// 其它（外链、非法字符串）返回空串，由调用方丢弃。
fn normalize_image_ref(value: &Value) -> String {
    let s = match value.as_str() {
        Some(s) => s.trim(),
        None => return String::new(),
    };
    if is_image_id(s) {
        return s.to_string();
    }
    if s.to_lowercase().starts_with("data:image/") {
        return save_image_data_url(s);
    }
    String::new()
}

/// 归一化整个会话列表：补 `id`，对 `plan`/`progress`/`toolPlan`/`messages`
/// 做白名单与限长；其余顶层字段（标题、时间戳等）原样保留。
///
/// - 最多 [`MAX_SESSIONS`] 个会话、每会话 [`MAX_MESSAGES`] 条消息；
/// - 只保留 `user`/`assistant` 两种 role，其它角色直接丢弃；
/// - `user.images` 经 [`normalize_image_ref`] 变成文件名并去重，空数组则删字段；
/// - `assistant.reasoning` 保留（DeepSeek thinking 需要回传），上限 3 万字符，
///   空串则删字段，避免无意义字段占空间。
pub fn normalize_sessions(raw: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for c in raw.iter().take(MAX_SESSIONS) {
        let obj = match c {
            Value::Object(o) => o,
            _ => continue,
        };
        let messages_raw = match obj.get("messages") {
            Some(Value::Array(a)) => a,
            _ => continue,
        };

        let mut session = obj.clone();
        // 顶层其它字段（title/autoTitle/createdAt/updatedAt 等）随 clone 原样保留
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| hex_id(8));
        session.insert("id".into(), json!(id));
        session.insert("plan".into(), normalize_plan(obj.get("plan")));
        session.insert("progress".into(), normalize_progress(obj.get("progress")));
        session.insert("toolPlan".into(), normalize_tool_plan(obj.get("toolPlan")));

        let mut messages = Vec::new();
        for m in messages_raw.iter().take(MAX_MESSAGES) {
            let mobj = match m {
                Value::Object(o) => o,
                _ => continue,
            };
            // 只接受 user/assistant；system、工具结果等其它角色不落盘
            let role = mobj.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                continue;
            }
            let mut msg = mobj.clone();
            let content = mobj.get("content").and_then(|v| v.as_str()).unwrap_or("");
            msg.insert("content".into(), json!(content));

            if role == "user" {
                // 用户消息可带图片：只留合法文件名，去重并限制数量
                if let Some(Value::Array(images)) = mobj.get("images") {
                    let mut kept: Vec<String> = Vec::new();
                    for r in images.iter().take(MAX_IMAGES_PER_MESSAGE) {
                        let id = normalize_image_ref(r);
                        if !id.is_empty() && !kept.contains(&id) {
                            kept.push(id);
                        }
                    }
                    if kept.is_empty() {
                        msg.remove("images");
                    } else {
                        msg.insert("images".into(), json!(kept));
                    }
                } else {
                    msg.remove("images");
                }
            } else {
                msg.remove("images");
                // DeepSeek thinking 模式要求历史 assistant 回传 reasoning_content，
                // 所以保留思考内容（截断到 3 万字符），前端也会在气泡里折叠展示。
                let reasoning: String = mobj
                    .get("reasoning")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(30_000)
                    .collect();
                if reasoning.is_empty() {
                    msg.remove("reasoning");
                } else {
                    msg.insert("reasoning".into(), json!(reasoning));
                }
            }
            messages.push(Value::Object(msg));
        }
        session.insert("messages".into(), Value::Array(messages));
        out.push(Value::Object(session));
    }
    out
}

/// 收集一组会话里所有被引用的图片文件名（只收合法 id）。
///
/// 用于 GC 前算「保留集合」：可以传引用集合更全的原始数据（截断前），
/// 防止被截掉的会话/消息里引用的图片被误删。
fn image_refs(sessions: &[Value]) -> HashSet<String> {
    let mut keep = HashSet::new();
    for c in sessions {
        if let Some(Value::Array(messages)) = c.get("messages") {
            for m in messages {
                if let Some(Value::Array(images)) = m.get("images") {
                    for id in images {
                        if let Some(s) = id.as_str() {
                            if is_image_id(s) {
                                keep.insert(s.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    keep
}

/// 删除没有被任何任务引用的图片文件。
///
/// 只删符合 [`is_image_id`] 的文件名；其它文件（如 `.keyring`、手工放置的文件）不动。
/// 调用方必须传入「完整」的引用集合（含被截断部分与刚归一化后的结果）。
fn gc_images(keep: &HashSet<String>) {
    if let Ok(entries) = std::fs::read_dir(paths::images_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_image_id(&name) && !keep.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// 归一化后整体写入 `sessions.json`，返回真正落盘的会话列表。
///
/// 副作用：创建目录、写临时文件 + 原子替换、清理未被引用的图片。
/// 图片 GC 用「原始完整数据 + 归一化结果」两边的引用集合，
/// 因此即使会话/消息被截断，被截掉部分引用的图片也不会误删。
/// Err：序列化失败或写盘失败（磁盘满/权限）；此时旧文件保持不变。
pub fn write_sessions(raw: &[Value]) -> Result<Vec<Value>, String> {
    let sessions = normalize_sessions(raw);
    ensure_dirs();
    // 截断前先算好引用集合（旧 data URL 会落到归一化结果里，所以两边都收）
    let mut keep = image_refs(raw);
    keep.extend(image_refs(&sessions));
    let text = serde_json::to_string_pretty(&Value::Array(sessions.clone())).map_err(|e| e.to_string())?;
    atomic_write(&paths::sessions_path(), &text).map_err(|e| e.to_string())?;
    gc_images(&keep);
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 防路径穿越回归：图片 id 必须是「十六进制主体 + 白名单扩展名」，
    /// 含 `..`、分隔符、主体过短或非图片扩展名都必须拒绝。
    #[test]
    fn image_id_blocks_path_traversal() {
        assert!(is_image_id("0123456789abcdef.png"));
        assert!(is_image_id("0123456789ABCDEF0123456789abcdef.jpg"));
        assert!(!is_image_id("../etc/passwd.png"));
        assert!(!is_image_id("short.png"));
        assert!(!is_image_id("0123456789abcdef.exe"));
        assert!(!is_image_id(""));
    }
}
