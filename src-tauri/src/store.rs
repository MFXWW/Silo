use std::collections::HashSet;
use std::path::PathBuf;

use base64::Engine;
use serde_json::{json, Map, Value};

use crate::paths;
use crate::util::hex_id;

const MAX_SESSIONS: usize = 500;
const MAX_MESSAGES: usize = 3000;
const MAX_IMAGES_PER_MESSAGE: usize = 6;
const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const TODO_STATES: [&str; 4] = ["pending", "in_progress", "blocked", "done"];

fn clamp_text(v: Option<&Value>, max: usize) -> String {
    v.and_then(|v| v.as_str()).unwrap_or("").chars().take(max).collect()
}

/// 计划与状态文档：只保留已知字段并限长，防止旧数据或手工编辑撑大文件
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
            "id": id,
            "title": title,
            "state": state,
            "criteria": clamp_text(obj.get("criteria"), 500),
            "detail": clamp_text(obj.get("detail"), 2000),
            "retries": obj.get("retries").and_then(|v| v.as_u64()).unwrap_or(0),
            "skipped": obj.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false),
        }));
    }
    Value::Array(out)
}

pub fn normalize_progress(raw: Option<&Value>) -> Value {
    let obj = match raw {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    };
    let f = |k: &str, max: usize| clamp_text(obj.get(k), max);
    json!({
        "originalTask": f("originalTask", 8000),
        "criteria": f("criteria", 2000),
        "status": f("status", 2000),
        "hypotheses": f("hypotheses", 2000),
        "assumptions": f("assumptions", 4000),
        "clarify": f("clarify", 4000),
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

/// 每个会话的开工前工具规划；旧工具名映射到 canvas/terminal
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
        "tools": tools,
        "todo": obj.get("todo").and_then(|v| v.as_bool()).unwrap_or(false),
        "reason": clamp_text(obj.get("reason"), 200),
        "at": obj.get("at").and_then(|v| v.as_u64()).unwrap_or(0),
    })
}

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

/// 图片 id 形如 24 位十六进制 + 扩展名，用于挡住路径穿越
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

pub fn image_path(id: &str) -> Option<PathBuf> {
    if !is_image_id(id) {
        return None;
    }
    Some(paths::images_dir().join(id))
}

pub fn image_mime(id: &str) -> &'static str {
    ext_mime(id)
}

fn ensure_dirs() {
    let _ = std::fs::create_dir_all(paths::images_dir());
}

fn atomic_write(file: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, file)
}

/* ---------------- 图片 ---------------- */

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

/// 把 data URL 写成文件，返回文件名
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

/// 读磁盘图片并转回 data URL（给视觉模型、导出备份用）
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

/// 图片引用：已有文件名直接用；旧数据里的 data URL 落盘后返回文件名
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
            let role = mobj.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                continue;
            }
            let mut msg = mobj.clone();
            let content = mobj.get("content").and_then(|v| v.as_str()).unwrap_or("");
            msg.insert("content".into(), json!(content));

            if role == "user" {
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

/// 删除没有被任何任务引用的图片文件
fn gc_images(sessions: &[Value]) {
    let mut keep = HashSet::new();
    for c in sessions {
        if let Some(Value::Array(messages)) = c.get("messages") {
            for m in messages {
                if let Some(Value::Array(images)) = m.get("images") {
                    for id in images {
                        if let Some(s) = id.as_str() {
                            keep.insert(s.to_string());
                        }
                    }
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(paths::images_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_image_id(&name) && !keep.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

pub fn write_sessions(raw: &[Value]) -> Result<Vec<Value>, String> {
    let sessions = normalize_sessions(raw);
    ensure_dirs();
    let text = serde_json::to_string_pretty(&Value::Array(sessions.clone())).map_err(|e| e.to_string())?;
    atomic_write(&paths::sessions_path(), &text).map_err(|e| e.to_string())?;
    gc_images(&sessions);
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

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
