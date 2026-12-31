//! 统一任务循环：把一次用户请求从「规划 -> 执行工具 -> 观察 -> 交付」跑完。
//!
//! 与相邻模块的分工：
//! - `engine`：负责单轮模型调用（`run_round`）与工具实现派发（`execute_tool`），
//!   本模块只编排，不关心 HTTP/SSE 细节；
//! - `prompt`：开工前的工具规划结果（`ToolPlan`）和各类提示词片段；
//! - `messages`：把会话历史与状态文档拼成 API 需要的消息数组；
//! - `state`：六节状态文档（`state_doc`）与旁路 JSONL 审计日志（`append_log`）；
//! - `policy` + `approval`：工具风险判断与人工审批；
//! - `hub::canvases`：画布工作区状态与画布事件，作为每轮的额外上下文。
//!
//! `run_task` 的生命周期：
//! 1. 组装 system / history / 状态文档，必要时先做一次低温澄清（`clarify`）；
//! 2. 主循环：每轮问模型一次；有工具调用就按序执行并收集结果与证据；
//!    没有任何工具调用即视为已作答，跳出循环；
//! 3. deliver：把最后一轮工具输出与证据摘要显式回填，让模型给出最终答复；
//! 4. 流式下发答复 -> 写审计日志 -> emit `done`。

use std::collections::HashSet;
use std::sync::atomic::AtomicUsize;

use serde_json::{json, Map, Value};

use crate::approval::Approver;
use crate::cancel::Cancel;
use crate::config::Config;
use crate::provider::{self, PErr};
use crate::util::{extract_json_object, now_ms, sstr};

use super::engine::{run_round, Emit};
use super::events::{add_usage, make_step, update_step, t};
use super::messages::{build_direct_messages, to_api_messages};
use super::policy;
use super::prompt::{helper_model, tool_title, ToolPlan};
use super::state::{append_log, state_doc};
use super::tools::{state_tools, Outcome};

/// 单轮模型回复里最多执行多少个工具调用；超出的调用被直接丢弃，防止一次爆炸执行。
const MAX_TOOL_ROUNDS: usize = 6;

/// 任务主循环的宽松硬上限：只防「工具一直失败且 idle 检测没触发」的死循环，
/// 正常任务远达不到；到达后发一条说明并跳出循环进入交付。
const MAX_ROUNDS: usize = 300;

/// 澄清阶段最多问几个问题（假设清单同样受此上限约束）。
const MAX_CLARIFY_QUESTIONS: usize = 3;

/// 澄清阶段的 system 提示：要求只输出 `{"questions":[...],"assumptions":[...]}` 的纯 JSON。
const CLARIFY_PROMPT: &str = "【澄清】你要判断用户任务里有没有必须由用户补全、否则容易做错的信息。
最多提 3 个问题；如果任务已经足够清楚，questions 就留空。
同时给出：在拿不到回答时你准备采用的假设（assumptions），要具体、可执行。
只输出一个 JSON 对象，不要 Markdown、不要解释：{\"questions\":[\"...\"],\"assumptions\":[\"...\"]}";

/// todo 模式的阶段提示：规定「计划项 + 可判定完成标准 + 证据」的推进纪律。
///
/// 这段文字直接决定模型会不会胡乱反复调工具，改之前先想清楚对行为的影响。
const PHASE_PROMPT: &str = "【工作阶段】
你在执行一个任务。以下是持续更新的状态文档，它是你唯一的上下文依据。
规则：
- 需要多步推进时用 todo 建立计划，给每项写可判定的完成标准；每完成一项就勾选，并立刻用 todo action=doc 更新「当前状态」。
- 证据只写命令 + 退出码 + 输出摘要、产物路径、diff；不要写「已完成」「看起来没问题」。
- 需要读写文件、跑脚本或测试时用 terminal；命令优先非交互（-y、--no-edit、CI=1），交互式程序用 run + read + write。
- 需要让用户看到结果、对比文件、展示进度或收集选择时用 canvas 打开对应画布，不要只在最终答复里贴大段内容。
- 要不要再验证、验证到什么程度，由你判断并负责：需要时自己跑测试或检查产物，没核实过的结论在答复里标明即可。
- 计划完成、且证据足以支撑结论时，直接给出最终答复，不要再调用工具。
- 被用户打断时停止当前动作，把进度留在状态文档里。";

/// 两种模式共用的工作区提示：说明 todo / terminal / canvas 三个工具各自管什么。
const WORKSPACE_PROMPT: &str = "【工作区】
你通过三个工具控制整个工作区：
- todo：维护计划与状态文档；
- terminal：终端会话，读写文件、跑命令、跑测试；
- canvas：打开/关闭/布局画布，并用 canvasId + op + args 操作画布（Canvas.operate）。

页面就是你的手。需要让用户看到结果、对比文件、展示进度、收集选择时，主动打开或操作画布；不要只在最终答复里贴大段内容。给用户看的中间产物优先放进画布。

文件画布只读；任何写入都用 terminal。网页检索用 browser 画布的 search/open/read，不要臆造来源。";

/// 直连模式（`tool_plan.todo == false`）的提示：一次性完成请求，不建计划。
const DIRECT_PROMPT: &str = "【当前任务】
直接完成用户请求：需要时调用可用工具，完成后用最终答复说明结论与依据。
- 不要调用没有提供的工具，也不要编造没有执行过的操作或结果。
- 命令优先非交互；涉及写入时说明改了什么。
- 用户只是闲聊或提问时不必调用工具，直接回答。";

/// 把当前计划与进度文档一起推给界面：先发 PLAN 再发 PROGRESS。
///
/// 界面侧两个事件独立处理（plan 整体替换、progress 浅合并），先后无硬依赖；
/// 成对发出只是为了两次状态变更在同一次渲染里到达。
/// 只读参数，不修改 `plan` / `progress`；调用方自负责决定何时推送。
fn push_plan(plan: &[Value], progress: &Value, emit: Emit<'_>) {
    emit(json!({ "type": t::PLAN, "plan": plan }));
    emit(json!({ "type": t::PROGRESS, "progress": progress }));
}

/// 组装 todo 模式下一轮请求的消息数组。
///
/// 顺序：system -> 原始任务（逐字）-> 工作区目录 -> 历史 -> 状态文档 -> `extra`。
/// 刻意把稳定前缀（system / 任务 / 历史）放前、每轮变化的状态文档与 `extra` 放后，
/// 目的是尽量命中服务端的前缀缓存；调整顺序前先确认缓存收益没被破坏。
///
/// `extra` 承载本轮专有的提示（当前计划项、画布状态/事件、上一轮工具结果）。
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
    let doc = state_doc(original_task, plan, progress, evidence);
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

/// 收尾（deliver）请求要补回的工具证据：最后一轮工具输出 + 已执行命令/结果摘要。
///
/// 工具结果不在持久化 history 里，只能在 `extra` 中显式带上；总长受 8000 字符约束，
/// 超预算时从**最早**的证据行开始放弃（最近的命令往往是结论依据），observation 永不丢弃。
/// 返回拼接好的纯文本块，可能是空串（没有 observation 也没有 evidence）。
fn carried_evidence(observation: &str, evidence: &[String]) -> String {
    let mut out = String::new();
    if !observation.is_empty() {
        out.push_str("最后一轮工具结果：\n");
        out.push_str(observation);
    }
    let mut used = out.chars().count();
    let mut lines: Vec<String> = Vec::new();
    for e in evidence.iter().rev() {
        let line = format!("- {}", e);
        let n = line.chars().count();
        if used + n > 8000 {
            break;
        }
        used += n + 1;
        lines.push(line);
    }
    if !lines.is_empty() {
        lines.reverse();
        out.push_str("\n\n本次已执行的命令与结果摘要：\n");
        out.push_str(&lines.join("\n"));
    }
    out
}

/// 把连续空白压成单空格，再截取前 `n` 个字符；用于把长命令塞进 step 标题。
fn short(text: &str, n: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(n)
        .collect::<String>()
}

/// 生成给人看的步骤标题：终端 / 画布 / 计划各有一套措辞，未知工具回落到通用格式。
///
/// 这里只做展示，不参与执行；`call.args` 里字段缺失一律降级为「…」而不是报错。
fn tool_title_of(call: &super::engine::ToolCall) -> String {
    let action = sstr(&call.args, "action");
    match call.name.as_str() {
        "terminal" => match action {
            "exec" | "run" => format!(
                "终端{}：{}",
                if action == "run" { "（后台）" } else { "" },
                {
                    let c = short(sstr(&call.args, "command"), 70);
                    if c.is_empty() { "…".to_string() } else { c }
                }
            ),
            "open" => format!(
                "终端：新会话 {}",
                call.args.get("name").and_then(|v| v.as_str()).unwrap_or("")
            ),
            "read" | "status" | "list" | "kill" | "write" => format!("终端：{}", action),
            "" => "终端…".to_string(),
            other => format!("终端：{}", other),
        },
        "canvas" => {
            let op = sstr(&call.args, "op");
            let ty = sstr(&call.args, "type");
            match action {
                "open" => format!("画布：打开 {}", if ty.is_empty() { "…" } else { ty }),
                "operate" | "" => format!(
                    "画布：{} {}",
                    sstr(&call.args, "canvasId"),
                    if op.is_empty() { "操作" } else { op }
                ),
                "define" => format!(
                    "画布：定义 {}",
                    call.args
                        .get("definition")
                        .and_then(|d| d.get("typeId"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("…")
                ),
                other => format!("画布：{}", other),
            }
        }
        "todo" => {
            let title = call
                .args
                .get("title")
                .and_then(|v| v.as_str())
                .or_else(|| call.args.get("id").and_then(|v| v.as_str()))
                .unwrap_or("");            let t: String = title.chars().take(40).collect();
            if action == "doc" {
                return format!(
                    "状态文档：{}",
                    call.args.get("section").and_then(|v| v.as_str()).unwrap_or("")
                );
            }
            if t.is_empty() {
                format!("计划：{}", if action.is_empty() { "list" } else { action })
            } else {
                format!("计划：{} {}", action, t)
            }
        }
        // 旧工具名仍可能出现在旧会话的续跑中
        "web_search" | "fetch_page" => tool_title(&call.name, &call.args),
        "log_read" => "日志：检索".to_string(),
        "deliver" => format!(
            "状态文档：{}",
            call.args.get("section").and_then(|v| v.as_str()).unwrap_or("")
        ),
        _ => format!("工具：{}", call.name),
    }
}

/// 取工具的风险等级：terminal / canvas 交各自模块按参数判断（例如只读命令按 read），
/// 其余工具一律按只读处理。
fn risk_of_tool(name: &str, args: &Value) -> &'static str {
    match name {
        "terminal" => crate::terminal::risk(args),
        "canvas" => crate::canvas::risk(args),
        _ => policy::RISK_READ,
    }
}

/// 「同类操作只审批一次」的豁免键：同一 terminal 会话的连续 write 共用一次审批。
///
/// 返回 `None` 表示不享受豁免（每次都问）。键只看会话 id、不看写入内容，
/// 也就是说首次批准之后，该会话后续的所有 write 都会直接放行。
fn approval_key(name: &str, args: &Value) -> Option<String> {
    if name == "terminal" && args.get("action").and_then(|v| v.as_str()) == Some("write") {
        let sid = args.get("session").and_then(|v| v.as_str()).unwrap_or("main");
        return Some(format!("terminal:write:{}", sid));
    }
    None
}

/// 执行单个工具调用时需要的上下文。
///
/// 计划 / 进度 / 证据用可变借用传入，让 `todo` 工具能在执行过程中就地改写状态；
/// 其余字段是一次任务内固定不变的配置与标识。
struct TaskCtx<'a> {
    /// 全局配置：终端超时、搜索上限等
    cfg: &'a Config,
    /// 计划项数组，`todo` 工具会就地增删改
    plan: &'a mut Vec<Value>,
    /// 状态文档对应的结构化进度（status / assumptions 等）
    progress: &'a mut Value,
    /// 证据清单：一行一条「命令 + 退出码 + 摘要」，会随轮次累积
    evidence: &'a mut Vec<String>,
    /// 检索来源累计，旧版 web_search 会往里追加
    sources: &'a mut Vec<Value>,
    /// 会话 id，用于日志路径、画布归属与环境变量注入
    session_id: &'a str,
    /// 工作区目录，终端命令的 cwd
    workspace: &'a str,
    /// 单次终端命令的超时秒数
    timeout: u64,
    /// 旧版联网检索是否可用（canvas 的浏览器画布也依赖它）
    web_search: bool,
    /// 取消令牌，透传给终端/画布以支持中断
    cancel: &'a Cancel,
}

/// 按工具名派发到具体实现；返回值第二项表示「计划/进度可能被改动」。
///
/// 只有 `todo`（以及旧名 `deliver`）会返回 `true`，主循环据此在工具执行后补推一次
/// plan/progress 事件；terminal / canvas / 旧版检索工具恒为 `false`。
/// 未知工具不中断任务，而是返回一个失败 `Outcome`，让模型自己纠错。
/// 注意：`ctx` 里的 plan/progress/evidence 是可变借用，执行期间会被就地改写。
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
                crate::terminal::execute(
                    args,
                    ctx.workspace,
                    ctx.session_id,
                    ctx.timeout,
                    ctx.cancel,
                    &envs,
                )
                .await,
                false,
            )
        }
        "todo" => state_tools::todo(args, ctx.plan, ctx.progress, ctx.evidence),
        "canvas" => (
            crate::canvas::execute(
                args,
                ctx.session_id,
                ctx.workspace,
                ctx.web_search,
                ctx.cfg.search_results,
                ctx.cfg.search_pages,
                ctx.cancel,
            )
            .await,
            false,
        ),
        // 旧会话续跑时仍可能调用旧名
        "deliver" => state_tools::todo(
            &json!({ "action": "doc", "section": args.get("section").cloned().unwrap_or(json!("status")), "content": args.get("content").cloned().unwrap_or(json!("")) }),
            ctx.plan,
            ctx.progress,
            ctx.evidence,
        ),
        "log_read" => (state_tools::log_read_tool(args, ctx.session_id), false),
        "web_search" | "fetch_page" => (
            super::engine::execute_tool(
                name,
                args,
                ctx.cfg,
                ctx.cancel,
                ctx.sources,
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

/// 本轮实际挂到 API 请求里的工具 schema（canvas 始终开放，terminal/todo 看规划）。
fn tool_specs(cfg: &Config, plan: &ToolPlan) -> Vec<Value> {
    // canvas 默认始终开放：它是「不再新增 GUI 工具」的补偿，也是可见工作区的入口
    let mut tools = vec![crate::canvas::tool_spec()];
    if cfg.terminal_enabled && plan.has("terminal") {
        tools.push(crate::terminal::spec(cfg.terminal_timeout));
    }
    if plan.todo {
        tools.push(state_tools::todo_spec());
    }
    tools
}

/// 本轮「允许调用」的工具名与默认风险等级，用于「未知工具」判定与审批判断。
///
/// 与 `tool_specs` 的区别：这里只是名字清单，可以保留旧会话里已废弃的工具名，
/// 让续跑的老会话仍能执行其历史工具调用。
fn all_tools(cfg: &Config, plan: &ToolPlan) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&'static str, &'static str)> = vec![("canvas", policy::RISK_READ)];
    if cfg.terminal_enabled && plan.has("terminal") {
        v.push(("terminal", policy::RISK_WRITE));
    }
    if plan.todo {
        v.push(("todo", policy::RISK_READ));
    }
    // 旧会话续跑可能仍持有旧工具
    if plan.has("web_search") {
        v.push(("web_search", policy::RISK_READ));
    }
    if plan.has("fetch_page") {
        v.push(("fetch_page", policy::RISK_READ));
    }
    if plan.has("log_read") {
        v.push(("log_read", policy::RISK_READ));
    }
    v
}

/// 读取字符串数组字段，过滤空串并限制条数；单条最长 300 字符。
///
/// 输入是模型返回的 JSON 对象，字段缺失/类型不对一律返回空 `Vec`，不报错。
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

/// 一次低温澄清：最多 3 问 + 假设清单，失败不阻塞主流程。
///
/// 流程：发一个 30s 超时的非流式 JSON 请求 -> 解出 questions / assumptions -> emit `clarify`。
/// 模型问到问题却没给假设时补一条兜底假设，保证「拿不到回答也能继续」。
/// Err：取消（`is_cancelled`）由调用方直接上抛；其他错误调用方仅记日志后跳过。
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
    // string_list 内部已按 limit 截断，这里无需再 truncate
    let questions = string_list(&obj, "questions", MAX_CLARIFY_QUESTIONS);
    let mut assumptions = string_list(&obj, "assumptions", MAX_CLARIFY_QUESTIONS);
    // 问到了问题却没给假设：按「拿不到答案就用假设继续」补一条兜底
    if !questions.is_empty() && assumptions.is_empty() {
        assumptions.push("未获用户回答，按常规默认继续；若有影响，在最终答复里说明。".to_string());
    }
    emit(json!({ "type": t::CLARIFY, "questions": questions, "assumptions": assumptions }));
    Ok((questions, assumptions))
}

/// 等待用户审批，同时并行请求一个新模型解释这条命令的意图。
///
/// 行为约定：
/// - 审批通道先登记（`ask` 首次轮询就注册），用户随时可点「拒绝 / 允许本次」；
/// - 解释请求只发一次、不带主对话历史；成功时 emit `approval-explain`，由界面展示；
/// - 解释失败、超时或用户已作出决定时直接丢掉解释结果，绝不影响审批状态；
/// - **只解释，不代批**：本函数不会因为解释结果而放行命令，返回值只来自 `approver.ask`。
async fn ask_with_explain(
    cfg: &Config,
    approver: &Approver,
    step_id: &str,
    tool: &str,
    args: &Value,
    original_task: &str,
    cancel: &Cancel,
    emit: Emit<'_>,
) -> bool {
    if !cfg.approval_explain {
        return approver.ask(step_id, emit).await;
    }
    let explain = super::explain::explain_command(cfg, tool, args, original_task, cancel);
    tokio::pin!(explain);
    let ask = approver.ask(step_id, emit);
    tokio::pin!(ask);
    let mut explain_pending = true;
    loop {
        if !explain_pending {
            return ask.await;
        }
        tokio::select! {
            biased;
            res = &mut explain => {
                explain_pending = false;
                match res {
                    Ok(ex) => emit(json!({
                        "type": t::APPROVAL_EXPLAIN,
                        "id": step_id,
                        "explain": ex.to_json(),
                    })),
                    Err(e) if e.is_cancelled() => {}
                    Err(e) => {
                        crate::logger::log(&format!("[approval] 命令意图解释失败：{}", e.friendly()));
                    }
                }
            }
            allowed = &mut ask => return allowed,
        }
    }
}

/// 计划项是否被标记跳过；跳过的项不再参与推进，但仍留在列表里供界面展示。
fn is_skipped(t: &Value) -> bool {
    t.get("skipped").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// 读计划项的 `state` 字段；字段缺失或不是字符串时返回空串。
fn state_of(t: &Value) -> &str {
    t.get("state").and_then(|v| v.as_str()).unwrap_or("")
}

/// 当前可推进项的下标：优先 in_progress，其次 pending；已跳过的项不再参与。
///
/// 返回 `None` 意味着「没有活可干」：可能计划为空，也可能全部完成或被阻塞，
/// 调用方根据这两种情况决定是让模型建计划还是直接收尾。
fn next_item(plan: &[Value]) -> Option<usize> {
    plan.iter()
        .position(|t| state_of(t) == "in_progress" && !is_skipped(t))
        .or_else(|| plan.iter().position(|t| state_of(t) == "pending" && !is_skipped(t)))
}

/// 收集所有 blocked 状态的计划项标题，用于在状态与收尾提示里说明卡在哪。
fn blocked_titles(plan: &[Value]) -> Vec<String> {
    plan.iter()
        .filter(|t| t.get("state").and_then(|v| v.as_str()) == Some("blocked"))
        .map(|t| t.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 统一任务循环：工具集与是否需要 todo 由开工前的模型规划（`tool_plan`）决定。
///
/// 参数：
/// - `cfg`：全局配置（提示词、工作区、终端超时、搜索上限）；
/// - `chat`：本次对话所用模型配置，可能与 `cfg` 不同（如图片消息会换成视觉模型）；
/// - `session_id`：审计日志与画布/终端事件的会话归属；
/// - `original_task`：用户原话，逐字写进状态文档，不参与改写；
/// - `history`：界面传来的完整消息历史，最后一条为本轮任务时会自动去重；
/// - `plan` / `progress`：续跑时由调用方恢复的计划与进度（新任务传空）；
/// - `tool_plan`：开工前模型选定的工具集；`web_search`：是否保留旧版检索兜底；
/// - `cancel`：取消令牌，主循环、审批等待与流式输出处都会检查；
/// - `emit`：事件发射器，阶段/步骤/增量/用量/完成事件都从这里出去；
/// - `approve`：`Some` 时高风险工具转人工审批，`None` 时直接执行（后台/测试）。
///
/// 返回：正常结束为 `Ok(())`；用户取消返回 `PErr::Cancelled`（同时落一条 interrupt
/// 审计日志）；模型请求失败原样上抛。
/// 副作用：追加 JSONL 审计日志、执行终端命令/写文件、可能长时间阻塞等用户审批。
pub async fn run_task(
    cfg: &Config,
    chat: &Config,
    session_id: &str,
    original_task: &str,
    history: &[Value],
    mut plan: Vec<Value>,
    mut progress: Value,
    tool_plan: &ToolPlan,
    web_search: bool,
    cancel: &Cancel,
    emit: Emit<'_>,
    approve: Option<&Approver>,
) -> Result<(), PErr> {
    // 一次任务内跨轮共享的可变状态：
    // - plan / progress / evidence 会被 todo 工具就地改写；
    // - observation 只保留最近一轮的工具结果，控制上下文体积；
    // - steps / idle_rounds / last_plan_sig 用于空转检测；
    // - approved_writes 记住已批准过的写操作，避免反复弹审批。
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
    // system = 用户配置的基础提示 + 工作区约定 + 阶段纪律（含/直连二选一）+ 日志路径提示；
    // 日志路径写进提示里，模型就能用 terminal 自己检索历史日志。
    let system = format!(
        "{}\n{}\n{}\n{}",
        cfg.system_prompt,
        WORKSPACE_PROMPT,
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

    // 主循环的输出与计数状态：
    // - answered/answer_text/answer_reasoning 保存「模型自己收尾」的答案；
    // - steps 是模型调用轮数，用于审计日志；
    // - observation 作为下一轮的「上一轮工具结果」注入。
    let mut answered = false;
    let mut answer_text = String::new();
    let mut answer_reasoning = String::new();
    let mut steps = 0usize;
    let mut observation = String::new();
    let mut idle_rounds = 0usize;
    let mut last_plan_sig = String::new();
    let mut approved_writes: HashSet<String> = HashSet::new();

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

    loop {
        if cancel.is_cancelled() {
            interrupted!();
        }
        // 宽松硬上限：达到后不再请求模型，发一条步骤说明并跳出循环进入交付
        if steps >= MAX_ROUNDS {
            let mut notice = make_step(
                emit,
                &seq,
                "notice",
                Map::from_iter([(
                    "text".to_string(),
                    json!(format!("已达 {} 轮上限，停止执行并整理结论。", MAX_ROUNDS)),
                )]),
            );
            update_step(emit, &mut notice, json!({ "state": "done" }));
            append_log(session_id, &json!({ "kind": "round_limit", "steps": steps }));
            break;
        }
        steps += 1;

        // 计划模式先选当前项；直连模式没有计划项，所需上下文全部走 extra。
        let current_idx = if todo_mode { next_item(&plan) } else { None };

        if let Some(i) = current_idx {
            // pending -> in_progress：先落状态再干活，界面与状态文档才能看到「正在做哪项」。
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
            // 「当前状态」只在为空时自动补一条，避免每轮覆盖模型自己写的状态。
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

        // current_line 是本轮的「任务指令」：计划模式指向当前项及完成标准；
        // 没有可推进项时明确要求收尾（或总结阻塞原因），防止模型凭空又开一项。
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
        // 画布状态告诉模型工作区里有什么；drain_events 会清空队列，
        // 因此同一条用户操作事件只会被注入一次。
        let canvas_status = crate::hub::canvases()
            .workspace_status(session_id)
            .map(|s| format!("【工作区状态】\n{}", s))
            .unwrap_or_default();
        let canvas_events = {
            let list = crate::hub::canvases().drain_events(session_id);
            if list.is_empty() {
                String::new()
            } else {
                format!("【画布事件】\n{}", list.iter().map(|e| format!("- {}", e)).collect::<Vec<_>>().join("\n"))
            }
        };
        let extra = [
            current_line,
            canvas_status,
            canvas_events,
            if observation.is_empty() { String::new() } else { format!("上一轮工具结果：\n{}", observation) },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

        // 计划模式走完整状态文档；直连模式只带 system + 历史 + extra，避免引入空计划噪声。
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

        // 没有任何工具调用 = 模型认为可以直接答复：结束主循环，进入交付阶段。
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

        // 工具按模型给出的顺序串行执行，而不是并发：审批弹窗、终端会话与画布操作都有先后依赖，
        // 并发既会打乱审批顺序，也让「上一条命令的输出」无法作为下一条的输入。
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

            // 三道门：未知工具直接失败 -> 需要审批的先问人 -> 其余直接执行。
            let known = specs.iter().any(|(n, _)| *n == call.name.as_str());
            let risk = risk_of_tool(&call.name, &call.args);
            let key = approval_key(&call.name, &call.args);
            let already_ok = key.as_ref().map(|k| approved_writes.contains(k)).unwrap_or(false);
            let mut outcome: Option<Outcome> = None;

            if !known {
                outcome = Some(Outcome::err("未知工具", format!("错误：未知工具 {}", call.name)));
            } else if policy::requires_approval(risk) && !already_ok {
                // 注意：没有审批器（后台/测试传入 None）时不拦截，会直接落到下面的执行分支。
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
                    // 每条需要审批的命令单独交给一个全新模型解释意图；只解释，不代替用户批准。
                    let allowed = ask_with_explain(
                        cfg,
                        approver,
                        &step_id,
                        &call.name,
                        &call.args,
                        original_task,
                        cancel,
                        emit,
                    )
                    .await;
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
                    if let Some(k) = key {
                        approved_writes.insert(k);
                    }
                    update_step(emit, &mut step, json!({ "state": "running", "title": title }));
                }
            }

            // outcome 已被前面的分支（未知工具 / 审批拒绝）赋值时就不再执行。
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
                        web_search,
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
            // 证据是给下一轮和收尾用的「可核查摘要」：工具没自带证据时，
            // 终端结果至少留一行摘要（命令 + 退出码），否则收尾阶段无从引用。
            if let Some(ev) = &out.evidence {
                evidence.push(ev.chars().take(500).collect());
            } else if call.name == "terminal" {
                evidence.push(format!("terminal：{}", out.summary));
            }
            results.push((call, out));
        }

        // 只带最近一轮、截断后的工具结果，供下一步决策；历史细节仍靠状态文档与日志。
        // 预算先扣掉标题与分隔符再取正文，保证 chunks 拼起来的实际长度不超过 6000。
        if results.is_empty() {
            observation.clear();
        } else {
            let mut budget: i64 = 6000;
            let mut chunks = Vec::new();
            for (call, out) in &results {
                let text = if out.content.is_empty() { out.summary.clone() } else { out.content.clone() };
                let header = format!("{}\n", tool_title_of(call));
                let sep = if chunks.is_empty() { 0 } else { 2 };
                // 先扣标题与分隔符，剩余额度才分给正文；没有剩余就停止追加
                let avail = budget - sep - header.chars().count() as i64;
                if avail <= 0 {
                    break;
                }
                let room = avail.min(2500) as usize;
                let part = format!("{}{}", header, text.chars().take(room).collect::<String>());
                budget -= part.chars().count() as i64 + sep;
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

    // deliver：把最后一轮状态落成结论，答案在此阶段流出。
    // 已作答（answered == true）时只做清洗与流式回放；否则才发一次收尾请求。
    emit(json!({ "type": t::PHASE, "phase": "deliver" }));
    emit(json!({ "type": t::STATUS, "text": if answered { "" } else { "整理结论…" } }));

    // 收尾请求只带 history + extra，而工具输出并不在 history 里；不显式带上，
    // 模型在最后一轮就「看不到任何终端输出」，只能回答没有拿到结果。
    let carried = carried_evidence(&observation, &evidence);

    // 主循环因为无工具/空转而退出、且没拿到答复时，才补一次收尾请求。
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
        if !carried.is_empty() {
            deliver_extra.push_str("\n\n");
            deliver_extra.push_str(&carried);
        }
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
    // 分段下发，让界面有打字机效果；长答案稍微放慢，避免一次性刷满。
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

    // 收尾：一条 run 汇总日志（耗时 / 轮数 / 用量 / 各项终态）+ 用量与 done 事件。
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

    /// 把「一段正文 + 若干工具调用」拼成最小 SSE 响应体，末尾带 usage 与 [DONE]。
    /// 只覆盖 `run_round` 真正读取的字段，方便在测试里逐帧编排模型行为。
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

    /// 本地假端点：按顺序返回脚本帧，最后一帧重复。
    /// 非流式请求（`"stream":false`，例如审批意图解释）不消耗脚本，固定回一段解释 JSON。
    async fn spawn_server(script: Vec<String>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 65536];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (ctype, body) = if req.contains("\"stream\":false") {
                    (
                        "application/json",
                        json!({
                            "choices": [{ "message": { "content": json!({
                                "what": "在终端运行命令",
                                "intent": "按任务要求写入文件",
                                "files": ["out.txt"],
                                "effect": "修改",
                                "risk": "中",
                                "note": ""
                            }).to_string() } }]
                        })
                        .to_string(),
                    )
                } else {
                    let body = if idx + 1 < script.len() {
                        script[idx].clone()
                    } else {
                        script.last().cloned().unwrap_or_default()
                    };
                    idx += 1;
                    ("text/event-stream", body)
                };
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

    /// 首个请求返回 JSON（澄清），后续按 SSE 脚本返回。
    /// 澄清走非流式 `request_json`，与主循环的流式请求格式不同，因此需要两种响应体。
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

    /// 回归防护：`next_item` 必须跳过 blocked 与 skipped 项，只返回可推进项的下标；
    /// 否则主循环会把时间浪费在已阻塞或用户主动跳过的任务上。
    #[test]
    fn next_item_skips_blocked_and_skipped() {
        let plan = vec![
            json!({ "id": "1", "state": "blocked", "title": "a" }),
            json!({ "id": "2", "state": "pending", "title": "b", "skipped": true }),
            json!({ "id": "3", "state": "pending", "title": "c" }),
        ];
        assert_eq!(next_item(&plan), Some(2));
    }

    /// 验证收尾上下文的预算策略：observation 永远保留；证据超预算时丢最早的、留最新的；
    /// 总量不得失控（否则会把最终答复请求的上下文撑爆）。
    #[test]
    fn deliver_context_keeps_observation_and_evidence() {
        let ev = vec![
            "dir /s /b → 退出码 0".to_string(),
            "npm test → 退出码 1".to_string(),
        ];
        let s = carried_evidence("终端：dir\nD:\\a\\b.txt", &ev);
        assert!(s.contains("最后一轮工具结果"));
        assert!(s.contains("D:\\a\\b.txt"));
        assert!(s.contains("npm test → 退出码 1"));

        // 证据过多时从最早的行开始丢，并且 observation 始终保留
        let many: Vec<String> = (0..800).map(|i| format!("cmd {} → 退出码 0", i)).collect();
        let s = carried_evidence("OBS", &many);
        assert!(s.contains("OBS"));
        assert!(s.chars().count() <= 8100, "总量应受预算约束：{}", s.chars().count());
        assert!(!s.contains("cmd 0 →"), "最早的证据行应被挤掉");
        assert!(s.contains("cmd 799 →"), "最近的证据行应保留");
    }

    /// 验证澄清确实发生在建计划之前：假设清单要写进 progress 供状态文档引用，
    /// 且澄清失败/成功都不应阻断后续的规划与执行。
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
                tools: vec!["terminal".into(), "canvas".into()],
                todo: true,
                reason: "需要读改写".into(),
                at: 0,
            },
            false,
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

    /// 端到端回归：建计划 -> 终端命令走人工审批 -> 执行 -> 流式交付。
    /// 同时验证计划事件回传、答案拼接、done 收尾与审计日志落盘——任一环节断掉都会在这里暴露。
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
                    ("c5", "todo", json!({ "action": "doc", "section": "status", "content": "第一项已完成，下一步运行测试" })),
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
                tools: vec!["terminal".into(), "canvas".into()],
                todo: true,
                reason: "需要执行命令".into(),
                at: 0,
            },
            false,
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
        assert!(kinds.iter().any(|k| k == "approval-explain"), "审批前应由独立模型解释命令意图");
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

    /// 直连模式下同一轮里的多个 canvas 调用应逐个成功执行（低风险工具不经过审批流程），
    /// 防止工具分发或步骤状态机被改坏后变成「只跑第一个」。
    #[tokio::test]
    async fn canvas_tool_opens_and_operates() {
        let work = std::env::temp_dir().join(format!("silo-cv-work-{}", crate::util::hex_id(4)));
        let data = std::env::temp_dir().join(format!("silo-cv-data-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("SILO_DATA", &data);
        std::env::set_var("SILO_CANVAS_HOME", &data);

        let base = spawn_server(vec![
            sse(
                "",
                &[
                    ("c1", "canvas", json!({ "action": "open", "type": "doc", "params": { "markdown": "# 初稿" } })),
                    ("c2", "canvas", json!({ "action": "list" })),
                ],
            ),
            sse("画布已打开。", &[]),
        ])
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
            clarify_enabled: false,
            ..Config::default()
        };

        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let emit = {
            let events = events.clone();
            move |ev: Value| events.lock().unwrap().push(ev)
        };
        let cancel = Cancel::new();

        let session_id = format!("sess-canvas-{}", crate::util::hex_id(3));
        run_task(
            &cfg,
            &cfg,
            &session_id,
            "把结果放进画布",
            &[json!({ "role": "user", "content": "把结果放进画布" })],
            Vec::new(),
            json!({}),
            &ToolPlan {
                tools: vec!["canvas".into()],
                todo: false,
                reason: "需要展示".into(),
                at: 0,
            },
            false,
            &cancel,
            &emit,
            None,
        )
        .await
        .unwrap();

        let list = events.lock().unwrap().clone();
        let kind = |e: &Value| e.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let mut latest: std::collections::HashMap<String, Value> = std::collections::HashMap::new();
        for e in list.iter() {
            if kind(e) != "step" {
                continue;
            }
            if let Some(s) = e.get("step") {
                if s.get("kind").and_then(|v| v.as_str()) == Some("action") {
                    if let Some(id) = s.get("id").and_then(|v| v.as_str()) {
                        latest.insert(id.to_string(), s.clone());
                    }
                }
            }
        }
        let steps: Vec<Value> = latest.into_values().collect();
        assert_eq!(steps.len(), 2, "两个 canvas 调用都应执行：{:?}", steps);
        for s in &steps {
            assert_eq!(s.get("name").and_then(|v| v.as_str()), Some("canvas"));
            assert_eq!(s.get("state").and_then(|v| v.as_str()), Some("done"), "{:?}", s);
        }
        let answer: String = list
            .iter()
            .filter(|e| kind(e) == "delta")
            .filter_map(|e| e.get("text").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .collect();
        assert!(answer.contains("画布已打开"), "{}", answer);

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_file(
            crate::paths::data_dir()
                .join("canvases")
                .join(format!("{}.json", session_id)),
        );
    }

    /// 记录非流式解释请求的本地假端点：解释返回 JSON 并记入列表，流式按脚本返回 SSE。
    async fn spawn_recording_server(script: Vec<String>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let explains: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = explains.clone();
        tokio::spawn(async move {
            let mut idx = 0usize;
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = vec![0u8; 131072];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (ctype, body) = if req.contains("\"stream\":false") {
                    rec.lock().unwrap().push(req.clone());
                    let what = if req.contains("a.txt") {
                        "把 one 写入 a.txt"
                    } else if req.contains("b.txt") {
                        "把 two 写入 b.txt"
                    } else {
                        "写入 never.txt"
                    };
                    (
                        "application/json",
                        json!({
                            "choices": [{ "message": { "content": json!({
                                "what": what,
                                "intent": "按用户任务写入结果文件",
                                "files": [],
                                "effect": "修改",
                                "risk": "低",
                                "note": "测试用解释"
                            }).to_string() } }]
                        })
                        .to_string(),
                    )
                } else {
                    let body = if idx + 1 < script.len() {
                        script[idx].clone()
                    } else {
                        script.last().cloned().unwrap_or_default()
                    };
                    idx += 1;
                    ("text/event-stream", body)
                };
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
        (format!("http://127.0.0.1:{}", port), explains)
    }

    /// 每条命令各调用一次全新模型解释意图：请求只含系统提示 + 本条命令，不含对话历史；
    /// 解释结果输出后，仍必须由用户点击允许才会执行。
    #[tokio::test]
    async fn approval_explain_is_separate_fresh_call_per_command() {
        let work = std::env::temp_dir().join(format!("silo-explain-{}", crate::util::hex_id(4)));
        let data = std::env::temp_dir().join(format!("silo-explain-data-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("SILO_DATA", &data);

        let (base, explains) = spawn_recording_server(vec![
            sse(
                "",
                &[
                    ("c1", "terminal", json!({ "command": "echo one > a.txt" })),
                    ("c2", "terminal", json!({ "command": "echo two > b.txt" })),
                ],
            ),
            sse("两条命令都已按你的批准执行。", &[]),
        ])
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
            clarify_enabled: false,
            approval_explain: true,
            ..Config::default()
        };

        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let approvals = Approvals::default();
        let run_id = "explain".to_string();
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

        // 模拟用户：等解释出现在事件里后再点「允许本次」，每条命令各自确认一次
        let watcher = {
            let events = events.clone();
            let approvals = approvals.clone();
            let run_id = run_id.clone();
            tokio::spawn(async move {
                let mut settled: HashSet<String> = HashSet::new();
                for _ in 0..600 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let list = events.lock().unwrap().clone();
                    let explained: HashSet<String> = list
                        .iter()
                        .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("approval-explain"))
                        .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
                        .collect();
                    let waiting: Vec<String> = list
                        .iter()
                        .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("approval-request"))
                        .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
                        .filter(|id| explained.contains(id) && !settled.contains(id))
                        .collect();
                    for id in waiting {
                        if approvals.settle(&run_id, &id, true) == crate::approval::SettleOutcome::Sent {
                            settled.insert(id);
                        }
                    }
                }
            })
        };

        run_task(
            &cfg,
            &cfg,
            "sess-explain",
            "分别把 one 和 two 写进两个文件",
            &[json!({ "role": "user", "content": "分别把 one 和 two 写进两个文件" })],
            Vec::new(),
            json!({}),
            &ToolPlan {
                tools: vec!["terminal".into()],
                todo: false,
                reason: "需要执行命令".into(),
                at: 0,
            },
            false,
            &cancel,
            &emit,
            Some(&approver),
        )
        .await
        .unwrap();
        watcher.abort();

        // 每条命令各自一次独立解释调用
        let reqs = explains.lock().unwrap().clone();
        assert_eq!(reqs.len(), 2, "两条命令应各自调用一次解释模型，实际 {} 次", reqs.len());
        for (i, req) in reqs.iter().enumerate() {
            let body_start = req.find("\r\n\r\n").map(|p| p + 4).unwrap_or(0);
            let payload: Value = serde_json::from_str(&req[body_start..]).expect("解释请求应为 JSON");
            let msgs = payload.get("messages").and_then(|v| v.as_array()).expect("应有 messages");
            assert_eq!(msgs.len(), 2, "每次解释只带系统提示与本条命令，不携带主对话历史");
            assert_eq!(msgs[0].get("role").and_then(|v| v.as_str()), Some("system"));
            assert_eq!(msgs[1].get("role").and_then(|v| v.as_str()), Some("user"));
            let user = msgs[1].get("content").and_then(|v| v.as_str()).unwrap_or("");
            let (mine, other) = if i == 0 { ("a.txt", "b.txt") } else { ("b.txt", "a.txt") };
            assert!(user.contains(mine), "第 {} 次解释应包含本条命令：{}", i + 1, user);
            assert!(!user.contains(other), "一次解释不应混入另一条命令：{}", user);
            assert!(payload.get("tools").is_none(), "解释调用不应带工具定义");
        }

        let list = events.lock().unwrap().clone();
        let explain_events: Vec<Value> = list
            .iter()
            .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("approval-explain"))
            .cloned()
            .collect();
        assert_eq!(explain_events.len(), 2, "每条命令都应发出解释事件");
        assert!(explain_events[0]
            .get("explain")
            .and_then(|e| e.get("what"))
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false));
        assert_eq!(
            explain_events[0].get("explain").and_then(|e| e.get("effect")).and_then(|v| v.as_str()),
            Some("修改")
        );

        // 用户明确允许后才执行
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap().trim(), "one");
        assert_eq!(std::fs::read_to_string(work.join("b.txt")).unwrap().trim(), "two");

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&data);
    }

    /// 解释不等于批准：没有用户点击「允许本次」时命令不会执行，取消后直接中断。
    #[tokio::test]
    async fn approval_explain_never_auto_allows() {
        let work = std::env::temp_dir().join(format!("silo-noauto-{}", crate::util::hex_id(4)));
        let data = std::env::temp_dir().join(format!("silo-noauto-data-{}", crate::util::hex_id(4)));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::env::set_var("SILO_DATA", &data);

        let (base, _explains) = spawn_recording_server(vec![
            sse("", &[("c1", "terminal", json!({ "command": "echo hi > never.txt" }))]),
            sse("本应不可达", &[]),
        ])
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
            clarify_enabled: false,
            approval_explain: true,
            ..Config::default()
        };

        let events: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let approvals = Approvals::default();
        let cancel = Cancel::new();
        let approver = Approver {
            run_id: "noauto".to_string(),
            approvals: approvals.clone(),
            cancel: cancel.clone(),
        };
        let emit = {
            let events = events.clone();
            move |ev: Value| events.lock().unwrap().push(ev)
        };

        // 看到解释后不点任何按钮，稍等再取消——模拟用户没有批准
        let watcher = {
            let events = events.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                for _ in 0..300 {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let seen = events.lock().unwrap().iter().any(|e| {
                        e.get("type").and_then(|v| v.as_str()) == Some("approval-explain")
                    });
                    if seen {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                        cancel.cancel();
                        break;
                    }
                }
            })
        };

        let res = run_task(
            &cfg,
            &cfg,
            "sess-noauto",
            "写一个文件",
            &[json!({ "role": "user", "content": "写一个文件" })],
            Vec::new(),
            json!({}),
            &ToolPlan {
                tools: vec!["terminal".into()],
                todo: false,
                reason: "需要执行命令".into(),
                at: 0,
            },
            false,
            &cancel,
            &emit,
            Some(&approver),
        )
        .await;
        watcher.abort();

        assert!(res.as_ref().err().map(|e| e.is_cancelled()).unwrap_or(false), "应因取消而中断");
        assert!(!work.join("never.txt").exists(), "解释模型不能替用户按允许，命令不应执行");
        let list = events.lock().unwrap().clone();
        let kind_of = |e: &Value| e.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
        assert!(list.iter().any(|e| kind_of(e) == "approval-request"));
        assert!(list.iter().any(|e| kind_of(e) == "approval-explain"), "解释应已展示");
        assert!(
            !list.iter().any(|e| kind_of(e) == "tool-result"),
            "未获用户批准时不应产生工具执行结果"
        );

        let _ = std::fs::remove_dir_all(&work);
        let _ = std::fs::remove_dir_all(&data);
    }
}
