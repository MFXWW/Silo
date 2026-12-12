use serde_json::{json, Value};

use crate::agent::state::read_log;

use super::Outcome;

const STATES: [&str; 4] = ["pending", "in_progress", "blocked", "done"];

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

/// todo：只有它能在运行时改动计划与状态文档；返回 (结果, 是否有变化)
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
        let id = format!("t{}{}", crate::util::now_ms().to_string().get(2..).unwrap_or("0"), plan.len());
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
        plan[index]["state"] = json!("done");
        plan[index]["skipped"] = json!(false);
        plan[index]["retries"] = json!(0);
        return (Outcome::new(true, "已勾选", render_plan(plan)), true);
    }
    if action == "update" {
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
        if let Some(v) = args.get("state").and_then(|v| v.as_str()) {
            if STATES.contains(&v) {
                let already_skipped = plan[index].get("skipped").and_then(|s| s.as_bool()).unwrap_or(false);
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
                    plan[index]["retries"] = json!(0);
                }
                plan[index]["state"] = json!(v);
            }
        }
        let summary = if skipped_now { "已跳过（连续阻塞 3 次）" } else { "已更新" };
        return (Outcome::new(true, summary, render_plan(plan)), true);
    }

    (
        Outcome::err("未知 action", format!("错误：未知 action {}", action)),
        false,
    )
}

const DOC_SECTIONS: [(&str, &str); 5] = [
    ("criteria", "完成标准"),
    ("status", "当前状态"),
    ("evidence", "证据"),
    ("hypotheses", "未验证的猜想"),
    ("assumptions", "澄清假设"),
];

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

    fn run(args: Value, plan: &mut Vec<Value>) -> (Outcome, bool) {
        let mut progress = json!({});
        let mut evidence = Vec::new();
        todo(&args, plan, &mut progress, &mut evidence)
    }

    fn add_one(plan: &mut Vec<Value>) {
        let (out, changed) = run(json!({ "action": "add", "title": "写入文件" }), plan);
        assert!(out.ok && changed);
    }

    #[test]
    fn blocked_without_reason_is_rejected() {
        let mut plan = Vec::new();
        add_one(&mut plan);
        let (out, changed) = run(json!({ "action": "update", "id": "1", "state": "blocked" }), &mut plan);
        assert!(!out.ok, "没有 detail 应被拒绝");
        assert!(!changed);
        assert_eq!(plan[0]["state"], json!("pending"));
    }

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

    #[test]
    fn in_progress_resets_retries() {
        let mut plan = Vec::new();
        add_one(&mut plan);
        run(json!({ "action": "update", "id": "1", "state": "blocked", "detail": "临时失败" }), &mut plan);
        assert_eq!(plan[0]["retries"], json!(1));
        run(json!({ "action": "update", "id": "1", "state": "in_progress" }), &mut plan);
        assert_eq!(plan[0]["retries"], json!(0), "重新推进后应重置连续阻塞计数");
    }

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
