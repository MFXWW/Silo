//! `todo` 工具：运行时唯一能改动计划与状态文档的入口。
//!
//! `todo` 按 `action` 分派：
//! - `add`：新增计划项（title 必填，可带 criteria/detail），状态从 pending 开始；
//! - `update`：改标题/完成标准/说明/state，state 必须是四个状态之一；
//! - `done`：把某项勾完成，清掉 skipped 与连续阻塞计数；
//! - `remove`：删掉某项；
//! - `list`：只读返回当前计划；
//! - `doc`：就地更新状态文档的一节（criteria/status/hypotheses/assumptions
//!   覆盖，evidence 追加）。
//!
//! 定位计划项时 `id` 依次尝试：1 起的序号 → 项 id → 标题子串（忽略大小写）。
//! 防护规则：`blocked` 必须带 detail 说明原因；连续阻塞 3 次自动跳过该条；
//! 跳过后的项不能再改回其它状态（仍允许手动 done），避免同一死路无限重试。
//!
//! 返回 `(Outcome, changed)`；`changed=false` 表示计划/进度没被改动，主循环据此
//! 决定是否补推 plan/progress 事件。`log_read_tool` 是旧会话兼容用的只读工具，
//! 直接复用 `state::read_log`。

use serde_json::{json, Value};

use crate::agent::state::read_log;

use super::Outcome;

/// 计划项允许的四个状态；`blocked` 需要 detail 说明原因，其余无条件可用。
const STATES: [&str; 4] = ["pending", "in_progress", "blocked", "done"];

/// 把计划渲染成给模型/界面看的编号列表：`1. [x] 标题 — 说明`。
///
/// done 优先显示 `x`，其次 `skipped` 显示 `-`，其余留空；空计划给中文占位。
/// 纯函数，不修改入参。
fn render_plan(plan: &[Value]) -> String {
    if plan.is_empty() {
        return "（计划为空）".into();
    }
    plan.iter()
        .enumerate()
        .map(|(i, t)| {
            let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let detail = t.get("detail").and_then(|v| v.as_str()).unwrap_or("");
            let skipped = t.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false);
            let mark = if t.get("state").and_then(|v| v.as_str()) == Some("done") {
                "x"
            } else if skipped {
                "-"
            } else {
                " "
            };
            if detail.is_empty() {
                format!("{}. [{}] {}", i + 1, mark, title)
            } else {
                format!("{}. [{}] {} — {}", i + 1, mark, title, detail)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 在计划里定位一项，返回 0 起的下标。
///
/// `reference` 的解析顺序：
/// 1. 数字（或能解析成数字的字符串）按 1 起序号；越界或 0 都不会直接返回；
/// 2. 字符串按项 `id` 精确匹配；
/// 3. 再按标题子串匹配（两边都转小写）。
/// `null` / 空引用或全部落空返回 None；数字 0 会变成巨大下标，最终同样落空。
fn find_item(plan: &[Value], reference: &Value) -> Option<usize> {
    let empty = Value::Null;
    let r = if reference.is_null() { &empty } else { reference };
    if r.is_null() {
        return None;
    }
    let as_num = match r {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    };
    let mut idx: Option<usize> = as_num.map(|n| (n - 1) as usize);
    if idx.map(|i| i >= plan.len()).unwrap_or(true) {
        if let Some(s) = r.as_str() {
            idx = plan
                .iter()
                .position(|t| t.get("id").and_then(|v| v.as_str()) == Some(s));
        }
    }
    if idx.map(|i| i >= plan.len()).unwrap_or(true) {
        if let Some(s) = r.as_str() {
            let q = s.to_lowercase();
            idx = plan.iter().position(|t| {
                t.get("title")
                    .and_then(|v| v.as_str())
                    .map(|t| t.to_lowercase().contains(&q))
                    .unwrap_or(false)
            });
        }
    }
    idx.filter(|i| *i < plan.len())
}

/// `todo` 的 function-calling schema：action 必填；`doc` 额外用 section/content，
/// `blocked` 要求调用方自己把原因写进 detail（运行时会再校验一次）。
pub fn todo_spec() -> Value {
    super::spec(
        "todo",
        "维护任务计划与状态文档。add 新增（title 必填）；update 修改标题/状态；done 勾选；remove 删除；list 列出；doc 就地更新状态文档的一节（section=criteria/status/evidence/hypotheses/assumptions，evidence 为追加，其余覆盖）。每项都应带可判定的完成标准。",
        json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["add", "update", "done", "remove", "list", "doc"] },
                "id": { "type": "string", "description": "目标项 id 或序号（从 1 开始）；add 时省略" },
                "title": { "type": "string", "description": "项标题；add 必填" },
                "criteria": { "type": "string", "description": "完成标准，必须可判定" },
                "state": { "type": "string", "enum": STATES },
                "detail": { "type": "string", "description": "补充说明或阻塞原因（blocked 时必填）" },
                "section": { "type": "string", "enum": ["criteria", "status", "evidence", "hypotheses", "assumptions"] },
                "content": { "type": "string", "description": "doc 时该节的新内容；evidence 追加" }
            },
            "required": ["action"]
        }),
    )
}

/// todo：只有它能在运行时改动计划与状态文档；返回 (结果, 是否有变化)。
///
/// 入参：`args` 是模型给的参数；`plan` / `progress` / `evidence` 就地修改。
/// - `doc` 转交 `deliver`；`list` 只读且 changed=false；
/// - `add` 要求非空 title，id 由时间戳片段 + 递增序号拼成，并保证与已有 id 不重复；
/// - `remove` / `done` / `update` 先经 `find_item` 定位，找不到返回错误与当前计划；
/// - `done` 同时清 skipped 与 retries；`update` 只改传入的字段，直接改 state=done
///   也会清 skipped；state 不在枚举内时返回错误且 changed=false。
///
/// 防护：`update` 的非法 state 曾静默忽略却仍返回 changed=true（已改为报错）；
/// `update` 直设 state=done 曾不清 skipped，与 `done` 动作不一致（现已统一）。
pub fn todo(args: &Value, plan: &mut Vec<Value>, progress: &mut Value, evidence: &mut Vec<String>) -> (Outcome, bool) {
    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let text = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();

    if action == "doc" {
        return deliver(args, progress, evidence);
    }

    if action == "list" {
        return (Outcome::new(true, format!("{} 项", plan.len()), render_plan(plan)), false);
    }

    if action == "add" {
        let title = text("title").trim().to_string();
        if title.is_empty() {
            return (Outcome::err("缺少标题", "错误：add 需要 title。"), false);
        }
        let base = format!("t{}", crate::util::now_ms().to_string().get(2..).unwrap_or("0"));
        // id = 毫秒时间戳去掉前两位 + 序号；同一毫秒可能生成相同前缀，
        // 因此从当前计划长度起递增序号，直到与已有 id 不重复
        let mut id = format!("{}{}", base, plan.len());
        let mut n = plan.len() + 1;
        while plan
            .iter()
            .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
        {
            id = format!("{}{}", base, n);
            n += 1;
        }
        plan.push(json!({
            "id": id,
            "title": title.chars().take(300).collect::<String>(),
            "state": "pending",
            "criteria": text("criteria").chars().take(500).collect::<String>(),
            "detail": text("detail").chars().take(2000).collect::<String>(),
            "retries": 0,
            "skipped": false,
        }));
        let short: String = title.chars().take(24).collect();
        return (
            Outcome::new(true, format!("已新增「{}」", short), render_plan(plan)),
            true,
        );
    }

    let reference = args.get("id").cloned().unwrap_or(Value::Null);
    let hit = find_item(plan, &reference);
    let Some(index) = hit else {
        let shown = match &reference {
            Value::Null => "（空）".to_string(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        return (
            Outcome::err(
                "找不到该项",
                format!("错误：找不到 {}。当前：\n{}", shown, render_plan(plan)),
            ),
            false,
        );
    };

    if action == "remove" {
        plan.remove(index);
        return (Outcome::new(true, "已删除", render_plan(plan)), true);
    }
    if action == "done" {
        // 勾选即收尾：同时清掉跳过标记与重试计数，避免旧状态影响后续统计
        plan[index]["state"] = json!("done");
        plan[index]["skipped"] = json!(false);
        plan[index]["retries"] = json!(0);
        return (Outcome::new(true, "已勾选", render_plan(plan)), true);
    }
    if action == "update" {
        // 先校验 state 再改动任何字段，非法值返回错误且 changed=false
        let next_state = args.get("state").and_then(|v| v.as_str());
        if let Some(v) = next_state {
            if !STATES.contains(&v) {
                return (
                    Outcome::err(
                        "无效状态",
                        format!("错误：state 只能是 {}。", STATES.join(" / ")),
                    ),
                    false,
                );
            }
        }
        let title = text("title");
        if !title.trim().is_empty() {
            plan[index]["title"] = json!(title.trim().chars().take(300).collect::<String>());
        }
        if let Some(v) = args.get("criteria").and_then(|v| v.as_str()) {
            plan[index]["criteria"] = json!(v.chars().take(500).collect::<String>());
        }
        if let Some(v) = args.get("detail").and_then(|v| v.as_str()) {
            plan[index]["detail"] = json!(v.chars().take(2000).collect::<String>());
        }
        let mut skipped_now = false;
        if let Some(v) = next_state {
            let already_skipped = plan[index].get("skipped").and_then(|s| s.as_bool()).unwrap_or(false);
            // 已达重试上限的项只允许改回 done，防止死路被反复唤醒
            if already_skipped && v != "done" {
                return (
                    Outcome::err(
                        "该项已跳过",
                        format!("错误：该项已达重试上限并被跳过，不能再改为 {}。", v),
                    ),
                    false,
                );
            }
            if v == "blocked" {
                // blocked 必须写原因；连续 3 次则自动跳过并在 detail 里标注次数
                let reason = plan[index]
                    .get("detail")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if reason.is_empty() {
                    return (
                        Outcome::err(
                            "缺少阻塞原因",
                            "错误：state=blocked 必须在 detail 里写明阻塞原因。",
                        ),
                        false,
                    );
                }
                let retries = plan[index].get("retries").and_then(|x| x.as_u64()).unwrap_or(0) + 1;
                plan[index]["retries"] = json!(retries);
                if retries >= 3 {
                    plan[index]["skipped"] = json!(true);
                    let detail = plan[index]["detail"].as_str().unwrap_or("").to_string();
                    plan[index]["detail"] = json!(format!("{}（连续阻塞 {} 次，已跳过）", detail, retries));
                    skipped_now = true;
                }
            } else {
                // 离开 blocked 视为重新推进，连续阻塞计数归零；
                // 直接改 state=done 时与 done 动作保持一致，同时清掉 skipped
                plan[index]["retries"] = json!(0);
                if v == "done" {
                    plan[index]["skipped"] = json!(false);
                }
            }
            plan[index]["state"] = json!(v);
        }
        let summary = if skipped_now { "已跳过（连续阻塞 3 次）" } else { "已更新" };
        return (Outcome::new(true, summary, render_plan(plan)), true);
    }

    (
        Outcome::err("未知 action", format!("错误：未知 action {}", action)),
        false,
    )
}

/// 状态文档各小节及其中文标签；`section` 参数的合法取值就是这里的键。
const DOC_SECTIONS: [(&str, &str); 5] = [
    ("criteria", "完成标准"),
    ("status", "当前状态"),
    ("evidence", "证据"),
    ("hypotheses", "未验证的猜想"),
    ("assumptions", "澄清假设"),
];

/// `action=doc` 的实现：更新状态文档某一节。
///
/// - `section` 必须属于 `DOC_SECTIONS`，否则返回错误并列出可选值（changed=false）；
/// - `evidence`：非空内容追加一条（每条最多 500 字符），返回当前总条数；
/// - 其余节：写进 `progress[section]`，最多 2000 字符；空内容会把该节覆盖成空串。
/// 成功时第二项恒为 true，即使 evidence 内容为空（没有实际追加）也如此。
pub fn deliver(
    args: &Value,
    progress: &mut Value,
    evidence: &mut Vec<String>,
) -> (Outcome, bool) {
    let section = args.get("section").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

    let Some((_, label)) = DOC_SECTIONS.iter().find(|(k, _)| *k == section) else {
        return (
            Outcome::err(
                "未知小节",
                format!(
                    "错误：section 只能是 {}",
                    DOC_SECTIONS.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(" / ")
                ),
            ),
            false,
        );
    };

    if section == "evidence" {
        if !content.is_empty() {
            evidence.push(content.chars().take(500).collect());
        }
        return (
            Outcome::new(true, "已追加证据", format!("证据 {} 条", evidence.len())),
            true,
        );
    }

    if let Value::Object(map) = progress {
        map.insert(section.clone(), json!(content.chars().take(2000).collect::<String>()));
    }
    (
        Outcome::new(
            true,
            format!("已更新{}", label),
            format!("{}：{}", label, content.chars().take(120).collect::<String>()),
        ),
        true,
    )
}

/// 旧版 `log_read` 工具：读当前会话 JSONL 日志，返回命中行与路径。
///
/// 默认取最后 40 条（tail=true），`limit` 由 `state::read_log` 夹到 1..=200；
/// 没有匹配行时返回错误结果，content 带日志路径便于排查。只读，无副作用。
pub fn log_read_tool(args: &Value, session_id: &str) -> Outcome {
    let grep = args.get("grep").and_then(|v| v.as_str()).unwrap_or("");
    let limit = args.get("limit").and_then(|v| v.as_f64()).map(|v| v as u32).unwrap_or(40);
    let tail = args.get("tail").and_then(|v| v.as_bool()).unwrap_or(true);
    let res = read_log(session_id, grep, limit, tail);
    let path = res.path.to_string_lossy();
    if res.lines.is_empty() {
        return Outcome::err("日志为空", format!("日志路径：{}\n（没有匹配的记录）", path));
    }
    Outcome::new(
        true,
        format!("{}/{} 条", res.lines.len(), res.total),
        format!("日志路径：{}\n{}", path, res.lines.join("\n")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用空的进度与证据跑一次 `todo`，供不需要检查文档的用例复用。
    fn run(args: Value, plan: &mut Vec<Value>) -> (Outcome, bool) {
        let mut progress = json!({});
        let mut evidence = Vec::new();
        todo(&args, plan, &mut progress, &mut evidence)
    }

    /// 往计划里加一项，并断言成功且确实改动了计划。
    fn add_one(plan: &mut Vec<Value>) {
        let (out, changed) = run(json!({ "action": "add", "title": "写入文件" }), plan);
        assert!(out.ok && changed);
    }

    /// 防回归：blocked 不带 detail 时必须拒绝且不改状态，
    /// 否则模型可以无理由地反复把任务标成阻塞。
    #[test]
    fn blocked_without_reason_is_rejected() {
        let mut plan = Vec::new();
        add_one(&mut plan);
        let (out, changed) = run(json!({ "action": "update", "id": "1", "state": "blocked" }), &mut plan);
        assert!(!out.ok, "没有 detail 应被拒绝");
        assert!(!changed);
        assert_eq!(plan[0]["state"], json!("pending"));
    }

    /// 连续 3 次 blocked 后自动跳过：保留 retries/skipped 供后续轮次看到，
    /// 之后禁止改回进行中，但仍允许手动 done（给用户/模型一个收尾出口）。
    #[test]
    fn consecutive_blocked_skips_after_three() {
        let mut plan = Vec::new();
        add_one(&mut plan);
        for n in 1..=3 {
            let (out, _) = run(
                json!({ "action": "update", "id": "1", "state": "blocked", "detail": "缺少凭据" }),
                &mut plan,
            );
            assert!(out.ok, "第 {} 次阻塞应记录", n);
        }
        assert_eq!(plan[0]["retries"], json!(3));
        assert_eq!(plan[0]["skipped"], json!(true));

        let (out, _) = run(json!({ "action": "update", "id": "1", "state": "in_progress" }), &mut plan);
        assert!(!out.ok, "已跳过的项不能再回到进行中");

        let (out, _) = run(json!({ "action": "done", "id": "1" }), &mut plan);
        assert!(out.ok, "仍允许手动勾选完成");
    }

    /// 重新进入 in_progress 必须把连续阻塞计数清零，否则偶发失败会累积到误跳过。
    #[test]
    fn in_progress_resets_retries() {
        let mut plan = Vec::new();
        add_one(&mut plan);
        run(json!({ "action": "update", "id": "1", "state": "blocked", "detail": "临时失败" }), &mut plan);
        assert_eq!(plan[0]["retries"], json!(1));
        run(json!({ "action": "update", "id": "1", "state": "in_progress" }), &mut plan);
        assert_eq!(plan[0]["retries"], json!(0), "重新推进后应重置连续阻塞计数");
    }

    /// `doc` 的两种写入语义：普通节覆盖写进 progress，evidence 追加到清单。
    #[test]
    fn doc_action_writes_progress_and_appends_evidence() {
        let mut plan = Vec::new();
        let mut progress = json!({});
        let mut evidence = Vec::new();
        let (a, changed) = todo(
            &json!({ "action": "doc", "section": "status", "content": "正在写测试" }),
            &mut plan,
            &mut progress,
            &mut evidence,
        );
        assert!(a.ok && changed);
        assert_eq!(progress["status"], json!("正在写测试"));
        todo(
            &json!({ "action": "doc", "section": "evidence", "content": "cargo test → 0" }),
            &mut plan,
            &mut progress,
            &mut evidence,
        );
        assert_eq!(evidence.len(), 1);
    }
}
