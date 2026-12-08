use std::io::Write;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::paths;
use crate::util::now_ms;

const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

pub fn safe_id(id: &str) -> String {
    let s: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    if s.is_empty() {
        "task".into()
    } else {
        s.chars().take(64).collect()
    }
}

pub fn log_path(session_id: &str) -> PathBuf {
    paths::logs_dir().join(format!("{}.jsonl", safe_id(session_id)))
}

/// 旁路审计：每轮交付 append 到 JSONL，供检索与人看，不进入下一轮输入
pub fn append_log(session_id: &str, entry: &Value) -> bool {
    let file = log_path(session_id);
    let Some(dir) = file.parent() else { return false };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    if let Ok(meta) = std::fs::metadata(&file) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = std::fs::rename(&file, file.with_extension("jsonl.1"));
        }
    }
    let line = match entry {
        Value::Object(o) => {
            let mut m = Map::new();
            m.insert("at".into(), json!(now_ms()));
            for (k, v) in o {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        other => json!({ "at": now_ms(), "value": other }),
    };
    let text = format!("{}\n", serde_json::to_string(&line).unwrap_or_default());
    match std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        Ok(mut f) => f.write_all(text.as_bytes()).is_ok(),
        Err(_) => false,
    }
}

pub struct LogSlice {
    pub path: PathBuf,
    pub lines: Vec<String>,
    pub total: usize,
}

/// 选择性读取：关键词过滤 + 行数上限，避免把整份日志灌进上下文
pub fn read_log(session_id: &str, grep: &str, limit: u32, tail: bool) -> LogSlice {
    let file = log_path(session_id);
    let raw = std::fs::read_to_string(&file).unwrap_or_default();
    let max = limit.clamp(1, 200) as usize;
    let mut lines: Vec<String> = raw.split('\n').filter(|l| !l.is_empty()).map(|l| l.to_string()).collect();
    let total = lines.len();
    let q = grep.trim().to_lowercase();
    if !q.is_empty() {
        lines.retain(|l| l.to_lowercase().contains(&q));
    }
    if tail {
        if lines.len() > max {
            lines = lines.split_off(lines.len() - max);
        }
    } else {
        lines.truncate(max);
    }
    LogSlice {
        path: file,
        lines: lines.into_iter().map(|l| l.chars().take(1200).collect()).collect(),
        total,
    }
}

const SECTION_TITLES: [&str; 6] = ["原始任务", "计划", "完成标准", "当前状态", "证据", "未验证的猜想"];

/// 六节状态文档。原始任务逐字保留；证据只写命令 + 退出码 + 输出摘要、产物路径与 diff 指针。
pub fn state_doc(
    original_task: &str,
    plan: &[Value],
    progress: &Value,
    evidence: &[String],
    current: &str,
) -> String {
    let plan_lines = if plan.is_empty() {
        "- （还没有计划）".to_string()
    } else {
        plan.iter()
            .map(|t| {
                let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let criteria = t.get("criteria").and_then(|v| v.as_str()).unwrap_or("");
                let mark = if t.get("state").and_then(|v| v.as_str()) == Some("done") { "x" } else { " " };
                if criteria.is_empty() {
                    format!("- [{}] {}", mark, title)
                } else {
                    format!("- [{}] {}（完成标准：{}）", mark, title, criteria)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let field = |k: &str| progress.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

    let criteria = {
        let v = field("criteria");
        if v.is_empty() { "（未填写）".to_string() } else { v }
    };
    let status = {
        let v = field("status");
        if v.is_empty() {
            if current.is_empty() { "（未填写）".to_string() } else { current.to_string() }
        } else {
            v
        }
    };
    let ev = if evidence.is_empty() {
        "- （还没有证据）".to_string()
    } else {
        evidence.iter().map(|e| format!("- {}", e)).collect::<Vec<_>>().join("\n")
    };
    let guess = {
        let h = field("hypotheses");
        let a = field("assumptions");
        let mut parts: Vec<String> = Vec::new();
        if !a.is_empty() {
            parts.push(format!("假设（未获用户确认，继续执行）：\n{}", a));
        }
        if !h.is_empty() {
            parts.push(h);
        }
        if parts.is_empty() {
            "（无）".to_string()
        } else {
            parts.join("\n\n")
        }
    };

    [
        format!("【{}】", SECTION_TITLES[0]),
        if original_task.is_empty() { "（空）".to_string() } else { original_task.to_string() },
        String::new(),
        format!("【{}】", SECTION_TITLES[1]),
        plan_lines,
        String::new(),
        format!("【{}】", SECTION_TITLES[2]),
        criteria,
        String::new(),
        format!("【{}】", SECTION_TITLES[3]),
        status,
        String::new(),
        format!("【{}】", SECTION_TITLES[4]),
        ev,
        String::new(),
        format!("【{}】", SECTION_TITLES[5]),
        guess,
    ]
    .join("\n")
}
