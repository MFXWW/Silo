use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Map, Value};

use crate::approval::Approver;
use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::PErr;

use super::engine::{run_round, Emit};
use super::events::t;
use super::policy;
use super::state::{append_log, state_doc};
use super::tools::{state_tools, terminal, Outcome};

const MAX_STEPS: usize = 24;
const MAX_TOOL_ROUNDS: usize = 6;

const PHASE_PROMPT: &str = "【工作阶段】
你在执行一个多步任务。以下是持续更新的状态文档，它是你唯一的上下文依据。
规则：
- 每次只推进一项计划；完成后用 todo 勾选，并立刻用 deliver 更新「当前状态」。
- 证据只写命令 + 退出码 + 输出摘要、产物路径、diff；不要写「已完成」「看起来没问题」。
- 需要读写文件、运行脚本或测试时用 terminal；命令必须非交互。
- 上下文里有不确定的地方用 log_read 检索日志，不要凭记忆复述。
- 计划全部完成、且证据足以支撑结论时，直接给出最终答复，不要再调用工具。
- 被用户打断时停止当前动作，把进度留在状态文档里。";

fn to_api_messages(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(calls) = m.get("tool_calls") {
                return json!({
                    "role": role,
                    "content": m.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                    "tool_calls": calls,
                });
            }
            if role == "tool" {
                return json!({
                    "role": "tool",
                    "tool_call_id": m.get("tool_call_id").and_then(|v| v.as_str()).unwrap_or(""),
                    "content": m.get("content").and_then(|v| v.as_str()).unwrap_or(""),
                });
            }
            json!({ "role": role, "content": m.get("content").and_then(|v| v.as_str()).unwrap_or("") })
        })
        .collect()
}

fn push_plan(plan: &[Value], progress: &Value, emit: Emit<'_>) {
    emit(json!({ "type": t::PLAN, "plan": plan }));
    emit(json!({ "type": t::PROGRESS, "progress": progress }));
}

fn emit_step(emit: Emit<'_>, step: &Value) {
    emit(json!({ "type": t::STEP, "step": step }));
}

fn make_step(emit: Emit<'_>, seq: &AtomicUsize, kind: &str, extra: Map<String, Value>) -> Value {
    let n = seq.fetch_add(1, Ordering::Relaxed) + 1;
    let mut s = Map::new();
    s.insert("id".into(), json!(format!("st{}", n)));
    s.insert("kind".into(), json!(kind));
    s.insert("state".into(), json!("running"));
    for (k, v) in extra {
        s.insert(k, v);
    }
    let v = Value::Object(s);
    emit_step(emit, &v);
    v
}

fn update_step(emit: Emit<'_>, step: &mut Value, patch: Value) {
    if let (Value::Object(s), Value::Object(p)) = (&mut *step, patch) {
        for (k, v) in p {
            s.insert(k, v);
        }
    }
    emit_step(emit, step);
}

fn add_usage(usage: &mut Value, u: Option<&Value>) {
    let Some(u) = u else { return };
    for key in ["prompt_tokens", "completion_tokens", "total_tokens"] {
        let add = u.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cur = usage.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
        usage[key] = json!(cur + add);
    }
    let cached = u
        .get("prompt_cache_hit_tokens")
        .and_then(|v| v.as_f64())
        .or_else(|| {
            u.get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|v| v.as_f64())
        })
        .unwrap_or(0.0);
    let cur = usage.get("cached_tokens").and_then(|v| v.as_f64()).unwrap_or(0.0);
    usage["cached_tokens"] = json!(cur + cached);
}

fn build_messages(
    system: &str,
    original_task: &str,
    plan: &[Value],
    progress: &Value,
    evidence: &[String],
    workspace: &str,
    extra: &str,
) -> Vec<Value> {
    let doc = state_doc(original_task, plan, progress, evidence, "");
    let mut messages = vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": format!("原始任务（逐字保留，不要改写）：\n{}", original_task) }),
    ];
    if !workspace.is_empty() {
        messages.push(json!({ "role": "system", "content": format!("工作区目录：{}", workspace) }));
    }
    messages.push(json!({ "role": "system", "content": format!("状态文档：\n{}", doc) }));
    if !extra.is_empty() {
        messages.push(json!({ "role": "system", "content": extra }));
    }
    messages
}

fn tool_title_of(call: &super::engine::ToolCall) -> String {
    if call.name == "terminal" {
        let c: String = call
            .args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(70)
            .collect();
        return format!("终端：{}", if c.is_empty() { "…".into() } else { c });
    }
    if call.name == "todo" {
        let a = call.args.get("action").and_then(|v| v.as_str()).unwrap_or("update");
        let t: String = call
            .args
            .get("title")
            .and_then(|v| v.as_str())
            .or_else(|| call.args.get("id").and_then(|v| v.as_str()))
            .unwrap_or("")
            .chars()
            .take(40)
            .collect();
        return if t.is_empty() {
            format!("计划：{}", a)
        } else {
            format!("计划：{} {}", a, t)
        };
    }
    if call.name == "deliver" {
        return format!(
            "状态文档：{}",
            call.args.get("section").and_then(|v| v.as_str()).unwrap_or("")
        );
    }
    if call.name == "log_read" {
        let g: String = call
            .args
            .get("grep")
            .and_then(|v| v.as_str())
            .unwrap_or("最近记录")
            .chars()
            .take(30)
            .collect();
        return format!("日志：{}", g);
    }
    format!("工具：{}", call.name)
}

fn risk_of_tool(name: &str) -> &'static str {
    if name == "terminal" {
        policy::RISK_WRITE
    } else {
        policy::RISK_READ
    }
}

struct TaskCtx<'a> {
    plan: &'a mut Vec<Value>,
    progress: &'a mut Value,
    evidence: &'a mut Vec<String>,
    session_id: &'a str,
    workspace: &'a str,
    timeout: u64,
    cancel: &'a Cancel,
}

async fn exec_tool(name: &str, args: &Value, ctx: TaskCtx<'_>) -> (Outcome, bool) {
    match name {
        "terminal" => (
            terminal::execute(args, ctx.workspace, ctx.timeout, ctx.cancel).await,
            false,
        ),
        "todo" => state_tools::todo(args, ctx.plan),
        "deliver" => state_tools::deliver(args, ctx.progress, ctx.evidence),
        "log_read" => (state_tools::log_read_tool(args, ctx.session_id), false),
        other => (
            Outcome::err("未知工具", format!("错误：未知工具 {}", other)),
            false,
        ),
    }
}

fn tool_specs(cfg: &Config) -> Vec<Value> {
    let mut tools = Vec::new();
    if cfg.terminal_enabled {
        tools.push(terminal::spec(cfg.terminal_timeout));
    }
    tools.push(state_tools::todo_spec());
    tools.push(state_tools::deliver_spec());
    tools.push(state_tools::log_spec());
    tools
}

fn all_tools(cfg: &Config) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&'static str, &'static str)> = Vec::new();
    if cfg.terminal_enabled {
        v.push(("terminal", policy::RISK_WRITE));
    }
    v.push(("todo", policy::RISK_READ));
    v.push(("deliver", policy::RISK_READ));
    v.push(("log_read", policy::RISK_READ));
    v
}

/// 重任务运行时：同一个循环，每项开始时重置上下文，靠状态文档接续。
pub async fn run_task(
    cfg: &Config,
    session_id: &str,
    original_task: &str,
    mut plan: Vec<Value>,
    mut progress: Value,
    cancel: &Cancel,
    emit: Emit<'_>,
    approve: Option<&Approver>,
) -> Result<(), PErr> {
    let mut evidence: Vec<String> = Vec::new();
    let started_at = std::time::Instant::now();
    let workspace = cfg.workspace_dir.clone();
    let seq = AtomicUsize::new(0);
    let mut usage = json!({ "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0, "cached_tokens": 0 });
    let tools = tool_specs(cfg);
    let specs = all_tools(cfg);
    let system = format!("{}\n{}", cfg.system_prompt, PHASE_PROMPT);

    emit(json!({ "type": t::PHASE, "phase": "plan" }));
    emit(json!({
        "type": t::STATUS,
        "text": if plan.is_empty() { "生成计划…".to_string() } else { format!("计划 {} 项", plan.len()) },
    }));

    if plan.is_empty() {
        let mut think = make_step(emit, &seq, "plan", Map::from_iter([("text".to_string(), json!(""))]));
        let payload = json!({
            "model": cfg.model,
            "messages": [
                { "role": "system", "content": "把任务拆成 3–8 个可判定的步骤，用 todo 工具逐项加入，每项都填 criteria。拆完直接结束这一轮。" },
                { "role": "user", "content": original_task }
            ],
            "tools": [state_tools::todo_spec()],
            "tool_choice": "auto",
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": 0.2,
            "max_tokens": 900,
        });

        let think_text = {
            let mut text = String::new();
            let mut on_content = |chunk: &str| {
                text.push_str(chunk);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": chunk }));
            };
            let mut noop = |_: &str| {};
            match run_round(cfg, &payload, cancel, &mut noop, &mut on_content).await {
                Ok(r) => {
                    add_usage(&mut usage, r.usage.as_ref());
                    for call in &r.tool_calls {
                        if call.name != "todo" {
                            continue;
                        }
                        let _ = state_tools::todo(&call.args, &mut plan);
                    }
                    Some(text)
                }
                Err(e) => {
                    if e.is_cancelled() {
                        return Err(e);
                    }
                    None
                }
            }
        };

        let text = match think_text {
            Some(t) => t,
            None => String::new(),
        };
        let shown = if text.is_empty() { "计划已生成".to_string() } else { text };
        update_step(emit, &mut think, json!({ "state": "done", "text": shown }));

        if plan.is_empty() {
            let short: String = original_task.chars().take(80).collect();
            plan.push(json!({
                "id": format!("t{}", crate::util::hex_id(4)),
                "title": short,
                "state": "in_progress",
                "criteria": "",
                "detail": "",
            }));
        }
        push_plan(&plan, &progress, emit);
    }

    emit(json!({ "type": t::PHASE, "phase": "work" }));
    append_log(
        session_id,
        &json!({
            "kind": "plan",
            "plan": plan.iter().map(|t| json!({
                "id": t.get("id"),
                "title": t.get("title"),
                "state": t.get("state"),
            })).collect::<Vec<_>>(),
        }),
    );

    let mut answered = false;
    let mut answer_text = String::new();
    let mut steps = 0usize;
    let mut observation = String::new();
    let mut idle_rounds = 0usize;
    let mut last_plan_sig = String::new();

    while steps < MAX_STEPS {
        if cancel.is_cancelled() {
            return Err(PErr::Cancelled);
        }
        steps += 1;

        let current_idx = plan
            .iter()
            .position(|t| t.get("state").and_then(|v| v.as_str()) == Some("in_progress"))
            .or_else(|| plan.iter().position(|t| t.get("state").and_then(|v| v.as_str()) == Some("pending")));

        if let Some(i) = current_idx {
            if plan[i].get("state").and_then(|v| v.as_str()) == Some("pending") {
                plan[i]["state"] = json!("in_progress");
                push_plan(&plan, &progress, emit);
            }
        }

        let has_status = progress
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_status {
            let status = match current_idx {
                Some(i) => format!(
                    "正在做：{}",
                    plan[i].get("title").and_then(|v| v.as_str()).unwrap_or("")
                ),
                None => "所有计划项已完成，准备验证".to_string(),
            };
            progress["status"] = json!(status);
            push_plan(&plan, &progress, emit);
        }

        let current_line = match current_idx {
            Some(i) => {
                let title = plan[i].get("title").and_then(|v| v.as_str()).unwrap_or("");
                let criteria = plan[i].get("criteria").and_then(|v| v.as_str()).unwrap_or("");
                if criteria.is_empty() {
                    format!("当前项：{}", title)
                } else {
                    format!("当前项：{}（完成标准：{}）", title, criteria)
                }
            }
            None => "计划已全部完成，请做独立验证后给出最终答复。".to_string(),
        };
        let extra = [current_line, if observation.is_empty() { String::new() } else { format!("上一轮工具结果：\n{}", observation) }]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        let messages = build_messages(&system, original_task, &plan, &progress, &evidence, &workspace, &extra);
        let status_text = match current_idx {
            Some(i) => {
                let t: String = plan[i]
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(24)
                    .collect();
                format!("处理中 · {}", t)
            }
            None => "验证中…".to_string(),
        };
        emit(json!({ "type": t::STATUS, "text": status_text }));

        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        let payload = json!({
            "model": cfg.model,
            "messages": to_api_messages(&messages),
            "tools": tools,
            "tool_choice": "auto",
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": cfg.temperature,
            "max_tokens": cfg.max_tokens,
        });

        let round_result = {
            let mut think_text = String::new();
            let mut on_content = |chunk: &str| {
                think_text.push_str(chunk);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": chunk }));
            };
            let mut noop = |_: &str| {};
            match run_round(cfg, &payload, cancel, &mut noop, &mut on_content).await {
                Ok(r) => {
                    if let Value::Object(ref mut s) = think {
                        s.insert("text".into(), json!(think_text));
                    }
                    Ok(r)
                }
                Err(e) => Err(e),
            }
        };

        let r = match round_result {
            Ok(r) => r,
            Err(e) => {
                update_step(emit, &mut think, json!({ "state": "error" }));
                return Err(e);
            }
        };
        add_usage(&mut usage, r.usage.as_ref());
        update_step(emit, &mut think, json!({ "state": "done" }));

        if r.tool_calls.is_empty() {
            answer_text = if !r.content.is_empty() {
                r.content.clone()
            } else {
                think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string()
            };
            answered = true;
            break;
        }

        let mut results: Vec<(super::engine::ToolCall, Outcome)> = Vec::new();
        let mut rounds_for_call = 0usize;
        for call in r.tool_calls {
            if rounds_for_call >= MAX_TOOL_ROUNDS {
                break;
            }
            rounds_for_call += 1;

            let title = tool_title_of(&call);
            let mut step = make_step(
                emit,
                &seq,
                "action",
                Map::from_iter([
                    ("name".to_string(), json!(call.name)),
                    ("title".to_string(), json!(title)),
                    ("args".to_string(), call.args.clone()),
                ]),
            );

            let known = specs.iter().any(|(n, _)| *n == call.name.as_str());
            let risk = risk_of_tool(&call.name);
            let mut outcome: Option<Outcome> = None;

            if !known {
                outcome = Some(Outcome::err("未知工具", format!("错误：未知工具 {}", call.name)));
            } else if policy::requires_approval(risk) {
                if let Some(approver) = approve {
                    emit(json!({
                        "type": t::APPROVAL_REQUEST,
                        "id": step.get("id"),
                        "name": call.name,
                        "risk": risk,
                        "args": call.args,
                    }));
                    update_step(emit, &mut step, json!({ "state": "running", "title": format!("等待审批：{}", title) }));
                    let step_id = step.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let allowed = approver.ask(&step_id, emit).await;
                    if cancel.is_cancelled() {
                        return Err(PErr::Cancelled);
                    }
                    if !allowed {
                        append_log(
                            session_id,
                            &json!({ "kind": "approval", "tool": call.name, "allowed": false, "args": call.args }),
                        );
                        update_step(emit, &mut step, json!({ "state": "error", "ok": false, "summary": "已拒绝" }));
                        evidence.push(format!("{} 被拒绝", call.name));
                        continue;
                    }
                    append_log(
                        session_id,
                        &json!({ "kind": "approval", "tool": call.name, "allowed": true, "args": call.args }),
                    );
                    update_step(emit, &mut step, json!({ "state": "running", "title": title }));
                }
            }

            let out = match outcome {
                Some(o) => o,
                None => match exec_tool(
                    &call.name,
                    &call.args,
                    TaskCtx {
                        plan: &mut plan,
                        progress: &mut progress,
                        evidence: &mut evidence,
                        session_id,
                        workspace: &workspace,
                        timeout: cfg.terminal_timeout,
                        cancel,
                    },
                )
                .await
                {
                    (o, changed) => {
                        if changed {
                            push_plan(&plan, &progress, emit);
                        }
                        o
                    }
                },
            };

            update_step(
                emit,
                &mut step,
                json!({ "state": if out.ok { "done" } else { "error" }, "ok": out.ok, "summary": out.summary }),
            );
            append_log(
                session_id,
                &json!({
                    "kind": "tool",
                    "tool": call.name,
                    "args": call.args,
                    "ok": out.ok,
                    "summary": out.summary,
                    "content": out.content.chars().take(4000).collect::<String>(),
                }),
            );
            if let Some(ev) = &out.evidence {
                evidence.push(ev.chars().take(500).collect());
            } else if call.name == "terminal" {
                evidence.push(format!("terminal：{}", out.summary));
            }
            results.push((call, out));
        }

        // 只带最近一轮、截断后的工具结果，供下一步决策；历史细节仍靠状态文档与日志
        if results.is_empty() {
            observation.clear();
        } else {
            let mut budget: i64 = 6000;
            let mut chunks = Vec::new();
            for (call, out) in &results {
                let text = if out.content.is_empty() { out.summary.clone() } else { out.content.clone() };
                let room = budget.clamp(0, 2500) as usize;
                let part = format!("{}\n{}", tool_title_of(call), text.chars().take(room).collect::<String>());
                budget -= part.chars().count() as i64;
                chunks.push(part);
                if budget <= 0 {
                    break;
                }
            }
            observation = chunks.join("\n\n");
        }

        let sig = plan
            .iter()
            .map(|t| {
                format!(
                    "{}:{}",
                    t.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                    t.get("state").and_then(|v| v.as_str()).unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        if results.is_empty() && sig == last_plan_sig {
            idle_rounds += 1;
        } else {
            idle_rounds = 0;
        }
        last_plan_sig = sig;

        // 连续两轮既没工具结果也没推进计划：停止循环，直接进入交付
        if idle_rounds >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    // deliver：把最后一轮状态落成结论，答案在此阶段流出
    emit(json!({ "type": t::PHASE, "phase": "deliver" }));
    emit(json!({ "type": t::STATUS, "text": if answered { "" } else { "整理结论…" } }));

    if !answered {
        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        let payload = json!({
            "model": cfg.model,
            "messages": to_api_messages(&build_messages(
                &system,
                original_task,
                &plan,
                &progress,
                &evidence,
                &workspace,
                "计划已结束。请给出最终答复：结论、改动与验证方式；没有验证的部分要明确说明。",
            )),
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": cfg.temperature,
            "max_tokens": cfg.max_tokens,
        });
        let r = {
            let mut text = String::new();
            let mut on_content = |chunk: &str| {
                text.push_str(chunk);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": chunk }));
            };
            let mut noop = |_: &str| {};
            let r = run_round(cfg, &payload, cancel, &mut noop, &mut on_content).await?;
            if let Value::Object(ref mut s) = think {
                s.insert("text".into(), json!(text));
            }
            r
        };
        add_usage(&mut usage, r.usage.as_ref());
        update_step(emit, &mut think, json!({ "state": "done" }));
        answer_text = if !r.content.is_empty() {
            r.content
        } else {
            think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string()
        };
    }

    emit(json!({ "type": t::PHASE, "phase": "answer" }));
    emit(json!({ "type": t::STATUS, "text": "" }));
    let total = answer_text.chars().count();
    for chunk in crate::util::chunks_of(&answer_text, 160) {
        if cancel.is_cancelled() {
            return Err(PErr::Cancelled);
        }
        emit(json!({ "type": t::DELTA, "text": chunk }));
        if total > 400 {
            tokio::time::sleep(std::time::Duration::from_millis(6)).await;
        }
    }

    append_log(
        session_id,
        &json!({
            "kind": "run",
            "ms": started_at.elapsed().as_millis() as u64,
            "steps": steps,
            "usage": usage,
            "plan": plan.iter().map(|t| t.get("state").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        }),
    );
    emit(json!({ "type": t::USAGE, "usage": usage }));
    emit(json!({ "type": t::DONE }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::Approvals;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sse(content: &str, calls: &[(&str, &str, Value)]) -> String {
        let mut out = String::new();
        if !content.is_empty() {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({ "choices": [{ "delta": { "content": content } }] })
            ));
        }
        for (i, (id, name, args)) in calls.iter().enumerate() {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({
                    "choices": [{
                        "delta": {
                            "tool_calls": [{
                                "index": i,
                                "id": id,
                                "function": { "name": name, "arguments": args.to_string() }
                            }]
                        }
                    }]
                })
            ));
        }
        out.push_str(&format!(
            "data: {}\n\n",
            json!({
                "choices": [{ "delta": {} }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12 }
            })
        ));
        out.push_str("data: [DONE]\n\n");
        out
    }

    /// 本地假端点：按顺序返回脚本帧，最后一帧重复
    async fn spawn_server(script: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let body = if idx + 1 < script.len() {
                    script[idx].clone()
                } else {
                    script.last().cloned().unwrap_or_default()
                };
                idx += 1;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{}", port)
    }

    #[tokio::test]
    async fn heavy_task_plans_executes_approved_command_and_delivers() {
        let work = std::env::temp_dir().join(format!("silo-work-{}", crate::util::hex_id(4)));
        let data = std::env::temp_dir().join(format!("silo-data-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("SILO_DATA", &data);

        let base = spawn_server(vec![
            sse(
                "",
                &[
                    ("c1", "todo", json!({ "action": "add", "title": "写入文件", "criteria": "文件存在且内容匹配" })),
                    ("c2", "todo", json!({ "action": "add", "title": "运行测试", "criteria": "退出码 0" })),
                ],
            ),
            sse("", &[("c3", "terminal", json!({ "command": "echo hello-silo > out.txt" }))]),
            sse(
                "",
                &[
                    ("c4", "todo", json!({ "action": "done", "id": "1" })),
                    ("c5", "deliver", json!({ "section": "status", "content": "第一项已完成，下一步运行测试" })),
                ],
            ),
            sse("全部完成：已写入 out.txt 并确认内容。", &[]),
        ])
        .await;

        let cfg = Config {
            api_key: "test".into(),
            base_url: base,
            model: "fake".into(),
            temperature: 0.0,
            max_tokens: 500,
            system_prompt: "你是 Silo。".into(),
            workspace_dir: work.to_string_lossy().to_string(),
            terminal_enabled: true,
            terminal_timeout: 20,
            ..Config::default()
        };

        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let approvals = Approvals::default();
        let run_id = "smoke".to_string();
        let cancel = Cancel::new();
        let approver = Approver {
            run_id: run_id.clone(),
            approvals: approvals.clone(),
            cancel: cancel.clone(),
        };

        let emit = {
            let events = events.clone();
            move |ev: Value| events.lock().unwrap().push(ev)
        };

        // 审批由后台轮询放行：approval-request 事件先于注册发出
        let watcher = {
            let events = events.clone();
            let approvals = approvals.clone();
            let run_id = run_id.clone();
            tokio::spawn(async move {
                for _ in 0..400 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let ids: Vec<String> = events
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("approval-request"))
                        .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
                        .collect();
                    for id in ids {
                        approvals.settle(&run_id, &id, true);
                    }
                }
            })
        };

        run_task(
            &cfg,
            "sess-smoke",
            "修复构建脚本并运行测试",
            Vec::new(),
            json!({}),
            &cancel,
            &emit,
            Some(&approver),
        )
        .await
        .unwrap();
        watcher.abort();

        let list = events.lock().unwrap().clone();
        let kind = |e: &Value| e.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let kinds: Vec<String> = list.iter().map(|e| kind(e)).collect();
        let answer: String = list
            .iter()
            .filter(|e| kind(e) == "delta")
            .filter_map(|e| e.get("text").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .collect();
        let plan_len = list
            .iter()
            .filter(|e| kind(e) == "plan")
            .last()
            .and_then(|e| e.get("plan").and_then(|p| p.as_array()).map(|a| a.len()))
            .unwrap_or(0);

        assert!(kinds.iter().any(|k| k == "approval-request"), "terminal 应转人工审批");
        let out = work.join("out.txt");
        assert!(out.exists(), "命令应在工作区执行");
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim(), "hello-silo");
        assert_eq!(plan_len, 2, "plan 事件应回传两项");
        assert!(answer.contains("全部完成"), "答案应流式输出，实际：{}", answer);
        assert_eq!(kinds.last().map(|s| s.as_str()), Some("done"));
        assert!(
            crate::paths::logs_dir().join("sess-smoke.jsonl").exists(),
            "审计日志应落盘"
        );

        let _ = std::fs::remove_dir_all(&work);
    }
}
