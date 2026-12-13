//! 状态与审计：六节状态文档的渲染、旁路 JSONL 日志。
//!
//! `state_doc` 把「原始任务 / 计划 / 完成标准 / 当前状态 / 证据 / 未验证的猜想」
//! 拼成纯文本，作为每轮请求里的 `状态文档：` system 消息——它是模型续接上下文的
//! 唯一依据，所以原始任务逐字保留、计划项带完成标准与勾选状态。
//!
//! 规模由写入端约束：`todo` 每次覆盖某节最多 2000 字符、每条证据最多 500 字符
//! （见 `tools::state_tools`），计划项标题/说明也有上限；证据段另有 6000 字符
//! 总预算（从最新往回收），因此整份文档不会随轮次无限膨胀。
//!
//! 另一部分是旁路审计：`append_log` 把每轮关键事件追加到
//! `<logs_dir>/<session>.jsonl`，`read_log` 供旧版 `log_read` 工具按关键词取少量行。
//! 日志只进审计、不回灌上下文；超过 8 MiB 时轮转为 `.jsonl.1`。
//! 本模块所有函数失败都返回空值/false，不向上抛错：审计失败不能影响主流程。

use std::io::Write;
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use crate::paths;
use crate::util::now_ms;

/// 单个会话日志的轮转阈值；超过后把文件改名为 `.jsonl.1` 重新开始。
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// 把会话 id 清洗成安全的文件名：只留 ASCII 字母数字、`_`、`-`（隔绝路径分隔符与
/// Windows 保留字符）；空串回落为 `task`，按字符截到 64 个。
pub fn safe_id(id: &str) -> String {
    let s: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    if s.is_empty() {
        "task".into()
    } else {
        s.chars().take(64).collect()
    }
}

/// 会话日志的固定路径：`<logs_dir>/<safe_id>.jsonl`；不检查文件是否存在。
pub fn log_path(session_id: &str) -> PathBuf {
    paths::logs_dir().join(format!("{}.jsonl", safe_id(session_id)))
}

/// 旁路审计：每轮交付 append 到 JSONL，供检索与人看，不进入下一轮输入。
///
/// - entry 是对象时自动补 `at`（毫秒时间戳）后整行写入；非对象包装成 `{at, value}`；
/// - 写前建目录；序列化失败会写成空行，而不是丢时间戳重试；
/// - 返回是否写成功（建目录/打开/写入任一步失败都是 false），调用方一般忽略。
///
/// 注意：文件超过 8 MiB 时轮转为 `.jsonl.1`：先删掉旧的轮转文件再改名
/// （Windows 上目标存在时 `fs::rename` 会失败）；改名失败则截断原文件，
/// 保证日志量级仍受控。
pub fn append_log(session_id: &str, entry: &Value) -> bool {
    let file = log_path(session_id);
    let Some(dir) = file.parent() else { return false };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    if let Ok(meta) = std::fs::metadata(&file) {
        if meta.len() > MAX_LOG_BYTES {
            let rotated = file.with_extension("jsonl.1");
            // 目标已存在时 Windows 的 rename 会失败：先清掉旧轮转文件再改名；
            // 改名仍失败就退化为截断原文件，至少不让日志无限增长。
            let _ = std::fs::remove_file(&rotated);
            if std::fs::rename(&file, &rotated).is_err() {
                let _ = std::fs::OpenOptions::new().write(true).truncate(true).open(&file);
            }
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

/// `read_log` 的返回：文件路径、筛选并截断后的行、过滤前的非空行总数。
pub struct LogSlice {
    /// 实际读取的日志文件路径（即使文件不存在也会返回构造出的路径）
    pub path: PathBuf,
    /// 已经过 grep 过滤 + 条数限制 + 单行截断的行
    pub lines: Vec<String>,
    /// 过滤前的非空行总数，用于界面展示「本次返回 / 总行数」
    pub total: usize,
}

/// 选择性读取：关键词过滤 + 行数上限，避免把整份日志灌进上下文。
///
/// - 一次读完整文件（正常情况下受 8 MiB 轮转限制；改名与截断都失败的极端情况下可能更大）；
///   文件不存在视为空；
/// - `grep` 去首尾空白后转小写做子串匹配（大小写不敏感，不是正则）；
/// - `limit` 夹到 1..=200；`tail=true` 留最后 N 行，否则留前 N 行；
/// - 每行再截到 1200 字符，防止单条超长 JSON 撑爆上下文。
/// 无副作用；返回的 `total` 是过滤前的非空行数，不是命中数。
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

/// 六节标题，顺序就是输出顺序；界面浮层也用同一套命名。
const SECTION_TITLES: [&str; 6] = ["原始任务", "计划", "完成标准", "当前状态", "证据", "未验证的猜想"];

/// 渲染六节状态文档（纯文本，节间空行分隔）。
///
/// 参数：
/// - `original_task`：用户原始任务，逐字保留，空串显示「（空）」；
/// - `plan`：计划项数组，读取 `title` / `criteria` / `state`，`done` 打 `x`；
/// - `progress`：状态文档的结构化数据，读 `criteria/status/hypotheses/assumptions`；
/// - `evidence`：证据行，只应是「命令 + 退出码 + 输出摘要 / 产物路径 / diff」。
///
/// 空计划、空证据、空假设都有中文占位；证据段有 6000 字符总预算（从最新往回收），
/// 其余各节长度由写入端上限约束。纯函数，无副作用。
pub fn state_doc(
    original_task: &str,
    plan: &[Value],
    progress: &Value,
    evidence: &[String],
) -> String {
    let plan_lines = if plan.is_empty() {
        "- （还没有计划）".to_string()
    } else {
        // 每项一行：勾选框 + 标题 + 完成标准；状态只认 done，其余一律未勾选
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
        if v.is_empty() { "（未填写）".to_string() } else { v }
    };
    // 证据段总量上限 6000 字符（与 `task::carried_evidence` 同一口径：
    // 从最新往回收，丢最早的行），防止长任务把每轮提示词持续撑大
    let ev = if evidence.is_empty() {
        "- （还没有证据）".to_string()
    } else {
        const EVIDENCE_BUDGET: usize = 6000;
        let mut used = 0usize;
        let mut lines: Vec<String> = Vec::new();
        for e in evidence.iter().rev() {
            let line = format!("- {}", e);
            let n = line.chars().count() + 1;
            if used + n > EVIDENCE_BUDGET {
                break;
            }
            used += n;
            lines.push(line);
        }
        let omitted = evidence.len() - lines.len();
        if omitted > 0 {
            // lines 目前是「最新 -> 最早」，先腾出提示行空间再从尾部（最早）挤掉
            let note = format!("- （较早的 {} 条证据已省略）", omitted);
            let n = note.chars().count() + 1;
            while used + n > EVIDENCE_BUDGET {
                if let Some(line) = lines.pop() {
                    used -= line.chars().count() + 1;
                } else {
                    break;
                }
            }
            lines.push(note);
        }
        lines.reverse();
        lines.join("\n")
    };
    // 「未验证的猜想」= 澄清阶段的假设（未获确认也会继续执行）+ 模型自己的假设；
    // 两段都非空时用空行分隔，便于模型区分来源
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
