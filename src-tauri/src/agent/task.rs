use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Map, Value};

use crate::approval::Approver;
use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{self, PErr};
use crate::util::now_ms;

use super::engine::{run_round, Emit};
use super::events::t;
use super::policy;
use super::prompt::{fetch_page_tool, helper_model, tool_title, web_search_tool, ToolPlan};
use super::state::{append_log, state_doc};
use super::tools::{state_tools, terminal, Outcome};

const MAX_STEPS: usize = 24;
const MAX_TOOL_ROUNDS: usize = 6;
const MAX_CLARIFY_QUESTIONS: usize = 3;

const CLARIFY_PROMPT: &str = "【澄清】你要判断用户任务里有没有必须由用户补全、否则容易做错的信息。
最多提 3 个问题；如果任务已经足够清楚，questions 就留空。
同时给出：在拿不到回答时你准备采用的假设（assumptions），要具体、可执行。
只输出一个 JSON 对象，不要 Markdown、不要解释：{\"questions\":[\"...\"],\"assumptions\":[\"...\"]}";

const PHASE_PROMPT: &str = "【工作阶段】
你在执行一个任务。以下是持续更新的状态文档，它是你唯一的上下文依据。
规则：
- 需要多步推进时用 todo 建立计划，并给每项写可判定的完成标准；每完成一项就勾选，并立刻用 deliver 更新「当前状态」。
- 证据只写命令 + 退出码 + 输出摘要、产物路径、diff；不要写「已完成」「看起来没问题」。
- 需要读写文件、运行脚本或测试时用 terminal；命令必须非交互。
- 上下文里有不确定的地方用 log_read 检索日志，不要凭记忆复述。
- 要不要再验证、验证到什么程度，由你判断并负责：需要时自己跑测试或检查产物，没核实过的结论在答复里标明即可。
- 计划完成、且证据足以支撑结论时，直接给出最终答复，不要再调用工具。
- 被用户打断时停止当前动作，把进度留在状态文档里。";

const DIRECT_PROMPT: &str = "【当前任务】
直接完成用户请求：需要时调用可用工具，完成后用最终答复说明结论与依据。
- 不要调用没有提供的工具，也不要编造没有执行过的操作或结果。
- 命令必须非交互；涉及写入时说明改了什么。
- 用户只是闲聊或提问时不必调用工具，直接回答。";

fn to_api_messages(messages: &[Value], with_reasoning: bool) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            if with_reasoning {
                super::engine::to_api_message_with_reasoning(m)
            } else {
                super::engine::to_api_message(m)
            }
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
    history: &[Value],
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
    // 之前的对话历史接在稳定前缀之后，保持前缀缓存命中
    messages.extend(history.iter().cloned());
    messages.push(json!({ "role": "system", "content": format!("状态文档：\n{}", doc) }));
    if !extra.is_empty() {
        messages.push(json!({ "role": "system", "content": extra }));
    }
    messages
}

fn build_direct_messages(system: &str, history: &[Value], workspace: &str, extra: &str) -> Vec<Value> {
    let mut messages = vec![json!({ "role": "system", "content": system })];
    if !workspace.is_empty() {
        messages.push(json!({ "role": "system", "content": format!("工作区目录：{}", workspace) }));
    }
    messages.extend(history.iter().cloned());
    if !extra.is_empty() {
        messages.push(json!({ "role": "system", "content": extra }));
    }
    messages
}

fn tool_title_of(call: &super::engine::ToolCall) -> String {
    if call.name == "web_search" || call.name == "fetch_page" {
        return tool_title(&call.name, &call.args);
    }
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
    cfg: &'a Config,
    plan: &'a mut Vec<Value>,
    progress: &'a mut Value,
    evidence: &'a mut Vec<String>,
    sources: &'a mut Vec<Value>,
    session_id: &'a str,
    workspace: &'a str,
    timeout: u64,
    cancel: &'a Cancel,
    emit: Emit<'a>,
    step_id: &'a str,
}

async fn exec_tool(name: &str, args: &Value, ctx: TaskCtx<'_>) -> (Outcome, bool) {
    match name {
        "terminal" => {
            let envs = [
                ("SILO_SESSION_ID".to_string(), ctx.session_id.to_string()),
                (
                    "SILO_LOG_DIR".to_string(),
                    crate::paths::logs_dir().to_string_lossy().to_string(),
                ),
            ];
            (
                terminal::execute_with_env(args, ctx.workspace, ctx.timeout, ctx.cancel, &envs).await,
                false,
            )
        }
        "todo" => state_tools::todo(args, ctx.plan),
        "deliver" => state_tools::deliver(args, ctx.progress, ctx.evidence),
        "log_read" => (state_tools::log_read_tool(args, ctx.session_id), false),
        "web_search" | "fetch_page" => (
            super::engine::execute_tool(
                name,
                args,
                ctx.cfg,
                ctx.cancel,
                ctx.sources,
                ctx.emit,
                ctx.step_id,
            )
            .await,
            false,
        ),
        other => (
            Outcome::err("未知工具", format!("错误：未知工具 {}", other)),
            false,
        ),
    }
}

fn tool_specs(cfg: &Config, plan: &ToolPlan) -> Vec<Value> {
    let mut tools = Vec::new();
    if plan.has("web_search") {
        tools.push(web_search_tool());
    }
    if plan.has("fetch_page") {
        tools.push(fetch_page_tool());
    }
    if cfg.terminal_enabled && plan.has("terminal") {
        tools.push(terminal::spec(cfg.terminal_timeout));
    }
    if plan.todo {
        tools.push(state_tools::todo_spec());
        tools.push(state_tools::deliver_spec());
    }
    if plan.has("log_read") {
        tools.push(state_tools::log_spec());
    }
    tools
}

fn all_tools(cfg: &Config, plan: &ToolPlan) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&'static str, &'static str)> = Vec::new();
    if plan.has("web_search") {
        v.push(("web_search", policy::RISK_READ));
    }
    if plan.has("fetch_page") {
        v.push(("fetch_page", policy::RISK_READ));
    }
    if cfg.terminal_enabled && plan.has("terminal") {
        v.push(("terminal", policy::RISK_WRITE));
    }
    if plan.todo {
        v.push(("todo", policy::RISK_READ));
        v.push(("deliver", policy::RISK_READ));
    }
    if plan.has("log_read") {
        v.push(("log_read", policy::RISK_READ));
    }
    v
}

/// 从模型输出里抠出第一个 JSON 对象（允许包在 ```json 里）
fn extract_json_object(text: &str) -> Option<Value> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&text[start..=end]).ok()
}

fn string_list(obj: &Value, key: &str, limit: usize) -> Vec<String> {
    obj.get(key)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().chars().take(300).collect::<String>())
                .filter(|s| !s.is_empty())
                .take(limit)
                .collect()
        })
        .unwrap_or_default()
}

/// 一次低温澄清：最多 3 问 + 假设清单。失败不阻塞主流程。
async fn clarify(
    cfg: &Config,
    original_task: &str,
    cancel: &Cancel,
    emit: Emit<'_>,
) -> Result<(Vec<String>, Vec<String>), PErr> {
    emit(json!({ "type": t::STATUS, "text": "澄清疑问…" }));
    let mut payload = json!({
        "model": helper_model(cfg),
        "stream": false,
        "temperature": 0.1,
        "max_tokens": 500,
        "messages": [
            { "role": "system", "content": CLARIFY_PROMPT },
            { "role": "user", "content": original_task },
        ],
    });
    cfg.apply_thinking(&mut payload);
    let res = provider::request_json(cfg, &payload, cancel, 30_000).await?;
    let text = provider::message_content(&res);
    let obj = extract_json_object(&text).unwrap_or_else(|| json!({}));
    let mut questions = string_list(&obj, "questions", MAX_CLARIFY_QUESTIONS);
    let mut assumptions = string_list(&obj, "assumptions", MAX_CLARIFY_QUESTIONS);
    // 问到了问题却没给假设：按「拿不到答案就用假设继续」补一条兜底
    if !questions.is_empty() && assumptions.is_empty() {
        assumptions.push("未获用户回答，按常规默认继续；若有影响，在最终答复里说明。".to_string());
    }
    if questions.len() > MAX_CLARIFY_QUESTIONS {
        questions.truncate(MAX_CLARIFY_QUESTIONS);
    }
    emit(json!({ "type": t::CLARIFY, "questions": questions, "assumptions": assumptions }));
    Ok((questions, assumptions))
}

fn is_skipped(t: &Value) -> bool {
    t.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false)
}

fn state_of(t: &Value) -> &str {
    t.get("state").and_then(|v| v.as_str()).unwrap_or("")
}

/// 当前可推进项：优先 in_progress，其次 pending；已跳过的项不再参与
fn next_item(plan: &[Value]) -> Option<usize> {
    plan.iter()
        .position(|t| state_of(t) == "in_progress" && !is_skipped(t))
        .or_else(|| plan.iter().position(|t| state_of(t) == "pending" && !is_skipped(t)))
}

fn blocked_titles(plan: &[Value]) -> Vec<String> {
    plan.iter()
        .filter(|t| t.get("state").and_then(|v| v.as_str()) == Some("blocked"))
        .map(|t| t.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 统一任务循环：工具集与是否需要 todo 由开工前的模型规划决定。
pub async fn run_task(
    cfg: &Config,
    chat: &Config,
    session_id: &str,
    original_task: &str,
    history: &[Value],
    mut plan: Vec<Value>,
    mut progress: Value,
    tool_plan: &ToolPlan,
    cancel: &Cancel,
    emit: Emit<'_>,
    approve: Option<&Approver>,
) -> Result<(), PErr> {
    let todo_mode = tool_plan.todo;
    let mut evidence: Vec<String> = Vec::new();
    let mut sources: Vec<Value> = Vec::new();
    let started_at = std::time::Instant::now();
    let workspace = cfg.workspace_dir.clone();
    let seq = AtomicUsize::new(0);
    let mut usage = json!({ "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0, "cached_tokens": 0 });
    let tools = tool_specs(cfg, tool_plan);
    let specs = all_tools(cfg, tool_plan);
    let log_file = crate::agent::state::log_path(session_id);
    let log_hint = format!(
        "本任务日志：{}（已注入环境变量 SILO_LOG_DIR / SILO_SESSION_ID，可用 terminal 直接读取或 findstr 检索）",
        log_file.to_string_lossy()
    );
    let system = format!(
        "{}\n{}\n{}",
        cfg.system_prompt,
        if todo_mode { PHASE_PROMPT } else { DIRECT_PROMPT },
        log_hint
    );

    // 最后一条用户消息就是本次任务；消息构造里逐字保留，历史里去掉它避免重复
    let prior: &[Value] = if history
        .last()
        .and_then(|m| m.get("role"))
        .and_then(|v| v.as_str())
        == Some("user")
    {
        &history[..history.len().saturating_sub(1)]
    } else {
        history
    };

    emit(json!({ "type": t::PHASE, "phase": if todo_mode { "plan" } else { "work" } }));

    // 需要计划且还没有计划时，先做一次不阻塞的澄清（≤3 问 + 假设清单）
    if todo_mode && plan.is_empty() && cfg.clarify_enabled {
        let already = progress
            .get("clarify")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !already {
            match clarify(cfg, original_task, cancel, emit).await {
                Ok((questions, assumptions)) => {
                    if !assumptions.is_empty() {
                        progress["assumptions"] = json!(
                            assumptions
                                .iter()
                                .map(|a| format!("- {}", a))
                                .collect::<Vec<_>>()
                                .join("\n")
                        );
                    }
                    append_log(
                        session_id,
                        &json!({ "kind": "clarify", "questions": questions, "assumptions": assumptions }),
                    );
                }
                Err(e) if e.is_cancelled() => return Err(e),
                Err(e) => {
                    crate::logger::log(&format!("[agent] 澄清跳过：{}", e.friendly()));
                }
            }
        }
    }

    if todo_mode {
        emit(json!({
            "type": t::STATUS,
            "text": if plan.is_empty() {
                "计划为空，按需建立…".to_string()
            } else {
                format!("计划 {} 项", plan.len())
            },
        }));
    }

    emit(json!({ "type": t::PHASE, "phase": "work" }));
    if !plan.is_empty() {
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
    }

    let mut answered = false;
    let mut answer_text = String::new();
    let mut answer_reasoning = String::new();
    let mut steps = 0usize;
    let mut observation = String::new();
    let mut idle_rounds = 0usize;
    let mut last_plan_sig = String::new();

    // 中断时把当前计划与状态文档落审计日志；界面侧会随会话保存计划
    macro_rules! interrupted {
        () => {{
            append_log(
                session_id,
                &json!({ "kind": "interrupt", "plan": &plan, "progress": &progress, "steps": steps }),
            );
            return Err(PErr::Cancelled);
        }};
    }

    while steps < MAX_STEPS {
        if cancel.is_cancelled() {
            interrupted!();
        }
        steps += 1;

        let current_idx = if todo_mode { next_item(&plan) } else { None };

        if let Some(i) = current_idx {
            if plan[i].get("state").and_then(|v| v.as_str()) == Some("pending") {
                plan[i]["state"] = json!("in_progress");
                push_plan(&plan, &progress, emit);
            }
        }

        if todo_mode {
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
                    None if plan.is_empty() => "按需建立计划或直接推进".to_string(),
                    None => {
                        let blocked = blocked_titles(&plan);
                        if blocked.is_empty() {
                            "所有计划项已完成".to_string()
                        } else {
                            format!("没有可继续项，阻塞：{}", blocked.join("；"))
                        }
                    }
                };
                progress["status"] = json!(status);
                push_plan(&plan, &progress, emit);
            }
        }

        let current_line = if !todo_mode {
            "直接完成用户请求：需要时调用可用工具，完成后给出最终答复。".to_string()
        } else {
            match current_idx {
                Some(i) => {
                    let title = plan[i].get("title").and_then(|v| v.as_str()).unwrap_or("");
                    let criteria = plan[i].get("criteria").and_then(|v| v.as_str()).unwrap_or("");
                    if criteria.is_empty() {
                        format!("当前项：{}", title)
                    } else {
                        format!("当前项：{}（完成标准：{}）", title, criteria)
                    }
                }
                None if plan.is_empty() => {
                    "还没有计划：任务需要多步时先调用 todo 建立计划；简单问题可以直接完成并答复。".to_string()
                }
                None => {
                    let blocked = blocked_titles(&plan);
                    if blocked.is_empty() {
                        "计划已全部完成，请给出最终答复。".to_string()
                    } else {
                        format!(
                            "没有可继续的计划项。阻塞项：{}。请总结阻塞原因与建议，给出最终答复。",
                            blocked.join("；")
                        )
                    }
                }
            }
        };
        let extra = [current_line, if observation.is_empty() { String::new() } else { format!("上一轮工具结果：\n{}", observation) }]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        let messages = if todo_mode {
            build_messages(
                &system,
                original_task,
                &plan,
                &progress,
                &evidence,
                &workspace,
                prior,
                &extra,
            )
        } else {
            build_direct_messages(&system, history, &workspace, &extra)
        };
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
            None => {
                if todo_mode {
                    "整理结论…".to_string()
                } else {
                    "处理中…".to_string()
                }
            }
        };
        emit(json!({ "type": t::STATUS, "text": status_text }));

        let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
        let mut payload = json!({
            "model": chat.model,
            "messages": to_api_messages(&messages, !tools.is_empty() && chat.replays_reasoning()),
            "stream": true,
            "stream_options": { "include_usage": true },
            "temperature": chat.temperature,
            "max_tokens": chat.max_tokens,
        });
        if !tools.is_empty() {
            payload["tools"] = Value::Array(tools.clone());
            payload["tool_choice"] = json!("auto");
        }
        chat.apply_thinking(&mut payload);

        let round_result = {
            let mut think_text = String::new();
            let mut on_content = |chunk: &str| {
                think_text.push_str(chunk);
                emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": chunk }));
            };
            let mut noop = |_: &str| {};
            match run_round(chat, &payload, cancel, &mut noop, &mut on_content).await {
                Ok(r) => {
                    if let Value::Object(ref mut s) = think {
                        s.insert("text".into(), json!(think_text));
                    }
                    Ok(r)
                }
                Err(e) => Err(e),
            }
        };

        let mut r = match round_result {
            Ok(r) => r,
            Err(e) => {
                update_step(emit, &mut think, json!({ "state": "error" }));
                if e.is_cancelled() {
                    interrupted!();
                }
                return Err(e);
            }
        };
        add_usage(&mut usage, r.usage.as_ref());
        update_step(emit, &mut think, json!({ "state": "done" }));

        // 模型有时把工具调用写成正文里的 DSML 标记而不是 tool_calls：还原成真实调用继续执行
        if r.tool_calls.is_empty() && super::has_tool_markup(&r.content) {
            let parsed = super::parse_tool_markup(&r.content);
            let cleaned = super::strip_tool_markup(&r.content);
            if !parsed.is_empty() {
                let base = now_ms();
                r.tool_calls = parsed
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, args))| super::engine::ToolCall {
                        id: format!("dsml_{}_{}", base, i),
                        raw: args.to_string(),
                        name,
                        args,
                    })
                    .collect();
                r.content = cleaned;
            }
        }

        if r.tool_calls.is_empty() {
            answer_reasoning = r.reasoning.clone();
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
                        interrupted!();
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
                        cfg,
                        plan: &mut plan,
                        progress: &mut progress,
                        evidence: &mut evidence,
                        sources: &mut sources,
                        session_id,
                        workspace: &workspace,
                        timeout: cfg.terminal_timeout,
                        cancel,
                        emit,
                        step_id: step.get("id").and_then(|v| v.as_str()).unwrap_or(""),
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
            if let Some(list) = &out.sources {
                emit(json!({ "type": t::SOURCES, "sources": list }));
            }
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
        let mut deliver_extra = if !todo_mode {
            "请求已处理完毕。请给出最终答复：结论与依据；没有实际执行的部分要明确说明。".to_string()
        } else {
            let blocked = blocked_titles(&plan);
            if blocked.is_empty() {
                "计划已结束。请给出最终答复：结论、改动与依据；没有实际执行或核实过的部分要明确说明。".to_string()
            } else {
                format!(
                    "计划已结束。以下项仍阻塞：{}。请给出最终答复：已完成的部分、阻塞原因与建议；没有实际执行或核实过的部分要明确说明。",
                    blocked.join("；")
                )
            }
        };
        // 模型可能只回了 DSML 工具标记而没有文字结论：追加一次明确要求后重试
        for attempt in 0..2 {
            let messages = if todo_mode {
                build_messages(
                    &system,
                    original_task,
                    &plan,
                    &progress,
                    &evidence,
                    &workspace,
                    prior,
                    &deliver_extra,
                )
            } else {
                build_direct_messages(&system, history, &workspace, &deliver_extra)
            };
            let mut think = make_step(emit, &seq, "think", Map::from_iter([("text".to_string(), json!(""))]));
            let mut payload = json!({
                "model": chat.model,
                "messages": to_api_messages(&messages, false),
                "stream": true,
                "stream_options": { "include_usage": true },
                "temperature": chat.temperature,
                "max_tokens": chat.max_tokens,
            });
            chat.apply_thinking(&mut payload);
            let r = {
                let mut text = String::new();
                let mut on_content = |chunk: &str| {
                    text.push_str(chunk);
                    emit(json!({ "type": t::STEP_DELTA, "id": think.get("id").and_then(|v| v.as_str()).unwrap_or(""), "text": chunk }));
                };
                let mut noop = |_: &str| {};
                let r = run_round(chat, &payload, cancel, &mut noop, &mut on_content).await?;
                if let Value::Object(ref mut s) = think {
                    s.insert("text".into(), json!(text));
                }
                r
            };
            add_usage(&mut usage, r.usage.as_ref());
            update_step(emit, &mut think, json!({ "state": "done" }));
            answer_reasoning = r.reasoning.clone();
            let text = if !r.content.is_empty() {
                r.content
            } else {
                think.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string()
            };
            if !super::strip_tool_markup(&text).trim().is_empty() || attempt == 1 {
                answer_text = text;
                break;
            }
            deliver_extra = format!(
                "{}\n\n注意：上一轮回复里没有能展示给用户的文字。请只用文字给出最终答复，不要输出任何工具调用标记。",
                deliver_extra
            );
        }
    }

    // 模型若把工具调用写成 DSML 文本，展示前清掉，避免把原始标记交给用户
    let answer_text = {
        let cleaned = super::strip_tool_markup(&answer_text);
        if super::has_tool_markup(&answer_text) && cleaned.trim().is_empty() {
            "模型只返回了工具调用标记、没有给出文字结论，本次没有可展示的内容；请重试，或把要求说得更具体。".to_string()
        } else {
            cleaned
        }
    };

    emit(json!({ "type": t::PHASE, "phase": "answer" }));
    emit(json!({ "type": t::STATUS, "text": "" }));
    let total = answer_text.chars().count();
    for chunk in crate::util::chunks_of(&answer_text, 160) {
        if cancel.is_cancelled() {
            interrupted!();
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
    emit(json!({ "type": t::DONE, "reasoning": answer_reasoning }));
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

    /// 首个请求返回 JSON（澄清），后续按 SSE 脚本返回
    async fn spawn_json_then_sse(first_json: String, script: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 65536];
                let _ = sock.read(&mut buf).await;
                let (ctype, body) = if idx == 0 {
                    ("application/json", first_json.clone())
                } else {
                    let i = (idx - 1).min(script.len().saturating_sub(1));
                    ("text/event-stream", script[i].clone())
                };
                idx += 1;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    ctype,
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{}", port)
    }

    #[test]
    fn next_item_skips_blocked_and_skipped() {
        let plan = vec![
            json!({ "id": "1", "state": "blocked", "title": "a" }),
            json!({ "id": "2", "state": "pending", "title": "b", "skipped": true }),
            json!({ "id": "3", "state": "pending", "title": "c" }),
        ];
        assert_eq!(next_item(&plan), Some(2));
    }

    #[tokio::test]
    async fn clarify_runs_before_plan_and_keeps_assumptions() {
        let work = std::env::temp_dir().join(format!("silo-clarify-{}", crate::util::hex_id(4)));
        let data = std::env::temp_dir().join(format!("silo-clarify-data-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("SILO_DATA", &data);

        let clarify_body = json!({
            "choices": [{
                "message": {
                    "content": "{\"questions\":[\"要改哪个文件？\"],\"assumptions\":[\"先按 README 的说明处理\"]}"
                }
            }]
        })
        .to_string();
        let base = spawn_json_then_sse(
            clarify_body,
            vec![
                sse("", &[("c1", "todo", json!({ "action": "add", "title": "读 README", "criteria": "已定位说明" }))]),
                sse("已按假设完成。", &[]),
            ],
        )
        .await;

        let cfg = Config {
            api_key: "test".into(),
            base_url: base,
            model: "fake".into(),
            temperature: 0.0,
            max_tokens: 300,
            system_prompt: "你是 Silo。".into(),
            workspace_dir: work.to_string_lossy().to_string(),
            terminal_enabled: true,
            terminal_timeout: 20,
            clarify_enabled: true,
            ..Config::default()
        };

        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let emit = {
            let events = events.clone();
            move |ev: Value| events.lock().unwrap().push(ev)
        };
        let cancel = Cancel::new();

        run_task(
            &cfg,
            &cfg,
            "sess-clarify",
            "帮我改一下那个配置",
            &[json!({ "role": "user", "content": "帮我改一下那个配置" })],
            Vec::new(),
            json!({}),
            &ToolPlan {
                tools: vec!["terminal".into(), "log_read".into()],
                todo: true,
                reason: "需要读改写".into(),
                at: 0,
            },
            &cancel,
            &emit,
            None,
        )
        .await
        .unwrap();

        let list = events.lock().unwrap().clone();
        let kind = |e: &Value| e.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let clarify = list.iter().find(|e| kind(e) == "clarify").cloned().expect("应有 clarify 事件");
        let qs = clarify.get("questions").and_then(|v| v.as_array()).unwrap().len();
        let as_len = clarify.get("assumptions").and_then(|v| v.as_array()).unwrap().len();
        assert!(qs >= 1 && qs <= 3, "问题数应 ≤3，实际 {}", qs);
        assert!(as_len >= 1, "应有假设清单");

        let last_progress = list
            .iter()
            .filter(|e| kind(e) == "progress")
            .last()
            .and_then(|e| e.get("progress").cloned())
            .unwrap_or_else(|| json!({}));
        let assumptions = last_progress.get("assumptions").and_then(|v| v.as_str()).unwrap_or("");
        assert!(!assumptions.is_empty(), "progress.assumptions 应写入状态文档");

        let plan_len = list
            .iter()
            .filter(|e| kind(e) == "plan")
            .last()
            .and_then(|e| e.get("plan").and_then(|p| p.as_array()).map(|a| a.len()))
            .unwrap_or(0);
        assert_eq!(plan_len, 1, "澄清后应继续生成计划");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&data);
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
            clarify_enabled: false,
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
            &cfg,
            "sess-smoke",
            "修复构建脚本并运行测试",
            &[json!({ "role": "user", "content": "修复构建脚本并运行测试" })],
            Vec::new(),
            json!({}),
            &ToolPlan {
                tools: vec!["terminal".into(), "log_read".into()],
                todo: true,
                reason: "需要执行命令".into(),
                at: 0,
            },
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
